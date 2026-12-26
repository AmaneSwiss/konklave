//! What is still open in a room, so that it survives a restart of the program.

use super::*;
use std::collections::BTreeSet;

/// Snapshot of everything that still has to happen. History, agents and roles are stored separately.
///
/// Open MCP calls are missing on purpose: their connection is gone, and the result wakes the requester instead.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Pending {
    next_request: RequestId,
    next_chain: u64,
    halted: bool,
    paused: BTreeSet<String>,
    chains: BTreeMap<u64, Chain>,
    requests: BTreeMap<RequestId, Request>,
    queues: BTreeMap<String, VecDeque<Delivery>>,
    /// Turns that were running. They are not repeated, because half of their work may already be done.
    turns: BTreeMap<String, Turn>,
    subscriptions: Vec<Subscription>,
    rounds: BTreeMap<u64, Round>,
    next_round: u64,
    next_delivery: u64,
    /// What the sessions were last told about their roles.
    told_roles: BTreeMap<String, String>,
    /// Paused by the human, as opposed to a pause for a used-up quota.
    stopped: BTreeSet<String>,
    quotas: BTreeMap<String, Exhausted>,
    claims: Vec<resources::Claim>,
    next_claim: u64,
    timers: Vec<timers::Timer>,
    next_timer: u64,
    /// The model that decides in place of the human.
    decider: Option<String>,
    decisions: Vec<deciding::Decision>,
    next_decision: u64,
}

impl Pending {
    /// What is left after the human has emptied a room that nobody runs. The same stays as in
    /// [`Room::clear_room`], everything else is gone.
    pub fn cleared(self) -> Self {
        Pending {
            next_request: self.next_request,
            next_chain: self.next_chain,
            next_round: self.next_round,
            next_delivery: self.next_delivery,
            next_claim: self.next_claim,
            next_timer: self.next_timer,
            next_decision: self.next_decision,
            halted: self.halted,
            paused: self.paused,
            stopped: self.stopped,
            quotas: self.quotas,
            decider: self.decider,
            claims: self.claims.into_iter().filter(resources::Claim::of_human).collect(),
            ..Pending::default()
        }
    }
}

impl Room {
    pub fn pending(&self) -> Pending {
        let of = |pick: fn(&Agent) -> bool| self.agents.iter().filter(move |(_, a)| pick(a));
        let queues: BTreeMap<_, _> =
            of(|a| !a.queue.is_empty()).map(|(n, a)| (n.clone(), a.queue.clone())).collect();
        // Nobody should learn after a restart how a turn ended that belongs to a cleared conversation.
        let turn = |a: &Agent| a.turn.clone().filter(|turn| !turn.void);
        let turns: BTreeMap<_, _> = self.agents.iter().filter_map(|(n, a)| Some((n.clone(), turn(a)?))).collect();
        let requests: BTreeMap<_, _> =
            self.requests.iter().filter(|(_, r)| r.is_open()).map(|(id, r)| (*id, r.clone())).collect();
        // Finished chains are never continued, they would only pile up.
        let chains = queues.values().flatten().map(|d| d.chain);
        let chains = chains.chain(turns.values().map(|t| t.chain)).chain(requests.values().map(|r| r.chain));
        let chains = chains.chain(self.subscriptions.iter().map(|s| s.chain));
        let chains = chains.chain(self.rounds.values().map(|r| r.chain));
        // Their notices still count towards the budget of the turn that asked for them.
        let chains =
            chains.chain(self.claims.iter().map(|c| c.chain())).chain(self.timers.iter().map(|t| t.chain()));
        let chains = chains.chain(self.decisions.iter().map(|d| d.chain));
        Pending {
            next_request: self.next_request,
            next_chain: self.next_chain,
            halted: self.halted,
            paused: of(|a| a.paused).map(|(n, _)| n.clone()).collect(),
            chains: chains.filter_map(|id| Some((id, self.chains.get(&id)?.clone()))).collect(),
            requests,
            queues,
            turns,
            subscriptions: self.subscriptions.clone(),
            rounds: self.rounds.clone(),
            next_round: self.next_round,
            next_delivery: self.next_delivery,
            told_roles: self.agents.iter().filter_map(|(n, a)| Some((n.clone(), a.told_roles.clone()?))).collect(),
            stopped: of(|a| a.stopped).map(|(n, _)| n.clone()).collect(),
            quotas: self.agents.iter().filter_map(|(n, a)| Some((n.clone(), a.quota.clone()?))).collect(),
            claims: self.claims.clone(),
            next_claim: self.next_claim,
            timers: self.timers.clone(),
            next_timer: self.next_timer,
            decider: self.decider.clone(),
            decisions: self.decisions.clone(),
            next_decision: self.next_decision,
        }
    }

