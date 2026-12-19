//! Messages of the human that wait for an agent. Until it gets them, the human can change, remove or send them at once.

use super::*;

/// A message of the human that still waits, for the window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct WaitingView {
    pub id: u64,
    pub text: String,
    pub images: Vec<ImageId>,
    /// The human is changing it. Until that is over, it stays where it is, and so does what they wrote after it.
    pub editing: bool,
}

impl Agent {
    pub(super) fn waiting(&self) -> Vec<WaitingView> {
        let view = |d: &Delivery| WaitingView {
            id: d.id,
            text: d.text.clone(),
            images: d.images.clone(),
            editing: d.editing,
        };
        self.queue.iter().filter(|d| d.from == Sender::Human).map(view).collect()
    }
}

impl Room {
    /// The human starts to change a waiting message.
    pub fn edit_waiting(&mut self, name: &str, id: u64) -> Result<(), String> {
        self.waiting_mut(name, id)?.editing = true;
        self.effects.push(Effect::StateChanged);
        Ok(())
    }

    /// The human is done with changing it. Without a `text` it stays as it was.
    pub fn save_waiting(&mut self, now: Millis, name: &str, id: u64, text: Option<String>) -> Result<(), String> {
        self.now = now;
        let delivery = self.waiting_mut(name, id)?;
        if let Some(text) = text {
            if text.trim().is_empty() && delivery.images.is_empty() {
                return Err(human!("input.empty"));
            }
            delivery.text = text;
        }
        delivery.editing = false;
        self.effects.push(Effect::StateChanged);
        self.pump();
        Ok(())
    }

    pub fn remove_waiting(&mut self, now: Millis, name: &str, id: u64) -> Result<(), String> {
        self.now = now;
        let delivery = self.take_waiting(name, id)?;
        if delivery.recorded.is_some() {
            // It is in the history already, because it was to reach a turn that ended just then.
            self.record(name, Entry::Note { text: human!("waiting.withdrawn", name = name) });
        }
        self.effects.push(Effect::StateChanged);
        self.pump();
        Ok(())
    }

    /// Delivers a waiting message into the running turn. If there is none, it goes first and lifts a pause.
    pub fn send_waiting(&mut self, now: Millis, name: &str, id: u64) -> Result<(), String> {
        self.now = now;
        self.waiting_mut(name, id)?;
        if self.halted {
            return Err(human!("waiting.halted"));
        }
        if self.agents.get(name).and_then(|a| a.turn.as_ref()).is_some_and(|t| !t.approvals.is_empty()) {
            return Err(human!("waiting.approval", name = name));
        }
        let mut delivery = self.take_waiting(name, id)?;
        delivery.editing = false;
        let Some(agent) = self.agents.get_mut(name) else { return Ok(()) };
        match &mut agent.turn {
            Some(turn) if !agent.closing => {
                // The answer to a message for several models is now the one of this turn.
                turn.round = turn.round.or(delivery.round);
                self.enqueue(name, delivery, true);
            }
            _ => {
                agent.paused = false;
                agent.queue.push_front(delivery);
            }
        }
        self.effects.push(Effect::StateChanged);
        self.pump();
        Ok(())
    }

    fn waiting_mut(&mut self, name: &str, id: u64) -> Result<&mut Delivery, String> {
        let queue = self.agents.get_mut(name).into_iter().flat_map(|agent| &mut agent.queue);
        let mut own = queue.filter(|d| d.from == Sender::Human);
        own.find(|d| d.id == id).ok_or_else(|| human!("waiting.gone"))
    }

    fn take_waiting(&mut self, name: &str, id: u64) -> Result<Delivery, String> {
        self.waiting_mut(name, id)?;
        let queue = self.agents.get_mut(name).map(|agent| &mut agent.queue);
        let taken = queue.and_then(|queue| queue.remove(queue.iter().position(|d| d.id == id)?));
        taken.ok_or_else(|| human!("waiting.gone"))
    }
}
