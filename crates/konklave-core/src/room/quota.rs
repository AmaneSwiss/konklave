//! What happens when the quota of an agent is used up: what is known about it, when the agent goes on, and who
//! takes over work that has not started yet.
//!
//! Nothing here is guessed. A harness says that a quota is used up, and sometimes which one and until when. Where it
//! does not, the reset time stays unknown and only the human continues.

use super::updates::UpdateKind;
use super::*;

/// Waited after the reset time before the agent is tried again. The clocks of provider and computer differ.
const RESET_MARGIN_MS: Millis = 60_000;
/// How often a program is asked whether its quota is available again.
const ASK_AGAIN_MS: Millis = 5 * 60_000;
/// If the program did not say which quota was full, a report without a full one only counts after this time. The
/// agent runs into the same wall at most this often.
const UNNAMED_MS: Millis = 30 * 60_000;

/// What matters about a request for the question of who can take it.
pub(super) struct Piece<'a> {
    pub client: &'a str,
    pub task: bool,
    pub changes_files: bool,
    /// The client waits for the answer within its turn.
    pub waited_for: bool,
}

/// The quota of an agent is used up.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Exhausted {
    /// When the harness reported it.
    pub since: Millis,
    /// The quotas that are full, as far as the harness names them. Empty: it only said that one is.
    pub limits: Vec<Limit>,
    /// When all of them are available again. `None`: not known.
    pub resets_at: Option<Millis>,
    /// The harness has reported free quota since. The human has not continued yet.
    #[serde(default)]
    pub available: bool,
}

impl Agent {
    /// The agent goes on, whatever held it.
    pub(super) fn unpause(&mut self) {
        (self.paused, self.stopped, self.quota) = (false, false, None);
    }

    /// Does a quota that is only for one model concern this agent? As long as its model is unknown, yes.
    fn concerned_by(&self, limit: &Limit) -> bool {
        let (Some(only), Some(model)) = (&limit.model, &self.active.model) else { return true };
        model.to_lowercase().contains(&only.to_lowercase())
    }
}

impl Room {
    /// Continue by itself when a used-up quota is available again. Only where the reset time is known.
    pub fn set_quota_resume(&mut self, on: bool) {
        self.quota_resume = on;
    }

    /// What the last report of the harness says about full quotas.
    fn full_limits(&self, name: &str) -> (Vec<Limit>, Option<Millis>) {
        let Some(agent) = self.agents.get(name) else { return (Vec::new(), None) };
        let full = |limit: &&Limit| limit.used_percent >= 100 && agent.concerned_by(limit);
        let full: Vec<Limit> = agent.limits.iter().filter(full).cloned().collect();
        // Reliable only if every full quota names a reset that is still ahead. An old report would end the pause at
        // once, and the agent would run into the same wall again.
        let resets: Option<Vec<Millis>> =
            full.iter().map(|limit| limit.resets_at.filter(|at| *at > self.now)).collect();
        let resets_at = resets.and_then(|resets| resets.into_iter().max());
        (full, resets_at)
    }

    /// Does the agent go on by itself once its quota is available again? If the human wants that for all, and always
    /// where others stand in for it: then it takes its work back.
    fn returns(&self, agent: &Agent) -> bool {
        self.quota_resume || !agent.spec.fallback.is_empty()
    }

    /// The same, if anything will tell when that is: a known time, or a program that reports its quotas.
    pub(super) fn goes_on_alone(&self, agent: &Agent) -> bool {
        let told = |q: &Exhausted| q.available || q.resets_at.is_some() || !agent.limits.is_empty();
        self.returns(agent) && !agent.stopped && agent.quota.as_ref().is_some_and(told)
    }

    /// The harness reports that further turns would only fail.
    pub(super) fn quota_reached(&mut self, name: &str) {
        let (limits, resets_at) = self.full_limits(name);
        let now = self.now;
        let Some(agent) = self.agents.get_mut(name) else { return };
        (agent.paused, agent.quota_asked) = (true, now);
        agent.quota = Some(Exhausted { since: now, limits, resets_at, available: false });
        let by_itself = self.agents.get(name).is_some_and(|agent| self.goes_on_alone(agent));
        let text = if by_itself { human!("limit.reached_auto") } else { human!("limit.reached") };
        self.record(name, Entry::Note { text });
    }

