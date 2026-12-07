//! Bounded receive-side key ownership for one authorized input epoch.
use crate::CaptureEpoch;
use std::collections::VecDeque;

pub(crate) type Keys = [u64; 4];

pub(crate) fn held(keys: &Keys, usage: u16) -> bool {
    keys[usize::from(usage / 64)] & (1 << (usage % 64)) != 0
}

fn set(keys: &mut Keys, usage: u16, down: bool) {
    let word = &mut keys[usize::from(usage / 64)];
    let bit = 1 << (usage % 64);
    if down {
        *word |= bit;
    } else {
        *word &= !bit;
    }
}

#[derive(Clone, Copy)]
pub(crate) struct LocalKey {
    pub epoch: CaptureEpoch,
    pub usage: u16,
    pub down: bool,
}

const CAPACITY: usize = 128;

/// Callback-only enqueue. Every accepted fresh Down reserves its future Up.
pub(super) struct LocalKeyQueue {
    pending: VecDeque<LocalKey>,
    held: usize,
}

impl LocalKeyQueue {
    pub(super) fn new() -> Self {
        Self {
            pending: VecDeque::with_capacity(CAPACITY),
            held: 0,
        }
    }

    pub(super) fn down(&mut self, event: LocalKey, fresh: bool) -> bool {
        if self.pending.len() + self.held + usize::from(fresh) >= CAPACITY {
            return false;
        }
        self.held += usize::from(fresh);
        self.pending.push_back(event);
        true
    }

    pub(super) fn up(&mut self, event: LocalKey) {
        self.held -= 1;
        self.pending.push_back(event);
    }

    pub(super) fn pop(&mut self) -> Option<LocalKey> {
        self.pending.pop_front()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    pub(super) fn transferred(&mut self) {
        self.pending.clear();
        self.held = 0;
    }
}

#[derive(Default)]
pub(crate) struct KeyOwners {
    local: Keys,
    remote: Keys,
}

impl KeyOwners {
    pub(crate) fn local(&self) -> &Keys {
        &self.local
    }

    pub(crate) fn remote_held(&self, usage: u16) -> bool {
        held(&self.remote, usage)
    }

    /// True means the single native owner should submit this transition.
    pub(crate) fn transition(&mut self, local: bool, usage: u16, down: bool) -> bool {
        let (source, other) = if local {
            (&mut self.local, &self.remote)
        } else {
            (&mut self.remote, &self.local)
        };
        let owned = held(source, usage);
        let other_held = held(other, usage);
        set(source, usage, down);
        if down {
            // Preserve typematic repeats from the same source. A second
            // source's initial Down adds ownership without a duplicate edge.
            owned || !other_held
        } else {
            owned && !other_held
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_release_orders_keep_one_visible_modifier_until_last_up() {
        for first in [true, false] {
            let mut keys = KeyOwners::default();
            assert!(keys.transition(first, 0xe1, true));
            assert!(!keys.transition(!first, 0xe1, true));
            assert!(!keys.transition(first, 0xe1, false));
            assert!(keys.transition(!first, 0xe1, false));
            assert!(!keys.transition(!first, 0xe1, false));
        }
    }

    #[test]
    fn every_consumed_down_has_room_for_its_up_under_repeat_pressure() {
        let mut queue = LocalKeyQueue::new();
        let down = LocalKey {
            epoch: CaptureEpoch {
                instance: 1,
                generation: 1,
            },
            usage: 4,
            down: true,
        };
        assert!(queue.down(down, true));
        for _ in 1..CAPACITY - 1 {
            assert!(queue.down(down, false));
        }
        assert!(!queue.down(down, false));
        queue.up(LocalKey {
            down: false,
            ..down
        });
        for _ in 0..CAPACITY - 1 {
            assert!(queue.pop().unwrap().down);
        }
        assert!(!queue.pop().unwrap().down);
        assert!(queue.is_empty());
        queue.transferred();
        assert!(queue.down(down, true));
    }
}
