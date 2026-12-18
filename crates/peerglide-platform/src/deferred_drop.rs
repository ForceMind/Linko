//! A short-lived native copy promise backed by the verified receiver.
//! The input lease is needed only for the gesture, and is never kept alive
//! by waiting for consent, file transfer or a target application's read.
use crate::copy_drag::drag_millis;
use anyhow::{ensure, Context, Result};
#[cfg(target_os = "macos")]
use std::path::Path;
use std::{
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeferredOutcome {
    Copied,
    Cancelled,
    Unknown,
}

#[cfg(all(windows, target_env = "msvc"))]
type Content = Arc<ReceivedFile>;
#[cfg(all(windows, target_env = "msvc"))]
type VerifiedReader = Box<dyn FnMut(u64, &mut [u8]) -> Result<()> + Send>;
#[cfg(all(windows, target_env = "msvc"))]
struct ReceivedFile {
    size: u64,
    read: Mutex<VerifiedReader>,
}
#[cfg(target_os = "macos")]
type Content = Box<dyn FnOnce(&Path, &dyn Fn() -> bool) -> Result<()> + Send>;

#[derive(Default)]
struct State {
    started: bool,
    released: bool,
    accepted_until: Option<Instant>,
    cancelled: bool,
    submitted: bool,
    content: Option<Content>,
}

struct Ticket {
    state: Mutex<State>,
    changed: Condvar,
    gesture_until: Instant,
    delivery: Duration,
    check: Box<dyn Fn(u8) -> bool + Send + Sync>,
}

/// Cloneable ownership of one native copy promise. The application submits a
/// reader only after the independently accepted file is completely verified.
/// The check callback admits the initial press (0), held gesture (1), matched
/// release (2), and the independent post-drop context (4). Phases 3 and 5 are
/// native notifications, handled internally.
#[derive(Clone)]
pub struct DeferredDrop(Arc<Ticket>);

impl DeferredDrop {
    pub fn new(
        gesture: Duration,
        delivery: Duration,
        check: impl Fn(u8) -> bool + Send + Sync + 'static,
    ) -> Result<Self> {
        drag_millis(gesture)?;
        drag_millis(delivery)?;
        Ok(Self(Arc::new(Ticket {
            state: Mutex::new(State::default()),
            changed: Condvar::new(),
            gesture_until: Instant::now() + gesture,
            delivery,
            check: Box::new(check),
        })))
    }

    pub(crate) fn limits(&self) -> Result<(u32, u32)> {
        Ok((
            drag_millis(
                self.0
                    .gesture_until
                    .saturating_duration_since(Instant::now()),
            )?,
            drag_millis(self.0.delivery)?,
        ))
    }

    pub fn native_accepted(&self) -> bool {
        self.delivery_valid()
    }

    pub(crate) fn started(&self) -> bool {
        self.0
            .state
            .lock()
            .is_ok_and(|state| state.started && !state.cancelled)
    }

    pub fn cancel(&self) {
        if let Ok(mut state) = self.0.state.lock() {
            state.cancelled = true;
            state.content = None;
        }
        self.0.changed.notify_all();
    }

    pub(crate) fn native_check(&self, phase: u8) -> bool {
        if phase == 4 {
            // Native code can poll post-drop context while waiting for the
            // worker's release receipt, before accepting the OS promise.
            if !self.live_context() {
                return false;
            }
            return self.0.state.lock().is_ok_and(|state| {
                !state.cancelled
                    && Instant::now() < state.accepted_until.unwrap_or(self.0.gesture_until)
            });
        }
        let allowed = match phase {
            0..=2 => (self.0.check)(phase),
            3 => self.live_context(),
            5 => true,
            _ => false,
        };
        if !allowed {
            return false;
        }
        let Ok(mut state) = self.0.state.lock() else {
            return false;
        };
        if state.cancelled
            || state.accepted_until.is_some()
            || Instant::now() >= self.0.gesture_until
        {
            return false;
        }
        match phase {
            0 => !state.started,
            1 => !state.released,
            2 => {
                if state.started {
                    state.released = true;
                }
                state.released
            }
            3 if state.started && state.released => {
                state.accepted_until = Some(Instant::now() + self.0.delivery);
                self.0.changed.notify_all();
                true
            }
            5 if !state.released => {
                state.started = true;
                true
            }
            _ => false,
        }
    }

    fn delivery_valid(&self) -> bool {
        self.live_context()
            && self.0.state.lock().is_ok_and(|state| {
                !state.cancelled
                    && state
                        .accepted_until
                        .is_some_and(|until| Instant::now() < until)
            })
    }

    fn live_context(&self) -> bool {
        if (self.0.check)(4) {
            true
        } else {
            self.cancel();
            false
        }
    }

    fn submit(&self, content: Content) -> Result<()> {
        ensure!(self.delivery_valid(), "native drop is no longer admitted");
        let mut state = self.0.state.lock().ok().context("native drop stopped")?;
        ensure!(
            !state.cancelled
                && !state.submitted
                && state
                    .accepted_until
                    .is_some_and(|until| Instant::now() < until),
            "native drop already consumed or expired"
        );
        state.submitted = true;
        state.content = Some(content);
        self.0.changed.notify_all();
        Ok(())
    }

    #[cfg(all(windows, target_env = "msvc"))]
    pub fn complete(
        &self,
        bytes: u64,
        read: impl FnMut(u64, &mut [u8]) -> Result<()> + Send + 'static,
    ) -> Result<()> {
        ensure!(bytes <= peerglide_transfer::MAX_FILE_BYTES);
        self.submit(Arc::new(ReceivedFile {
            size: bytes,
            read: Mutex::new(Box::new(read)),
        }))
    }

    #[cfg(target_os = "macos")]
    pub fn complete(
        &self,
        write: impl FnOnce(&Path, &dyn Fn() -> bool) -> Result<()> + Send + 'static,
    ) -> Result<()> {
        self.submit(Box::new(write))
    }

    // Only the native I/O owner calls this. Revocation wakes the waiter, and
    // the independent context is refreshed while the file is being verified.
    fn wait_content<T>(
        &self,
        allowed: impl Fn() -> bool,
        acquire: impl FnOnce(&mut Content) -> T,
    ) -> Option<T> {
        loop {
            if !allowed() || !self.delivery_valid() {
                return None;
            }
            let mut state = self.0.state.lock().ok()?;
            let until = state.accepted_until?;
            if state.cancelled || Instant::now() >= until {
                return None;
            }
            if let Some(content) = state.content.as_mut() {
                return Some(acquire(content));
            }
            if state.submitted {
                return None;
            }
            let wait = until
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(25));
            drop(self.0.changed.wait_timeout(state, wait).ok()?);
        }
    }

    #[cfg(all(windows, target_env = "msvc"))]
    pub(crate) fn size(&self) -> Option<u64> {
        let size = self.wait_content(|| true, |file| file.size)?;
        self.delivery_valid().then_some(size)
    }

    #[cfg(all(windows, target_env = "msvc"))]
    pub(crate) fn read(&self, offset: u64, output: &mut [u8]) -> bool {
        let Some(content) = self.wait_content(|| true, |file| file.clone()) else {
            return false;
        };
        if output.len() > 64 * 1024
            || offset
                .checked_add(output.len() as u64)
                .is_none_or(|end| end > content.size)
            || !self.delivery_valid()
        {
            return false;
        }
        let ok = content
            .read
            .lock()
            .is_ok_and(|mut read| read(offset, output).is_ok());
        if ok && self.delivery_valid() {
            true
        } else {
            output.fill(0);
            self.cancel();
            false
        }
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn write(&self, destination: &Path, allowed: &dyn Fn() -> bool) -> bool {
        if !allowed() {
            return false;
        }
        if self.wait_content(allowed, |_| ()).is_none() {
            return false;
        }
        let Some(write) = self
            .0
            .state
            .lock()
            .ok()
            .and_then(|mut state| state.content.take())
        else {
            return false;
        };
        let permitted = || allowed() && self.delivery_valid();
        permitted() && write(destination, &permitted).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn delivery_requires_the_original_release_and_copy_then_consumes_once() -> Result<()> {
        let release = Arc::new(AtomicBool::new(false));
        let context = Arc::new(AtomicBool::new(true));
        let allowed = context.clone();
        let up = release.clone();
        let ticket = DeferredDrop::new(
            Duration::from_secs(1),
            Duration::from_secs(1),
            move |phase| {
                allowed.load(Ordering::Acquire) && (phase != 2 || up.load(Ordering::Acquire))
            },
        )?;
        #[cfg(windows)]
        let submit = || {
            ticket.complete(4, |_, output| {
                output.fill(3);
                Ok(())
            })
        };
        #[cfg(target_os = "macos")]
        let submit = || {
            ticket.complete(|_, allowed| {
                ensure!(allowed());
                Ok(())
            })
        };
        assert!(submit().is_err());
        assert!(ticket.native_check(0));
        assert!(ticket.native_check(5));
        assert!(ticket.started());
        assert!(!ticket.native_check(2));
        assert!(!ticket.native_check(3));
        release.store(true, Ordering::Release);
        assert!(ticket.native_check(2));
        assert!(ticket.native_check(3));
        assert!(ticket.native_accepted());
        assert!(!ticket.native_check(3));
        // The independent copy promise survives releasing the gesture.
        release.store(false, Ordering::Release);
        assert!(submit().is_ok());
        assert!(submit().is_err());
        #[cfg(windows)]
        {
            let mut output = [0; 4];
            assert_eq!(ticket.size(), Some(4));
            assert!(ticket.read(0, &mut output));
            assert_eq!(output, [3; 4]);
            assert!(!ticket.read(3, &mut output));
        }
        #[cfg(target_os = "macos")]
        {
            assert!(ticket.write(Path::new("fixture"), &|| true));
            assert!(!ticket.write(Path::new("fixture"), &|| true));
        }
        context.store(false, Ordering::Release);
        assert!(!ticket.native_accepted());
        context.store(true, Ordering::Release);
        assert!(!ticket.native_accepted());
        ticket.cancel();
        assert!(submit().is_err());
        Ok(())
    }

    #[test]
    fn revocation_wakes_a_copy_waiting_for_verified_content() -> Result<()> {
        let ticket = DeferredDrop::new(Duration::from_secs(2), Duration::from_secs(2), |_| true)?;
        assert!(ticket.native_check(5));
        assert!(ticket.native_check(2));
        assert!(ticket.native_check(3));
        let copy = ticket.clone();
        let reader = std::thread::spawn(move || copy.wait_content(|| true, |_| ()));
        ticket.cancel();
        assert_eq!(reader.join().unwrap(), None);
        Ok(())
    }
}
