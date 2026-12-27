//! What the app on a phone gets of a room, and what it may do there. The door in front of it is in [`crate::remote`].
//!
//! A phone is often on a slow or costly connection, so it gets less than a window: fewer entries, the output of tools cut
//! short, only what has changed of the state, and running text only from the model that is being looked at.

use crate::hub::{HubMessage, UiCommand};
use crate::web::{App, command};
use anyhow::Result;
use axum::extract::ws::{Message, WebSocket};
use konklave_core::human;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast::error::{RecvError, TryRecvError};
use tokio::sync::{broadcast, oneshot};

/// So many entries per model at first. Earlier ones come on request.
const ENTRIES: usize = 40;
/// Characters of what a tool was given and what it returned.
const LONGEST_OUTPUT: usize = 4_000;
/// How often changes of the state and running text go out.
const PACE: Duration = Duration::from_millis(400);

/// May the app do this? It is in the hands of the human, but a phone gets lost more easily than a computer. So it can do
/// everything that has to do with the models and the work, but it cannot open the computer any further, start programs of
/// its own choice, or end Konklave.
fn allowed(command: &UiCommand) -> bool {
    use UiCommand::*;
    match command {
        Send { .. } | SendRound { .. } | EditWaiting { .. } | SaveWaiting { .. } | RemoveWaiting { .. } => true,
        SendWaiting { .. } | AnswerApproval { .. } | Decide { .. } | SetDecider { .. } => true,
        SettleChanges { .. } | Diff { .. } | Earlier { .. } | Stop { .. } | Resume { .. } => true,
        PauseRequest { .. } | ResumeRequest { .. } | ReserveResource { .. } | ReleaseResource { .. } => true,
        CancelWake { .. } | SetFallback { .. } | RemoveAgent { .. } | MoveAgent { .. } | RestartAgent { .. } => {
            true
        }
        SetColor { .. } | SetChoice { .. } | SetAccess { .. } | SetPrivate { .. } | SetLanguages { .. } => true,
        SetRoles { .. } | SetPosting { .. } | SetWriter { .. } | SetRelations { .. } | SetSettings { .. } => true,
        ClearColumn { .. } => true,
        // Keys are only entered at the computer.
        AddAgent { key, room, source, .. } => key.is_none() && room.is_none() && source.is_none(),
        ChangeProgram { key, .. } | SetAdvisor { key, .. } => key.is_none(),
        _ => false,
    }
}

/// Follows what a window would get and turns it into what the app needs.
#[derive(Default)]
struct View {
    /// The state as the app knows it.
    state: Map<String, Value>,
    /// A newer one that has not gone out yet.
    newer: Option<Map<String, Value>>,
    /// Running text per model.
    live: HashMap<String, String>,
    /// Running text of the model being looked at that has not gone out yet.
    piece: String,
    watching: Option<String>,
    /// Parts of the history and diffs that this app has asked for. Those of windows are not for it.
    earlier: HashSet<(String, u64)>,
    diffs: HashSet<u64>,
}

fn cut(record: &mut Value) {
    let entry = &mut record["entry"];
    if entry["kind"] != "tool" {
        // What the human has to approve must never be cut.
        return;
    }
    for key in ["detail", "output"] {
        let Some(text) = entry[key].as_str() else { continue };
        if let Some((at, _)) = text.char_indices().nth(LONGEST_OUTPUT) {
            entry[key] = json!(text[..at]);
            entry["cut"] = json!(true);
        }
    }
}

impl View {
    /// Takes the running text out of a state, and what only concerns the computer.
    fn slim(&mut self, state: Value) -> Map<String, Value> {
        let Value::Object(mut state) = state else { return Map::new() };
        for key in ["browser", "sharing", "indexing", "update", "autostart", "servers"] {
            state.remove(key);
        }
        for agent in state.get_mut("agents").and_then(Value::as_array_mut).into_iter().flatten() {
            if let Some(agent) = agent.as_object_mut() {
                agent.remove("live");
            }
        }
        state
    }

