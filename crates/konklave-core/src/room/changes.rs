//! Tasks in an own copy of the project: several sub-agents may change files at the same time, and the human or
//! the lead agent takes over the result afterwards.

use super::*;

impl Room {
    /// The copy for a task exists, or why it does not. With it, the task can start.
    pub fn tree_ready(&mut self, now: Millis, id: RequestId, tree: Result<PathBuf, String>) {
        self.now = now;
        let Some(request) = self.requests.get_mut(&id).filter(|r| r.is_open()) else {
            // Cancelled in the meantime.
            self.effects.push(Effect::DropTree(id));
            return;
        };
        match tree {
            Ok(tree) => request.tree = Some(tree),
            Err(why) => {
                let (to, from) = (request.to.clone(), request.from.clone());
                if let Some(agent) = self.agents.get_mut(&to) {
                    agent.queue.retain(|d| d.request != Some(id));
                }
                let answer = prompt!(self.prompt_language(&from), "tree.failed", why = why);
                self.finish_request(id, RequestState::Failed, answer);
            }
        }
        self.effects.push(Effect::StateChanged);
        self.pump();
    }

    /// The work on a request is over. From an own copy, the changes come first and then the answer.
    pub(super) fn end_work(&mut self, name: &str, id: RequestId, state: RequestState, answer: String) {
        match self.requests.get_mut(&id).filter(|r| r.tree.is_some()) {
            Some(request) => {
                request.outcome = Some((state == RequestState::Done, answer));
                self.effects.push(Effect::CollectTree(id));
                // The copy was only meant for this turn.
                self.command(name, AgentCommand::Rights { write: false });
            }
            None => self.finish_request(id, state, answer),
        }
    }

    /// What a task has changed in its copy, with the file that contains the diff.
    pub fn tree_collected(
        &mut self,
        now: Millis,
        id: RequestId,
        changes: Result<(Vec<FileChange>, PathBuf), String>,
    ) {
        self.now = now;
        let Some(request) = self.requests.get(&id).filter(|r| r.is_open()) else { return };
        let Some((done, mut answer)) = request.outcome.clone() else { return };
        let (client, worker) = (request.from.clone(), request.to.clone());
        let lang = self.prompt_language(&client);
        let mut add = |text: String| answer = format!("{answer}\n\n{text}");
        match changes {
            Ok((files, _)) if files.is_empty() => self.effects.push(Effect::DropTree(id)),
            Ok((files, patch)) => {
                let names = files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>().join(", ");
                let names = shorten(&names, EXCERPT_LIMIT);
                add(prompt!(lang, "tree.changes", id = id, files = names, patch = patch.display()));
                // The card has to stay visible, even if the one who worked has left the room.
                // A helper leaves in any case.
                let stays = self.agents.get(&worker).is_some_and(|a| a.spec.helps.is_none());
                let column = if stays { worker } else { client.clone() };
                self.record(
                    &column,
                    Entry::Changes { request: id, client, files, state: ChangesState::Open, left: false },
                );
            }
            Err(why) => {
                self.record(&worker, Entry::Note { text: human!("tree.not_collected", reason = why) });
                add(prompt!(lang, "tree.not_collected", why = why));
            }
        }
        self.finish_request(id, if done { RequestState::Done } else { RequestState::Failed }, answer);
        self.effects.push(Effect::StateChanged);
        self.pump();
    }

    /// Card with the changes of a task.
    fn changes_record(&self, id: RequestId) -> Option<&Record> {
        self.records.iter().rev().find(|r| matches!(&r.entry, Entry::Changes { request, .. } if *request == id))
    }

    pub(super) fn changes(&self, id: RequestId) -> Option<(&str, ChangesState)> {
        match &self.changes_record(id)?.entry {
            Entry::Changes { client, state, .. } => Some((client, *state)),
            _ => None,
        }
    }

    /// Is this model still going to decide on the changes of its tasks? It gets them together with the result, and it
    /// may first wait for other results.
    fn will_settle(&self, client: &str) -> bool {
        let Some(agent) = self.agents.get(client).filter(|a| !a.down && !a.leaving) else { return false };
        let may_accept =
            agent.spec.access != Access::Read && self.writer.as_deref().is_none_or(|writer| writer == client);
        let busy = agent.turn.is_some() || agent.queue.iter().any(|d| !d.is_left());
        may_accept && (busy || self.requests.values().any(|r| r.from == client && r.is_open()))
    }

