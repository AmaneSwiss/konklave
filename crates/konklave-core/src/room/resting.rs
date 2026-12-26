//! Requests that rest: paused by their client or by the human, waiting for a wake-up their worker asked for, or cut
//! short because the quota of their worker ran out.
//!
//! A request normally ends with the turn that works on it. A resting one stays open instead, with its number, its
//! copy of the project and what its worker wrote last, and goes on in a later turn of the same session. No harness
//! can freeze a turn, so a running one is asked to stop at a safe point by itself. Pausing an agent is something
//! else: that stops everything it does, and a task cut off that way has failed.

use super::updates::UpdateKind;
use super::*;

/// Who wants a request to rest.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Hold {
    /// The human, or the client of the request.
    by: Sender,
    /// The running turn has read it. Otherwise its answer is the result after all.
    told: bool,
}

/// An open question or task, for the window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RequestView {
    pub id: RequestId,
    pub from: String,
    pub to: String,
    pub purpose: Purpose,
    pub text: String,
    /// `queued`, `running` or `paused`.
    pub state: String,
    /// Who paused it: a name, or `human`.
    pub paused_by: Option<String>,
    /// Its worker has been asked to stop and is still working.
    pub pausing: bool,
    /// It rests because the quota of its worker ran out. It stays with that worker and goes on there.
    pub starved: bool,
    pub write: bool,
    pub isolated: bool,
}

/// Says the same to a model and to the human, each in their language.
macro_rules! tell {
    ($lang:expr, $key:literal $(, $var:ident = $value:expr)*) => {
        match $lang {
            Some(lang) => prompt!(lang, $key $(, $var = $value)*),
            None => human!($key $(, $var = $value)*),
        }
    };
}

impl Request {
    /// Open, but nobody works on it and nothing of it is delivered.
    pub(super) fn rests(&self) -> bool {
        self.state == RequestState::Paused || (self.state == RequestState::Queued && self.held.is_some())
    }

    pub(super) fn shown_state(&self) -> RequestState {
        if self.rests() { RequestState::Paused } else { self.state }
    }

    pub(super) fn paused_by(&self) -> Option<&str> {
        self.held.as_ref().map(|hold| match &hold.by {
            Sender::Agent(name) => name.as_str(),
            _ => "human",
        })
    }
}

impl Room {
    /// Open questions and tasks.
    pub fn request_views(&self) -> Vec<RequestView> {
        let view = |(id, r): (&RequestId, &Request)| RequestView {
            id: *id,
            from: r.from.clone(),
            to: r.to.clone(),
            purpose: r.purpose,
            text: shorten(&r.text, 200),
            state: r.shown_state().name().to_owned(),
            paused_by: r.paused_by().map(str::to_owned),
            pausing: r.state == RequestState::Running && r.held.is_some(),
            starved: r.starved && r.rests(),
            write: r.write,
            isolated: r.isolated,
        };
        self.requests.iter().filter(|(_, r)| r.is_open() && r.outcome.is_none()).map(view).collect()
    }

    /// The human lets a request rest.
    pub fn pause_request(&mut self, now: Millis, id: RequestId) -> Result<(), String> {
        self.now = now;
        self.hold(Sender::Human, id, "", None)?;
        self.effects.push(Effect::StateChanged);
        self.pump();
        Ok(())
    }

    /// The human continues a request that rests.
    pub fn resume_request(&mut self, now: Millis, id: RequestId) -> Result<(), String> {
        self.now = now;
        self.let_go(None, id, None)?;
        self.effects.push(Effect::StateChanged);
        self.pump();
        Ok(())
    }

    /// A model pauses or continues one of its own requests.
    pub(super) fn pause_tool(
        &mut self,
        caller: &str,
        call: CallId,
        id: RequestId,
        resume: bool,
        reason: &str,
    ) -> Result<(), String> {
        let lang = self.prompt_language(caller);
        if !self.requests.get(&id).is_some_and(|r| r.from == caller) {
            return Err(prompt!(lang, "request.unknown", id = id));
        }
        let text = if resume {
            self.let_go(Some(caller), id, Some(lang))?
        } else {
            self.hold(Sender::Agent(caller.to_owned()), id, reason, Some(lang))?
        };
        self.reply(call, text);
        Ok(())
    }

    /// Can a notice still reach the turn that `name` is in?
    fn reads_now(&self, name: &str) -> bool {
        let reads = |agent: &Agent| {
            let turn = agent.turn.as_ref().is_some_and(|turn| turn.approvals.is_empty());
            turn && agent.steerable && !agent.paused && !agent.closing
        };
        !self.halted && self.agents.get(name).is_some_and(reads)
    }