    fn snapshot(&mut self, mut snapshot: Value) -> Value {
        self.live.clear();
        self.piece.clear();
        self.newer = None;
        for agent in snapshot["state"]["agents"].as_array().into_iter().flatten() {
            let (name, live) = (agent["name"].as_str(), agent["live"].as_str());
            if let Some((name, live)) = name.zip(live) {
                self.live.insert(name.to_owned(), live.to_owned());
            }
        }
        snapshot["records"].as_array_mut().into_iter().flatten().for_each(cut);
        self.state = self.slim(snapshot["state"].take());
        json!({"type": "snapshot", "state": self.state, "records": snapshot["records"], "earlier": snapshot["earlier"],
               "catalogs": snapshot["catalogs"], "templates": snapshot["templates"], "version": snapshot["version"]})
    }

    /// A message for the windows. Returns what the app gets of it right away.
    fn take(&mut self, text: &str) -> Vec<Value> {
        let Ok(mut message) = serde_json::from_str::<Value>(text) else { return vec![] };
        let agent = message["agent"].as_str().unwrap_or_default().to_owned();
        match message["type"].as_str().unwrap_or_default() {
            "snapshot" => vec![self.snapshot(message)],
            "state" => {
                self.newer = Some(self.slim(message["state"].take()));
                vec![]
            }
            "delta" => {
                let text = message["text"].as_str().unwrap_or_default();
                if self.watching.as_deref() == Some(&agent) {
                    self.piece += text;
                }
                *self.live.entry(agent).or_default() += text;
                vec![]
            }
            "record" => {
                cut(&mut message["record"]);
                let record = &message["record"];
                let ends = ["message", "turn_ended"].iter().any(|kind| record["entry"]["kind"] == *kind);
                if let Some(name) = record["agent"].as_str().filter(|_| ends) {
                    self.live.remove(name);
                    if self.watching.as_deref() == Some(name) {
                        self.piece.clear();
                    }
                }
                vec![message]
            }
            "earlier" => {
                let before = message["before"].as_u64().unwrap_or_default();
                if !self.earlier.remove(&(agent, before)) {
                    return vec![];
                }
                message["records"].as_array_mut().into_iter().flatten().for_each(cut);
                vec![message]
            }
            "diff" if self.diffs.remove(&message["id"].as_u64().unwrap_or_default()) => vec![message],
            "forget" => {
                self.live.remove(&agent);
                vec![message]
            }
            "catalog" | "templates" => vec![message],
            // The rest is about windows, other rooms and the computer.
            _ => vec![],
        }
    }

    /// What has gathered since the last time.
    fn gathered(&mut self) -> Vec<Value> {
        let mut out = Vec::new();
        if let Some(newer) = self.newer.take() {
            let changed: Map<String, Value> = newer
                .iter()
                .filter(|(k, v)| self.state.get(*k) != Some(*v))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            self.state = newer;
            if !changed.is_empty() {
                out.push(json!({"type": "state", "state": changed}));
            }
        }
        if !self.piece.is_empty() {
            out.push(json!({"type": "delta", "agent": self.watching, "text": std::mem::take(&mut self.piece)}));
        }
        out
    }

    /// The app shows this model now, or none. Its running text so far.
    fn watch(&mut self, agent: Option<String>) -> Option<Value> {
        self.piece.clear();
        self.watching = agent;
        let name = self.watching.as_ref()?;
        Some(json!({"type": "live", "agent": name, "text": self.live.get(name).cloned().unwrap_or_default()}))
    }

