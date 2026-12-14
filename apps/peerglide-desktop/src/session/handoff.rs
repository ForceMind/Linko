//! The authenticated v5 input stream owns one of these per connection.
//! Requests are scoped to the live direction and lease. Never reuse after reconnect.
use super::{platform, Message, Motion};
use anyhow::{ensure, Result};

const IDLE: u64 = 500;
const WAIT: u64 = 750;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Phase {
    #[default]
    Remote,
    Requesting,
    Sealing,
    Local,
    Returning,
    Ready,
}

#[derive(Default)]
pub(super) struct Handoff {
    phase: Phase,
    lease: u64,
    request: u64,
    attempt: u64,
    deadline: u64,
    last_remote: u64,
    last_local: u64,
    next_return: u64,
    delta: (f64, f64),
}

impl Handoff {
    pub(super) fn begin(&mut self, lease: u64, now: u64) {
        *self = Self {
            lease,
            last_remote: now,
            last_local: now,
            ..Self::default()
        };
    }

    fn transition(&mut self, phase: Phase, now: u64) {
        self.phase = phase;
        self.deadline = match phase {
            Phase::Remote | Phase::Local => 0,
            _ => now.saturating_add(WAIT),
        };
    }

    pub(super) fn expired(&self, now: u64) -> bool {
        self.deadline != 0 && now >= self.deadline
    }

    pub(super) fn sealed(&self) -> bool {
        !matches!(self.phase, Phase::Remote | Phase::Requesting)
    }

    pub(super) fn moved(&mut self, now: u64) {
        self.last_remote = now;
    }

    pub(super) fn candidate(&mut self, activity: u64, dragging: bool) -> Option<Message> {
        if activity <= self.last_local {
            return None;
        }
        self.last_local = activity;
        if self.phase != Phase::Remote
            || dragging
            || activity.saturating_sub(self.last_remote) < IDLE
        {
            return None;
        }
        self.request = self.request.checked_add(1)?;
        self.transition(Phase::Requesting, activity);
        Some(Message::PointerStop {
            lease: self.lease,
            request: self.request,
        })
    }

    pub(super) fn stop(
        &mut self,
        request: u64,
        now: u64,
        activity: u64,
        busy: bool,
    ) -> Option<Message> {
        if self.phase != Phase::Remote || request <= self.request {
            return None;
        }
        self.request = request;
        let accepted = !busy && now.saturating_sub(activity.max(self.last_remote)) >= IDLE;
        if accepted {
            self.transition(Phase::Sealing, now);
        }
        Some(Message::PointerStopped {
            lease: self.lease,
            request,
            accepted,
        })
    }

    pub(super) fn receipt(&mut self, request: u64, accepted: bool, now: u64) -> bool {
        if self.phase != Phase::Requesting || request != self.request || self.expired(now) {
            return false;
        }
        if !accepted {
            self.transition(Phase::Remote, now);
            return false;
        }
        self.transition(Phase::Sealing, now);
        true
    }

    pub(super) fn local(&mut self, request: u64, now: u64) -> bool {
        if self.phase != Phase::Sealing || request != self.request || self.expired(now) {
            return false;
        }
        self.last_local = now;
        self.next_return = now.saturating_add(IDLE);
        self.transition(Phase::Local, now);
        true
    }

    pub(super) fn ask_return(&mut self, dx: f64, dy: f64, now: u64) -> Option<Message> {
        if self.phase != Phase::Local || now < self.next_return {
            return None;
        }
        self.delta = (dx, dy);
        self.attempt = self.attempt.checked_add(1)?;
        self.transition(Phase::Returning, now);
        Some(Message::PointerReturn {
            lease: self.lease,
            request: self.request,
            attempt: self.attempt,
        })
    }

    pub(super) fn respond(
        &mut self,
        request: u64,
        attempt: u64,
        now: u64,
        activity: u64,
        anchor: impl FnOnce() -> Result<Option<[f64; 2]>>,
    ) -> Result<Option<Message>> {
        if self.phase != Phase::Local || request != self.request || attempt <= self.attempt {
            return Ok(None);
        }
        self.attempt = attempt;
        let position = if now.saturating_sub(activity.max(self.last_local)) >= IDLE {
            anchor()?
        } else {
            None
        };
        if position.is_some() {
            self.transition(Phase::Ready, now);
        }
        Ok(Some(Message::PointerReady {
            lease: self.lease,
            request,
            attempt,
            position,
        }))
    }

    pub(super) fn ready(
        &mut self,
        request: u64,
        attempt: u64,
        position: Option<[f64; 2]>,
        now: u64,
    ) -> Result<Option<(f64, f64)>> {
        if self.phase != Phase::Returning
            || request != self.request
            || attempt != self.attempt
            || self.expired(now)
        {
            return Ok(None);
        }
        let Some(point) = position else {
            self.next_return = now.saturating_add(80);
            self.transition(Phase::Local, now);
            return Ok(None);
        };
        ensure!(point.iter().all(|x| (0.0..=1.0).contains(x)));
        self.last_remote = now;
        self.transition(Phase::Remote, now);
        Ok(Some(self.delta))
    }

    pub(super) fn resume(&mut self, request: u64, attempt: u64, cursor: Motion, now: u64) -> bool {
        if self.phase != Phase::Ready
            || self.expired(now)
            || cursor.lease != self.lease
            || !cursor.valid()
            || request != self.request
            || attempt != self.attempt
        {
            return false;
        }
        self.last_remote = now;
        self.transition(Phase::Remote, now);
        true
    }
}

pub(super) fn anchor(bounds: Option<platform::display_layout::Bounds>) -> Result<[f64; 2]> {
    let bounds = bounds.ok_or_else(|| anyhow::anyhow!("missing receive display"))?;
    let [x, y] = platform::cursor_position().ok_or_else(|| anyhow::anyhow!("missing cursor"))?;
    let point = [
        (x - bounds.left) / (bounds.right - bounds.left - 1.0),
        (y - bounds.top) / (bounds.bottom - bounds.top - 1.0),
    ];
    ensure!(point.iter().all(|x| (0.0..=1.0).contains(x)));
    Ok(point)
}
