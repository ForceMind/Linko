//! Main-thread AppKit ownership for authenticated Mac source sessions.
use crate::{now_ms, CaptureCommit, CaptureCommitToken, CaptureEpoch, CaptureGate};
use anyhow::{anyhow, ensure, Result};
use std::cell::{Cell, RefCell};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

extern "C" {
    fn linko_mac_cursor_begin(generation: u64, budget_ms: u32) -> bool;
    fn linko_mac_cursor_ready(generation: u64) -> bool;
    fn linko_mac_cursor_release(generation: u64) -> bool;
    fn linko_mac_cursor_prepare_appkit();
    fn linko_mac_cursor_pump();
}

thread_local! {
    static HOST: RefCell<Option<Host>> = const { RefCell::new(None) };
    static GENERATION: Cell<u64> = const { Cell::new(0) };
}

#[derive(Clone, Copy)]
enum Phase {
    Requested,
    Ready,
    Active(CaptureEpoch),
    Rejected,
    Recovering,
}

struct Job {
    gate: CaptureGate,
    token: CaptureCommitToken,
    deadline: u64,
    generation: u64,
    phase: Phase,
}

impl Job {
    fn belongs_to(&self, gate: &CaptureGate) -> bool {
        Arc::ptr_eq(&self.gate.0, &gate.0)
    }

    fn pending(&self) -> bool {
        now_ms() < self.deadline && self.gate.commit_pending(self.token)
    }

    fn release(&mut self) -> bool {
        if matches!(self.phase, Phase::Requested | Phase::Rejected) {
            return true;
        }
        // SAFETY: the host only exists on the Mac worker main thread.
        if unsafe { linko_mac_cursor_release(self.generation) } {
            self.phase = Phase::Rejected;
            true
        } else {
            self.phase = Phase::Recovering;
            false
        }
    }

    fn ready(&self) -> bool {
        // SAFETY: called only from the installing main thread.
        unsafe { linko_mac_cursor_ready(self.generation) }
    }

    fn tick(&mut self) {
        match self.phase {
            Phase::Requested if self.pending() => {
                let budget = self.deadline.saturating_sub(now_ms()).min(450) as u32;
                // SAFETY: the installing main thread owns all native resources.
                let ready = unsafe { linko_mac_cursor_begin(self.generation, budget) };
                self.phase = Phase::Ready;
                if !ready || !self.pending() {
                    self.release();
                }
            }
            Phase::Requested => self.phase = Phase::Rejected,
            Phase::Ready if !self.pending() || !self.ready() => {
                self.release();
            }
            Phase::Active(epoch) if self.gate.remote_live() != Some(epoch) || !self.ready() => {
                if self.gate.source_commit_current(epoch) {
                    self.gate.disable();
                }
                self.release();
            }
            Phase::Recovering => {
                self.release();
            }
            _ => {}
        }
    }
}

#[derive(Default)]
struct Host {
    job: Option<Job>,
}

struct HostGuard(std::marker::PhantomData<std::rc::Rc<()>>);

impl Drop for HostGuard {
    fn drop(&mut self) {
        HOST.with_borrow_mut(|slot| {
            if let Some(mut host) = slot.take() {
                if let Some(job) = host.job.as_mut() {
                    job.gate.disable();
                    if !job.release() {
                        eprintln!("Mac cursor ownership is still unconfirmed at worker exit");
                    }
                }
            }
        });
    }
}

pub async fn run(operation: impl Future<Output = Result<()>>) -> Result<()> {
    ensure!(
        objc2::MainThreadMarker::new().is_some(),
        "Mac cursor host needs the worker main thread"
    );
    HOST.with_borrow_mut(|slot| {
        ensure!(slot.is_none(), "Mac cursor host already installed");
        *slot = Some(Host::default());
        Ok(())
    })?;
    let guard = HostGuard(std::marker::PhantomData);
    // SAFETY: the worker main thread was checked above. A failed warmup
    // leaves the normal grant-time capability and foreground checks in place.
    unsafe { linko_mac_cursor_prepare_appkit() };
    let result = tokio::select! {
        result = operation => result,
        () = pump() => unreachable!("the cursor pump runs until the session returns"),
    };
    let cleanup = HOST.with_borrow_mut(|slot| {
        if let Some(job) = slot.as_mut().and_then(|host| host.job.as_mut()) {
            job.gate.disable();
            ensure!(job.release(), "Mac cursor ownership was not restored");
        }
        Ok(())
    });
    drop(guard);
    result.and(cleanup)
}

