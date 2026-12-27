//! Web server of a room: interface, WebSocket and MCP endpoint, only on 127.0.0.1. Other computers come in through the
//! doors in [`crate::remote`] and [`crate::browser`].

use crate::appearance::system_mode;
use crate::browser::Browser;
use crate::hub::{HubMessage, PAGE, Tokens, UiCommand};
use crate::settings::Mode;
use crate::{icon, mcp, phone};
use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket};
use axum::extract::{DefaultBodyLimit, Path as UrlPath, Request, State, WebSocketUpgrade};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use konklave_adapters::{Images, MAX_BYTES};
use konklave_core::human;
use konklave_core::text::ui_language;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::broadcast::error::{RecvError, TryRecvError};
use tokio::sync::{Notify, broadcast, mpsc, oneshot};

#[derive(Clone)]
pub struct App {
    pub hub: mpsc::UnboundedSender<HubMessage>,
    pub tokens: Tokens,
    pub images: Images,
    /// Image paths of the models are resolved against this.
    pub project: Arc<Path>,
    /// Identifies the interface. Part of the address that Konklave prints at startup.
    pub ui_token: Arc<str>,
    /// One-time access for the window that Konklave opens itself.
    pub one_time_code: Arc<Mutex<Option<String>>>,
    pub port: u16,
    /// Identifies a later start of Konklave for the same room.
    pub control: Arc<str>,
    /// Ends the program.
    pub quit: Arc<Notify>,
    /// What follows the end: `RESTART` or `RESTART_UPDATED`.
    pub restart: Arc<AtomicU8>,
    /// How many windows are connected.
    pub windows: Arc<AtomicUsize>,
    /// The way in for ordinary browsers.
    pub browser: Browser,
    /// Name of this room there.
    pub room: Arc<str>,
}

pub const RESTART: u8 = 1;
/// Installs the newest version before it starts anew.
pub const RESTART_UPDATED: u8 = 2;

const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
                   connect-src 'self'; img-src 'self' data: blob:; base-uri 'none'; form-action 'none'; \
                   frame-ancestors 'none'";

macro_rules! asset {
    ($path:literal, $mime:literal) => {
        get(|| async { ([(header::CONTENT_TYPE, $mime)], include_str!(concat!("../ui/", $path))) })
    };
}

/// What belongs to the program and is the same in every room.
pub fn assets<S: Clone + Send + Sync + 'static>() -> Router<S> {
    Router::new()
        .route("/login.js", asset!("login.js", "text/javascript; charset=utf-8"))
        .route("/app.js", asset!("app.js", "text/javascript; charset=utf-8"))
        .route("/texts.js", asset!("texts.js", "text/javascript; charset=utf-8"))
        .route("/lang/de.js", asset!("lang/de.js", "text/javascript; charset=utf-8"))
        .route("/lang/en.js", asset!("lang/en.js", "text/javascript; charset=utf-8"))
        .route("/lang/zh.js", asset!("lang/zh.js", "text/javascript; charset=utf-8"))
        .route("/app.css", asset!("app.css", "text/css; charset=utf-8"))
        .route("/vendor/htm-preact.js", asset!("vendor/htm-preact.js", "text/javascript; charset=utf-8"))
        .route("/vendor/marked.js", asset!("vendor/marked.js", "text/javascript; charset=utf-8"))
        .route("/vendor/purify.js", asset!("vendor/purify.js", "text/javascript; charset=utf-8"))
        .route("/icon.svg", get(|| async { ([(header::CONTENT_TYPE, "image/svg+xml")], icon::svg()) }))
}

pub fn router(app: App) -> Router {
    Router::new()
        .route("/", get(index))
        .merge(assets())
        .route("/ws", get(socket))
        .route("/mcp", post(mcp::handle))
        .route("/image", post(add_image).layer(DefaultBodyLimit::max(MAX_BYTES + 1)))
        .route("/image/{id}", get(image))
        .route("/control/{action}", post(control))
        .layer(middleware::from_fn_with_state(app.clone(), guard))
        .with_state(app)
}

/// The page carries language and colors from the first frame, otherwise it would flash in the wrong mode.
async fn index(State(app): State<App>) -> Response {
    dressed(&app.hub, include_str!("../ui/index.html")).await
}

pub async fn dressed(hub: &mpsc::UnboundedSender<HubMessage>, page: &str) -> Response {
    let (answer, result) = oneshot::channel();
    let _ = hub.send(HubMessage::Settings { answer });
    let mut settings = result.await.unwrap_or_default();
    if settings.mode == Mode::System {
        settings.mode = system_mode();
    }
    let settings = json!(settings);
    let text = |key: &str| settings[key].as_str().unwrap_or_default().to_owned();
    let lang = ui_language().tag();
    let root = format!("<html lang=\"{lang}\" data-mode=\"{}\" data-theme=\"{}\">", text("mode"), text("theme"));
    Html(page.replacen("<html lang=\"en\">", &root, 1)).into_response()
}

