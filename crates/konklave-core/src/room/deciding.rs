//! Decisions that a model cannot make alone, and who makes them in its place.
//!
//! A decision goes to whoever is closest to it: the lead of a helper, then a model with the role it belongs to, then
//! the decider of the room. That is the human, or a model that the human has appointed. Such a model decides in place
//! of the human, approvals included. Whenever nobody else can, the human is asked, so nothing waits forever. The one
//! who asks keeps working. Only a decision that blocks lets its request rest until the answer is there.

use super::*;

/// Open decisions one model can have. More would only be a way to work without deciding anything.
const MAX_OPEN: usize = 5;
const MIN_OPTIONS: usize = 2;
const MAX_OPTIONS: usize = 6;
const LONGEST_QUESTION: usize = 4_000;
const LONGEST_OPTION: usize = 600;

/// A decision nobody has made yet.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Decision {
    pub(super) id: u64,
    /// Its entry in the history: a decision, or the approval it is about.
    seq: Seq,
    by: String,
    to: Sender,
    /// Models that had it before. They may still answer, but do not get it again.
    asked: Vec<String>,
    /// The turn that `to` is in has read it.
    told: bool,
    /// The decider ended a turn without deciding and got it once more.
    reminded: bool,
    role: Option<String>,
    question: String,
    why: String,
    options: Vec<DecisionOption>,
    recommended: usize,
    /// What models said when they passed it on.
    notes: Vec<(String, String)>,
    /// Nothing is left to do without it, so the request it belongs to rests.
    blocking: bool,
    /// The turn that asked. The answer counts there, like a result.
    pub(super) chain: u64,
    depth: u32,
    request: Option<RequestId>,
    /// It is about this approval of `by`. Then the options are to allow and to deny.
    approval: Option<String>,
}

/// What a model asks for with `request_decision`.
pub(super) struct Wanted {
    pub question: String,
    pub why: String,
    pub options: Vec<DecisionOption>,
    /// Counted from 1, as models see the options.
    pub recommended: usize,
    pub role: Option<String>,
    pub blocking: bool,
}

/// What a model does with a decision.
pub(super) struct Choosing {
    pub id: u64,
    /// Counted from 1.
    pub option: Option<usize>,
    pub comment: String,
    pub pass_on: bool,
    pub withdraw: bool,
}

impl Room {
    /// The model that decides in place of the human. `None`: the human.
    pub fn decider(&self) -> Option<&str> {
        self.decider.as_deref()
    }

    /// Appoints a model that decides in place of the human, or with `None` the human again. What is open moves along.
    pub fn set_decider(&mut self, now: Millis, name: Option<&str>) -> Result<(), String> {
        self.now = now;
        if let Some(name) = name {
            let agent = self.agents.get(name).ok_or_else(|| human!("agent.unknown", name = name))?;
            if agent.spec.helps.is_some() {
                return Err(human!("decider.helper", name = name));
            }
        }
        let before = std::mem::replace(&mut self.decider, name.map(str::to_owned));
        if before.as_deref() == name {
            return Ok(());
        }
        // The next turn says what applies now, see `role_news`. Without a conversation, only a restart does.
        for name in before.iter().map(String::as_str).chain(name) {
            if self.agents.get(name).is_some_and(|a| !a.has_session && a.told_roles.is_none()) {
                self.reload(name);
            }
        }
        let moves = |d: &Decision| match &d.to {
            Sender::Agent(to) => Some(to) == before.as_ref(),
            _ => true,
        };
        let open: Vec<u64> = self.decisions.iter().filter(|d| moves(d)).map(|d| d.id).collect();
        open.into_iter().for_each(|id| self.advance(id, false));
        self.effects.push(Effect::StateChanged);
        self.pump();
        Ok(())
    }

