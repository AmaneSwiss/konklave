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
}

impl Room {
    pub fn pending(&self) -> Pending {
        let of = |pick: fn(&Agent) -> bool| self.agents.iter().filter(move |(_, a)| pick(a));
        let queues: BTreeMap<_, _> =
            of(|a| !a.queue.is_empty()).map(|(n, a)| (n.clone(), a.queue.clone())).collect();
        let turns: BTreeMap<_, _> =
            self.agents.iter().filter_map(|(n, a)| Some((n.clone(), a.turn.clone()?))).collect();
        let requests: BTreeMap<_, _> =
            self.requests.iter().filter(|(_, r)| r.is_open()).map(|(id, r)| (*id, r.clone())).collect();
        // Finished chains are never continued, they would only pile up.
        let chains = queues.values().flatten().map(|d| d.chain);
        let chains = chains.chain(turns.values().map(|t| t.chain)).chain(requests.values().map(|r| r.chain));
        let chains = chains.chain(self.subscriptions.iter().map(|s| s.chain));
        let chains = chains.chain(self.rounds.values().map(|r| r.chain));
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
        let queued: HashSet<_> = self.agents.values().flat_map(|a| &a.queue).filter_map(|d| d.request).collect();
        let lost =
            self.requests.iter().filter(|(id, r)| r.is_open() && r.outcome.is_none() && !queued.contains(id));
        let lost: Vec<_> = lost.map(|(id, r)| (*id, self.prompt_language(&r.from))).collect();
        for (id, lang) in lost {
            self.finish_request(id, RequestState::Failed, prompt!(lang, "request.stopped"));
        }
        self.effects.push(Effect::StateChanged);
    }
}
