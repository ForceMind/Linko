//! A blocked WindowServer query must not own the event tap or a post permit.
use super::{CGDisplayBounds, CGDisplayIsActive, CGDisplayRotation, Rect};
use peerglide_actions::execution::NativeFailure;
use std::sync::{mpsc, Arc, OnceLock, Weak};
use std::time::Duration;

type Answer = Result<(Rect, f64), NativeFailure>;
type Reply = mpsc::SyncSender<Answer>;
type Job = (Query, Weak<Reply>);

// One reader for the process, even if capture restarts while a call is stuck.
// Only one successor can wait, and its unique reply slot dies with the caller.
static READER: OnceLock<Option<mpsc::SyncSender<Job>>> = OnceLock::new();

fn start() -> Option<mpsc::SyncSender<Job>> {
    let (tx, rx) = mpsc::sync_channel::<Job>(1);
    std::thread::Builder::new()
        .name("linko-display-query".into())
        .spawn(move || {
            for (query, reply) in rx {
                if reply.strong_count() == 0 {
                    continue;
                }
                let answer = query.read();
                if let Some(reply) = reply.upgrade() {
                    let _ = reply.try_send(answer);
                }
            }
        })
        .ok()?;
    Some(tx)
}

pub(super) struct Query {
    id: u32,
    reuse_active: bool,
    #[cfg(test)]
    probe: Option<Arc<crate::mouse_handoff_probe::Probe>>,
}

impl Query {
    pub(super) fn new(id: u32, reuse_active: bool) -> Self {
        Self {
            id,
            reuse_active,
            #[cfg(test)]
            probe: super::STATE
                .with_borrow(|s| s.as_ref()?.gate.0.mouse_handoff_probe.get().cloned()),
        }
    }

    pub(super) fn read(self) -> Answer {
        #[cfg(test)]
        let probe = self.probe.as_deref();
        #[cfg(test)]
        if let Some(p) = probe {
            use std::sync::atomic::Ordering;
            if p.hold_query.load(Ordering::Acquire) {
                p.query_waiting.store(true, Ordering::Release);
                let start = std::time::Instant::now();
                while p.hold_query.load(Ordering::Acquire)
                    && start.elapsed() < Duration::from_secs(2)
                {
                    std::thread::sleep(Duration::from_millis(1));
                }
                p.query_waiting.store(false, Ordering::Release);
            }
        }
        // SAFETY: only scalar display IDs cross the thread boundary. These
        // queries neither create input events nor access the capture owner.
        unsafe {
            if !self.reuse_active {
                #[cfg(test)]
                let active = super::timed_display_call(probe, 0, || CGDisplayIsActive(self.id));
                #[cfg(not(test))]
                let active = CGDisplayIsActive(self.id);
                if active == 0 {
                    return Err(NativeFailure::TargetLost);
                }
            }
            #[cfg(test)]
            let answer = (
                super::timed_display_call(probe, 1, || CGDisplayBounds(self.id)),
                super::timed_display_call(probe, 2, || CGDisplayRotation(self.id)),
            );
            #[cfg(not(test))]
            let answer = (CGDisplayBounds(self.id), CGDisplayRotation(self.id));
            Ok(answer)
        }
    }

    pub(super) fn wait(self, current: &mut impl FnMut() -> bool) -> Answer {
        let failure = NativeFailure::BeforeSubmission;
        let reader = READER.get_or_init(start).as_ref().ok_or(failure)?;
        let (tx, rx) = mpsc::sync_channel(1);
        let reply = Arc::new(tx);
        let mut pending = Some((self, Arc::downgrade(&reply)));
        loop {
            if !current() {
                return Err(failure);
            }
            if let Some(job) = pending.take() {
                match reader.try_send(job) {
                    Ok(()) => {}
                    Err(mpsc::TrySendError::Full(job)) => pending = Some(job),
                    Err(mpsc::TrySendError::Disconnected(_)) => return Err(failure),
                }
            }
            match rx.recv_timeout(Duration::from_millis(2)) {
                Ok(result) => return result,
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(failure),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            // Service the existing tap without recursively pumping commands.
            // No STATE borrow or modifier lock is held during callbacks.
            unsafe {
                use super::{kCFRunLoopDefaultMode, CFRunLoopRunInMode, STATE};
                let status = CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.0, true);
                if matches!(status, 1 | 2) {
                    if let Some(gate) = STATE.with_borrow(|s| s.as_ref().map(|s| s.gate.clone())) {
                        gate.source_lost();
                    }
                    return Err(failure);
                }
                STATE.with_borrow_mut(|s| {
                    if let Some(s) = s {
                        s.tx.notify_after_callbacks();
                    }
                });
            }
        }
    }
}