    /// Something the app wants. An error is for the human.
    async fn order(&mut self, app: &App, text: &str) -> Result<Option<Value>, String> {
        let message: Value = serde_json::from_str(text).map_err(|e| human!("hub.bad_command", error = e))?;
        if message["type"] == "watch" {
            return Ok(self.watch(message["agent"].as_str().map(str::to_owned)));
        }
        let order: UiCommand =
            serde_json::from_value(message).map_err(|e| human!("hub.bad_command", error = e))?;
        if !allowed(&order) {
            return Err(human!("remote.not_allowed"));
        }
        match &order {
            UiCommand::Earlier { agent, before } => drop(self.earlier.insert((agent.clone(), *before))),
            UiCommand::Diff { id } => drop(self.diffs.insert(*id)),
            _ => {}
        }
        command(app, order).await.map(|()| None)
    }
}

type Updates = broadcast::Receiver<Arc<str>>;

async fn subscribe(app: &App) -> Result<(Value, Updates)> {
    let (answer, result) = oneshot::channel();
    let gone = || anyhow::anyhow!("hub has ended");
    app.hub.send(HubMessage::Subscribe { entries: ENTRIES, answer }).map_err(|_| gone())?;
    Ok(result.await?)
}

async fn send(socket: &mut WebSocket, messages: impl IntoIterator<Item = Value>) -> Result<()> {
    for message in messages {
        socket.send(Message::Text(message.to_string().into())).await?;
    }
    Ok(())
}

/// Starts anew after the app could not keep up, because it has missed something.
async fn anew(app: &App, view: &mut View, socket: &mut WebSocket) -> Result<Updates> {
    let (snapshot, updates) = subscribe(app).await?;
    let whole = view.snapshot(snapshot);
    let live = view.watch(view.watching.clone());
    send(socket, std::iter::once(whole).chain(live)).await?;
    Ok(updates)
}