    /// The human decides, also in place of a model that was asked.
    pub fn decide(&mut self, now: Millis, id: u64, option: Option<usize>, comment: &str) -> Result<(), String> {
        self.now = now;
        let decision = self.decisions.iter().find(|d| d.id == id && d.approval.is_none());
        let decision = decision.ok_or_else(|| human!("decision.closed"))?;
        if option.is_none() && comment.trim().is_empty() || option.is_some_and(|o| o >= decision.options.len()) {
            return Err(human!("decision.choose"));
        }
        // The human has spoken, so the chain gets a new budget, as with an input.
        if let Some(chain) = self.chains.get_mut(&decision.chain) {
            *chain = Chain::default();
        }
        self.conclude(id, option, comment, Sender::Human);
        self.effects.push(Effect::StateChanged);
        self.pump();
        Ok(())
    }

    /// A model needs a decision.
    pub(super) fn request_decision(&mut self, caller: &str, call: CallId, wanted: Wanted) -> Result<(), String> {
        let lang = self.prompt_language(caller);
        let Wanted { question, why, options, recommended, role, blocking } = wanted;
        if question.trim().is_empty() || why.trim().is_empty() {
            return Err(prompt!(lang, "decision.empty"));
        }
        let named = options.iter().all(|o| !o.label.trim().is_empty());
        let count = options.len();
        if !(MIN_OPTIONS..=MAX_OPTIONS).contains(&count) || !named || !(1..=count).contains(&recommended) {
            return Err(prompt!(lang, "decision.bad_options", min = MIN_OPTIONS, max = MAX_OPTIONS));
        }
        if self.decisions.iter().filter(|d| d.by == caller && d.approval.is_none()).count() >= MAX_OPEN {
            return Err(prompt!(lang, "decision.too_many", max = MAX_OPEN));
        }
        let role = role.filter(|role| !role.trim().is_empty() && !self.is_helper(caller));
        let role = role.map(|role| self.role_for(caller, role.trim())).transpose()?;
        self.ensure_turn(caller);
        let (chain, depth) = self.position(caller);
        let request = self.agents.get(caller).and_then(|a| a.turn.as_ref()).and_then(|t| t.request);
        let cut = |o: DecisionOption| DecisionOption {
            label: shorten(o.label.trim(), LONGEST_OPTION),
            description: shorten(o.description.trim(), LONGEST_OPTION),
        };
        self.next_decision += 1;
        let id = self.next_decision;
        let mut decision = Decision {
            id,
            seq: 0,
            by: caller.to_owned(),
            to: Sender::Human,
            asked: Vec::new(),
            told: false,
            reminded: false,
            role,
            question: shorten(question.trim(), LONGEST_QUESTION),
            why: shorten(why.trim(), LONGEST_QUESTION),
            options: options.into_iter().map(cut).collect(),
            recommended: recommended - 1,
            notes: Vec::new(),
            blocking,
            chain,
            depth,
            request,
            approval: None,
        };
        decision.to = self.addressee(&decision);
        let entry = Entry::Decision {
            id,
            by: caller.to_owned(),
            question: decision.question.clone(),
            why: decision.why.clone(),
            options: decision.options.clone(),
            recommended: decision.recommended,
            blocking,
            to: decision.to.clone(),
            notes: Vec::new(),
            verdict: None,
            withdrawn: false,
        };
        // A helper has no dialog that stays, so its decisions are in the one of its lead.
        let place =
            self.agents.get(caller).and_then(|a| a.spec.helps.clone()).unwrap_or_else(|| caller.to_owned());
        decision.seq = self.record(&place, entry);
        let to = match &decision.to {
            Sender::Agent(name) => name.clone(),
            _ => prompt!(lang, "decision.human"),
        };
        self.decisions.push(decision);
        self.hand_to(id);
        let hint = if blocking {
            prompt!(lang, "decision.asked_blocking", name = to)
        } else {
            prompt!(lang, "decision.asked", name = to, no = recommended)
        };
        self.reply(call, json!({"decision": id, "decides": to, "hint": hint}).to_string());
        Ok(())
    }

    /// The role that a decision belongs to, if somebody else than the caller has to make it for that role.
    fn role_for(&self, caller: &str, wanted: &str) -> Result<String, String> {
        let lang = self.prompt_language(caller);
        let role = self.roles.find(wanted).ok_or_else(|| {
            prompt!(lang, "decision.unknown_role", name = wanted, roles = self.roles.names(None, lang).join(", "))
        })?;
        let chosen = self.agents.get(caller).and_then(|a| a.spec.roles.as_ref());
        let own = chosen.is_some_and(|roles| roles.contains(&role));
        // Whoever has all roles has this one too, unless somebody was given it in particular.
        if own || (chosen.is_none() && self.holder(caller, &role, &[]).is_none()) {
            return Err(prompt!(lang, "decision.own_role"));
        }
        Ok(role)
    }

