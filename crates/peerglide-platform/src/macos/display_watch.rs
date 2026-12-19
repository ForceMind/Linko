//! Only the native receive owner can reuse a positive active-display query.
use super::{CaptureEpoch, DisplayId, Ref};
use peerglide_actions::execution::NativeFailure;
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_millis(32);
const BEGIN: u32 = 1;
const CHANGING: u64 = 1;
static REVISION: AtomicU64 = AtomicU64::new(0);
static REMOVE_FAILED: AtomicBool = AtomicBool::new(false);

type Callback = extern "C" fn(u32, u32, Ref);
#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGDisplayRegisterReconfigurationCallback(callback: Callback, context: Ref) -> i32;
    fn CGDisplayRemoveReconfigurationCallback(callback: Callback, context: Ref) -> i32;
}

fn advance(old: u64, target: bool, flags: u32) -> u64 {
    // Every notification invalidates every saved sample. Only an end notice
    // for the selected display can clear its pending configuration change.
    let pending = if target {
        u64::from(flags & BEGIN != 0)
    } else {
        old & CHANGING
    };
    (old & !CHANGING).wrapping_add(2) | pending
}

extern "C" fn changed(display: u32, flags: u32, context: Ref) {
    // No pointer dereference, allocation, locking, I/O or CoreGraphics calls.
    let target = display as usize == context as usize;
    let mut old = REVISION.load(Ordering::Acquire);
    while let Err(value) = REVISION.compare_exchange_weak(
        old,
        advance(old, target, flags),
        Ordering::AcqRel,
        Ordering::Acquire,
    ) {
        old = value;
    }
}

#[derive(Clone, Copy)]
pub(super) struct Sample {
    id: DisplayId,
    epoch: CaptureEpoch,
    revision: u64,
    checked: Instant,
    pub(super) reused: bool,
}

impl Sample {
    fn select(
        previous: Option<Self>,
        id: DisplayId,
        epoch: CaptureEpoch,
        revision: u64,
        now: Instant,
    ) -> Result<Self, NativeFailure> {
        if revision & CHANGING != 0 {
            return Err(NativeFailure::TargetLost);
        }
        let hit =
            previous.filter(|old| old.id == id && old.epoch == epoch && old.fresh(revision, now));
        Ok(Self {
            id,
            epoch,
            revision,
            checked: hit.map_or(now, |old| old.checked),
            reused: hit.is_some(),
        })
    }

    fn fresh(self, revision: u64, now: Instant) -> bool {
        self.revision == revision
            && now
                .checked_duration_since(self.checked)
                .is_some_and(|age| age < LIMIT)
    }

    pub(super) fn unchanged(self) -> bool {
        self.revision == REVISION.load(Ordering::Acquire)
    }

    pub(super) fn expired(self) -> bool {
        self.reused && !self.fresh(self.revision, Instant::now())
    }
}

pub(crate) struct DisplayWatch {
    id: DisplayId,
    previous: Cell<Option<Sample>>,
}

impl DisplayWatch {
    pub(super) fn register(id: DisplayId) -> Option<Self> {
        if REMOVE_FAILED.load(Ordering::Acquire) {
            return None;
        }
        let context = u32::try_from(id.0).ok()? as usize as Ref;
        // The capture reservation serializes registrations. A callback never
        // owns or accesses the lifetime of the capture thread or its gate.
        REVISION.store(0, Ordering::Release);
        let status = unsafe { CGDisplayRegisterReconfigurationCallback(changed, context) };
        Self::registered(id, status)
    }

    fn registered(id: DisplayId, status: i32) -> Option<Self> {
        (status == 0).then(|| Self {
            id,
            previous: Cell::new(None),
        })
    }

    pub(crate) fn clear(&self) {
        self.previous.set(None);
    }

    pub(super) fn begin(
        &self,
        id: DisplayId,
        epoch: CaptureEpoch,
    ) -> Result<Sample, NativeFailure> {
        let previous = self.previous.take();
        if self.id != id {
            return Err(NativeFailure::TargetLost);
        }
        Sample::select(
            previous,
            self.id,
            epoch,
            REVISION.load(Ordering::Acquire),
            Instant::now(),
        )
    }

    pub(super) fn remember(&self, sample: Sample) {
        // A hit never moves the timestamp. Failed posts never repopulate it.
        self.previous.set(Some(sample));
    }
}

impl Drop for DisplayWatch {
    fn drop(&mut self) {
        let context = self.id.0 as usize as Ref;
        if unsafe { CGDisplayRemoveReconfigurationCallback(changed, context) } != 0 {
            REMOVE_FAILED.store(true, Ordering::Release);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: DisplayId = DisplayId(7);
    const OWNER: CaptureEpoch = CaptureEpoch {
        instance: 1,
        generation: 2,
    };

    #[test]
    fn reuse_never_slides_across_time_display_or_owner() {
        let now = Instant::now();
        let first = Sample::select(None, ID, OWNER, 0, now).unwrap();
        assert!(!first.reused);
        let later = now + Duration::from_millis(31);
        let hit = Sample::select(Some(first), ID, OWNER, 0, later).unwrap();
        assert!(hit.reused);
        assert!(!hit.fresh(advance(0, false, BEGIN), later));
        assert!(!hit.fresh(0, now + LIMIT));
        let next = CaptureEpoch {
            generation: 3,
            ..OWNER
        };
        for (id, owner, at) in [
            (ID, next, later),
            (DisplayId(8), OWNER, later),
            (ID, OWNER, now + LIMIT),
        ] {
            let sample = Sample::select(Some(hit), id, owner, 0, at).unwrap();
            assert!(!sample.reused);
        }
        assert!(DisplayWatch::registered(ID, 1000).is_none());
    }

    #[test]
    fn reconfiguration_invalidates_even_if_geometry_returns_to_normal() {
        let now = Instant::now();
        let prior = Sample::select(None, ID, OWNER, 0, now).unwrap();
        let begin = advance(0, true, BEGIN);
        let pending = advance(advance(begin, true, BEGIN), false, 0);
        assert!(Sample::select(Some(prior), ID, OWNER, pending, now).is_err());
        let done = advance(pending, true, 0);
        assert!(!prior.fresh(done, now));
        let after = Sample::select(Some(prior), ID, OWNER, done, now).unwrap();
        assert!(!after.reused);
    }
}