    /// Changes go to the human once their client has come to rest without deciding. That stays so, otherwise the human
    /// would be asked anew after every turn. The client may still decide.
    pub(super) fn leave_changes(&mut self) {
        let left = |r: &Record| match &r.entry {
            Entry::Changes { client, state: ChangesState::Open, left: false, .. } if !self.will_settle(client) => {
                Some(r.seq)
            }
            _ => None,
        };
        for seq in self.records.iter().filter_map(left).collect::<Vec<_>>() {
            self.update(seq, |e| {
                if let Entry::Changes { left, .. } = e {
                    *left = true;
                }
            });
        }
    }

    /// Copies that are still needed. All others may be cleaned up.
    pub fn trees_in_use(&self) -> HashSet<RequestId> {
        let cards = self.records.iter().filter_map(|r| match &r.entry {
            Entry::Changes { request, state: ChangesState::Open, .. } => Some(*request),
            _ => None,
        });
        let running = self.requests.iter().filter(|(_, r)| r.is_open() && r.tree.is_some()).map(|(id, _)| *id);
        cards.chain(running).collect()
    }

    /// A model takes over the changes of its own task, or drops them.
    pub(super) fn settle(
        &mut self,
        caller: &str,
        call: CallId,
        id: RequestId,
        accept: bool,
    ) -> Result<(), String> {
        let lang = self.prompt_language(caller);
        let state = self.changes(id).filter(|(client, _)| *client == caller).map(|(_, state)| state);
        match state {
            None => return Err(prompt!(lang, "changes.unknown", id = id)),
            Some(ChangesState::Open) => {}
            Some(_) => return Err(prompt!(lang, "changes.settled", id = id)),
        }
        let agent = self.agents.get(caller);
        if accept && !agent.and_then(|a| a.turn.as_ref()).is_some_and(|t| t.write) {
            return Err(prompt!(lang, "changes.no_right"));
        }
        if accept && agent.is_some_and(|a| !a.spec.access.unattended()) {
            let line = |f: &FileChange| match (f.added, f.removed) {
                (Some(added), Some(removed)) => format!("{} +{added} −{removed}", f.path),
                _ => f.path.clone(),
            };
            let detail = match self.changes_record(id).map(|r| &r.entry) {
                Some(Entry::Changes { files, .. }) => files.iter().map(line).collect::<Vec<_>>().join("\n"),
                _ => String::new(),
            };
            let key = format!("changes-{call}");
            self.proposals.insert(key.clone(), (call, Proposal::Changes(id)));
            self.ask_human(caller, key, "ApplyChanges".into(), detail);
        } else {
            self.effects.push(Effect::Settle { call, id, accept });
        }
        Ok(())
    }

    /// Can these changes be decided on now? `by` is the model that wants to, otherwise it is the human.
    ///
    /// While someone else writes in the project, nothing is taken over.
    pub fn may_settle(&self, id: RequestId, accept: bool, by: Option<&str>) -> Result<(), String> {
        if self.changes(id).is_none_or(|(_, state)| state != ChangesState::Open) {
            return Err(human!("changes.settled"));
        }
        let writes =
            |(n, a): &(&String, &Agent)| Some(n.as_str()) != by && a.turn.as_ref().is_some_and(|t| t.write);
        match self.agents.iter().find(writes) {
            Some((name, _)) if accept && self.writer.is_some() => Err(human!("changes.busy", name = name)),
            _ => Ok(()),
        }
    }

    /// The decision has been carried out.
    pub fn settled(&mut self, now: Millis, id: RequestId, accept: bool) {
        self.now = now;
        let Some(seq) = self.changes_record(id).map(|r| r.seq) else { return };
        self.update(seq, |e| {
            if let Entry::Changes { state, .. } = e {
                *state = if accept { ChangesState::Applied } else { ChangesState::Discarded };
            }
        });
        if accept {
            // Whoever writes next has to read the files again.
            self.last_writer = self.records.iter().find(|r| r.seq == seq).map(|r| r.agent.clone());
        }
        self.effects.extend([Effect::DropTree(id), Effect::StateChanged]);
    }

    /// Answers the model that decided.
    pub fn settle_answer(&mut self, now: Millis, call: CallId, caller: &str, result: Result<bool, String>) {
        self.now = now;
        let lang = self.prompt_language(caller);
        match result {
            Ok(true) => self.reply(call, prompt!(lang, "changes.applied")),
            Ok(false) => self.reply(call, prompt!(lang, "changes.discarded")),
            Err(text) => {
                self.effects.push(Effect::Reply { call, text, images: vec![], public: false, is_error: true });
            }
        }
    }
}