    /// The harness has sent its quotas again. A pause for a used-up quota follows what they say now.
    pub(super) fn quota_reported(&mut self, name: &str) {
        if self.agents.get(name).is_none_or(|a| a.quota.is_none()) {
            return;
        }
        let (limits, resets_at) = self.full_limits(name);
        let now = self.now;
        let Some(agent) = self.agents.get_mut(name) else { return };
        let reported = !agent.limits.is_empty();
        let Some(quota) = agent.quota.as_mut() else { return };
        if limits.is_empty() {
            // If it was not known which quota was full, an early report without a full one says nothing about it.
            quota.available = reported && (!quota.limits.is_empty() || quota.since + UNNAMED_MS <= now);
        } else {
            (quota.limits, quota.resets_at, quota.available) = (limits, resets_at, false);
        }
    }

    /// Lets agents go on whose quota is available again, see [`returns`](Self::returns). Returns whether there were any.
    ///
    /// Never past a stop of the human, and only once per known reset time: if the quota is used up again right
    /// away, the next report has to name a new time that is still ahead.
    pub(super) fn recover_quotas(&mut self) -> bool {
        if self.halted {
            return false;
        }
        let now = self.now;
        let back = |a: &Agent| {
            let due = |q: &Exhausted| q.available || q.resets_at.is_some_and(|at| at + RESET_MARGIN_MS <= now);
            self.returns(a) && !a.stopped && !a.down && a.quota.as_ref().is_some_and(due)
        };
        let names: Vec<String> = self.agents.iter().filter(|(_, a)| back(a)).map(|(n, _)| n.clone()).collect();
        for name in &names {
            if let Some(agent) = self.agents.get_mut(name) {
                agent.unpause();
            }
            self.record(name, Entry::Note { text: human!("limit.resumed") });
        }
        !names.is_empty()
    }

    /// Asks the programs of all agents without quota whether it is available again. Asking uses none of it.
    pub(super) fn ask_quotas(&mut self) {
        let now = self.now;
        let due = |a: &Agent| {
            a.quota.is_some() && a.ready && !a.down && !a.closing && a.quota_asked + ASK_AGAIN_MS <= now
        };
        let names: Vec<String> = self.agents.iter().filter(|(_, a)| due(a)).map(|(n, _)| n.clone()).collect();
        for name in names {
            if let Some(agent) = self.agents.get_mut(&name) {
                agent.quota_asked = now;
            }
            self.command(&name, AgentCommand::AskLimits);
        }
    }

    /// Chooses who takes new work for `name` while its quota is used up: the first of them who can. Two may stand in
    /// for each other. If it is used up already, what waits there and has not started goes over at once.
    pub fn set_fallback(&mut self, name: &str, fallback: &[String]) -> Result<(), String> {
        if !self.agents.contains_key(name) {
            return Err(human!("agent.unknown", name = name));
        }
        let mut chosen: Vec<String> = Vec::new();
        for other in fallback {
            if other == name {
                return Err(human!("fallback.itself", name = name));
            }
            if !self.agents.contains_key(other) || self.is_helper(other) {
                return Err(human!("agent.unknown", name = other));
            }
            if !chosen.contains(other) {
                chosen.push(other.clone());
            }
        }
        if let Some(agent) = self.agents.get_mut(name) {
            agent.spec.fallback = chosen;
        }
        self.effects.push(Effect::StateChanged);
        self.pump();
        Ok(())
    }

    /// Can `name` take this now, and may the client give it such work?
    fn takes(&self, name: &str, piece: &Piece) -> bool {
        let Some(agent) = self.agents.get(name) else { return false };
        let able = !agent.down && !agent.leaving && !agent.closing && !agent.paused;
        let relation = self.relation(piece.client, name);
        let allowed = if piece.task { relation == Some(Relation::Sub) } else { relation.is_some() };
        let stuck = piece.waited_for && self.no_standstill(piece.client, name).is_err();
        able && allowed && !stuck && !(piece.changes_files && agent.spec.access == Access::Read)
    }

    /// Who takes a request for `name`, whose quota is used up. Only whom the human has named, in that order, and
    /// only if nobody gets more rights by it: the client may give it such work, it may not do more on its own than
    /// `name`, and nothing from a private dialog becomes readable. Its roles do not matter, it takes over those of
    /// `name` for this piece.
    pub(super) fn stand_in(&self, name: &str, piece: &Piece) -> Option<String> {
        let agent = self.agents.get(name)?;
        agent.quota.as_ref()?;
        let fits = |other: &&String| {
            let equal = self.agents.get(*other).is_some_and(|stand_in| {
                stand_in.spec.access <= agent.spec.access && (!agent.spec.private || stand_in.spec.private)
            });
            equal && other.as_str() != piece.client && self.takes(other, piece)
        };
        agent.spec.fallback.iter().find(fits).cloned()
    }