    /// A model that was given this role in particular and that `by` may address.
    fn holder(&self, by: &str, role: &str, asked: &[String]) -> Option<String> {
        let has = |name: &&String| {
            let roles = self.agents.get(*name).and_then(|a| a.spec.roles.as_ref());
            roles.is_some_and(|roles| roles.iter().any(|r| r == role))
        };
        let reached = |name: &&String| self.relation(by, name).is_some() && self.can_decide(name, by, asked);
        self.order.iter().filter(has).find(reached).cloned()
    }

    fn can_decide(&self, name: &str, by: &str, asked: &[String]) -> bool {
        let there = |a: &Agent| !a.down && !a.leaving && !a.paused;
        name != by && !asked.iter().any(|a| a == name) && self.agents.get(name).is_some_and(there)
    }

    /// Who is asked next. The human, if no model is left that could be woken.
    fn addressee(&self, d: &Decision) -> Sender {
        if self.deepest(d.depth) || self.budget_spent(d.chain) {
            return Sender::Human;
        }
        let free = |name: &String| self.can_decide(name, &d.by, &d.asked);
        let decider = || self.decider.clone().filter(free);
        let lead = || self.agents.get(&d.by).and_then(|a| a.spec.helps.clone()).filter(free);
        let role = || self.holder(&d.by, d.role.as_ref()?, &d.asked);
        // An approval gives rights. That is only up to the one who decides in place of the human.
        let name = if d.approval.is_some() { decider() } else { lead().or_else(role).or_else(decider) };
        name.map_or(Sender::Human, Sender::Agent)
    }

    /// Puts an approval before the model that decides in place of the human. The human can still answer it, and does
    /// if there is no such model or if it asks for itself.
    pub(super) fn submit_approval(
        &mut self,
        name: &str,
        approval: &str,
        seq: Seq,
        what: String,
        without_write: bool,
    ) {
        let (chain, depth) = self.position(name);
        let option = |label: &str| DecisionOption { label: label.to_owned(), description: String::new() };
        self.next_decision += 1;
        let mut decision = Decision {
            id: self.next_decision,
            seq,
            by: name.to_owned(),
            to: Sender::Human,
            asked: Vec::new(),
            told: false,
            reminded: false,
            role: None,
            question: what,
            // Like the human, the decider should know that this would be an exception.
            why: if without_write { "write".into() } else { String::new() },
            options: vec![option("allow"), option("deny")],
            recommended: 0,
            notes: Vec::new(),
            blocking: false,
            chain,
            depth,
            request: None,
            approval: Some(approval.to_owned()),
        };
        decision.to = self.addressee(&decision);
        self.decisions.push(decision);
        self.hand_to(self.next_decision);
    }

    /// An approval is answered or void, whoever did it.
    pub(super) fn approval_over(&mut self, name: &str, approval: &str) {
        self.decisions.retain(|d| d.by != name || d.approval.as_deref() != Some(approval));
    }

    /// Hands a decision to the one it is addressed to now. The human reads it in the window.
    fn hand_to(&mut self, id: u64) {
        let Some(decision) = self.decisions.iter_mut().find(|d| d.id == id) else { return };
        decision.told = false;
        let decision = decision.clone();
        self.update(decision.seq, |e| match e {
            Entry::Decision { to, notes, .. } => {
                (*to, *notes) = (decision.to.clone(), decision.notes.clone());
            }
            Entry::Approval { to, .. } => {
                *to = if let Sender::Agent(name) = &decision.to { Some(name.clone()) } else { None };
            }
            _ => {}
        });
        self.effects.push(Effect::StateChanged);
        let Sender::Agent(to) = &decision.to else { return };
        let lang = self.prompt_language(to);
        let (about, text) = if decision.approval.is_some() {
            let exception = || format!("{}\n{}", decision.question, prompt!(lang, "decision.without_write"));
            let text = if decision.why.is_empty() { decision.question.clone() } else { exception() };
            (About::ApprovalWanted { id }, text)
        } else {
            (About::DecisionWanted { id }, decision.text(lang))
        };
        self.free_waiters(to, &decision.by);
        let delivery = Delivery {
            from: Sender::Agent(decision.by.clone()),
            purpose: Purpose::Event,
            text,
            about: Some(about),
            images: Vec::new(),
            chain: decision.chain,
            depth: decision.depth + 1,
            request: None,
            recorded: None,
            id: 0,
            editing: false,
            posting: Posting::default(),
            round: None,
        };
        self.notify(to, delivery, None);
    }