    fn hold(
        &mut self,
        by: Sender,
        id: RequestId,
        reason: &str,
        lang: Option<PromptLang>,
    ) -> Result<String, String> {
        let open = |r: &&Request| r.is_open() && r.outcome.is_none();
        let request = self.requests.get(&id).filter(open).ok_or_else(|| tell!(lang, "pause.closed", id = id))?;
        if request.held.is_some() {
            return Err(tell!(lang, "pause.already", id = id));
        }
        let (to, state, chain, depth) = (request.to.clone(), request.state, request.chain, request.depth);
        let mut told = false;
        if state == RequestState::Running {
            // Only a turn that reads the notice can stop at a safe point. Otherwise its answer would be taken for a
            // checkpoint although it is the result.
            if !self.reads_now(&to) {
                return Err(tell!(lang, "pause.unreachable", name = to));
            }
            let notice = Delivery {
                from: Sender::Hub,
                purpose: Purpose::Event,
                text: reason.trim().to_owned(),
                about: Some(About::PauseWanted { id }),
                images: Vec::new(),
                chain,
                depth: depth + 1,
                request: None,
                recorded: None,
                id: 0,
                editing: false,
                posting: Posting::default(),
                round: None,
            };
            // A model that reaches into a running turn spends a wake-up, as with an urgent message.
            if by != Sender::Human && !self.spend_wake(&to, std::slice::from_ref(&notice)) {
                return Err(tell!(lang, "pause.spent", name = to));
            }
            self.enqueue(&to, notice, true);
            told = true;
        }
        if let Some(request) = self.requests.get_mut(&id) {
            request.held = Some(Hold { by, told });
        }
        Ok(match state {
            RequestState::Running => tell!(lang, "pause.asked", name = to, id = id),
            _ => tell!(lang, "pause.resting", id = id),
        })
    }

    /// The harness could not hand the notice to the turn. Nothing rests then, and the answer counts as the result.
    pub(super) fn pause_missed(&mut self, id: RequestId) {
        let Some(request) = self.requests.get_mut(&id).filter(|r| r.state == RequestState::Running) else {
            return;
        };
        if request.held.take().is_some() {
            let to = request.to.clone();
            self.record(&to, Entry::Note { text: human!("pause.missed", id = id) });
        }
    }

    /// Does a turn on this request end without finishing it?
    pub(super) fn rests_after(&self, id: RequestId) -> bool {
        let asked = |r: &Request| !r.cancelled && r.held.as_ref().is_some_and(|hold| hold.told);
        self.requests.get(&id).is_some_and(|r| asked(r) || (!r.cancelled && self.waits_bound(id)))
    }

    /// The worker asked for a wake-up during this request and still waits for it.
    pub(super) fn waits_bound(&self, id: RequestId) -> bool {
        self.claims.iter().any(|c| c.request == Some(id) && !c.granted)
            || self.timers.iter().any(|t| t.request == Some(id))
            || self.awaits_decision(id)
    }

    /// Did the turn of `name` on this request fail because its quota ran out?
    pub(super) fn starves(&self, name: &str, request: Option<RequestId>) -> bool {
        let open = |id: &RequestId| self.requests.get(id).is_some_and(|r| r.is_open() && !r.cancelled);
        request.is_some_and(|id| open(&id)) && self.agents.get(name).is_some_and(|a| a.quota.is_some())
    }

    /// The turn on a request is over, but the request is not: it rests with what its worker wrote last. `starved`:
    /// because the quota ran out, not because anybody asked for it.
    pub(super) fn park(&mut self, worker: &str, id: RequestId, answer: String, starved: bool) {
        let now = self.now;
        let Some(request) = self.requests.get_mut(&id) else { return };
        request.state = RequestState::Paused;
        request.starved = starved;
        request.checkpoint = Some(answer.clone());
        request.note(now, UpdateKind::Checkpoint, &answer);
        let (held, has_tree) = (request.held.is_some(), request.tree.is_some());
        let by_human = request.held.as_ref().is_some_and(|hold| hold.by == Sender::Human);
        let (client, chain, depth) = (request.from.clone(), request.chain, request.depth);
        let waiters = std::mem::take(&mut request.waiters);
        if has_tree {
            // The copy was only meant for this turn.
            self.command(worker, AgentCommand::Rights { write: false });
        }
        let lang = self.prompt_language(&client);
        let (hint, note) = if starved {
            (prompt!(lang, "request.starved"), human!("pause.starved", id = id))
        } else if held {
            (prompt!(lang, "request.rests"), human!("pause.rests", id = id))
        } else {
            (prompt!(lang, "request.waits"), human!("pause.waits", id = id))
        };
        let text = self.request_json(id, Some(&hint));
        waiters.iter().for_each(|(call, _)| self.reply(*call, text.clone()));
        self.record(worker, Entry::Note { text: note });
        // The client learns that the safe point is reached, or that its task is stuck without quota. A worker that
        // only waits for its own wake-up reports nothing: its client reads that with `get_request`.
        if (held || starved) && waiters.is_empty() && self.agents.contains_key(&client) {
            let posting = self.posting(worker, &client);
            let (about, purpose, posting) = match (starved, by_human) {
                (true, _) => (About::TaskStarved { id }, Purpose::Result, posting),
                // The human has decided, and only the human continues it. The client is not woken for something it
                // cannot change. It reads the notice with its next turn.
                (false, true) => (About::TaskHeld { id }, Purpose::Message, Posting::Leave),
                (false, false) => (About::TaskPaused { id }, Purpose::Result, posting),
            };
            let delivery = Delivery {
                from: Sender::Agent(worker.to_owned()),
                purpose,
                text: answer,
                about: Some(about),
                images: Vec::new(),
                chain,
                depth,
                request: None,
                recorded: None,
                id: 0,
                editing: false,
                posting,
                round: None,
            };
            self.post(&client, delivery, false);
        }
    }