/// Rejects requests that a foreign website sends through the browser.
async fn guard(State(app): State<App>, request: Request, next: Next) -> Response {
    let local = |value: &str| {
        let host = value.strip_prefix("http://").unwrap_or(value);
        [format!("127.0.0.1:{}", app.port), format!("localhost:{}", app.port)].iter().any(|h| h == host)
    };
    let headers = request.headers();
    let text = |name| headers.get(name).map(|v: &HeaderValue| v.to_str().unwrap_or("invalid"));
    let host_ok = text(header::HOST).is_some_and(local);
    let origin_ok = text(header::ORIGIN).is_none_or(local);
    if !host_ok || !origin_ok {
        return (StatusCode::FORBIDDEN, "Local access only").into_response();
    }
    with_headers(next.run(request).await)
}

pub fn with_headers(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(CSP));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

pub fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "))
}

/// The window, or the app: requests of the app come through the door in [`crate::remote`], which knows the secret.
fn from_ui(app: &App, headers: &HeaderMap) -> bool {
    bearer(headers).is_some_and(|token| token == &*app.ui_token || token == &*app.control)
}

/// Ends the program, a moment later: the answer to whoever asked for it should still arrive.
fn quit_soon(app: &App) {
    let quit = app.quit.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        quit.notify_one();
    });
}

/// How long a window may take to appear and connect. Until then nobody gets another one.
const WINDOW_COMES: Duration = Duration::from_secs(5);

/// Since when a window is on its way. `None`: it has connected.
static COMING: Mutex<Option<Instant>> = Mutex::new(None);

/// How long an open window gets to close before the new one appears.
const WINDOW_CLOSES: Duration = Duration::from_millis(300);

/// Brings the window to the front, with a new one-time code. No page may raise its own window, so an open one
/// closes and a new one takes its place: there is never a second one. What was typed stays, the page keeps it.
/// `center`: in the middle of the screen, wherever it was last.
///
/// Who uses an ordinary browser gets a new tab there instead.
pub fn open(app: &App, center: bool) -> bool {
    if let Some(url) = app.browser.url_of(&app.room) {
        let app = app.clone();
        tokio::spawn(async move {
            if !app.browser.is_there().await {
                // The settings, where the reason stands, have to stay within reach.
                open_own(&app, center);
            } else if !crate::open_browser(&url) {
                tracing::warn!("No browser found on this computer");
            }
        });
        return true;
    }
    open_own(app, center)
}

fn open_own(app: &App, center: bool) -> bool {
    // A second request while a window is on its way would take the code away from the first one, which then
    // shows "no access". The one on its way is the answer to both.
    {
        let mut coming = COMING.lock().unwrap_or_else(|e| e.into_inner());
        if coming.is_some_and(|since| since.elapsed() < WINDOW_COMES) {
            return true;
        }
        *coming = Some(Instant::now());
    }
    let Ok(code) = crate::hub::random_token() else { return false };
    *app.one_time_code.lock().unwrap_or_else(|e| e.into_inner()) = Some(code.clone());
    let center = if center { "&center=1" } else { "" };
    let url = format!("http://127.0.0.1:{}/#code={code}{center}", app.port);
    if app.windows.load(Ordering::SeqCst) == 0 {
        crate::open_window(&url);
        return true;
    }
    let app = app.clone();
    tokio::spawn(async move {
        let _ = ask(&app, UiCommand::CloseWindows).await;
        tokio::time::sleep(WINDOW_CLOSES).await;
        crate::open_window(&url);
    });
    true
}

/// Ends the program and starts it anew.
pub fn restart(app: &App, update: bool) {
    app.restart.store(if update { RESTART_UPDATED } else { RESTART }, Ordering::SeqCst);
    quit_soon(app);
}

/// Counts a window for as long as it is connected.
struct Connected(Arc<AtomicUsize>);