    /// Whoever waits in their turn for `worker` cannot decide something for it. The wait ends, the request does not.
    fn free_waiters(&mut self, name: &str, worker: &str) {
        let lang = self.prompt_language(name);
        let mut calls = Vec::new();
        for (id, request) in self.requests.iter_mut().filter(|(_, r)| r.from == name && r.to == worker) {
            calls.extend(request.waiters.drain(..).map(|(call, _)| (call, *id)));
        }
        for (call, id) in calls {
            let text = self.request_json(id, Some(&prompt!(lang, "decision.needed_first")));
            self.reply(call, text);
        }
    }

    /// The one it was addressed to does not decide it, so the next one is asked. `again`: the decider gets it once
    /// more first, because after it there is only the human.
    fn advance(&mut self, id: u64, again: bool) {
        let Some(at) = self.decisions.iter().position(|d| d.id == id) else { return };
        if let Sender::Agent(name) = self.decisions[at].to.clone() {
            if again && self.decider.as_ref() == Some(&name) && !self.decisions[at].reminded {
                self.decisions[at].reminded = true;
                return self.hand_to(id);
            }
            self.decisions[at].asked.push(name);
        }
        let next = self.addressee(&self.decisions[at]);
        if self.decisions[at].to != next {
            self.decisions[at].to = next;
            self.hand_to(id);
        }
    }

    /// A model has read what this message asks of it.
    pub(super) fn wanted_read(&mut self, about: Option<About>, read: bool) {
        if let Some(About::DecisionWanted { id } | About::ApprovalWanted { id }) = about
            && let Some(decision) = self.decisions.iter_mut().find(|d| d.id == id)
        {
            decision.told = read;
        }
    }

    /// The turn of `name` is over. What it has read and not decided goes on to the next one.
    pub(super) fn undecided_by(&mut self, name: &str, completed: bool) {
        let left = |d: &&Decision| d.told && matches!(&d.to, Sender::Agent(to) if to == name);
        let left: Vec<u64> = self.decisions.iter().filter(left).map(|d| d.id).collect();
        left.into_iter().for_each(|id| self.advance(id, completed));
    }

    /// `name` cannot decide anything any more.
    pub(super) fn decider_gone(&mut self, name: &str) {
        let its = |d: &&Decision| matches!(&d.to, Sender::Agent(to) if to == name);
        let its: Vec<u64> = self.decisions.iter().filter(its).map(|d| d.id).collect();
        its.into_iter().for_each(|id| self.advance(id, false));
    }

    /// `name` leaves the room or has forgotten what it asked. The questions of a helper go over to its lead.
    pub(super) fn asker_gone(&mut self, name: &str, lead: Option<&str>) {
        for decision in self.decisions.iter_mut().filter(|d| d.by == name && d.approval.is_none()) {
            if let Some(lead) = lead {
                decision.by = lead.to_owned();
                decision.request = None;
                // Who asks cannot decide it.
                decision.asked.push(lead.to_owned());
            }
        }
        let own: Vec<u64> = self.decisions.iter().filter(|d| d.by == name).map(|d| d.id).collect();
        own.into_iter().for_each(|id| self.withdraw(id));
        if let Some(lead) = lead {
            let stuck = |d: &&Decision| d.by == lead && d.to == Sender::Agent(lead.to_owned());
            let stuck: Vec<u64> = self.decisions.iter().filter(stuck).map(|d| d.id).collect();
            stuck.into_iter().for_each(|id| self.advance(id, false));
        }
    }

