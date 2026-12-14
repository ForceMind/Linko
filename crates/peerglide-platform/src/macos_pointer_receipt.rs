//! Observation of pointer events at the existing macOS event tap.
use crate::CaptureEpoch;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

const PREFIX: u64 = 0x4c4b_5052_0000_0000;
static NEXT: AtomicU32 = AtomicU32::new(1);

pub(super) struct Probe {
    pid: i64,
    generation: AtomicU64,
    // The low bit says whether the tap observed this exact ordinal.
    signal: AtomicU64,
}

#[derive(Clone, Copy)]
pub(super) struct Receipt {
    epoch: CaptureEpoch,
    pub(super) ordinal: u32,
}

impl Probe {
    pub(super) fn new() -> Self {
        Self {
            pid: i64::from(std::process::id()),
            generation: AtomicU64::new(0),
            signal: AtomicU64::new(0),
        }
    }

    pub(super) fn open(&self, epoch: CaptureEpoch) {
        self.signal.store(0, Ordering::Release);
        self.generation.store(epoch.generation, Ordering::Release);
    }

    pub(super) fn publish(&self, epoch: CaptureEpoch) -> Option<i64> {
        if self.generation.load(Ordering::Acquire) != epoch.generation {
            return None;
        }
        let mut ordinal = NEXT.load(Ordering::Relaxed);
        loop {
            let next = ordinal.checked_add(1)?;
            match NEXT.compare_exchange_weak(ordinal, next, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => break,
                Err(observed) => ordinal = observed,
            }
        }
        self.signal
            .store(u64::from(ordinal) << 1, Ordering::Release);
        Some((PREFIX | u64::from(ordinal)) as i64)
    }

    pub(super) fn latest(&self, epoch: CaptureEpoch) -> Option<Receipt> {
        if self.generation.load(Ordering::Acquire) != epoch.generation {
            return None;
        }
        let ordinal = (self.signal.load(Ordering::Acquire) >> 1) as u32;
        (ordinal != 0).then_some(Receipt { epoch, ordinal })
    }

    pub(super) fn observed(&self, receipt: Receipt) -> bool {
        self.generation.load(Ordering::Acquire) == receipt.epoch.generation
            && self.signal.load(Ordering::Acquire) == ((u64::from(receipt.ordinal) << 1) | 1)
    }

    pub(super) fn observe(&self, epoch: CaptureEpoch, pid: i64, ordinal: u32) {
        if pid == self.pid && self.generation.load(Ordering::Acquire) == epoch.generation {
            let pending = u64::from(ordinal) << 1;
            let _ = self.signal.compare_exchange(
                pending,
                pending | 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
        }
    }
}

pub(super) fn ordinal(tag: i64) -> Option<u32> {
    let tag = tag as u64;
    let ordinal = tag as u32;
    (tag & !u64::from(u32::MAX) == PREFIX && ordinal != 0).then_some(ordinal)
}

#[test]
fn older_foreign_and_unobserved_events_cannot_confirm_the_current_pointer() {
    let probe = Probe::new();
    let first = CaptureEpoch {
        instance: 1,
        generation: 2,
    };
    let fresh = CaptureEpoch {
        generation: 3,
        ..first
    };
    probe.open(first);
    assert!(probe.latest(first).is_none());
    let older = ordinal(probe.publish(first).unwrap()).unwrap();
    let current = ordinal(probe.publish(first).unwrap()).unwrap();
    let receipt = probe.latest(first).unwrap();
    probe.observe(first, probe.pid, older);
    probe.observe(first, probe.pid + 1, current);
    assert!(!probe.observed(receipt));
    probe.observe(first, probe.pid, current);
    assert!(probe.observed(receipt));

    probe.open(fresh);
    assert!(probe.latest(fresh).is_none());
    let new = ordinal(probe.publish(fresh).unwrap()).unwrap();
    let new_receipt = probe.latest(fresh).unwrap();
    probe.observe(first, probe.pid, new);
    probe.observe(fresh, probe.pid, current);
    assert!(!probe.observed(receipt));
    assert!(!probe.observed(new_receipt));
    probe.observe(fresh, probe.pid, new);
    assert!(probe.observed(new_receipt));
}