    /// What a stand-in reads: whom the work was meant for, and the roles of that model which it does not have itself.
    pub(super) fn said_to_stand_in(&self, to: &str, meant: &str, text: &str) -> String {
        let lang = self.prompt_language(to);
        let roles = |name: &str| self.agents.get(name).and_then(|a| a.spec.roles.as_deref());
        let text = match self.roles.taken_over(roles(meant), roles(to), lang) {
            Some(roles) => prompt!(lang, "task.stand_in_roles", roles = roles, text = text),
            None => text.to_owned(),
        };
        prompt!(lang, "task.stand_in", name = meant, text = text)
    }

    /// Does `to` have to borrow the write permission for work that was meant for `home`? A stand-in may write in it
    /// where `home` could have. `lent`: the client has lent it. Whoever may write anyway borrows nothing.
    pub(super) fn borrows(&self, to: &str, home: &str, project_task: bool, lent: bool) -> bool {
        let writer = self.writer.as_deref();
        let own = project_task && writer.is_some_and(|writer| writer == home || writer == to);
        let able = self.agents.get(to).is_some_and(|a| a.spec.access != Access::Read);
        able && (lent || own) && !self.may_write(to, None)
    }

    /// The same for a request that exists already.
    pub(super) fn needs_loan(&self, id: RequestId, to: &str) -> bool {
        self.requests.get(&id).is_some_and(|r| {
            let home = r.moved_from.as_deref().unwrap_or(&r.to);
            self.borrows(to, home, r.purpose == Purpose::Task && !r.isolated, r.write || r.lent)
        })
    }

    /// Brings questions and tasks that have not started to where they can be worked on: to a stand-in while the quota
    /// of their agent is used up, on to the next one if that runs out too, and back as soon as the agent works again.
    ///
    /// Nothing goes back and forth: work only leaves an agent without quota, or returns to the one it was meant for.
    /// What is running or rests stays, and so does every plain message, which was meant for this model alone.
    pub(super) fn settle_stand_ins(&mut self) {
        let away = |r: &Request| {
            let fresh = r.state == RequestState::Queued
                && r.checkpoint.is_none()
                && r.held.is_none()
                && r.outcome.is_none();
            fresh && (r.moved_from.is_some() || self.agents.get(&r.to).is_some_and(|a| a.quota.is_some()))
        };
        let ids: Vec<RequestId> = self.requests.iter().filter(|(_, r)| away(r)).map(|(id, _)| *id).collect();
        for id in ids {
            if let Some(to) = self.better_place(id) {
                self.shift(id, &to);
            }
        }
    }

    fn better_place(&self, id: RequestId) -> Option<String> {
        let request = self.requests.get(&id)?;
        let piece = Piece {
            client: &request.from,
            task: request.purpose == Purpose::Task,
            changes_files: request.write || request.lent || request.isolated,
            waited_for: !request.waiters.is_empty(),
        };
        let home = request.moved_from.as_ref().unwrap_or(&request.to);
        if *home != request.to && self.takes(home, &piece) {
            return Some(home.clone());
        }
        self.agents.get(&request.to)?.quota.as_ref()?;
        self.stand_in(home, &piece)
    }

    fn shift(&mut self, id: RequestId, to: &str) {
        let Some(request) = self.requests.get(&id) else { return };
        let (from, text) = (request.to.clone(), request.text.clone());
        let home = request.moved_from.clone().unwrap_or_else(|| from.clone());
        let queue = self.agents.get_mut(&from).map(|a| &mut a.queue);
        let taken = queue.and_then(|queue| queue.remove(queue.iter().position(|d| d.request == Some(id))?));
        let Some(mut delivery) = taken else { return };
        let back = home == to;
        delivery.text = if back { text } else { self.said_to_stand_in(to, &home, &text) };
        let (now, write) = (self.now, self.needs_loan(id, to));
        if let Some(request) = self.requests.get_mut(&id) {
            to.clone_into(&mut request.to);
            request.moved_from = (!back).then_some(home);
            request.write = write;
            request.note(now, UpdateKind::Moved, &format!("{from} → {to}"));
        }
        let text = if back {
            human!("fallback.back", id = id, name = to)
        } else {
            human!("fallback.moved", id = id, name = to)
        };
        self.record(&from, Entry::Note { text });
        self.enqueue(to, delivery, false);
    }
}