    /// The request is closed, so nobody needs what only it was waiting for.
    pub(super) fn unbind_decisions(&mut self, request: RequestId) {
        let bound = |d: &&Decision| d.request == Some(request) && d.blocking;
        let bound: Vec<u64> = self.decisions.iter().filter(bound).map(|d| d.id).collect();
        bound.into_iter().for_each(|id| self.withdraw(id));
        self.decisions.iter_mut().filter(|d| d.request == Some(request)).for_each(|d| d.request = None);
    }

    fn withdraw(&mut self, id: u64) {
        let Some(at) = self.decisions.iter().position(|d| d.id == id) else { return };
        let decision = self.decisions.remove(at);
        self.update(decision.seq, |e| {
            if let Entry::Decision { withdrawn, .. } = e {
                *withdrawn = true;
            }
        });
        // The question may still be on its way to a model.
        let wanted = Some(About::DecisionWanted { id });
        self.agents.values_mut().for_each(|a| a.queue.retain(|d| d.about != wanted));
    }

    /// A model decides, passes a decision on, or takes its own question back.
    pub(super) fn decide_tool(&mut self, caller: &str, call: CallId, choosing: Choosing) -> Result<(), String> {
        let lang = self.prompt_language(caller);
        let Choosing { id, option, comment, pass_on, withdraw } = choosing;
        // A number of somebody else sounds like an unknown one.
        let unknown = || prompt!(lang, "decision.unknown", id = id);
        let decision = self.decisions.iter().find(|d| d.id == id).ok_or_else(unknown)?;
        if withdraw {
            if decision.by != caller || decision.approval.is_some() {
                return Err(unknown());
            }
            let request = decision.request;
            self.withdraw(id);
            self.rouse(request);
            self.reply(call, prompt!(lang, "decision.withdrawn", id = id));
            return Ok(());
        }
        let addressed = decision.to == Sender::Agent(caller.to_owned());
        if decision.by == caller || !(addressed || decision.asked.iter().any(|name| name == caller)) {
            return Err(unknown());
        }
        // Whoever no longer decides for the human gives no rights either.
        if decision.approval.is_some() && self.decider() != Some(caller) {
            return Err(unknown());
        }
        if pass_on {
            if self.decider() == Some(caller) {
                return Err(prompt!(lang, "decision.final"));
            }
            if addressed {
                if let Some(decision) = self.decisions.iter_mut().find(|d| d.id == id)
                    && !comment.trim().is_empty()
                {
                    decision.notes.push((caller.to_owned(), shorten(comment.trim(), LONGEST_OPTION)));
                }
                self.advance(id, false);
            }
            self.reply(call, prompt!(lang, "decision.passed", id = id));
            return Ok(());
        }
        let count = decision.options.len();
        if option.is_some_and(|o| !(1..=count).contains(&o)) {
            return Err(prompt!(lang, "decision.bad_option", count = count));
        }
        if option.is_none() && (comment.trim().is_empty() || decision.approval.is_some()) {
            return Err(prompt!(lang, "decision.needs_choice"));
        }
        let option = option.map(|o| o - 1);
        if let Some(approval) = decision.approval.clone() {
            let (by, chain, depth) = (decision.by.clone(), decision.chain, decision.depth);
            self.close_approval(&by, &approval, option == Some(0), Some((caller, comment.trim())))
                .map_err(|_| unknown())?;
            if !comment.trim().is_empty() {
                // The program only learns yes or no.
                let from = Sender::Agent(caller.to_owned());
                self.notify(&by, answer(from, None, comment.trim().to_owned(), (chain, depth)), None);
            }
        } else {
            self.conclude(id, option, &comment, Sender::Agent(caller.to_owned()));
        }
        self.reply(call, prompt!(lang, "decision.done", id = id));
        Ok(())
    }

