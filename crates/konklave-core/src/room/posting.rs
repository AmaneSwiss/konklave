//! How messages from one model to another arrive: in the running turn, after it, or with the next one.
//!
//! This is about plain messages and about the results of questions and tasks. Somebody waits for the answer to a question
//! or a task, so these always get a turn of their own.

use super::*;

/// What a message does with its recipient.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Posting {
    /// It goes into the running turn, and wakes a recipient that is idle.
    Direct,
    /// The sender decides: what it marks as urgent goes into the running turn, the rest waits for its end. Wakes a
    /// recipient that is idle.
    #[default]
    #[serde(alias = "wake")]
    Auto,
    /// It is left for the recipient, which gets it with its next turn and is not woken. A result still wakes, because
    /// the recipient has asked for it. So does a worker that cannot go on with a request without its client.
    Leave,
}

/// A message or a result of another model that still waits, for the window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MailView {
    pub id: u64,
    pub from: String,
    pub purpose: Purpose,
    pub about: Option<About>,
    pub text: String,
    pub images: Vec<ImageId>,
    pub posting: Posting,
}

impl Delivery {
    /// Comes from another model that expects no answer to it, so it may go into a running turn.
    fn is_mail(&self) -> bool {
        matches!(self.purpose, Purpose::Message | Purpose::Result) && matches!(self.from, Sender::Agent(_))
    }

    /// Does not start a turn, only comes along with one.
    pub(super) fn is_left(&self) -> bool {
        self.is_mail()
            && self.purpose == Purpose::Message
            && self.posting == Posting::Leave
            && !self.needs_client()
    }
}

impl Agent {
    pub(super) fn mail(&self) -> Vec<MailView> {
        let view = |d: &Delivery| {
            let Sender::Agent(from) = &d.from else { return None };
            d.is_mail().then(|| MailView {
                id: d.id,
                from: from.clone(),
                purpose: d.purpose,
                about: d.about,
                // A result can be long. It stands in the column of its sender in full.
                text: if d.purpose == Purpose::Result { shorten(&d.text, EXCERPT_LIMIT) } else { d.text.clone() },
                images: d.images.clone(),
                // What is not left comes after the turn.
                posting: if d.posting == Posting::Leave && !d.is_left() { Posting::Auto } else { d.posting },
            })
        };
        self.queue.iter().filter_map(view).collect()
    }
}

impl Room {
    /// How messages from `from` reach `to`: by the choice for this pair, else the one of the sender, else the one of
    /// the whole room.
    pub(super) fn posting(&self, from: &str, to: &str) -> Posting {
        let spec = self.agents.get(from).map(|a| &a.spec);
        spec.and_then(|s| s.posting_to.get(to).copied().or(s.posting)).unwrap_or(self.posting)
    }

    /// Sets what applies to all agents without a setting of their own.
    pub fn set_default_posting(&mut self, now: Millis, posting: Posting) {
        self.now = now;
        self.posting = posting;
        self.sort_mail();
        self.pump();
    }

    /// Sets how the messages of `from` arrive, at everyone or only at `to`. `None` goes back to what applies otherwise.
    pub fn set_posting(
        &mut self,
        now: Millis,
        from: &str,
        to: Option<&str>,
        posting: Option<Posting>,
    ) -> Result<(), String> {
        self.now = now;
        if let Some(to) = to.filter(|to| *to == from || !self.agents.contains_key(*to)) {
            return Err(human!("agent.unknown", name = to));
        }
        let agent = self.agents.get_mut(from).ok_or_else(|| human!("agent.unknown", name = from))?;
        if let Some(to) = to {
            agent.spec.posting_to.remove(to);
            agent.spec.posting_to.extend(posting.map(|posting| (to.to_owned(), posting)));
        } else {
            agent.spec.posting = posting;
        }
        self.sort_mail();
        self.effects.push(Effect::StateChanged);
        self.pump();
        Ok(())
    }

