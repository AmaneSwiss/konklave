//! What a worker tells the client of its request while the work is still going on.
//!
//! Such a note travels like the result later: on the chain of the request and at the level of the one who asked.
//! So it still arrives where the chain is too deep for anything new, and it starts nothing new either: no request,
//! no permission, and the result comes as before.

use super::*;
use crate::tools::Report;

/// How many notes a request keeps for reading.
const KEPT_UPDATES: usize = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum UpdateKind {
    Progress,
    Blocker,
    Question,
    /// The worker has stopped at a safe point, and the request rests.
    Checkpoint,
    /// The request went to the stand-in of an agent without quota.
    Moved,
}

/// A note on a request. The client reads them with `get_request`, whether it was woken or not.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Update {
    at: Millis,
    kind: UpdateKind,
    text: String,
}

/// What a worker wants to tell its client.
pub(super) struct Note {
    /// Without it: the request of the running turn.
    pub id: Option<RequestId>,
    pub kind: Report,
    pub text: String,
    pub images: Vec<ImageId>,
    pub urgent: bool,
}

impl Request {
    pub(super) fn note(&mut self, at: Millis, kind: UpdateKind, text: &str) {
        self.updates.push(Update { at, kind, text: shorten(text, EXCERPT_LIMIT) });
        let surplus = self.updates.len().saturating_sub(KEPT_UPDATES);
        self.updates.drain(..surplus);
    }

    pub(super) fn updates_json(&self) -> Value {
        let update = |u: &Update| json!({"at": crate::time::format_instant(u.at), "kind": u.kind, "text": u.text});
        self.updates.iter().map(update).collect()
    }
}

impl Delivery {
    /// The worker of a request cannot go on without this being read. Like a result, it wakes whoever asked.
    pub(super) fn needs_client(&self) -> bool {
        matches!(self.about, Some(About::Blocker { .. } | About::Clarify { .. }))
    }
}

impl Room {
    /// The request of the running turn of `worker`, if `client` gave it.
    pub(super) fn request_for(&self, worker: &str, client: &str) -> Option<RequestId> {
        let id = self.agents.get(worker)?.turn.as_ref()?.request?;
        self.requests.get(&id).filter(|r| r.from == client && r.to == worker && r.is_open()).map(|_| id)
    }

    /// Sends a note on a request to its client. Who that is follows from the request, never from the caller.
    pub(super) fn report(&mut self, caller: &str, call: CallId, note: Note) -> Result<(), String> {
        let Note { id, kind, text, images, urgent } = note;
        let lang = self.prompt_language(caller);
        if text.trim().is_empty() {
            return Err(prompt!(lang, "report.empty"));
        }
        let own = self.agents.get(caller).and_then(|a| a.turn.as_ref()).and_then(|t| t.request);
        let id = id.or(own).ok_or_else(|| prompt!(lang, "report.no_request"))?;
        // A number of somebody else sounds like an unknown one, so nobody learns what others are working on.
        let mine = |r: &&Request| r.to == caller && r.is_open() && r.outcome.is_none();
        let request =
            self.requests.get(&id).filter(mine).ok_or_else(|| prompt!(lang, "report.not_yours", id = id))?;
        let (client, chain, depth) = (request.from.clone(), request.chain, request.depth);
        if !self.agents.contains_key(&client) {
            return Err(prompt!(lang, "report.client_gone", name = client));
        }
        self.viewable(caller, &images)?;
        let (about, noted) = match kind {
            Report::Progress => (About::Progress { id }, UpdateKind::Progress),
            Report::Blocker => (About::Blocker { id }, UpdateKind::Blocker),
            Report::Question => (About::Clarify { id }, UpdateKind::Question),
        };
        let now = self.now;
        if let Some(request) = self.requests.get_mut(&id) {
            request.note(now, noted, &text);
        }
        let delivery = Delivery {
            from: Sender::Agent(caller.to_owned()),
            purpose: Purpose::Message,
            text,
            about: Some(about),
            images,
            // Where the request came from, not one level below: nothing new starts here.
            chain,
            depth,
            request: None,
            recorded: None,
            id: 0,
            editing: false,
            posting: self.posting(caller, &client),
            round: None,
        };
        let how = self.send(&client, delivery, urgent, lang);
        self.reply(call, how);
        Ok(())
    }

    /// Posts a message of a model and says what became of it.
    pub(super) fn send(&mut self, to: &str, delivery: Delivery, urgent: bool, lang: PromptLang) -> String {
        let (before, left, chain) = (self.status(to), delivery.is_left(), delivery.chain);
        let injected = self.post(to, delivery, urgent);
        match (injected, before) {
            (true, _) => prompt!(lang, "send.injected"),
            _ if left => prompt!(lang, "send.left", name = to),
            _ if self.budget_spent(chain) => prompt!(lang, "send.spent", name = to),
            (_, Status::Idle) => prompt!(lang, "send.woken", name = to),
            (_, Status::Paused) => prompt!(lang, "send.paused", name = to),
            _ => prompt!(lang, "send.queued", name = to),
        }
    }
}