impl Drop for Connected {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A later start of Konklave for the same room asks for the window, or for the end.
async fn control(State(app): State<App>, headers: HeaderMap, UrlPath(action): UrlPath<String>) -> StatusCode {
    if bearer(&headers) != Some(&*app.control) {
        return StatusCode::UNAUTHORIZED;
    }
    match action.as_str() {
        "open" => {
            // Whoever opens it may have left something to do here.
            let _ = app.hub.send(HubMessage::Orders);
            if !open(&app, false) {
                return StatusCode::INTERNAL_SERVER_ERROR;
            }
        }
        "stop" => quit_soon(&app),
        _ => return StatusCode::NOT_FOUND,
    }
    StatusCode::NO_CONTENT
}

/// Accepts an image from the interface and returns its id.
async fn add_image(State(app): State<App>, headers: HeaderMap, body: Bytes) -> Response {
    if !from_ui(&app, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    match app.images.add(&body, ui_language()) {
        Ok(id) => Json(json!({"id": id})).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, format!("{e:#}")).into_response(),
    }
}

async fn image(State(app): State<App>, headers: HeaderMap, UrlPath(id): UrlPath<String>) -> Response {
    if !from_ui(&app, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    match app.images.read(&id) {
        Ok((mime, bytes)) => ([(header::CONTENT_TYPE, mime)], bytes).into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn socket(State(app): State<App>, upgrade: WebSocketUpgrade) -> Response {
    upgrade.on_upgrade(move |socket| async move {
        if let Err(e) = serve(app, socket).await {
            tracing::debug!("Window disconnected: {e:#}");
        }
    })
}

async fn serve(app: App, mut socket: WebSocket) -> anyhow::Result<()> {
    // The first message has to contain the token.
    let first = tokio::time::timeout(Duration::from_secs(5), socket.recv()).await?;
    let hello: Value = match first {
        Some(Ok(Message::Text(text))) => serde_json::from_str(&text)?,
        _ => return Ok(()),
    };
    if hello["control"].as_str() == Some(&*app.control) {
        // The app is no window: it neither closes with one nor takes the place of one.
        tracing::info!("Connected with “{}”", hello["device"].as_str().unwrap_or_default());
        return phone::serve(app, socket).await;
    }
    let code = hello["code"].as_str().is_some_and(|code| {
        let mut slot = app.one_time_code.lock().unwrap_or_else(|e| e.into_inner());
        slot.take_if(|expected| expected == code).is_some()
    });
    if code {
        *COMING.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let token = json!({"type": "token", "token": &*app.ui_token}).to_string();
        socket.send(Message::Text(token.into())).await?;
    } else if hello["token"].as_str() != Some(&app.ui_token) && hello["window"].as_str() != Some(&*app.control) {
        let error = json!({"type": "denied"}).to_string();
        socket.send(Message::Text(error.into())).await?;
        return Ok(());
    }
    app.windows.fetch_add(1, Ordering::SeqCst);
    let _connected = Connected(app.windows.clone());
    let (mut sink, mut stream) = socket.split();
    let mut updates = subscribe(&app, &mut sink).await?;
    loop {
        tokio::select! {
            update = updates.recv() => match update {
                Ok(text) => sink.send(Message::Text(text.as_ref().into())).await?,
                // Read too slowly: rebuild instead of showing gaps.
                Err(RecvError::Lagged(_)) => updates = subscribe(&app, &mut sink).await?,
                Err(RecvError::Closed) => return Ok(()),
            },
            message = stream.next() => match message {
                Some(Ok(Message::Text(text))) => {
                    let error = parse(&app, &text).await.err();
                    let id = serde_json::from_str::<Value>(&text).map(|v| v["request"].clone()).unwrap_or_default();
                    let reply = json!({"type": "reply", "request": id, "error": error});
                    // First the effects of the command, then the answer.
                    loop {
                        match updates.try_recv() {
                            Ok(text) => sink.send(Message::Text(text.as_ref().into())).await?,
                            Err(TryRecvError::Lagged(_)) => updates = subscribe(&app, &mut sink).await?,
                            Err(_) => break,
                        }
                    }
                    sink.send(Message::Text(reply.to_string().into())).await?;
                }
                Some(Ok(Message::Close(_))) | None => return Ok(()),
                Some(Ok(_)) => {}
                Some(Err(e)) => return Err(e.into()),
            },
        }
    }
}

type Sink = futures_util::stream::SplitSink<WebSocket, Message>;

async fn subscribe(app: &App, sink: &mut Sink) -> anyhow::Result<broadcast::Receiver<Arc<str>>> {
    let (answer, result) = oneshot::channel();
    app.hub.send(HubMessage::Subscribe { entries: PAGE, answer }).map_err(|_| anyhow::anyhow!("hub has ended"))?;
    let (snapshot, updates) = result.await?;
    sink.send(Message::Text(snapshot.to_string().into())).await?;
    Ok(updates)
}

async fn parse(app: &App, text: &str) -> Result<(), String> {
    command(app, serde_json::from_str(text).map_err(|e| human!("hub.bad_command", error = e))?).await
}

pub async fn command(app: &App, command: UiCommand) -> Result<(), String> {
    match command {
        UiCommand::Quit => quit_soon(app),
        UiCommand::Restart { update } => restart(app, update),
        command => return ask(app, command).await,
    }
    Ok(())
}

/// Hands a command to the hub and waits for what it says.
pub async fn ask(app: &App, command: UiCommand) -> Result<(), String> {
    let (answer, result) = oneshot::channel();
    let gone = || human!("hub.closing");
    app.hub.send(HubMessage::Ui { command, answer }).map_err(|_| gone())?;
    result.await.map_err(|_| gone())?.map(|_| ())
}
