//! Wake-ups at a time that a model has asked for, for example to look at a long build again in 15 minutes.
//!
//! They are stored with the room, so they survive a restart, and each one fires exactly once: it is taken out
//! before its notice goes out. One that came due while the program was not running fires at the next tick.

use super::*;
use crate::time::{format_instant, parse_instant};

/// A wake-up needs at least this long, so that nobody uses it instead of simply going on.
const MIN_WAKE_S: u64 = 10;
/// A week.
const MAX_WAKE_S: u64 = 604_800;
/// Wake-ups one model can have pending.
const MAX_TIMERS: usize = 8;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Timer {
    id: u64,
    by: String,
    at: Millis,
    note: String,
    /// The turn that asked for it. The wake-up counts there, as if that turn had woken somebody.
    chain: u64,
    depth: u32,
    /// The request during which it was set. That one rests until then instead of ending.
    pub(super) request: Option<RequestId>,
}

impl Timer {
    pub(super) fn chain(&self) -> u64 {
        self.chain
    }
}

/// A pending wake-up, for the window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TimerView {
    pub id: u64,
    pub agent: String,
    pub at: Millis,
    pub note: String,
}

impl Room {
    pub fn timer_views(&self) -> Vec<TimerView> {
        let view = |t: &Timer| TimerView { id: t.id, agent: t.by.clone(), at: t.at, note: t.note.clone() };
        let mut timers: Vec<TimerView> = self.timers.iter().map(view).collect();
        timers.sort_by_key(|timer| (timer.at, timer.id));
        timers
    }

    /// A model sets a wake-up for itself, or cancels one of its own.
    pub(super) fn wake_me(&mut self, caller: &str, call: CallId, wanted: WakeUp) -> Result<(), String> {
        let lang = self.prompt_language(caller);
        let WakeUp { in_seconds, at, note, cancel } = wanted;
        if let Some(id) = cancel {
            let own = |t: &Timer| t.id == id && t.by == caller;
            let found = self.timers.iter().position(own).ok_or_else(|| prompt!(lang, "wake.unknown", id = id))?;
            let timer = self.timers.remove(found);
            self.rouse(timer.request);
            self.reply(call, prompt!(lang, "wake.cancelled", id = id));
            return Ok(());
        }
        let now = self.now;
        let due = match (in_seconds, at) {
            (Some(seconds), None) => now.saturating_add(seconds.saturating_mul(1000)),
            (None, Some(text)) => {
                // Without an offset it could mean any zone. The hub does not guess.
                parse_instant(&text).ok_or_else(|| prompt!(lang, "wake.bad_time", now = format_instant(now)))?
            }
            _ => return Err(prompt!(lang, "wake.one_of")),
        };
        if due < now + MIN_WAKE_S * 1000 || due > now + MAX_WAKE_S * 1000 {
            return Err(prompt!(lang, "wake.range", min = MIN_WAKE_S, now = format_instant(now)));
        }
        if self.timers.iter().filter(|t| t.by == caller).count() >= MAX_TIMERS {
            return Err(prompt!(lang, "wake.too_many", max = MAX_TIMERS));
        }
        let (chain, depth) = self.position(caller);
        let request = self.agents.get(caller).and_then(|a| a.turn.as_ref()).and_then(|t| t.request);
        self.next_timer += 1;
        let id = self.next_timer;
        self.timers.push(Timer {
            id,
            by: caller.to_owned(),
            at: due,
            note: shorten(note.trim(), EXCERPT_LIMIT),
            chain,
            depth,
            request,
        });
        let hint = match request {
            Some(request) => prompt!(lang, "wake.set_task", id = request),
            None => prompt!(lang, "wake.set"),
        };
        let body = json!({"wake": id, "at": format_instant(due), "in_seconds": (due - now) / 1000, "hint": hint});
        self.reply(call, body.to_string());
        Ok(())
    }

    /// The human cancels a wake-up. A request that only waited for it goes on, so that it does not rest forever.
    pub fn cancel_timer(&mut self, now: Millis, id: u64) -> Result<(), String> {
        self.now = now;
        let found = self.timers.iter().position(|t| t.id == id).ok_or_else(|| human!("wake.unknown"))?;
        let timer = self.timers.remove(found);
        self.record(&timer.by, Entry::Note { text: human!("wake.cancelled", id = id) });
        self.rouse(timer.request);
        self.effects.push(Effect::StateChanged);
        self.pump();
        Ok(())
    }

    /// Fires what is due, the earliest first. Returns whether there was anything.
    pub(super) fn fire_timers(&mut self) -> bool {
        let now = self.now;
        let (mut due, rest): (Vec<Timer>, Vec<Timer>) =
            std::mem::take(&mut self.timers).into_iter().partition(|t| t.at <= now);
        self.timers = rest;
        due.sort_by_key(|timer| (timer.at, timer.id));
        let any = !due.is_empty();
        for timer in due {
            let at = (timer.chain, timer.depth);
            self.wake(&timer.by, About::Timer { id: timer.id }, &timer.note, at, timer.request);
        }
        any
    }

    /// After a restart: wake-ups of agents that are no longer in the room are gone, the others stay as they were.
    pub(super) fn restore_timers(&mut self, timers: Vec<Timer>, next: u64) {
        self.timers = timers;
        self.timers.retain(|t| self.agents.contains_key(&t.by));
        self.next_timer = next.max(self.timers.iter().map(|t| t.id).max().unwrap_or(0));
    }

    pub(super) fn drop_timers_of(&mut self, name: &str) {
        self.timers.retain(|t| t.by != name);
    }
}

/// What a model asks for with `wake_me`.
pub(super) struct WakeUp {
    pub in_seconds: Option<u64>,
    pub at: Option<String>,
    pub note: String,
    pub cancel: Option<u64>,
}