/// Serves the app until it leaves.
pub async fn serve(app: App, mut socket: WebSocket) -> Result<()> {
    let mut view = View::default();
    let (snapshot, mut updates) = subscribe(&app).await?;
    let first = view.snapshot(snapshot);
    send(&mut socket, [first]).await?;
    let mut pace = tokio::time::interval(PACE);
    pace.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            update = updates.recv() => match update {
                Ok(text) => send(&mut socket, view.take(&text)).await?,
                Err(RecvError::Lagged(_)) => updates = anew(&app, &mut view, &mut socket).await?,
                Err(RecvError::Closed) => return Ok(()),
            },
            _ = pace.tick() => send(&mut socket, view.gathered()).await?,
            message = socket.recv() => match message {
                Some(Ok(Message::Text(text))) => {
                    let id = serde_json::from_str::<Value>(&text).map(|v| v["request"].clone()).unwrap_or_default();
                    let (answer, error) = match view.order(&app, &text).await {
                        Ok(answer) => (answer, None),
                        Err(error) => (None, Some(error)),
                    };
                    // First the effects of the command, then the answer.
                    loop {
                        match updates.try_recv() {
                            Ok(text) => send(&mut socket, view.take(&text)).await?,
                            Err(TryRecvError::Lagged(_)) => updates = anew(&app, &mut view, &mut socket).await?,
                            Err(_) => break,
                        }
                    }
                    send(&mut socket, view.gathered().into_iter().chain(answer)).await?;
                    send(&mut socket, [json!({"type": "reply", "request": id, "error": error})]).await?;
                }
                Some(Ok(Message::Close(_))) | None => return Ok(()),
                Some(Ok(_)) => {}
                Some(Err(e)) => return Err(e.into()),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> UiCommand {
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn the_app_steers_the_models_but_not_the_computer() {
        for yes in [
            r#"{"type":"send","agent":"a","text":"hi"}"#,
            r#"{"type":"answer_approval","agent":"a","id":"1","allow":true}"#,
            r#"{"type":"decide","id":1,"option":0}"#,
            r#"{"type":"set_choice","agent":"a","model":"x"}"#,
            r#"{"type":"stop","agent":null}"#,
        ] {
            assert!(allowed(&parse(yes)), "{yes}");
        }
        for no in [
            r#"{"type":"quit"}"#,
            r#"{"type":"restart"}"#,
            r#"{"type":"set_sharing","on":true,"address":"0.0.0.0","port":7483,"public":""}"#,
            r#"{"type":"invite_device"}"#,
            r#"{"type":"remove_device","id":"x"}"#,
            r#"{"type":"set_server","server":{"name":"x","command":["sh"]}}"#,
            r#"{"type":"remove_room","path":"/x"}"#,
            r#"{"type":"sign_in","harness":"claude"}"#,
            r#"{"type":"change_program","agent":"a","harness":"abacus","key":"secret"}"#,
        ] {
            assert!(!allowed(&parse(no)), "{no}");
        }
    }

    fn state(agents: Value, writer: &str) -> String {
        json!({"type": "state", "state": {"agents": agents, "writer": writer, "sharing": {"on": true}}})
            .to_string()
    }

    #[test]
    fn only_what_has_changed_goes_out_and_running_text_only_where_somebody_looks() {
        let mut view = View::default();
        let agents = json!([{"name": "a", "live": "Be"}, {"name": "b", "live": ""}]);
        let snapshot = json!({"type": "snapshot", "state": {"agents": agents, "writer": "a", "sharing": {}},
                              "records": [], "earlier": {}, "shared": "/x", "data_dir": "/y"});
        let first = view.snapshot(snapshot);
        assert_eq!(first["state"], json!({"agents": [{"name": "a"}, {"name": "b"}], "writer": "a"}));
        assert!(first.get("shared").is_none() && first.get("data_dir").is_none());

        assert!(view.take(&json!({"type": "delta", "agent": "a", "text": "g"}).to_string()).is_empty());
        assert!(view.gathered().is_empty(), "nobody looks at a");
        assert_eq!(view.watch(Some("a".into())).unwrap()["text"], "Beg");
        for text in ["i", "n"] {
            view.take(&json!({"type": "delta", "agent": "a", "text": text}).to_string());
            view.take(&json!({"type": "delta", "agent": "b", "text": text}).to_string());
        }
        assert_eq!(view.gathered(), [json!({"type": "delta", "agent": "a", "text": "in"})]);

        view.take(&state(json!([{"name": "a", "live": "x"}, {"name": "b"}]), "a"));
        view.take(&state(json!([{"name": "a", "live": "y"}, {"name": "b"}]), "b"));
        assert_eq!(view.gathered(), [json!({"type": "state", "state": {"writer": "b"}})]);
        assert!(view.gathered().is_empty());

        let said = json!({"type": "record", "record": {"seq": 1, "agent": "a", "entry": {"kind": "message", "text": "Begin"}}});
        assert_eq!(view.take(&said.to_string()), [said]);
        assert_eq!(view.watch(Some("a".into())).unwrap()["text"], "");
        for other in ["center", "close", "rooms", "chats", "pairing", "account"] {
            assert!(view.take(&json!({"type": other}).to_string()).is_empty(), "{other}");
        }
    }

    #[test]
    fn output_is_cut_but_never_what_has_to_be_approved() {
        let long = "ä".repeat(LONGEST_OUTPUT + 1);
        let mut tool = json!({"entry": {"kind": "tool", "detail": "ls", "output": long}});
        cut(&mut tool);
        assert_eq!(tool["entry"]["output"].as_str().unwrap().chars().count(), LONGEST_OUTPUT);
        assert_eq!((&tool["entry"]["cut"], &tool["entry"]["detail"]), (&json!(true), &json!("ls")));
        let mut approval = json!({"entry": {"kind": "approval", "detail": long}});
        cut(&mut approval);
        assert_eq!(approval["entry"]["detail"], long);
    }

    #[test]
    fn parts_of_the_history_only_reach_whoever_asked() {
        let mut view = View::default();
        let part =
            json!({"type": "earlier", "agent": "a", "before": 9, "records": [], "earlier": null}).to_string();
        assert!(view.take(&part).is_empty());
        view.earlier.insert(("a".into(), 9));
        assert_eq!((view.take(&part).len(), view.take(&part).len()), (1, 0));
    }
}
