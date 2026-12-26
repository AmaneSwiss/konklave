//! Resources of the shared machine: who may run a heavy build or use the graphics card right now.
//!
//! The hub only keeps the order. It starts and stops nothing, so a claim is a promise among the models and the
//! human, with a deadline after which it counts as abandoned.

use super::*;
use crate::time::format_instant;
use crate::tools::Priority;

/// After this many minutes without a renewal a claim counts as abandoned, unless its owner names another time.
const DEFAULT_LEASE_MIN: u64 = 30;
const MAX_LEASE_MIN: u64 = 720;
/// Claims of one model at the same time, waiting ones included.
const MAX_CLAIMS: usize = 4;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Claim {
    id: u64,
    /// `None`: the human, for something that runs outside of the room.
    owner: Option<String>,
    resource: String,
    /// Excludes every other heavy claim, whatever its resource.
    heavy: bool,
    purpose: String,
    priority: Priority,
    pub(super) granted: bool,
    /// Since when it waits, then since when it holds.
    since: Millis,
    /// From then on it counts as abandoned. `None` while it waits, and for the human.
    until: Option<Millis>,
    minutes: u64,
    /// Where the notice about it counts.
    chain: u64,
    depth: u32,
    /// The request during which it was made. It ends with that request.
    pub(super) request: Option<RequestId>,
}

/// A claim, for the window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ClaimView {
    pub id: u64,
    /// `None`: the human.
    pub owner: Option<String>,
    pub resource: String,
    pub heavy: bool,
    pub purpose: String,
    pub priority: Priority,
    pub granted: bool,
    pub since: Millis,
    pub until: Option<Millis>,
}

impl Claim {
    /// Both belong to the same piece of work of the same owner: the same request, or none at all.
    fn same_job(&self, other: &Claim) -> bool {
        self.owner == other.owner && self.request == other.request
    }

    /// Two claims that cannot hold at the same time: the same resource, or both heavy. Only within one job its
    /// owner plans them itself. Two jobs of the same model exclude each other like those of strangers, because one
    /// of them may rest with a build still running.
    fn excludes(&self, other: &Claim) -> bool {
        !self.same_job(other) && (self.resource == other.resource || (self.heavy && other.heavy))
    }

    pub(super) fn chain(&self) -> u64 {
        self.chain
    }

    pub(super) fn of_human(&self) -> bool {
        self.owner.is_none()
    }

    /// Who comes first among those waiting: the human, then by priority, then whoever asked earlier.
    fn rank(&self) -> (bool, std::cmp::Reverse<Priority>, u64) {
        (self.owner.is_some(), std::cmp::Reverse(self.priority), self.id)
    }
}

fn is_resource(name: &str) -> bool {
    let valid = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    !name.is_empty() && name.len() <= 32 && name.chars().all(valid)
}

impl Room {
    pub fn claim_views(&self) -> Vec<ClaimView> {
        let mut claims: Vec<&Claim> = self.claims.iter().collect();
        claims.sort_by_key(|claim| (!claim.granted, claim.rank()));
        let view = |c: &Claim| ClaimView {
            id: c.id,
            owner: c.owner.clone(),
            resource: c.resource.clone(),
            heavy: c.heavy,
            purpose: c.purpose.clone(),
            priority: c.priority,
            granted: c.granted,
            since: c.since,
            until: c.until,
        };
        claims.into_iter().map(view).collect()
    }

    /// Grants every waiting claim that excludes neither a holder nor somebody who waits ahead of it. Whoever gets
    /// its turn is told, except `quiet`, who is just asking.
    fn grant_claims(&mut self, quiet: Option<u64>) {
        let mut waiting: Vec<usize> = (0..self.claims.len()).filter(|at| !self.claims[*at].granted).collect();
        waiting.sort_by_key(|at| self.claims[*at].rank());
        let mut ahead: Vec<usize> = Vec::new();
        let mut granted = Vec::new();
        for at in waiting {
            let claim = &self.claims[at];
            let taken = self.claims.iter().any(|other| other.granted && claim.excludes(other));
            if taken || ahead.iter().any(|other| claim.excludes(&self.claims[*other])) {
                ahead.push(at);
                continue;
            }
            let (now, minutes) = (self.now, claim.minutes);
            let claim = &mut self.claims[at];
            (claim.granted, claim.since) = (true, now);
            claim.until = claim.owner.is_some().then_some(now + minutes * 60_000);
            granted.push(claim.clone());
        }
        for claim in granted.into_iter().filter(|claim| Some(claim.id) != quiet) {
            if let Some(owner) = &claim.owner {
                let at = (claim.chain, claim.depth);
                self.wake(owner, About::ResourceReady { id: claim.id }, &claim.resource, at, claim.request);
            }
            self.effects.push(Effect::StateChanged);
        }
    }