    /// Applies the settings to messages that wait already. What a model sent before it left the room stays as it was.
    pub(super) fn sort_mail(&mut self) {
        for to in self.order.clone() {
            let postings: HashMap<String, Posting> =
                self.order.iter().map(|from| (from.clone(), self.posting(from, &to))).collect();
            let queue = self.agents.get_mut(&to).into_iter().flat_map(|agent| &mut agent.queue);
            for delivery in queue.filter(|d| d.is_mail()) {
                if let Sender::Agent(from) = &delivery.from
                    && let Some(posting) = postings.get(from)
                {
                    delivery.posting = *posting;
                }
            }
        }
    }

    /// Tells whether the harness of an agent takes messages during a turn. Without a word, it does.
    pub fn set_steerable(&mut self, name: &str, steerable: bool) {
        if let Some(agent) = self.agents.get_mut(name) {
            agent.steerable = steerable;
        }
    }

    /// Sends a message or a result of a model. With `urgent`, it reaches a running turn whatever the human has chosen. Returns
    /// whether it did.
    pub(super) fn post(&mut self, to: &str, delivery: Delivery, urgent: bool) -> bool {
        let direct = urgent || delivery.posting == Posting::Direct;
        if direct && self.takes_now(to, &delivery) && self.spend_wake(to, std::slice::from_ref(&delivery)) {
            self.enqueue(to, delivery, true)
        } else {
            self.enqueue(to, delivery, false)
        }
    }

    /// Delivers what could not reach the running turn before, for example because it waited for an approval.
    pub(super) fn post_waiting(&mut self, to: &str) {
        let queue = self.agents.get(to).into_iter().flat_map(|agent| &agent.queue);
        let direct = queue.filter(|d| d.is_mail() && d.posting == Posting::Direct);
        let ready: Vec<u64> = direct.filter(|d| self.takes_now(to, d)).map(|d| d.id).collect();
        for id in ready {
            let queue = self.agents.get_mut(to).map(|agent| &mut agent.queue);
            let Some((at, delivery)) = queue.and_then(|queue| {
                let at = queue.iter().position(|d| d.id == id)?;
                Some((at, queue.remove(at)?))
            }) else {
                continue;
            };
            if self.spend_wake(to, std::slice::from_ref(&delivery)) {
                self.enqueue(to, delivery, true);
            } else if let Some(agent) = self.agents.get_mut(to) {
                agent.queue.insert(at, delivery);
                return;
            }
        }
    }

    /// Whether the answer to this request comes into the running turn of the one who has asked.
    pub(super) fn answers_directly(&self, id: RequestId) -> bool {
        self.requests.get(&id).is_some_and(|request| {
            self.agents.get(&request.from).is_some_and(|agent| agent.steerable)
                && self.posting(&request.to, &request.from) == Posting::Direct
        })
    }

    /// The requester has fetched the answer itself. It does not need to arrive a second time.
    pub(super) fn drop_fetched(&mut self, id: RequestId) {
        let Some(request) = self.requests.get(&id).filter(|r| !r.is_open()) else { return };
        let Some(agent) = self.agents.get_mut(&request.from) else { return };
        let before = agent.queue.len();
        agent.queue.retain(|d| match d.about {
            Some(
                About::TaskDone { id: of }
                | About::TaskFailed { id: of }
                | About::QuestionDone { id: of }
                | About::QuestionFailed { id: of },
            ) => of != id,
            _ => true,
        });
        if agent.queue.len() < before {
            self.effects.push(Effect::StateChanged);
        }
    }

    /// Can this message go into the running turn of `to`?
    fn takes_now(&self, to: &str, delivery: &Delivery) -> bool {
        let Sender::Agent(from) = &delivery.from else { return false };
        let free = |agent: &Agent| {
            let turn = agent.turn.as_ref().is_some_and(|turn| turn.approvals.is_empty());
            turn && agent.steerable && !agent.paused && !agent.closing
        };
        self.agents.get(to).is_some_and(free)
            && !self.halted
            // The harness has refused it once. It waits for the next turn then.
            && delivery.recorded.is_none()
            && !self.chains.get(&delivery.chain).is_some_and(|chain| chain.halted)
            // In a round, the members only read each other once all of them have answered.
            && self.hidden_since(to, from).is_none()
    }
}