    /// The decision is made. Whoever asked learns it, in the running turn or by being woken.
    fn conclude(&mut self, id: u64, option: Option<usize>, comment: &str, by: Sender) {
        let Some(at) = self.decisions.iter().position(|d| d.id == id) else { return };
        let decision = self.decisions.remove(at);
        let comment = shorten(comment.trim(), LONGEST_QUESTION);
        let made = Verdict { option, comment: comment.clone(), by: by.clone() };
        self.update(decision.seq, |e| {
            if let Entry::Decision { verdict, .. } = e {
                *verdict = Some(made);
            }
        });
        let wanted = Some(About::DecisionWanted { id });
        self.agents.values_mut().for_each(|a| a.queue.retain(|d| d.about != wanted));
        let lang = self.prompt_language(&decision.by);
        let chosen = option.and_then(|at| Some((at + 1, decision.options.get(at)?)));
        let mut text = match chosen {
            Some((no, option)) => prompt!(lang, "decision.chosen", no = no, label = option.label),
            None => prompt!(lang, "decision.other"),
        };
        if !comment.is_empty() {
            text = format!("{text}\n{}", prompt!(lang, "decision.comment", text = comment));
        }
        let question = shorten(&decision.question, 200);
        text = format!("{}\n{text}", prompt!(lang, "decision.recall", text = question));
        // Not as an input of the human: those can be changed while they wait.
        let from = if by == Sender::Human { Sender::Hub } else { by };
        let at = (decision.chain, decision.depth);
        self.notify(&decision.by, answer(from, Some(About::Decided { id }), text, at), decision.request);
    }

    /// Does this request wait for a decision without which its worker cannot go on?
    pub(super) fn awaits_decision(&self, request: RequestId) -> bool {
        self.decisions.iter().any(|d| d.request == Some(request) && d.blocking)
    }

    /// After a restart. What was asked by models that are gone is gone too, and so are approvals: their turns ended.
    pub(super) fn restore_decisions(&mut self, decider: Option<String>, decisions: Vec<Decision>, next: u64) {
        self.decider = decider.filter(|name| self.agents.contains_key(name));
        self.next_decision = next.max(decisions.iter().map(|d| d.id).max().unwrap_or(0));
        self.decisions = decisions;
        self.decisions.retain(|d| self.agents.contains_key(&d.by) && d.approval.is_none());
        let gone = |d: &&Decision| matches!(&d.to, Sender::Agent(to) if !self.agents.contains_key(to));
        let gone: Vec<u64> = self.decisions.iter().filter(gone).map(|d| d.id).collect();
        gone.into_iter().for_each(|id| self.advance(id, false));
    }

    /// Open decisions a model has asked for, for its overview.
    pub(super) fn decisions_of(&self, name: &str) -> Vec<Value> {
        let own = self.decisions.iter().filter(|d| d.by == name && d.approval.is_none());
        let decides = |d: &Decision| if let Sender::Agent(name) = &d.to { name.clone() } else { "human".into() };
        own.map(|d| json!({"decision": d.id, "question": shorten(&d.question, 200), "decides": decides(d)}))
            .collect()
    }
}

impl Decision {
    /// As the model reads it that should decide.
    fn text(&self, lang: PromptLang) -> String {
        let mut lines = vec![self.question.clone(), prompt!(lang, "decision.why", text = self.why)];
        for (at, option) in self.options.iter().enumerate() {
            let mut line = format!("{}. {}", at + 1, option.label);
            if !option.description.is_empty() {
                line = format!("{line}: {}", option.description);
            }
            if at == self.recommended {
                line = format!("{line} {}", prompt!(lang, "decision.recommended", name = self.by));
            }
            lines.push(line);
        }
        lines.extend(
            self.notes.iter().map(|(name, text)| prompt!(lang, "decision.note", name = name, text = text)),
        );
        lines.join("\n")
    }
}

/// It travels like a result: at the level of the one who asked.
fn answer(from: Sender, about: Option<About>, text: String, at: (u64, u32)) -> Delivery {
    Delivery {
        from,
        purpose: if about.is_some() { Purpose::Event } else { Purpose::Message },
        text,
        about,
        images: Vec::new(),
        chain: at.0,
        depth: at.1,
        request: None,
        recorded: None,
        id: 0,
        editing: false,
        posting: Posting::default(),
        round: None,
    }
}