async fn pump() {
    loop {
        let busy = HOST.with_borrow_mut(|slot| {
            let Some(job) = slot.as_mut().and_then(|host| host.job.as_mut()) else {
                return false;
            };
            job.tick();
            // SAFETY: no additional capture hook is installed, and the call
            // drains at most one event without waiting.
            unsafe { linko_mac_cursor_pump() };
            !matches!(job.phase, Phase::Rejected)
        });
        tokio::time::sleep(Duration::from_millis(if busy { 10 } else { 25 })).await;
    }
}

pub(super) fn installed() -> bool {
    HOST.with_borrow(Option::is_some)
}

pub(super) fn prepare(
    gate: &CaptureGate,
    token: CaptureCommitToken,
    deadline: u64,
) -> Result<Option<CaptureCommit>> {
    HOST.with_borrow_mut(|slot| {
        // Raw platform fixtures exercise the existing tap in isolation. Every
        // native worker entry installs the host before creating its session.
        let Some(host) = slot.as_mut() else {
            return Ok(None);
        };
        if !gate.commit_pending(token) || now_ms() >= deadline {
            return Ok(Some(CaptureCommit::Cancelled));
        }
        if let Some(job) = host.job.as_mut() {
            if job.belongs_to(gate) && job.token == token {
                return Ok(match job.phase {
                    Phase::Requested => Some(CaptureCommit::Retry),
                    Phase::Ready if job.ready() => None,
                    _ => Some(CaptureCommit::Cancelled),
                });
            }
            if matches!(job.phase, Phase::Active(_)) || !job.release() {
                return Ok(Some(CaptureCommit::Cancelled));
            }
        }
        let generation = GENERATION.with(|counter| {
            let next = counter
                .get()
                .checked_add(1)
                .ok_or_else(|| anyhow!("Mac cursor generation exhausted"))?;
            counter.set(next);
            Ok::<_, anyhow::Error>(next)
        })?;
        host.job = Some(Job {
            gate: gate.clone(),
            token,
            deadline,
            generation,
            phase: Phase::Requested,
        });
        Ok(Some(CaptureCommit::Retry))
    })
}

pub(super) fn committed(gate: &CaptureGate, token: CaptureCommitToken, epoch: CaptureEpoch) {
    HOST.with_borrow_mut(|slot| {
        if let Some(job) = slot.as_mut().and_then(|host| host.job.as_mut()) {
            if job.belongs_to(gate) && job.token == token && matches!(job.phase, Phase::Ready) {
                job.phase = Phase::Active(epoch);
            }
        }
    });
}

pub(super) fn source_cursor_hidden_at(gate: &CaptureGate, epoch: CaptureEpoch) -> bool {
    HOST.with_borrow(|slot| {
        let Some(job) = slot.as_ref().and_then(|host| host.job.as_ref()) else {
            return false;
        };
        job.belongs_to(gate)
            && matches!(job.phase, Phase::Active(active) if active == epoch)
            && gate.remote_live() == Some(epoch)
            && job.ready()
            && gate.remote_live() == Some(epoch)
    })
}

pub(super) fn release(gate: &CaptureGate, pending_only: bool) -> Result<()> {
    HOST.with_borrow_mut(|slot| {
        if let Some(job) = slot.as_mut().and_then(|host| host.job.as_mut()) {
            if job.belongs_to(gate) && (!pending_only || !matches!(job.phase, Phase::Active(_))) {
                ensure!(job.release(), "Mac cursor ownership was not restored");
            }
        }
        Ok(())
    })
}
