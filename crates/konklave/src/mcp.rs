//! MCP endpoint (Streamable HTTP, tools only). The token determines who is calling.

use crate::hub::{Caller, HubMessage, ToolAnswer, ToolResult};
use crate::web::App;
use axum::Json;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use konklave_adapters::FILES_ONLY;
use konklave_core::{ToolCall, prompt, tools};
use serde_json::{Value, json};
use std::path::PathBuf;
use tokio::sync::oneshot;

const PROTOCOL: &str = "2025-06-18";

pub async fn handle(
    State(app): State<App>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    Json(message): Json<Value>,
) -> Response {
    let token = headers.get("authorization").and_then(|v| v.to_str().ok());
    let token = token.and_then(|v| v.strip_prefix("Bearer ")).unwrap_or_default();
    let caller = app.tokens.read().ok().and_then(|tokens| tokens.get(token).cloned());
    let Some(caller) = caller else {
        return (StatusCode::UNAUTHORIZED, "Unknown token").into_response();
    };
    let language = caller.language;
    let Some(id) = message.get("id").cloned() else {
        return StatusCode::ACCEPTED.into_response();
    };
    let params = &message["params"];
    let result = match message["method"].as_str().unwrap_or_default() {
        "initialize" => json!({
            "protocolVersion": params["protocolVersion"].as_str().unwrap_or(PROTOCOL),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "konklave", "version": env!("CARGO_PKG_VERSION")},
            "instructions": prompt!(language, "mcp.instructions"),
        }),
        "ping" => json!({}),
        "tools/list" => json!({"tools": tools::descriptions(language)}),
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or_default();
            let files_only = query.as_deref() == Some(FILES_ONLY);
            let answer = call(&app, caller, name, params["arguments"].clone()).await;
            let is_error = answer.is_err();
            let answer = answer.unwrap_or_else(|text| ToolResult { text, images: vec![], public: false });
            let ToolResult { text, images, public } = answer;
            // Images from private dialogs do not go into the shared folder.
            let file = |id: &String| match public {
                true => app.images.share(id).ok(),
                false => app.images.path(id).filter(|_| files_only),
            };
            let files = images.iter().filter_map(file);
            let name = |file: PathBuf| format!("\n{}", prompt!(language, "image.file", path = file.display()));
            let files: String = files.map(name).collect();
            let mut content = vec![json!({"type": "text", "text": text + &files})];
            // The Abacus CLI turned image data into plain text and filled the context with it.
            let images = if files_only { vec![] } else { images };
            for id in images {
                match app.images.base64(&id) {
                    Ok((mime, data)) => content.push(json!({"type": "image", "data": data, "mimeType": mime})),
                    Err(e) => content.push(json!({"type": "text", "text": format!("{e:#}")})),
                }
            }
            json!({"content": content, "isError": is_error})
        }
        method => {
            let error = json!({"code": -32601, "message": format!("Unknown method {method}")});
            return Json(json!({"jsonrpc": "2.0", "id": id, "error": error})).into_response();
        }
    };
    Json(json!({"jsonrpc": "2.0", "id": id, "result": result})).into_response()
}

async fn call(app: &App, caller: Caller, name: &str, arguments: Value) -> ToolAnswer {
    let Caller { name: caller, language, clears } = caller;
    let mut call = ToolCall::parse(language, name, arguments)?;
    // The core knows no files. Paths become ids here.
    for image in call.images_mut().into_iter().filter(|image| *image != tools::LAST_IMAGE) {
        *image =
            app.images.import_for_model(&app.project, image, language.into()).map_err(|e| format!("{e:#}"))?;
    }
    let (answer, result) = oneshot::channel();
    let gone = || prompt!(language, "hub.closing");
    app.hub.send(HubMessage::Tool { caller, clears, call, answer }).map_err(|_| gone())?;
    result.await.map_err(|_| gone())?
}