    /// Takes a claim away without a word. A notice that it is ready no longer applies either.
    fn drop_claim(&mut self, at: usize) -> Claim {
        let claim = self.claims.remove(at);
        if let Some(owner) = claim.owner.as_ref().and_then(|owner| self.agents.get_mut(owner)) {
            owner.queue.retain(|d| d.about != Some(About::ResourceReady { id: claim.id }) || d.request.is_some());
        }
        self.effects.push(Effect::StateChanged);
        claim
    }

    fn claim_json(&self, id: u64, hint: &str) -> String {
        let Some(claim) = self.claims.iter().find(|c| c.id == id) else { return "{}".into() };
        let mut body = json!({
            "claim": id,
            "resource": claim.resource,
            "state": if claim.granted { "granted" } else { "waiting" },
            "hint": hint,
        });
        if claim.granted {
            body["until"] = json!(claim.until.map(format_instant));
        } else {
            let mut ahead: Vec<&Claim> = self.claims.iter().filter(|c| c.id != id && claim.excludes(c)).collect();
            ahead.retain(|c| c.granted || c.rank() < claim.rank());
            let name = |c: &&Claim| c.owner.clone().unwrap_or_else(|| "human".into());
            body["ahead"] = json!(ahead.iter().map(name).collect::<Vec<_>>());
        }
        body.to_string()
    }

    /// A model asks for a resource. Asking again for the same one renews the deadline instead of queueing twice.
    pub(super) fn claim(&mut self, caller: &str, call: CallId, wanted: Wanted) -> Result<(), String> {
        let lang = self.prompt_language(caller);
        let Wanted { resource, purpose, priority, heavy, minutes } = wanted;
        if !is_resource(&resource) {
            return Err(prompt!(lang, "resource.bad_name"));
        }
        let minutes = minutes.unwrap_or(DEFAULT_LEASE_MIN).clamp(1, MAX_LEASE_MIN);
        let now = self.now;
        let (chain, depth) = self.position(caller);
        let request = self.agents.get(caller).and_then(|a| a.turn.as_ref()).and_then(|t| t.request);
        let mine = |c: &Claim| c.owner.as_deref() == Some(caller);
        // Asked again within the same job: the same claim, never a second place in line.
        let again = |c: &&mut Claim| mine(c) && c.request == request && c.resource == resource;
        if let Some(claim) = self.claims.iter_mut().find(again) {
            claim.minutes = minutes;
            if claim.granted {
                claim.until = Some(now + minutes * 60_000);
            }
            let (id, hint) = (claim.id, prompt!(lang, "resource.again"));
            let text = self.claim_json(id, &hint);
            self.reply(call, text);
            return Ok(());
        }
        // A claim from another job of the same model is in the way: a task that rests, or one made outside of any
        // task. Waiting for it would mean waiting for oneself, so the model has to decide.
        let other_job =
            |c: &&Claim| mine(c) && c.request != request && (c.resource == resource || (c.heavy && heavy));
        if let Some(claim) = self.claims.iter().find(other_job) {
            return Err(match claim.request {
                Some(task) => {
                    prompt!(lang, "resource.own_task", id = claim.id, resource = claim.resource, task = task)
                }
                None => prompt!(lang, "resource.own_other", id = claim.id, resource = claim.resource),
            });
        }
        if self.claims.iter().filter(|c| mine(c)).count() >= MAX_CLAIMS {
            return Err(prompt!(lang, "resource.too_many", max = MAX_CLAIMS));
        }
        self.next_claim += 1;
        let id = self.next_claim;
        self.claims.push(Claim {
            id,
            owner: Some(caller.to_owned()),
            resource,
            heavy,
            purpose: shorten(purpose.trim(), 200),
            priority,
            granted: false,
            since: now,
            until: None,
            minutes,
            chain,
            depth,
            request,
        });
        self.grant_claims(Some(id));
        let granted = self.claims.iter().any(|c| c.id == id && c.granted);
        let hint = match (granted, request) {
            (true, _) => prompt!(lang, "resource.granted", minutes = minutes),
            (false, Some(request)) => prompt!(lang, "resource.waiting_task", id = request),
            (false, None) => prompt!(lang, "resource.waiting"),
        };
        let text = self.claim_json(id, &hint);
        self.reply(call, text);
        Ok(())
    }

    /// A model gives back a resource, or leaves the line.
    pub(super) fn release(&mut self, caller: &str, call: CallId, id: u64) -> Result<(), String> {
        let lang = self.prompt_language(caller);
        let own = |c: &Claim| c.id == id && c.owner.as_deref() == Some(caller);
        // A claim of somebody else sounds like an unknown one. Only its owner and the human end it.
        let at = self.claims.iter().position(own).ok_or_else(|| prompt!(lang, "resource.not_yours", id = id))?;
        let claim = self.drop_claim(at);
        self.grant_claims(None);
        self.rouse(claim.request);
        let text = if claim.granted {
            prompt!(lang, "resource.released", resource = claim.resource)
        } else {
            prompt!(lang, "resource.withdrawn", resource = claim.resource)
        };
        self.reply(call, text);
        Ok(())
    }

