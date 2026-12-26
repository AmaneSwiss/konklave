//! An agent that leads as an adviser: it starts helpers for its tasks, and they leave the room once those are done.
//!
//! A helper is an agent like any other, so everything about approvals, the right to write, own copies, wake-ups and
//! quota applies to it. It differs in three ways: only its lead has to do with it, it has no column of its own, and it
//! exists for one task.

use super::*;

/// So many helpers an adviser has at most at the same time. Each one is a program of its own.
pub const MAX_HELPERS: usize = 8;

/// In place of a name, an adviser gives this to `delegate_task` to start a helper.
pub(super) const HELPER: &str = "helper";

fn standard_count() -> usize {
    3
}

/// What the helpers of an adviser run with, and how many may work at the same time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Advisor {
    pub harness: String,
    #[serde(default)]
    pub provider: Option<Provider>,
    #[serde(flatten)]
    pub choice: Choice,
    #[serde(default = "standard_count")]
    pub count: usize,
}

impl Room {
    /// Switches the mode on, changes it, or with `None` off. Helpers that are at work finish their task.
    pub fn set_advisor(&mut self, name: &str, advisor: Option<Advisor>) -> Result<(), String> {
        let agent = self.agents.get(name).ok_or_else(|| human!("agent.unknown", name = name))?;
        if let Some(lead) = &agent.spec.helps {
            return Err(human!("advisor.nested", name = name, lead = lead));
        }
        if advisor.as_ref().is_some_and(|a| !(1..=MAX_HELPERS).contains(&a.count)) {
            return Err(human!("advisor.count", max = MAX_HELPERS));
        }
        // The next turn says what applies now, see `role_news`. The program only has to restart if it has read its
        // text already and there is no conversation yet.
        let unheard = !agent.has_session && agent.told_roles.is_none();
        if let Some(agent) = self.agents.get_mut(name) {
            agent.spec.advisor = advisor;
        }
        if unheard {
            self.reload(name);
        }
        self.effects.push(Effect::StateChanged);
        Ok(())
    }

    pub(super) fn is_helper(&self, name: &str) -> bool {
        self.agents.get(name).is_some_and(|a| a.spec.helps.is_some())
    }

    /// Who works for this agent right now, without those that are leaving.
    pub fn helpers(&self, lead: &str) -> Vec<String> {
        let helps = |a: &&Agent| a.spec.helps.as_deref() == Some(lead) && !a.leaving;
        self.order.iter().filter_map(|n| self.agents.get(n)).filter(helps).map(|a| a.spec.name.clone()).collect()
    }

    /// What `other` is from the point of view of `me`. A helper has nobody but its lead, whatever applies to
    /// "everyone".
    pub(super) fn relation(&self, me: &str, other: &str) -> Option<Relation> {
        let lead = |name: &str| self.agents.get(name).and_then(|a| a.spec.helps.as_deref());
        match (lead(me), lead(other)) {
            (None, None) => self.relations.between(me, other),
            (Some(lead), _) if lead == other => Some(Relation::Lead),
            (_, Some(lead)) if lead == me => Some(Relation::Sub),
            _ => None,
        }
    }

    /// Does `me` learn that `other` is in the room? Helpers of others would only be noise, and so would the others
    /// for a helper.
    pub(super) fn sees(&self, me: &str, other: &str) -> bool {
        let apart = self.is_helper(me) || self.is_helper(other);
        me != other && (!apart || self.relation(me, other).is_some())
    }

    /// Adds a helper for `lead` and returns its name. Its program starts right away, the task waits until then.
    pub(super) fn start_helper(&mut self, lead: &str) -> Result<String, String> {
        let lang = self.prompt_language(lead);
        let spec = self.agents.get(lead).map(|a| a.spec.clone());
        let Some((spec, advisor)) = spec.and_then(|s| Some((s.clone(), s.advisor?))) else {
            return Err(prompt!(lang, "agent.unknown", name = HELPER, others = ""));
        };
        let busy = self.helpers(lead);
        if busy.len() >= advisor.count {
            return Err(prompt!(lang, "advisor.full", count = advisor.count, names = busy.join(", ")));
        }
        // Names have at most 24 characters.
        let short = &lead[..lead.len().min(14)];
        let free = |n: usize| Some(format!("{short}-helper-{n}")).filter(|name| !self.agents.contains_key(name));
        let name = (1..).find_map(free).unwrap_or_default();
        let helper = AgentSpec {
            choice: advisor.choice,
            provider: advisor.provider,
            // Like the lead: a helper must not open anything that the human has closed for it.
            access: spec.access,
            private: spec.private,
            prompt_language: spec.prompt_language,
            reply_language: spec.reply_language,
            color: spec.color,
            helps: Some(lead.to_owned()),
            ..AgentSpec::new(&name, &advisor.harness)
        };
        self.add_agent(self.now, helper)?;
        self.effects.extend([Effect::SpecsChanged, Effect::Launch(name.clone())]);
        Ok(name)
    }

    /// May a helper run commands as freely as its access level says, even in a turn without the right to write? Its lead
    /// could run the same ones itself, so it may as long as the lead holds that right.
    pub(super) fn commands_like_lead(&self, name: &str) -> bool {
        let lead = self.agents.get(name).and_then(|a| self.agents.get(a.spec.helps.as_deref()?));
        lead.is_some_and(|lead| {
            let lent =
                || self.requests.values().any(|r| r.to == lead.spec.name && r.write && r.is_open() && !r.rests());
            let holds = || self.writer.as_ref().is_none_or(|writer| *writer == lead.spec.name) || lent();
            lead.spec.access != Access::Read && holds()
        })
    }

    /// Helpers whose task is done, however it ended. They may leave.
    pub fn done_helpers(&self) -> Vec<String> {
        let works = |name: &str| self.requests.values().any(|r| r.to == name && r.is_open());
        let done = |(name, a): (&String, &Agent)| {
            let idle = a.turn.is_none() && a.queue.is_empty() && !a.closing;
            (a.spec.helps.is_some() && idle && !works(name)).then(|| name.clone())
        };
        self.agents.iter().filter_map(done).collect()
    }

    /// Its lead takes over what it has used.
    pub(super) fn helper_gone(&mut self, helper: Agent) {
        let lead = helper.spec.helps.and_then(|lead| self.agents.get_mut(&lead));
        if let Some(lead) = lead {
            lead.tokens += helper.tokens;
            lead.helper_tokens += helper.tokens;
        }
    }
}