    /// Continues where the program ended. All agents have to be in the room already.
    ///
    /// Whatever was waiting keeps waiting. Interrupted turns count as ended, and whoever requested them learns
    /// about it.
    pub fn restore_pending(&mut self, now: Millis, pending: Pending) {
        self.now = now;
        (self.next_request, self.next_chain) = (pending.next_request, pending.next_chain);
        self.halted = pending.halted;
        self.chains = pending.chains.into_iter().collect();
        self.requests = pending.requests;
        self.subscriptions = pending.subscriptions;
        self.next_delivery = pending.next_delivery;
        (self.rounds, self.next_round) = (pending.rounds, pending.next_round);
        self.subscriptions.retain(|s| [&s.by, &s.target].iter().all(|n| self.agents.contains_key(*n)));
        for (name, agent) in &mut self.agents {
            agent.paused = pending.paused.contains(name);
            agent.quota = pending.quotas.get(name).filter(|_| agent.paused).cloned();
            // In rooms from before the two were told apart, every pause counts as one of the human.
            agent.stopped = agent.paused && (pending.stopped.contains(name) || agent.quota.is_none());
            agent.told_roles = pending.told_roles.get(name).cloned();
        }
        for (name, queue) in pending.queues {
            if let Some(agent) = self.agents.get_mut(&name) {
                agent.queue = queue;
                // From before messages had an id.
                for delivery in agent.queue.iter_mut().filter(|d| d.id == 0) {
                    self.next_delivery += 1;
                    delivery.id = self.next_delivery;
                }
            }
        }
        // The settings may have changed in the meantime, in the window of another room.
        self.sort_mail();
        // Before the interrupted turns end: what they claimed for a request goes with that request.
        self.restore_timers(pending.timers, pending.next_timer);
        self.restore_claims(pending.claims, pending.next_claim);
        self.restore_decisions(pending.decider, pending.decisions, pending.next_decision);
        for (name, mut turn) in pending.turns {
            let Some(agent) = self.agents.get_mut(&name) else { continue };
            let current = self.records.iter().rev().filter(|r| r.agent == name && r.turn == agent.turn_no);
            let open = current.filter_map(|r| match &r.entry {
                Entry::Tool { id, ok: None, .. } => Some((format!("tool:{id}"), r.seq)),
                Entry::Approval { id, allowed: None, expired: false, .. } => {
                    Some((format!("approval:{id}"), r.seq))
                }
                _ => None,
            });
            turn.open = open.collect();
            agent.turn = Some(turn);
            self.close_turn(&name, TurnStatus::Interrupted, Some(human!("turn.restarted")));
        }
        for (id, request) in &mut self.requests {
            if request.outcome.is_some() {
                request.state = RequestState::Running;
                self.effects.push(Effect::CollectTree(*id));
            } else if request.isolated && request.tree.is_none() {
                self.effects.push(Effect::PrepareTree(*id));
            }
        }
        // An open request without a message in a queue would never end, and might keep the write permission.
        let waiting = |room: &Room| -> HashSet<RequestId> {
            room.agents.values().flat_map(|a| &a.queue).filter_map(|d| d.request).collect()
        };
        // Except for those that rest: they have no message on purpose.
        let queued = waiting(self);
        self.restore_resting(&queued);
        let queued = waiting(self);
        let lost = self.requests.iter().filter(|(id, r)| {
            r.is_open() && r.state != RequestState::Paused && r.outcome.is_none() && !queued.contains(id)
        });
        let lost: Vec<_> = lost.map(|(id, r)| (*id, self.prompt_language(&r.from))).collect();
        for (id, lang) in lost {
            self.finish_request(id, RequestState::Failed, prompt!(lang, "request.stopped"));
        }
        self.effects.push(Effect::StateChanged);
    }
}