    /// The same rules as for a new request: the room may have changed while this one rested.
    fn may_go_on(&self, id: RequestId, lang: Option<PromptLang>) -> Result<(), String> {
        let Some(request) = self.requests.get(&id) else { return Ok(()) };
        let (from, to) = (&request.from, &request.to);
        let worker = self.agents.get(to);
        if worker.is_none_or(|a| a.down || a.leaving) {
            return Err(tell!(lang, "resume.down", name = to));
        }
        let relation = self.relation(from, to);
        let fits =
            if request.purpose == Purpose::Task { relation == Some(Relation::Sub) } else { relation.is_some() };
        // A client that has left cannot be asked any more. Its request ends like any other then.
        if self.agents.contains_key(from) && !fits {
            return Err(tell!(lang, "resume.no_relation", name = to, client = from));
        }
        let read_only = worker.is_some_and(|a| a.spec.access == Access::Read);
        if (request.write || request.isolated) && read_only {
            return Err(tell!(lang, "resume.read_only", name = to));
        }
        // The permission it had borrowed has moved to somebody else in the meantime.
        if request.write
            && self.writer.as_ref().is_some_and(|writer| {
                writer != from && writer != to && request.moved_from.as_ref() != Some(writer)
            })
        {
            return Err(tell!(lang, "resume.writer", id = id));
        }
        Ok(())
    }

    /// Ends a pause. `by`: the model that wants to, otherwise it is the human.
    fn let_go(&mut self, by: Option<&str>, id: RequestId, lang: Option<PromptLang>) -> Result<String, String> {
        let held = self.requests.get(&id).filter(|r| r.is_open()).and_then(|r| r.held.as_ref());
        let hold = held.ok_or_else(|| tell!(lang, "resume.not_paused", id = id))?;
        // What the human has paused, no model continues.
        if by.is_some() && hold.by == Sender::Human {
            return Err(tell!(lang, "resume.by_human", id = id));
        }
        // Its worker was told to stop and is on the way there. Taking that back now would turn the checkpoint it
        // is about to write into the result.
        if self.requests.get(&id).is_some_and(|r| r.state == RequestState::Running) {
            return Err(tell!(lang, "resume.pausing", id = id));
        }
        self.may_go_on(id, lang)?;
        let needs_loan = self.requests.get(&id).is_some_and(|r| self.needs_loan(id, &r.to));
        let waits = self.waits_bound(id);
        let Some(request) = self.requests.get_mut(&id) else { return Ok(String::new()) };
        request.held = None;
        request.write = needs_loan;
        let parked = request.state == RequestState::Paused;
        if parked && !waits {
            self.go_on(id, None);
        }
        Ok(if parked && waits {
            tell!(lang, "resume.waits", id = id)
        } else {
            tell!(lang, "resume.done", id = id)
        })
    }

    /// Queues the turn in which a resting request goes on: with the notice that woke it, or with the request itself
    /// as a reminder.
    pub(super) fn go_on(&mut self, id: RequestId, notice: Option<Delivery>) {
        let Some(request) = self.requests.get_mut(&id) else { return };
        request.state = RequestState::Queued;
        let to = request.to.clone();
        let reminder = Delivery {
            from: Sender::Agent(request.from.clone()),
            purpose: request.purpose,
            text: request.text.clone(),
            about: None,
            images: Vec::new(),
            chain: request.chain,
            // The level it had when it started. Resting does not deepen the chain.
            depth: request.depth + 1,
            request: Some(id),
            recorded: None,
            id: 0,
            editing: false,
            posting: Posting::default(),
            round: None,
        };
        let delivery = match notice {
            Some(notice) => Delivery { chain: reminder.chain, depth: reminder.depth, request: Some(id), ..notice },
            None => reminder,
        };
        self.enqueue(&to, delivery, false);
    }