    /// Who holds what and who waits, for a model.
    pub(super) fn resource_status(&self, caller: &str) -> String {
        let claim = |c: ClaimView| {
            json!({
                "claim": c.id,
                "resource": c.resource,
                "heavy": c.heavy,
                "owner": c.owner.as_deref().unwrap_or("human"),
                "yours": c.owner.as_deref() == Some(caller),
                "purpose": c.purpose,
                "priority": c.priority,
                "state": if c.granted { "granted" } else { "waiting" },
                "since": format_instant(c.since),
                "until": c.until.map(format_instant),
            })
        };
        let claims: Vec<Value> = self.claim_views().into_iter().map(claim).collect();
        json!({"now": format_instant(self.now), "claims": claims}).to_string()
    }

    /// The human reserves a resource, for example for a build outside of the room. It comes before every model
    /// that waits, and holds until the human gives it back.
    pub fn reserve(&mut self, now: Millis, resource: &str, heavy: bool, purpose: &str) -> Result<u64, String> {
        self.now = now;
        if !is_resource(resource) {
            return Err(human!("resource.bad_name"));
        }
        if let Some(claim) = self.claims.iter().find(|c| c.owner.is_none() && c.resource == resource) {
            return Ok(claim.id);
        }
        self.next_claim += 1;
        let id = self.next_claim;
        self.claims.push(Claim {
            id,
            owner: None,
            resource: resource.to_owned(),
            heavy,
            purpose: shorten(purpose.trim(), 200),
            priority: Priority::High,
            granted: false,
            since: now,
            until: None,
            minutes: 0,
            chain: 0,
            depth: 0,
            request: None,
        });
        self.grant_claims(None);
        self.effects.push(Effect::StateChanged);
        self.pump();
        Ok(id)
    }

    /// The human ends a claim: an own one, or one that a model has left behind. That model is told.
    pub fn release_claim(&mut self, now: Millis, id: u64) -> Result<(), String> {
        self.now = now;
        let at = self.claims.iter().position(|c| c.id == id).ok_or_else(|| human!("resource.unknown"))?;
        self.lose_claim(at, human!("resource.taken", id = id));
        self.grant_claims(None);
        self.pump();
        Ok(())
    }

    /// Ends a claim over the head of its owner, who learns about it.
    fn lose_claim(&mut self, at: usize, note: String) {
        let claim = self.drop_claim(at);
        let Some(owner) = &claim.owner else { return };
        self.record(owner, Entry::Note { text: note });
        let at = (claim.chain, claim.depth);
        self.wake(owner, About::ResourceLost { id: claim.id }, &claim.resource, at, claim.request);
    }

    /// Claims whose deadline has passed count as abandoned. Returns whether there were any.
    pub(super) fn expire_claims(&mut self) -> bool {
        let now = self.now;
        let mut any = false;
        while let Some(at) =
            self.claims.iter().position(|c| c.granted && c.until.is_some_and(|until| until <= now))
        {
            let (id, resource) = (self.claims[at].id, self.claims[at].resource.clone());
            self.lose_claim(at, human!("resource.expired", id = id, resource = resource));
            any = true;
        }
        if any {
            self.grant_claims(None);
        }
        any
    }

    /// The agent is gone, or its program has ended without a word: whatever it started there no longer runs.
    pub(super) fn drop_claims_of(&mut self, name: &str) {
        let before = self.claims.len();
        self.claims.retain(|c| c.owner.as_deref() != Some(name));
        if self.claims.len() < before {
            self.effects.push(Effect::StateChanged);
            self.grant_claims(None);
        }
    }

    /// The conversations in which the models asked for them are over. What the human waited for is free now.
    pub(super) fn drop_claims_of_models(&mut self) {
        self.claims.retain(Claim::of_human);
        self.grant_claims(None);
    }

    /// A request is closed. What its worker claimed for it is free again, and nothing wakes for it any more.
    pub(super) fn unbind(&mut self, id: RequestId) {
        self.timers.retain(|t| t.request != Some(id));
        self.unbind_decisions(id);
        let mut freed = false;
        while let Some(at) = self.claims.iter().position(|c| c.request == Some(id)) {
            self.drop_claim(at);
            freed = true;
        }
        if freed {
            self.grant_claims(None);
        }
    }

    /// After a restart: claims of agents that are no longer in the room are gone. The others keep their place, and
    /// nobody is told a second time.
    pub(super) fn restore_claims(&mut self, claims: Vec<Claim>, next: u64) {
        self.claims = claims;
        self.claims.retain(|c| c.owner.as_ref().is_none_or(|owner| self.agents.contains_key(owner)));
        self.next_claim = next.max(self.claims.iter().map(|c| c.id).max().unwrap_or(0));
        self.grant_claims(None);
    }
}

/// What a model asks for with `claim_resource`.
pub(super) struct Wanted {
    pub resource: String,
    pub purpose: String,
    pub priority: Priority,
    pub heavy: bool,
    pub minutes: Option<u64>,
}
