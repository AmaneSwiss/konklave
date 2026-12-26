//! The human empties the whole room: nothing of the old conversations may reach the new ones.
//!
//! The programs need a moment to exit, and each one starts anew as soon as it is gone. So everything goes at once at the
//! beginning. Whatever arrives after that belongs to the new conversations and waits for them. A turn that still runs
//! only keeps its write permission until its program is gone. Nobody learns how it ended.

use super::*;

impl Agent {
    /// It leaves the room, and what it said stays for the human. A helper has no dialog that stays.
    pub(super) fn leaves_a_dialog(&self) -> bool {
        self.leaving && self.spec.helps.is_none()
    }
}

impl Room {
    /// Forgets the dialogs and all that is still open between the models: messages, requests, rounds, triggers, wake-ups,
    /// decisions and claims. Settings, relations, rights, pauses, the numbers given so far and what the human has
    /// reserved stay. Whoever is leaving anyway keeps their dialog.
    ///
    /// Then every program has to start a new session, see [`clear`](Self::clear). The own copies of the project are not
    /// touched, because there may be work in them that nobody has taken over yet.
    pub fn clear_room(&mut self, now: Millis) {
        self.now = now;
        // Programs that wait for an answer of the hub could not exit in peace.
        let mut calls: Vec<(CallId, PromptLang)> = Vec::new();
        for request in std::mem::take(&mut self.requests).into_values() {
            let lang = self.prompt_language(&request.from);
            calls.extend(request.waiters.iter().map(|(call, _)| (*call, lang)));
        }
        for watch in std::mem::take(&mut self.watches) {
            calls.push((watch.call, self.prompt_language(&watch.watcher)));
        }
        let proposals = std::mem::take(&mut self.proposals);
        for (name, agent) in &self.agents {
            let open = agent.turn.iter().flat_map(|turn| &turn.approvals).filter_map(|id| proposals.get(id));
            calls.extend(open.map(|(call, _)| (*call, self.prompt_language(name))));
        }
        calls.into_iter().for_each(|(call, lang)| self.reply(call, prompt!(lang, "turn.over")));

        for agent in self.agents.values_mut() {
            agent.queue.clear();
            agent.injected.clear();
            agent.answered_model = false;
            agent.clear_live();
            if let Some(turn) = &mut agent.turn {
                turn.void = true;
                (turn.chain, turn.depth, turn.request, turn.round) = (0, 0, None, None);
                turn.approvals.clear();
            }
        }
        let agents = &self.agents;
        self.records.retain(|r| agents.get(&r.agent).is_some_and(Agent::leaves_a_dialog));
        self.subscriptions.clear();
        self.rounds.clear();
        self.timers.clear();
        self.decisions.clear();
        self.chains.clear();
        self.drop_claims_of_models();
        self.effects.push(Effect::StateChanged);
    }

    /// Is `name` in a turn that belongs to its current conversation?
    pub(super) fn works(&self, name: &str) -> bool {
        self.agents.get(name).and_then(|a| a.turn.as_ref()).is_some_and(|turn| !turn.void)
    }

    /// Would `name` write next to a program that is still exiting from an old conversation? What that one had borrowed
    /// for a request is back already, but it could still change files.
    pub(super) fn old_writer_exits(&self, name: &str) -> bool {
        let writes =
            |(n, a): (&String, &Agent)| n != name && a.turn.as_ref().is_some_and(|turn| turn.void && turn.write);
        self.writer.is_some() && self.agents.iter().any(writes) && self.may_write(name, None)
    }
}