    /// A notice of the hub that a model has asked for: a free resource, or a wake-up. If the request it belongs to
    /// rests, that one goes on with it. Otherwise it reaches a running turn where the harness allows that. It passes nothing
    /// on to anyone else and therefore stays on the level where it was asked for.
    pub(super) fn wake(&mut self, to: &str, about: About, text: &str, at: (u64, u32), request: Option<RequestId>) {
        if !self.agents.contains_key(to) {
            return;
        }
        let delivery = Delivery {
            from: Sender::Hub,
            purpose: Purpose::Event,
            text: text.to_owned(),
            about: Some(about),
            images: Vec::new(),
            chain: at.0,
            depth: at.1,
            request: None,
            recorded: None,
            id: 0,
            editing: false,
            posting: Posting::default(),
            round: None,
        };
        self.notify(to, delivery, request);
    }

    /// Delivers such a notice, whoever it is from.
    pub(super) fn notify(&mut self, to: &str, delivery: Delivery, request: Option<RequestId>) {
        let parked = |id: &RequestId| self.requests.get(id).is_some_and(|r| r.state == RequestState::Paused);
        match request.filter(parked) {
            Some(id) => self.go_on(id, Some(delivery)),
            None => {
                let chain_open = !self.chains.get(&delivery.chain).is_some_and(|chain| chain.halted);
                let at_once =
                    self.reads_now(to) && chain_open && self.spend_wake(to, std::slice::from_ref(&delivery));
                self.enqueue(to, delivery, at_once);
            }
        }
    }

    /// Requests that stopped because the quota of `name` ran out go on, now that it works again. Each one once: it
    /// keeps its number, and its worker reads where it stopped.
    pub(super) fn feed(&mut self, name: &str) {
        if self.agents.get(name).is_none_or(|a| a.paused || a.down || a.quota.is_some()) {
            return;
        }
        let waiting = |(id, r): (&RequestId, &Request)| {
            let rests = r.state == RequestState::Paused && r.outcome.is_none();
            (r.to == name && rests && r.starved && r.held.is_none()).then_some(*id)
        };
        let starved: Vec<RequestId> = self.requests.iter().filter_map(waiting).collect();
        for id in starved {
            let client = self.requests.get(&id).map(|r| r.from.clone()).unwrap_or_default();
            // The room may have changed while it rested. Then it ends, with the reason.
            if let Err(why) = self.may_go_on(id, Some(self.prompt_language(&client))) {
                self.end_work(name, id, RequestState::Failed, why);
                continue;
            }
            let needs_loan = self.needs_loan(id, name);
            if let Some(request) = self.requests.get_mut(&id) {
                request.write = needs_loan;
            }
            self.go_on(id, None);
            // It was running before anything else in the queue arrived, so it goes first, after the human.
            if let Some(agent) = self.agents.get_mut(name)
                && let Some(at) = agent.queue.iter().position(|d| d.request == Some(id))
                && let Some(delivery) = agent.queue.remove(at)
            {
                let front = agent.queue.iter().position(|d| d.from != Sender::Human).unwrap_or(agent.queue.len());
                agent.queue.insert(front, delivery);
            }
        }
    }

    /// A wake-up that a request waited for is gone without firing. If that was the last one and nobody has paused
    /// the request, it goes on, so that it does not rest forever.
    pub(super) fn rouse(&mut self, request: Option<RequestId>) {
        let Some(id) = request.filter(|id| !self.waits_bound(*id)) else { return };
        let free = |r: &Request| r.state == RequestState::Paused && r.held.is_none();
        if self.requests.get(&id).is_some_and(free) {
            self.go_on(id, None);
        }
    }

    /// After a restart: what rested keeps resting, and what could never be woken any more goes on at once.
    pub(super) fn restore_resting(&mut self, queued: &HashSet<RequestId>) {
        let parked =
            |(id, r): (&RequestId, &Request)| (r.checkpoint.is_some() && !queued.contains(id)).then_some(*id);
        let parked: Vec<RequestId> = self.requests.iter().filter_map(parked).collect();
        for id in parked {
            // One without quota goes on when its worker does.
            let free = |r: &Request| r.held.is_none() && !r.starved;
            let stuck = !self.waits_bound(id) && self.requests.get(&id).is_some_and(free);
            if let Some(request) = self.requests.get_mut(&id) {
                request.state = RequestState::Paused;
            }
            if stuck {
                self.go_on(id, None);
            }
        }
    }
}
