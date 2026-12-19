//! Finite, epoch-bound KVM receive service for the existing Native loop.
//! No hooks, G1, wire commands, logging or OS calls are installed by this module.
//! Only Engine/Backend submit effects; callbacks use precloned Control atomics.
use crate::CaptureEpoch;
use peerglide_actions::execution::NativeFailure;
use peerglide_protocol::Input;
use std::{fmt, time::Duration};

pub const COMMAND_TIMEOUT: Duration = Duration::from_millis(250);
#[derive(Clone, Copy)]
pub struct ReceivePoint {
    pub x: f64,
    pub y: f64,
}
impl ReceivePoint {
    pub(crate) fn valid(self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && (0.0..=1.0).contains(&self.x)
            && (0.0..=1.0).contains(&self.y)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReceiveAck {
    /// SDK submission, or an accepted release request. Never an OS/app receipt.
    /// For release this does NOT mean Receiving protection was removed.
    Submitted,
    /// Owned cleanup requests completed, consumed modifiers are up, and the
    /// matching epoch's Receiving protection has actually been removed.
    Retired,
    RecoveryRequired,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReceiveSnapshot {
    Active,
    Draining,
    Retired,
    RecoveryRequired,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReceiveError {
    Invalid,
    Busy,
    PointerStopped,
    QueueFull,
    Closed,
    Stale,
    Timeout,
    Native(NativeFailure),
}
impl fmt::Display for ReceiveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Native(failure) => write!(f, "native receive submission failed: {failure:?}"),
            other => write!(f, "native receive service: {other:?}"),
        }
    }
}
impl std::error::Error for ReceiveError {}

// The production Engine only exists where there is a Native loop. Tests use
// this same implementation with injected backends on every CI platform.
#[cfg(any(windows, target_os = "macos", test))]
mod implementation {
    use super::*;
    #[cfg(any(windows, target_os = "macos"))]
    use crate::input_diagnostics::{InputDiagnostics, ReceiveCommand};
    use crate::now_ms;
    use crate::shared_keyboard::{self, KeyOwners, Keys, LocalKey};
    use std::{
        cell::Cell,
        marker::PhantomData,
        sync::{
            atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering},
            mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError},
            Arc,
        },
    };
    use tokio::sync::{oneshot, watch};
    const COMMAND_MS: u64 = 250;
    const WATCHDOG_MS: u64 = 1000;
    const BUDGET: usize = 32;
    const RETRIES: u8 = 3;
    const FENCE_MS: u64 = 1000;
    const IDLE: u8 = 0;
    const ACTIVE: u8 = 1;
    const DRAINING: u8 = 2;
    const FAILED: u8 = 3;
    const FORCED: u8 = 4;

    type Wake = Arc<dyn Fn() + Send + Sync>;

    struct Shared {
        phase: AtomicU8,
        instance: AtomicU64,
        generation: AtomicU64,
        pointer_stopped: AtomicU64,
        admission_request: AtomicU64,
        retired_through: AtomicU64,
        recovery: AtomicU64,
        force: AtomicU64,
        cancelled_through: AtomicU64,
        capture_admission: Option<Arc<AtomicU64>>,
        stop: AtomicBool,
        required: AtomicBool,
    }
    impl Shared {
        fn new(capture_admission: Option<Arc<AtomicU64>>) -> Self {
            Self {
                phase: AtomicU8::new(IDLE),
                instance: AtomicU64::new(0),
                generation: AtomicU64::new(0),
                pointer_stopped: AtomicU64::new(0),
                admission_request: AtomicU64::new(0),
                retired_through: AtomicU64::new(0),
                recovery: AtomicU64::new(0),
                force: AtomicU64::new(0),
                cancelled_through: AtomicU64::new(0),
                capture_admission,
                stop: AtomicBool::new(false),
                required: AtomicBool::new(false),
            }
        }
        fn scope(&self, epoch: CaptureEpoch) -> bool {
            epoch.instance != 0
                && epoch.generation != 0
                && self.instance.load(Ordering::Acquire) == epoch.instance
        }
        fn exact(&self, epoch: CaptureEpoch) -> bool {
            self.scope(epoch) && self.generation.load(Ordering::Acquire) == epoch.generation
        }
        fn snapshot(&self, epoch: CaptureEpoch) -> ReceiveSnapshot {
            if !self.scope(epoch) {
                return ReceiveSnapshot::RecoveryRequired;
            }
            if epoch.generation <= self.retired_through.load(Ordering::Acquire) {
                return ReceiveSnapshot::Retired;
            }
            if !self.exact(epoch) || self.required.load(Ordering::Acquire) {
                return ReceiveSnapshot::RecoveryRequired;
            }
            let phase = self.phase.load(Ordering::Acquire);
            match phase {
                ACTIVE
                    if !self.stop.load(Ordering::Acquire)
                        && self.recovery.load(Ordering::Acquire) < epoch.generation =>
                {
                    if self.phase.load(Ordering::Acquire) == phase && self.exact(epoch) {
                        ReceiveSnapshot::Active
                    } else {
                        ReceiveSnapshot::Draining
                    }
                }
                ACTIVE | DRAINING => ReceiveSnapshot::Draining,
                _ => ReceiveSnapshot::RecoveryRequired,
            }
        }
    }

    /// Obtain clones outside callbacks. request_* perform only atomics. wake_loop
    /// must be called outside callbacks; the callback already runs on the Native loop.
    #[derive(Clone)]
    pub struct ReceiveControl {
        shared: Arc<Shared>,
        wake: Wake,
    }
    impl ReceiveControl {
        pub fn snapshot(&self, epoch: CaptureEpoch) -> ReceiveSnapshot {
            self.shared.snapshot(epoch)
        }
        pub(crate) fn pointer_stopped(&self, epoch: CaptureEpoch) -> bool {
            self.shared.pointer_stopped.load(Ordering::Acquire) == epoch.generation
                && self.snapshot(epoch) == ReceiveSnapshot::Active
        }
        /// CaptureSession keeps a clone after the Driver is taken, so shutdown can
        /// retain a final failure even after the receiving mode/epoch is no longer
        /// present in the capture gate. No input contents are exposed.
        pub fn outcome(&self) -> ReceiveAck {
            if self.shared.required.load(Ordering::Acquire) {
                ReceiveAck::RecoveryRequired
            } else if self.shared.phase.load(Ordering::Acquire) == IDLE {
                ReceiveAck::Retired
            } else {
                ReceiveAck::Submitted
            }
        }
        pub fn request_recovery(&self, epoch: CaptureEpoch) -> bool {
            if !self.shared.scope(epoch) {
                return false;
            }
            // Monotonic within this capture instance: an old callback/request
            // cannot overwrite a newer epoch's coalesced recovery notification.
            let previous = self
                .shared
                .recovery
                .fetch_max(epoch.generation, Ordering::AcqRel);
            previous < epoch.generation && self.shared.exact(epoch)
        }
        pub fn request_stop(&self) {
            // This is the same atomic word used by source commit. Close it
            // before publishing stop=true; no Native-loop poll is required.
            // Holding only the word avoids a CaptureGate/ReceiveControl cycle.
            if let Some(admission) = &self.shared.capture_admission {
                admission.fetch_or(crate::ADMISSIONS_CLOSED, Ordering::AcqRel);
            }
            self.shared.stop.store(true, Ordering::Release);
        }
        pub fn stop_requested(&self) -> bool {
            self.shared.stop.load(Ordering::Acquire)
        }
        /// Only exact FAILED permits starting a fresh physical force chord.
        /// RecoveryRequired alone also describes an SDK retry still DRAINING.
        pub fn can_force_return(&self, epoch: CaptureEpoch) -> bool {
            self.shared.exact(epoch) && self.shared.phase.load(Ordering::Acquire) == FAILED
        }
        /// Native wiring must only call after failed recovery, release of consumed
        /// modifiers, and a new complete physical escape chord (never autorepeat).
        pub fn request_force_return(&self, epoch: CaptureEpoch) -> bool {
            if self.can_force_return(epoch) {
                self.shared
                    .force
                    .fetch_max(epoch.generation, Ordering::AcqRel);
                true
            } else {
                false
            }
        }
        pub fn wake_loop(&self) {
            (self.wake)();
        }
    }

    enum Kind {
        Begin,
        StopPointer {
            epoch: CaptureEpoch,
        },
        ResumePointer {
            epoch: CaptureEpoch,
        },
        Pointer {
            epoch: CaptureEpoch,
            point: ReceivePoint,
        },
        Input {
            epoch: CaptureEpoch,
            event: Input,
            cursor: ReceivePoint,
        },
        Release {
            epoch: CaptureEpoch,
            cursor: Option<ReceivePoint>,
        },
        Heartbeat {
            epoch: CaptureEpoch,
            observed_at: u64,
        },
    }
    impl Kind {
        #[cfg(any(windows, target_os = "macos"))]
        fn diagnostic_kind(&self) -> Option<ReceiveCommand> {
            match self {
                Self::Begin => Some(ReceiveCommand::Begin),
                Self::Pointer { .. } | Self::StopPointer { .. } | Self::ResumePointer { .. } => {
                    Some(ReceiveCommand::Pointer)
                }
                Self::Input { .. } => Some(ReceiveCommand::Input),
                Self::Release { .. } => Some(ReceiveCommand::Release),
                Self::Heartbeat { .. } => None,
            }
        }

        fn epoch(&self) -> Option<CaptureEpoch> {
            match self {
                Self::Begin => None,
                Self::StopPointer { epoch } | Self::ResumePointer { epoch } => Some(*epoch),
                Self::Pointer { epoch, .. }
                | Self::Input { epoch, .. }
                | Self::Release { epoch, .. }
                | Self::Heartbeat { epoch, .. } => Some(*epoch),
            }
        }
    }
    enum Reply {
        Begun(CaptureEpoch),
        Ack(ReceiveAck),
        PointerStopped(bool),
    }
    struct Command {
        request: u64,
        expires: u64,
        kind: Kind,
        reply: Option<oneshot::Sender<Result<Reply, ReceiveError>>>,
    }
    #[derive(Clone, Copy)]
    struct Stamp {
        request: u64,
        expires: u64,
    }
    struct CancelRequest {
        control: ReceiveControl,
        request: u64,
        epoch: Option<CaptureEpoch>,
        armed: bool,
    }
    impl Drop for CancelRequest {
        fn drop(&mut self) {
            if self.armed {
                self.control
                    .shared
                    .cancelled_through
                    .fetch_max(self.request, Ordering::AcqRel);
                if let Some(epoch) = self.epoch {
                    self.control.request_recovery(epoch);
                } else {
                    // A canceled Begin does not yet know its epoch. Before
                    // publication, handle(Begin)'s post-check sees this high-water
                    // mark. After publication, target only this exact admission.
                    // The phase/readback excludes a next epoch's partial publish.
                    let shared = &self.control.shared;
                    let phase = shared.phase.load(Ordering::Acquire);
                    if phase == ACTIVE
                        && shared.admission_request.load(Ordering::Acquire) == self.request
                    {
                        let epoch = CaptureEpoch {
                            instance: shared.instance.load(Ordering::Acquire),
                            generation: shared.generation.load(Ordering::Acquire),
                        };
                        if shared.phase.load(Ordering::Acquire) == phase
                            && shared.admission_request.load(Ordering::Acquire) == self.request
                        {
                            self.control.request_recovery(epoch);
                        }
                    }
                }
                self.control.wake_loop();
            }
        }
    }

    struct RecoverPointerOnDrop {
        control: ReceiveControl,
        epoch: CaptureEpoch,
        armed: bool,
    }

    impl Drop for RecoverPointerOnDrop {
        fn drop(&mut self) {
            if self.armed {
                self.control.request_recovery(self.epoch);
                self.control.wake_loop();
            }
        }
    }

    /// One async session owner. Non-Clone and !Sync preserve a single command order.
    /// Construct/drop outside callbacks. Input contents are never logged/serialized.
    pub struct ReceiveDriver {
        sender: SyncSender<Command>,
        control: ReceiveControl,
        drain_started: watch::Receiver<Option<CaptureEpoch>>,
        #[cfg(any(windows, target_os = "macos"))]
        diagnostics: Option<Arc<InputDiagnostics>>,
        next_request: u64,
        _single: PhantomData<Cell<()>>,
    }
    impl ReceiveDriver {
        pub fn control(&self) -> ReceiveControl {
            self.control.clone()
        }
        pub fn snapshot(&self, epoch: CaptureEpoch) -> ReceiveSnapshot {
            self.control.snapshot(epoch)
        }
        pub fn is_current(&self, epoch: CaptureEpoch) -> bool {
            self.snapshot(epoch) == ReceiveSnapshot::Active
        }
        async fn command(&mut self, kind: Kind) -> Result<Reply, ReceiveError> {
            let request = self.next_request;
            let Some(next) = request.checked_add(1) else {
                self.control.request_stop();
                self.control.wake_loop();
                return Err(ReceiveError::Closed);
            };
            self.next_request = next;
            let epoch = kind.epoch();
            let mut cancel = CancelRequest {
                control: self.control.clone(),
                request,
                epoch,
                armed: true,
            };
            let (reply, result) = oneshot::channel();
            #[cfg(any(windows, target_os = "macos"))]
            let diagnostic_kind = kind.diagnostic_kind();
            let command = Command {
                request,
                expires: now_ms().saturating_add(COMMAND_MS),
                kind,
                reply: Some(reply),
            };
            self.sender.try_send(command).map_err(|error| match error {
                TrySendError::Full(_) => ReceiveError::QueueFull,
                TrySendError::Disconnected(_) => ReceiveError::Closed,
            })?;
            self.control.wake_loop();
            let result = match tokio::time::timeout(COMMAND_TIMEOUT, result).await {
                Ok(Ok(result)) => {
                    cancel.armed = false;
                    result
                }
                Ok(Err(_)) => Err(ReceiveError::Closed),
                Err(_) => Err(ReceiveError::Timeout),
            };
            #[cfg(any(windows, target_os = "macos"))]
            if let (Err(ReceiveError::Timeout), Some(diagnostics), Some(kind)) =
                (&result, &self.diagnostics, diagnostic_kind)
            {
                diagnostics.record_receive_timeout(kind);
            }
            result
        }
        pub async fn begin(&mut self) -> Result<CaptureEpoch, ReceiveError> {
            // An owner still holds receive protection. Report Busy without
            // waiting on the same Native inbox that is draining that owner.
            if self.control.outcome() == ReceiveAck::Submitted {
                return Err(ReceiveError::Busy);
            }
            match self.command(Kind::Begin).await? {
                Reply::Begun(epoch) => Ok(epoch),
                _ => Err(ReceiveError::Invalid),
            }
        }
        pub async fn resume_pointer(&mut self, epoch: CaptureEpoch) -> Result<(), ReceiveError> {
            if !self.control.pointer_stopped(epoch) {
                return Err(ReceiveError::Stale);
            }
            self.control
                .shared
                .pointer_stopped
                .store(0, Ordering::Release);
            match self.command(Kind::ResumePointer { epoch }).await? {
                Reply::Ack(ReceiveAck::Submitted) if self.is_current(epoch) => Ok(()),
                _ => Err(ReceiveError::Stale),
            }
        }

        /// Seal the receive epoch's pointer submissions, then wait for the
        /// Windows SDK or macOS tap receipt. Keys retain the same receive owner.
        /// No successful receipt can be used after this epoch retires.
        pub async fn stop_pointer(&mut self, epoch: CaptureEpoch) -> Result<(), ReceiveError> {
            if !self.is_current(epoch) {
                return Err(ReceiveError::Stale);
            }
            let mut recovery = RecoverPointerOnDrop {
                control: self.control.clone(),
                epoch,
                armed: true,
            };
            let result = tokio::time::timeout(COMMAND_TIMEOUT, async {
                loop {
                    match self.command(Kind::StopPointer { epoch }).await? {
                        Reply::PointerStopped(true) if self.is_current(epoch) => return Ok(()),
                        Reply::PointerStopped(true) => return Err(ReceiveError::Stale),
                        Reply::PointerStopped(false) => {
                            tokio::time::sleep(Duration::from_millis(4)).await;
                        }
                        _ => return Err(ReceiveError::Invalid),
                    }
                }
            })
            .await
            .unwrap_or(Err(ReceiveError::Timeout));
            // The outer fence can expire between two successful receipt polls.
            #[cfg(any(windows, target_os = "macos"))]
            if let (Err(ReceiveError::Timeout), Some(diagnostics)) = (&result, &self.diagnostics) {
                diagnostics.record_receive_timeout(ReceiveCommand::Pointer);
            }
            if result.is_ok() {
                self.control
                    .shared
                    .pointer_stopped
                    .store(epoch.generation, Ordering::Release);
            }
            recovery.armed = !matches!(result, Ok(()) | Err(ReceiveError::Busy));
            result
        }

        pub async fn pointer(
            &mut self,
            epoch: CaptureEpoch,
            point: ReceivePoint,
        ) -> Result<ReceiveAck, ReceiveError> {
            if !point.valid() {
                return Err(ReceiveError::Invalid);
            }
            self.submit(Kind::Pointer { epoch, point }).await
        }
        pub async fn input(
            &mut self,
            epoch: CaptureEpoch,
            event: Input,
            cursor: ReceivePoint,
        ) -> Result<ReceiveAck, ReceiveError> {
            if !event.valid() || !cursor.valid() {
                return Err(ReceiveError::Invalid);
            }
            self.submit(Kind::Input {
                epoch,
                event,
                cursor,
            })
            .await
        }
        pub async fn release(
            &mut self,
            epoch: CaptureEpoch,
            terminal_cursor: Option<ReceivePoint>,
        ) -> Result<ReceiveAck, ReceiveError> {
            if terminal_cursor.is_some_and(|point| !point.valid()) {
                return Err(ReceiveError::Invalid);
            }
            if self.snapshot(epoch) == ReceiveSnapshot::Draining {
                // A requested takeover already invalidates the terminal cursor.
                // Only the Native owner can acknowledge starting this cleanup.
                let started = self.drain_started.wait_for(|seen| *seen == Some(epoch));
                let observed = match tokio::time::timeout(COMMAND_TIMEOUT, started).await {
                    Ok(Ok(_)) => Ok(()),
                    Ok(Err(_)) => Err(ReceiveError::Closed),
                    Err(_) => Err(ReceiveError::Timeout),
                };
                let result = match (self.snapshot(epoch), self.control.outcome()) {
                    (ReceiveSnapshot::Retired, ReceiveAck::Retired) => Ok(ReceiveAck::Retired),
                    (ReceiveSnapshot::RecoveryRequired, _) | (_, ReceiveAck::RecoveryRequired) => {
                        Ok(ReceiveAck::RecoveryRequired)
                    }
                    (ReceiveSnapshot::Draining, _) => observed.map(|()| ReceiveAck::Submitted),
                    _ => Err(ReceiveError::Stale),
                };
                #[cfg(any(windows, target_os = "macos"))]
                if let (Err(ReceiveError::Timeout), Some(diagnostics)) = (result, &self.diagnostics)
                {
                    diagnostics.record_receive_timeout(ReceiveCommand::Drain);
                }
                return result;
            }
            // Queue-full/cancel/timeout invokes CancelRequest's atomic recovery.
            // A normally queued release may still apply its terminal cursor before
            // retiring; requesting takeover first would discard that cursor.
            match self
                .submit(Kind::Release {
                    epoch,
                    cursor: terminal_cursor,
                })
                .await
            {
                // Stop may retire this epoch and close the Native inbox after
                // the caller observed it active. Closed alone is not cleanup:
                // both the epoch and the whole owner must now confirm retirement.
                Err(ReceiveError::Closed)
                    if self.snapshot(epoch) == ReceiveSnapshot::Retired
                        && self.control.outcome() == ReceiveAck::Retired =>
                {
                    Ok(ReceiveAck::Retired)
                }
                result => result,
            }
        }
        async fn submit(&mut self, kind: Kind) -> Result<ReceiveAck, ReceiveError> {
            match self.command(kind).await? {
                Reply::Ack(ack) => Ok(ack),
                _ => Err(ReceiveError::Invalid),
            }
        }
        pub fn heartbeat(&mut self, epoch: CaptureEpoch) -> bool {
            if !self.is_current(epoch) {
                return false;
            }
            let command = Command {
                request: 0,
                expires: 0,
                kind: Kind::Heartbeat {
                    epoch,
                    observed_at: now_ms(),
                },
                reply: None,
            };
            let sent = self.sender.try_send(command).is_ok();
            if !sent {
                self.control.request_recovery(epoch);
            }
            self.control.wake_loop();
            sent
        }
    }
    impl Drop for ReceiveDriver {
        fn drop(&mut self) {
            self.control.request_stop();
            self.control.wake_loop();
        }
    }

    /// The first check that retired a data command, for aggregate diagnostics only.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum GuardFailure {
        /// Command deadline passed or the requester cancelled it.
        Time,
        /// The epoch is no longer Active (draining, retired or recovery).
        State,
        /// The input source health observation is stale or lost.
        Source,
        /// Another Receiving epoch (or none) now owns the capture gate.
        Epoch,
        /// A suppressed modifier domain is still held.
        Modifiers,
    }

    /// Implementations must submit only this receiving scope's typed effects.
    /// All methods are called on the Native loop OUTSIDE every STATE RefCell borrow.
    /// Query methods are atomic/fixed-state reads. An Ok effect is an SDK submission
    /// request (including CGEventPost(void)), never proof of OS/application delivery.
    pub(crate) trait ReceiveBackend {
        /// Publish Receiving using this capture's unique instance and a strictly
        /// increasing generation, atomically with held/IN_CALLBACK admission.
        /// Err guarantees that no receiver protection has been published.
        fn enter_receiving(&mut self) -> Result<CaptureEpoch, NativeFailure>;
        fn is_current(&self, epoch: CaptureEpoch) -> bool;
        fn source_alive(&self) -> bool;
        /// Include every suppressed modifier domain (old source Remote as well as
        /// new receiver Consumed), not only the current Receiving pair table.
        fn consumed_modifiers_held(&self) -> bool;
        fn pointer_stop_enabled(&self) -> bool {
            false
        }
        fn shared_keyboard(&self) -> bool {
            false
        }
        fn pop_shared_key(&mut self) -> Option<LocalKey> {
            None
        }
        fn shared_keys_pending(&self) -> bool {
            false
        }
        /// The native loop is outside callbacks. It has drained physical client
        /// transitions and fenced earlier effects before handing held keys back.
        fn transfer_shared_keys(&mut self, _epoch: CaptureEpoch, _retained: &Keys) {}
        fn pointer(
            &mut self,
            point: ReceivePoint,
            expires: u64,
            motion_only: bool,
        ) -> Result<(), ReceiveError>;
        fn pointer_cutoff(&self) -> Result<u64, NativeFailure> {
            Err(NativeFailure::BeforeSubmission)
        }
        fn pointer_complete(&self, _cutoff: u64) -> Result<bool, NativeFailure> {
            Err(NativeFailure::BeforeSubmission)
        }
        fn input(&mut self, event: Input) -> Result<(), NativeFailure>;
        fn leave_receiving(&mut self, epoch: CaptureEpoch) -> Result<(), NativeFailure>;
        /// Clear only protection/admissions, preserve old Consumed Up ownership,
        /// disable all further injections. No synthetic events may be emitted here.
        fn force_return(&mut self, epoch: CaptureEpoch) -> Result<(), NativeFailure>;
        fn now_ms(&self) -> u64 {
            now_ms()
        }
        /// Aggregate-only hook; it must never block, log or touch input state.
        fn note_guard_failure(&mut self, _failure: GuardFailure) {}
        /// Asynchronous backends: an earlier Ok effect has not returned from its
        /// SDK call yet. Never blocks; synchronous backends are always settled.
        fn effects_pending(&mut self) -> bool {
            false
        }
        /// Consume one failure of an earlier Ok (queued) effect. Never blocks.
        fn effects_failed(&mut self) -> bool {
            false
        }
        /// A queued release whose SDK request later failed; its pair is owed again.
        fn take_failed_release(&mut self) -> Option<Input> {
            None
        }
    }

    struct Ledger {
        keys: [u64; 4],
        buttons: u8,
        key_attempts: [u8; 256],
        button_attempts: [u8; 4],
    }
    impl Default for Ledger {
        fn default() -> Self {
            Self {
                keys: [0; 4],
                buttons: 0,
                key_attempts: [0; 256],
                button_attempts: [0; 4],
            }
        }
    }
    impl Ledger {
        fn held(&self, event: Input) -> bool {
            match event {
                Input::Key { usage, .. } => {
                    self.keys[usize::from(usage) / 64] & (1 << (usage % 64)) != 0
                }
                Input::Button { button, .. } => self.buttons & (1 << button) != 0,
                Input::Scroll { .. } => false,
            }
        }
        /// Retry counts only matter while an input is held. A fresh Down starts at zero;
        /// releasing never clears the count, because on an asynchronous backend an
        /// accepted Up may still fail and be re-owned with its attempts preserved.
        fn mark(&mut self, event: Input, held: bool) {
            if held && !self.held(event) {
                self.reset_attempts(event);
            }
            self.set_held(event, held);
        }
        /// Ownership returns for a release that failed after it was accepted.
        fn reown(&mut self, event: Input) {
            self.set_held(event, true);
        }
        fn reset_attempts(&mut self, event: Input) {
            match event {
                Input::Key { usage, .. } => self.key_attempts[usize::from(usage)] = 0,
                Input::Button { button, .. } => self.button_attempts[usize::from(button)] = 0,
                Input::Scroll { .. } => (),
            }
        }
        fn set_held(&mut self, event: Input, held: bool) {
            match event {
                Input::Key { usage, .. } => {
                    let bit = 1 << (usage % 64);
                    let word = &mut self.keys[usize::from(usage) / 64];
                    if held {
                        *word |= bit;
                    } else {
                        *word &= !bit;
                    }
                }
                Input::Button { button, .. } => {
                    if held {
                        self.buttons |= 1 << button;
                    } else {
                        self.buttons &= !(1 << button);
                    }
                }
                Input::Scroll { .. } => (),
            }
        }
        fn releases_owed(&self, retained: &Keys) -> bool {
            self.buttons != 0
                || self
                    .keys
                    .iter()
                    .zip(retained)
                    .any(|(held, keep)| held & !keep != 0)
        }
        fn attempts(&self, event: Input) -> u8 {
            match event {
                Input::Key { usage, .. } => self.key_attempts[usize::from(usage)],
                Input::Button { button, .. } => self.button_attempts[usize::from(button)],
                Input::Scroll { .. } => 0,
            }
        }
        fn failed(&mut self, event: Input) {
            match event {
                Input::Key { usage, .. } => self.key_attempts[usize::from(usage)] += 1,
                Input::Button { button, .. } => self.button_attempts[usize::from(button)] += 1,
                Input::Scroll { .. } => (),
            }
        }
        fn next_up(&self, retained: &Keys) -> Option<Input> {
            // Release ordinary keys/buttons before modifiers. Never release-all or
            // invent an Up from the Core ledger or global/hardware key snapshots.
            (4..=0x73)
                .chain(0xe8..=0xff)
                .map(|usage| Input::Key { usage, down: false })
                .chain((1..=3).map(|button| Input::Button {
                    button,
                    down: false,
                }))
                .chain((0xe0..=0xe7).map(|usage| Input::Key { usage, down: false }))
                .find(|event| {
                    let keep = matches!(event, Input::Key { usage, .. } if shared_keyboard::held(retained, *usage));
                    !keep && self.held(*event) && self.attempts(*event) < RETRIES
                })
        }
    }
    struct Active {
        epoch: CaptureEpoch,
        heartbeat_at: u64,
        #[cfg(all(test, any(windows, target_os = "macos")))]
        probe_point: Option<ReceivePoint>,
        ledger: Ledger,
        pointer_cutoff: Option<u64>,
        keyboard: Option<KeyOwners>,
        draining: bool,
        protected: bool,
        detached: bool,
        fence_since: Option<u64>,
    }
    pub(crate) struct ReceiveEngine {
        inbox: Receiver<Command>,
        control: ReceiveControl,
        drain_started: watch::Sender<Option<CaptureEpoch>>,
        #[cfg(all(test, any(windows, target_os = "macos")))]
        mouse_handoff_probe: Option<Arc<crate::mouse_handoff_probe::Probe>>,
        active: Option<Active>,
        poisoned: bool,
    }

    /// Construct outside callbacks. Wake must be non-panicking and promptly wake
    /// the existing loop (PostThreadMessage/CFRunLoopWakeUp at native wiring time).
    pub(crate) fn channel(
        capacity: usize,
        wake: Wake,
        capture: Option<&crate::CaptureGate>,
    ) -> Result<(ReceiveDriver, ReceiveEngine), ReceiveError> {
        if !(1..=128).contains(&capacity) {
            return Err(ReceiveError::Invalid);
        }
        let (sender, inbox) = mpsc::sync_channel(capacity);
        let (drain_started, drain_observer) = watch::channel(None);
        let control = ReceiveControl {
            shared: Arc::new(Shared::new(capture.map(|gate| gate.0.control.clone()))),
            wake,
        };
        Ok((
            ReceiveDriver {
                sender,
                control: control.clone(),
                drain_started: drain_observer,
                #[cfg(any(windows, target_os = "macos"))]
                diagnostics: capture.and_then(|gate| gate.0.diagnostics.get()).cloned(),
                next_request: 1,
                _single: PhantomData,
            },
            ReceiveEngine {
                inbox,
                control,
                drain_started,
                #[cfg(all(test, any(windows, target_os = "macos")))]
                mouse_handoff_probe: capture
                    .and_then(|gate| gate.0.mouse_handoff_probe.get())
                    .cloned(),
                active: None,
                poisoned: false,
            },
        ))
    }
    impl ReceiveEngine {
        pub(crate) fn control(&self) -> ReceiveControl {
            self.control.clone()
        }
        pub(crate) fn can_exit(&self) -> bool {
            self.active
                .as_ref()
                .is_none_or(|active| !active.protected || active.detached)
        }
        pub(crate) fn outcome(&self) -> ReceiveAck {
            self.control.outcome()
        }
        fn fail(&mut self) {
            self.poisoned = true;
            self.control.shared.required.store(true, Ordering::Release);
        }
        fn retire(&mut self) {
            if matches!(
                self.control.shared.phase.load(Ordering::Acquire),
                FAILED | FORCED
            ) {
                return;
            }
            if let Some(active) = self.active.as_mut().filter(|active| !active.draining) {
                active.draining = true;
                self.control.shared.phase.store(DRAINING, Ordering::Release);
                self.drain_started.send_replace(Some(active.epoch));
            }
        }
        fn retire_epoch(&mut self, epoch: CaptureEpoch) {
            if self
                .active
                .as_ref()
                .is_some_and(|active| active.epoch == epoch)
            {
                self.retire();
            }
        }
        fn priority(&mut self, backend: &mut impl ReceiveBackend, now: u64) {
            let Some(active) = self.active.as_ref() else {
                return;
            };
            if active.detached || !active.protected {
                return;
            }
            let epoch = active.epoch;
            if !backend.source_alive() || !backend.is_current(epoch) {
                // Source loss may have allowed a fresh physical Down. Do not send
                // blind Up afterwards; preserve uncertainty and allow loop exit.
                self.fail();
                if let Some(active) = &mut self.active {
                    active.detached = true;
                }
                self.control.shared.phase.store(FAILED, Ordering::Release);
                return;
            }
            if self.control.shared.phase.load(Ordering::Acquire) == FAILED {
                if self.control.shared.force.load(Ordering::Acquire) >= epoch.generation
                    && !backend.consumed_modifiers_held()
                    && backend.force_return(epoch).is_ok()
                {
                    if let Some(active) = &mut self.active {
                        active.protected = false;
                    }
                    self.control.shared.stop.store(true, Ordering::Release);
                    self.control.shared.phase.store(FORCED, Ordering::Release);
                }
                return;
            }
            let should_retire = self.control.shared.stop.load(Ordering::Acquire)
                || self.control.shared.recovery.load(Ordering::Acquire) >= epoch.generation
                || now < active.heartbeat_at
                || now.saturating_sub(active.heartbeat_at) >= WATCHDOG_MS;
            if should_retire {
                self.retire();
            }
        }
        /// Same short-circuit order as the original single expression.
        fn guard_failure(
            &self,
            backend: &impl ReceiveBackend,
            epoch: CaptureEpoch,
            request: u64,
            expires: u64,
            now: u64,
        ) -> Option<GuardFailure> {
            if now >= expires
                || self
                    .control
                    .shared
                    .cancelled_through
                    .load(Ordering::Acquire)
                    >= request
            {
                Some(GuardFailure::Time)
            } else if self.control.shared.snapshot(epoch) != ReceiveSnapshot::Active {
                Some(GuardFailure::State)
            } else if !backend.source_alive() {
                Some(GuardFailure::Source)
            } else if !backend.is_current(epoch) {
                Some(GuardFailure::Epoch)
            } else if backend.consumed_modifiers_held() {
                Some(GuardFailure::Modifiers)
            } else {
                None
            }
        }
        fn data_guard(
            &self,
            backend: &impl ReceiveBackend,
            epoch: CaptureEpoch,
            request: u64,
            expires: u64,
            now: u64,
        ) -> bool {
            self.guard_failure(backend, epoch, request, expires, now)
                .is_none()
        }
        fn ack(&self, epoch: CaptureEpoch) -> ReceiveAck {
            match self.control.shared.snapshot(epoch) {
                ReceiveSnapshot::Retired => ReceiveAck::Retired,
                ReceiveSnapshot::RecoveryRequired => ReceiveAck::RecoveryRequired,
                _ => ReceiveAck::Submitted,
            }
        }
        fn handle(&mut self, backend: &mut impl ReceiveBackend, command: Command, now: u64) {
            let Command {
                request,
                expires,
                kind,
                reply,
            } = command;
            let result = match kind {
                Kind::ResumePointer { epoch } => {
                    if backend.pointer_stop_enabled()
                        && self.data_guard(backend, epoch, request, expires, now)
                        && self.active.as_mut().is_some_and(|active| {
                            active.ledger.buttons == 0 && active.pointer_cutoff.take().is_some()
                        })
                    {
                        Ok(Reply::Ack(ReceiveAck::Submitted))
                    } else {
                        Err(ReceiveError::Stale)
                    }
                }
                Kind::StopPointer { epoch } => {
                    self.stop_pointer(backend, epoch, Stamp { request, expires }, now)
                }
                Kind::Heartbeat { epoch, observed_at } => {
                    if self.control.shared.snapshot(epoch) == ReceiveSnapshot::Active {
                        if let Some(active) = &mut self.active {
                            if active.epoch == epoch
                                && observed_at >= active.heartbeat_at
                                && observed_at <= now
                            {
                                active.heartbeat_at = observed_at;
                            }
                        }
                    }
                    return;
                }
                Kind::Release { epoch, cursor } => {
                    // Ordinary cleanup must survive cancellation of its requester.
                    // A terminal cursor is only valid while still receiving; never
                    // move after a takeover/watchdog has already retired this epoch.
                    if let Some(active) = &self.active {
                        if active.epoch == epoch
                            && !active.draining
                            && !self.poisoned
                            && active.pointer_cutoff.is_none()
                        {
                            if let Some(point) = cursor {
                                if self.data_guard(backend, epoch, request, expires, now) {
                                    match backend.pointer(point, expires, false) {
                                        Ok(()) | Err(ReceiveError::Stale) => {}
                                        Err(_) => self.fail(),
                                    }
                                }
                            }
                        }
                    }
                    self.retire_epoch(epoch);
                    Ok(Reply::Ack(self.ack(epoch)))
                }
                Kind::Begin => {
                    if self.poisoned || self.control.shared.stop.load(Ordering::Acquire) {
                        Err(ReceiveError::Closed)
                    } else if self.active.is_some() {
                        Err(ReceiveError::Busy)
                    } else if now >= expires
                        || self
                            .control
                            .shared
                            .cancelled_through
                            .load(Ordering::Acquire)
                            >= request
                        || reply.as_ref().is_none_or(|reply| reply.is_closed())
                    {
                        Err(ReceiveError::Timeout)
                    } else {
                        match backend.enter_receiving() {
                            Err(NativeFailure::BeforeSubmission) => Err(ReceiveError::Busy),
                            Err(error) => {
                                self.fail();
                                self.control.shared.phase.store(FAILED, Ordering::Release);
                                Err(ReceiveError::Native(error))
                            }
                            Ok(epoch) => {
                                let scope = self.control.shared.instance.load(Ordering::Acquire);
                                let previous =
                                    self.control.shared.generation.load(Ordering::Acquire);
                                if epoch.instance == 0
                                    || epoch.generation == 0
                                    || (scope != 0 && scope != epoch.instance)
                                    || epoch.generation <= previous
                                {
                                    let _ = backend.force_return(epoch);
                                    self.fail();
                                    self.control.shared.phase.store(FAILED, Ordering::Release);
                                    Err(ReceiveError::Invalid)
                                } else {
                                    self.control
                                        .shared
                                        .instance
                                        .store(epoch.instance, Ordering::Release);
                                    self.control
                                        .shared
                                        .generation
                                        .store(epoch.generation, Ordering::Release);
                                    self.control
                                        .shared
                                        .admission_request
                                        .store(request, Ordering::Release);
                                    self.control.shared.phase.store(ACTIVE, Ordering::Release);
                                    #[cfg(all(test, any(windows, target_os = "macos")))]
                                    if let Some(probe) = &self.mouse_handoff_probe {
                                        probe.reset();
                                    }
                                    self.active = Some(Active {
                                        epoch,
                                        heartbeat_at: now,
                                        #[cfg(all(test, any(windows, target_os = "macos")))]
                                        probe_point: None,
                                        ledger: Ledger::default(),
                                        pointer_cutoff: None,
                                        keyboard: backend
                                            .shared_keyboard()
                                            .then(KeyOwners::default),
                                        draining: false,
                                        protected: true,
                                        detached: false,
                                        fence_since: None,
                                    });
                                    if self
                                        .control
                                        .shared
                                        .cancelled_through
                                        .load(Ordering::Acquire)
                                        >= request
                                        || backend.now_ms().max(now) >= expires
                                        || reply.as_ref().is_none_or(|reply| reply.is_closed())
                                        || self.control.shared.snapshot(epoch)
                                            != ReceiveSnapshot::Active
                                        || !backend.source_alive()
                                        || !backend.is_current(epoch)
                                    {
                                        self.retire();
                                        Err(ReceiveError::Timeout)
                                    } else {
                                        Ok(Reply::Begun(epoch))
                                    }
                                }
                            }
                        }
                    }
                }
                Kind::Pointer { epoch, point } => {
                    let result =
                        self.apply(backend, epoch, Stamp { request, expires }, now, point, None);
                    #[cfg(all(test, any(windows, target_os = "macos")))]
                    if let (true, Some(probe), Some(active)) =
                        (result.is_ok(), &self.mouse_handoff_probe, &mut self.active)
                    {
                        // Explicit pointer commands in the probe represent movements
                        // that already passed the session's lease/replay checks.
                        if active
                            .probe_point
                            .replace(point)
                            .is_some_and(|previous| (previous.x, previous.y) != (point.x, point.y))
                        {
                            probe.remote_moved();
                        }
                    }
                    result
                }
                Kind::Input {
                    epoch,
                    event,
                    cursor,
                } => self.apply(
                    backend,
                    epoch,
                    Stamp { request, expires },
                    now,
                    cursor,
                    Some(event),
                ),
            };
            if let Some(reply) = reply {
                let _ = reply.send(result);
            }
        }
        fn stop_pointer(
            &mut self,
            backend: &impl ReceiveBackend,
            epoch: CaptureEpoch,
            stamp: Stamp,
            now: u64,
        ) -> Result<Reply, ReceiveError> {
            if !self.data_guard(backend, epoch, stamp.request, stamp.expires, now) {
                return Err(ReceiveError::Stale);
            }
            let active = self.active.as_mut().ok_or(ReceiveError::Stale)?;
            if !backend.pointer_stop_enabled() || active.ledger.buttons != 0 {
                return Err(ReceiveError::Busy);
            }
            let cutoff = match active.pointer_cutoff {
                Some(cutoff) => cutoff,
                None => {
                    let cutoff = backend.pointer_cutoff().map_err(ReceiveError::Native)?;
                    active.pointer_cutoff = Some(cutoff);
                    cutoff
                }
            };
            backend
                .pointer_complete(cutoff)
                .map(Reply::PointerStopped)
                .map_err(ReceiveError::Native)
        }
        fn apply(
            &mut self,
            backend: &mut impl ReceiveBackend,
            epoch: CaptureEpoch,
            stamp: Stamp,
            now: u64,
            cursor: ReceivePoint,
            event: Option<Input>,
        ) -> Result<Reply, ReceiveError> {
            let Stamp { request, expires } = stamp;
            if !cursor.valid() || event.is_some_and(|event| !event.valid()) {
                return Err(ReceiveError::Invalid);
            }
            if let Some(failure) = self.guard_failure(backend, epoch, request, expires, now) {
                backend.note_guard_failure(failure);
                self.retire_epoch(epoch);
                return Err(ReceiveError::Stale);
            }
            if event.is_some_and(|event| {
                matches!(
                    event,
                    Input::Key { down: false, .. } | Input::Button { down: false, .. }
                ) && self
                    .active
                    .as_ref()
                    .is_none_or(|active| match (event, &active.keyboard) {
                        (Input::Key { usage, .. }, Some(keys)) => !keys.remote_held(usage),
                        _ => !active.ledger.held(event),
                    })
            }) {
                return Err(ReceiveError::Invalid);
            }
            if self
                .active
                .as_ref()
                .is_some_and(|active| active.pointer_cutoff.is_some())
            {
                let Some(key @ Input::Key { .. }) = event else {
                    return Err(ReceiveError::PointerStopped);
                };
                self.submit_input(backend, key, false)?;
                return Ok(Reply::Ack(ReceiveAck::Submitted));
            }
            if let Err(error) = backend.pointer(cursor, expires, event.is_none()) {
                // A cancelled command rejected before the SDK has no uncertain
                // effect. Drain the epoch without poisoning the next admission.
                if error != ReceiveError::Stale {
                    self.fail();
                }
                self.retire();
                return Err(error);
            }
            if let Some(event) = event {
                let late = backend.now_ms().max(now);
                if let Some(failure) = self.guard_failure(backend, epoch, request, expires, late) {
                    backend.note_guard_failure(failure);
                    self.retire_epoch(epoch);
                    return Err(ReceiveError::Stale);
                }
                self.submit_input(backend, event, false)?;
            }
            Ok(Reply::Ack(ReceiveAck::Submitted))
        }
        fn submit_input(
            &mut self,
            backend: &mut impl ReceiveBackend,
            event: Input,
            local: bool,
        ) -> Result<(), ReceiveError> {
            let active = self.active.as_mut().ok_or(ReceiveError::Stale)?;
            if let (Input::Key { usage, down }, Some(keys)) = (event, active.keyboard.as_mut()) {
                if !keys.transition(local, usage, down) {
                    return Ok(());
                }
                if !down && !active.ledger.held(event) {
                    return Ok(());
                }
            }
            let down = matches!(
                event,
                Input::Key { down: true, .. } | Input::Button { down: true, .. }
            );
            let previously_held = active.ledger.held(event);
            // Mark a possible Down before invoking an asynchronous or
            // uncertain SDK effect, for the original recovery path.
            if down {
                active.ledger.mark(event, true);
            }
            if let Err(error) = backend.input(event) {
                if down && !previously_held && error == NativeFailure::BeforeSubmission {
                    active.ledger.mark(event, false);
                }
                self.fail();
                self.retire();
                return Err(ReceiveError::Native(error));
            }
            if !down {
                active.ledger.mark(event, false);
            }
            #[cfg(all(test, any(windows, target_os = "macos")))]
            if let (Some(probe), Input::Button { .. }) = (&self.mouse_handoff_probe, event) {
                probe.set_dragging(active.ledger.buttons != 0);
            }
            Ok(())
        }

        fn drain_local_keys(&mut self, backend: &mut impl ReceiveBackend) -> bool {
            let Some(active) = self.active.as_ref() else {
                return false;
            };
            if !active.protected
                || active.detached
                || active.keyboard.is_none()
                || self.control.shared.phase.load(Ordering::Acquire) == FAILED
            {
                return false;
            }
            let epoch = active.epoch;
            for _ in 0..BUDGET {
                if !backend.source_alive() || !backend.is_current(epoch) {
                    break;
                }
                let Some(key) = backend.pop_shared_key() else {
                    return false;
                };
                if key.epoch == epoch
                    && self
                        .submit_input(
                            backend,
                            Input::Key {
                                usage: key.usage,
                                down: key.down,
                            },
                            true,
                        )
                        .is_err()
                {
                    break;
                }
            }
            backend.shared_keys_pending()
        }

        fn cleanup(&mut self, backend: &mut impl ReceiveBackend) -> bool {
            if self.control.shared.phase.load(Ordering::Acquire) != DRAINING {
                return false;
            }
            // Finish all consumed physical transitions before deciding which
            // local pairs can survive retirement. No new shared Down is admitted.
            if backend.shared_keys_pending() {
                return true;
            }
            self.reclaim(backend);
            for _ in 0..BUDGET {
                let Some(active) = &self.active else {
                    return false;
                };
                if !active.draining || !active.protected || active.detached {
                    return false;
                }
                let epoch = active.epoch;
                if !backend.source_alive() || !backend.is_current(epoch) {
                    let clock = backend.now_ms();
                    self.priority(backend, clock);
                    return false;
                }
                let retained = active.keyboard.as_ref().map_or(&[0; 4], KeyOwners::local);
                let Some(event) = active.ledger.next_up(retained) else {
                    break;
                };
                let result = backend.input(event);
                if result.is_err() {
                    self.fail();
                }
                if let Some(active) = &mut self.active {
                    if result.is_ok() {
                        active.ledger.mark(event, false);
                    } else {
                        active.ledger.failed(event);
                    }
                }
            }
            let Some(active) = &self.active else {
                return false;
            };
            let retained = active.keyboard.as_ref().map_or(&[0; 4], KeyOwners::local);
            if active.ledger.releases_owed(retained) {
                if active.ledger.next_up(retained).is_none() {
                    self.fail();
                    self.control.shared.phase.store(FAILED, Ordering::Release);
                    return false;
                }
                return true;
            }
            let epoch = active.epoch;
            // Fence: every earlier asynchronous effect must have returned before
            // protection ends. Poll only; the injector wakes the loop on completion.
            if backend.effects_pending() {
                let now = backend.now_ms();
                if let Some(active) = &mut self.active {
                    let since = *active.fence_since.get_or_insert(now);
                    if now.saturating_sub(since) < FENCE_MS {
                        return false;
                    }
                }
                self.fail();
                self.control.shared.phase.store(FAILED, Ordering::Release);
                return false;
            }
            if let Some(active) = &mut self.active {
                active.fence_since = None;
            }
            if backend.effects_failed() {
                self.fail();
            }
            if self.reclaim(backend) {
                return true;
            }
            if backend.consumed_modifiers_held() {
                return false;
            }
            if backend.shared_keys_pending() {
                return true;
            }
            let retained = self.active.as_ref().and_then(|active| {
                let local = active.keyboard.as_ref()?.local();
                // A local key with no admitted Down is intentionally still
                // consumed until its physical Up. Do not invent release debt.
                Some(std::array::from_fn(|index| {
                    local[index] & active.ledger.keys[index]
                }))
            });
            if backend.leave_receiving(epoch).is_err() {
                self.fail();
                self.control.shared.phase.store(FAILED, Ordering::Release);
                return false;
            }
            if let Some(retained) = retained {
                backend.transfer_shared_keys(epoch, &retained);
            }
            if self.poisoned {
                if let Some(active) = &mut self.active {
                    active.protected = false;
                }
                self.control.shared.phase.store(FAILED, Ordering::Release);
            } else {
                self.control
                    .shared
                    .retired_through
                    .store(epoch.generation, Ordering::Release);
                self.control.shared.phase.store(IDLE, Ordering::Release);
                self.active = None;
            }
            false
        }
        /// A queued release that failed after Ok is owned again and counts one
        /// failed attempt, preserving the synchronous retry ledger.
        fn reclaim(&mut self, backend: &mut impl ReceiveBackend) -> bool {
            let mut reclaimed = false;
            for _ in 0..BUDGET {
                let Some(event) = backend.take_failed_release() else {
                    break;
                };
                self.fail();
                if let Some(active) = &mut self.active {
                    active.ledger.reown(event);
                    active.ledger.failed(event);
                }
                reclaimed = true;
            }
            reclaimed
        }
        /// Native shutdown could not confirm the injector stopped in time.
        #[cfg(any(windows, test))]
        pub(crate) fn mark_unconfirmed(&mut self) {
            self.fail();
        }
        /// Returns true for immediately remaining bounded work. Native wiring must
        /// service again promptly and interleave its normal OS message/runloop pump.
        pub(crate) fn pump(
            &mut self,
            backend: &mut impl ReceiveBackend,
            now: u64,
            stop_requested: bool,
        ) -> bool {
            if stop_requested {
                self.control.request_stop();
            }
            self.priority(backend, now);
            let local_pending = self.drain_local_keys(backend);
            let mut handled = 0;
            while handled < BUDGET {
                let clock = backend.now_ms().max(now);
                self.priority(backend, clock);
                match self.inbox.try_recv() {
                    Ok(command) => {
                        let clock = backend.now_ms().max(now);
                        self.handle(backend, command, clock);
                        handled += 1;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        self.control.request_stop();
                        self.priority(backend, now);
                        break;
                    }
                }
            }
            let clock = backend.now_ms().max(now);
            self.priority(backend, clock);
            let live = self
                .active
                .as_ref()
                .is_some_and(|active| active.protected && !active.detached);
            if live && backend.effects_failed() {
                self.fail();
                self.retire();
            }
            self.cleanup(backend) || local_pending || handled == BUDGET
        }
    }
    impl Drop for ReceiveEngine {
        fn drop(&mut self) {
            if !self.can_exit() {
                self.control.shared.required.store(true, Ordering::Release);
                self.control.shared.phase.store(FAILED, Ordering::Release);
            }
            self.control.request_stop();
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::sync::atomic::AtomicUsize;

        // Fake identifiers and effects exercise only software invariants. They are
        // not native input, focus, permissions, physical-origin or authentication.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum Effect {
            Enter,
            Pointer,
            Key(u16, bool),
            Button(u8, bool),
            Scroll,
            Leave,
            Force,
        }

        #[cfg(windows)]
        struct DelayedScroll {
            entered: Option<oneshot::Sender<()>>,
            resume: Option<oneshot::Receiver<()>>,
        }

        #[cfg(windows)]
        impl crate::inject_thread::Sink for DelayedScroll {
            fn admit(&mut self, _epoch: CaptureEpoch) -> bool {
                true
            }

            fn submit(&mut self, item: crate::inject_thread::Item) -> Result<(), NativeFailure> {
                assert!(matches!(
                    item,
                    crate::inject_thread::Item::Input(Input::Scroll { .. })
                ));
                self.entered.take().unwrap().send(()).unwrap();
                self.resume.take().unwrap().blocking_recv().unwrap();
                Ok(())
            }
        }

        #[cfg(windows)]
        enum ScrollInjection {
            Inline(DelayedScroll),
            Queued(crate::inject_thread::InjectThread),
        }

        struct Fake {
            generation: u64,
            epoch: Option<CaptureEpoch>,
            enter_error: Option<NativeFailure>,
            alive: bool,
            observation: Option<crate::SourceObservation>,
            modifiers: bool,
            clock: u64,
            advance_pointer: u64,
            advance_input: u64,
            recover_in_pointer: Option<ReceiveControl>,
            fail_down: Option<NativeFailure>,
            fail_pointer: bool,
            up_failures_remaining: usize,
            fail_up: bool,
            fail_key_up: Option<u16>,
            effects: Vec<Effect>,
            guard_failures: Vec<GuardFailure>,
            // Asynchronous-backend simulation (injector thread semantics).
            pending: bool,
            async_failed: bool,
            async_up_failures: usize,
            failed_releases: Vec<Input>,
            shared_keyboard: bool,
            physical: std::collections::VecDeque<LocalKey>,
            retained: Option<Keys>,
            #[cfg(windows)]
            scroll_injection: Option<ScrollInjection>,
        }
        impl Fake {
            fn new() -> Self {
                Self {
                    generation: 0,
                    epoch: None,
                    enter_error: None,
                    alive: true,
                    observation: None,
                    modifiers: false,
                    clock: 0,
                    advance_pointer: 0,
                    advance_input: 0,
                    recover_in_pointer: None,
                    fail_down: None,
                    fail_pointer: false,
                    up_failures_remaining: 0,
                    fail_up: false,
                    fail_key_up: None,
                    effects: Vec::new(),
                    guard_failures: Vec::new(),
                    pending: false,
                    async_failed: false,
                    async_up_failures: 0,
                    failed_releases: Vec::new(),
                    shared_keyboard: false,
                    physical: std::collections::VecDeque::new(),
                    retained: None,
                    #[cfg(windows)]
                    scroll_injection: None,
                }
            }
        }
        impl ReceiveBackend for Fake {
            fn enter_receiving(&mut self) -> Result<CaptureEpoch, NativeFailure> {
                if let Some(error) = self.enter_error {
                    return Err(error);
                }
                if self.epoch.is_some() {
                    return Err(NativeFailure::BeforeSubmission);
                }
                self.generation += 1;
                let epoch = CaptureEpoch {
                    instance: 7,
                    generation: self.generation,
                };
                self.epoch = Some(epoch);
                self.effects.push(Effect::Enter);
                Ok(epoch)
            }
            fn is_current(&self, epoch: CaptureEpoch) -> bool {
                self.epoch == Some(epoch)
            }
            fn source_alive(&self) -> bool {
                self.alive
                    && self.observation.is_none_or(|observation| {
                        observation.fresh_at(
                            self.clock,
                            std::time::SystemTime::UNIX_EPOCH + Duration::from_millis(self.clock),
                        )
                    })
            }
            fn consumed_modifiers_held(&self) -> bool {
                self.modifiers
            }
            fn shared_keyboard(&self) -> bool {
                self.shared_keyboard
            }
            fn pop_shared_key(&mut self) -> Option<LocalKey> {
                self.physical.pop_front()
            }
            fn shared_keys_pending(&self) -> bool {
                !self.physical.is_empty()
            }
            fn transfer_shared_keys(&mut self, _epoch: CaptureEpoch, retained: &Keys) {
                assert!(!self.pending && self.physical.is_empty());
                self.retained = Some(*retained);
            }
            fn pointer(
                &mut self,
                _point: ReceivePoint,
                _expires: u64,
                _motion_only: bool,
            ) -> Result<(), ReceiveError> {
                self.effects.push(Effect::Pointer);
                if self.fail_pointer {
                    return Err(ReceiveError::Native(NativeFailure::BeforeSubmission));
                }
                self.clock = self.clock.saturating_add(self.advance_pointer);
                if let (Some(control), Some(epoch)) = (&self.recover_in_pointer, self.epoch) {
                    control.request_recovery(epoch);
                }
                Ok(())
            }
            fn input(&mut self, event: Input) -> Result<(), NativeFailure> {
                self.clock = self.clock.saturating_add(self.advance_input);
                #[cfg(windows)]
                if matches!(event, Input::Scroll { .. }) {
                    use crate::inject_thread::{Item, Sink};
                    let item = Item::Input(event);
                    match self.scroll_injection.as_mut() {
                        Some(ScrollInjection::Inline(sink)) => sink.submit(item)?,
                        Some(ScrollInjection::Queued(thread)) => {
                            thread.push(self.epoch.unwrap(), item)?;
                        }
                        None => (),
                    }
                }
                match event {
                    Input::Key { usage, down } => {
                        self.effects.push(Effect::Key(usage, down));
                        if !down && self.async_up_failures != 0 {
                            // Accepted now, fails later on the injector thread.
                            self.async_up_failures -= 1;
                            self.async_failed = true;
                            self.failed_releases.push(event);
                            return Ok(());
                        }
                        if down {
                            if let Some(error) = self.fail_down {
                                return Err(error);
                            }
                        } else if self.fail_up
                            || self.fail_key_up == Some(usage)
                            || self.up_failures_remaining != 0
                        {
                            self.up_failures_remaining =
                                self.up_failures_remaining.saturating_sub(1);
                            return Err(NativeFailure::PermissionLost);
                        }
                    }
                    Input::Button { button, down } => {
                        self.effects.push(Effect::Button(button, down));
                        if down {
                            if let Some(error) = self.fail_down {
                                return Err(error);
                            }
                        } else if self.fail_up || self.up_failures_remaining != 0 {
                            self.up_failures_remaining =
                                self.up_failures_remaining.saturating_sub(1);
                            return Err(NativeFailure::PermissionLost);
                        }
                    }
                    Input::Scroll { .. } => self.effects.push(Effect::Scroll),
                }
                Ok(())
            }
            fn leave_receiving(&mut self, epoch: CaptureEpoch) -> Result<(), NativeFailure> {
                assert_eq!(self.epoch, Some(epoch));
                assert!(!self.modifiers);
                self.effects.push(Effect::Leave);
                self.epoch = None;
                Ok(())
            }
            fn force_return(&mut self, epoch: CaptureEpoch) -> Result<(), NativeFailure> {
                assert_eq!(self.epoch, Some(epoch));
                assert!(!self.modifiers);
                self.effects.push(Effect::Force);
                self.epoch = None;
                Ok(())
            }
            fn now_ms(&self) -> u64 {
                self.clock
            }
            fn note_guard_failure(&mut self, failure: GuardFailure) {
                self.guard_failures.push(failure);
            }
            fn effects_pending(&mut self) -> bool {
                self.pending
            }
            fn effects_failed(&mut self) -> bool {
                std::mem::take(&mut self.async_failed)
            }
            fn take_failed_release(&mut self) -> Option<Input> {
                self.failed_releases.pop()
            }
        }

        #[cfg(windows)]
        #[tokio::test]
        async fn slow_injection_times_out_the_first_scroll_only_when_run_inline() {
            use crate::input_diagnostics::{Phase, ReceiveLoopPhase};

            for queued in [false, true] {
                let (wake_tx, wake_rx) = mpsc::channel();
                let (mut driver, mut engine) = channel(
                    8,
                    Arc::new(move || {
                        let _ = wake_tx.send(());
                    }),
                    None,
                )
                .unwrap();
                let diagnostics = Arc::new(InputDiagnostics::default());
                driver.diagnostics = Some(diagnostics.clone());
                let (entered_tx, entered) = oneshot::channel();
                let (resume, resume_rx) = oneshot::channel();
                let sink = DelayedScroll {
                    entered: Some(entered_tx),
                    resume: Some(resume_rx),
                };
                let injection = if queued {
                    let injector = crate::inject_thread::spawn(sink, 8, Arc::new(|| {})).unwrap();
                    ScrollInjection::Queued(injector)
                } else {
                    ScrollInjection::Inline(sink)
                };
                let (ready, started) = oneshot::channel();
                let native = std::thread::spawn(move || {
                    let mut backend = Fake::new();
                    backend.scroll_injection = Some(injection);
                    ready.send(()).unwrap();
                    while wake_rx.recv_timeout(Duration::from_secs(5)).is_ok() {
                        let clock = now_ms();
                        pump(&mut engine, &mut backend, clock);
                        if engine.control().stop_requested() {
                            return;
                        }
                    }
                });
                started.await.unwrap();
                let epoch = driver.begin().await.unwrap();
                diagnostics.set_receive_phase(ReceiveLoopPhase::Pump);
                let scroll = Input::Scroll { x: 0, y: 1 };
                let (reply, reached_sink) = tokio::join!(
                    driver.input(epoch, scroll, point()),
                    tokio::time::timeout(Duration::from_secs(5), entered),
                );
                let _ = resume.send(());
                drop(driver);
                native.join().unwrap();
                reached_sink.unwrap().unwrap();
                let summary = diagnostics.snapshot(Phase::End).to_string();
                assert!(crate::input_diagnostics::is_summary(&summary));
                if queued {
                    assert_eq!(reply, Ok(ReceiveAck::Submitted));
                    assert!(!summary.contains("first_rx_to="));
                } else {
                    assert_eq!(reply, Err(ReceiveError::Timeout));
                    assert!(summary.ends_with(" first_rx_to=32"));
                    diagnostics.record_receive_timeout(ReceiveCommand::Drain);
                    assert_eq!(diagnostics.snapshot(Phase::End).to_string(), summary);
                }
            }
        }
        fn setup(capacity: usize) -> (ReceiveDriver, ReceiveEngine, Fake, Arc<AtomicUsize>) {
            let wakes = Arc::new(AtomicUsize::new(0));
            let count = wakes.clone();
            let (driver, engine) = channel(
                capacity,
                Arc::new(move || {
                    count.fetch_add(1, Ordering::Relaxed);
                }),
                None,
            )
            .unwrap();
            (driver, engine, Fake::new(), wakes)
        }
        fn point() -> ReceivePoint {
            ReceivePoint { x: 0.5, y: 0.5 }
        }

        #[test]
        fn shared_keyboard_retires_remote_ownership_while_preserving_the_local_hold() {
            let (mut driver, mut engine, mut backend, _) = setup(8);
            backend.shared_keyboard = true;
            let epoch = begin(&mut driver, &mut engine, &mut backend, 10);
            let usage = 0xe1;
            backend.physical.push_back(LocalKey {
                epoch,
                usage,
                down: true,
            });
            pump(&mut engine, &mut backend, 11);
            assert_eq!(
                input(
                    &mut driver,
                    &mut engine,
                    &mut backend,
                    epoch,
                    Input::Key { usage, down: true },
                    12
                ),
                Ok(ReceiveAck::Submitted)
            );
            assert_eq!(
                backend
                    .effects
                    .iter()
                    .filter(|effect| **effect == Effect::Key(usage, true))
                    .count(),
                1
            );

            engine.control().request_recovery(epoch);
            pump(&mut engine, &mut backend, 13);
            assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::Retired);
            assert!(!backend.effects.contains(&Effect::Key(usage, false)));
            assert!(shared_keyboard::held(&backend.retained.unwrap(), usage));
        }

        #[test]
        fn physical_up_queued_during_retirement_is_delivered_before_ending_the_epoch() {
            for delayed_up in [false, true] {
                let (mut driver, mut engine, mut backend, _) = setup(8);
                backend.shared_keyboard = true;
                let epoch = begin(&mut driver, &mut engine, &mut backend, 10);
                let usage = 0xe1;
                input(
                    &mut driver,
                    &mut engine,
                    &mut backend,
                    epoch,
                    Input::Key { usage, down: true },
                    11,
                )
                .unwrap();
                backend.physical.push_back(LocalKey {
                    epoch,
                    usage,
                    down: true,
                });
                pump(&mut engine, &mut backend, 12);
                backend.pending = delayed_up;
                if !delayed_up {
                    backend.physical.push_back(LocalKey {
                        epoch,
                        usage,
                        down: false,
                    });
                    pump(&mut engine, &mut backend, 13);
                    assert!(!backend.effects.contains(&Effect::Key(usage, false)));
                }
                engine.control().request_recovery(epoch);
                pump(&mut engine, &mut backend, 14);
                if delayed_up {
                    assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::Draining);
                    backend.physical.push_back(LocalKey {
                        epoch,
                        usage,
                        down: false,
                    });
                    pump(&mut engine, &mut backend, 15);
                    assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::Draining);
                    backend.pending = false;
                    pump(&mut engine, &mut backend, 16);
                }
                assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::Retired);
                assert_eq!(
                    backend
                        .effects
                        .iter()
                        .filter(|effect| **effect == Effect::Key(usage, false))
                        .count(),
                    1
                );
                assert!(!shared_keyboard::held(&backend.retained.unwrap(), usage));
                let release = backend
                    .effects
                    .iter()
                    .position(|effect| *effect == Effect::Key(usage, false));
                let leave = backend
                    .effects
                    .iter()
                    .position(|effect| *effect == Effect::Leave);
                assert!(release.unwrap() < leave.unwrap());
            }
        }
        fn enqueue(
            driver: &mut ReceiveDriver,
            kind: Kind,
            now: u64,
        ) -> (u64, oneshot::Receiver<Result<Reply, ReceiveError>>) {
            let request = driver.next_request;
            driver.next_request += 1;
            let (reply, result) = oneshot::channel();
            assert!(driver
                .sender
                .try_send(Command {
                    request,
                    expires: now + COMMAND_MS,
                    kind,
                    reply: Some(reply)
                })
                .is_ok());
            (request, result)
        }
        fn pump(engine: &mut ReceiveEngine, backend: &mut Fake, now: u64) {
            backend.clock = now;
            for _ in 0..32 {
                if !engine.pump(backend, now, false) {
                    return;
                }
            }
            panic!("finite fake work failed to quiesce");
        }
        fn begin(
            driver: &mut ReceiveDriver,
            engine: &mut ReceiveEngine,
            backend: &mut Fake,
            now: u64,
        ) -> CaptureEpoch {
            let (_, mut reply) = enqueue(driver, Kind::Begin, now);
            pump(engine, backend, now);
            match reply.try_recv().unwrap().unwrap() {
                Reply::Begun(epoch) => epoch,
                _ => panic!("no epoch"),
            }
        }
        fn input(
            driver: &mut ReceiveDriver,
            engine: &mut ReceiveEngine,
            backend: &mut Fake,
            epoch: CaptureEpoch,
            event: Input,
            now: u64,
        ) -> Result<ReceiveAck, ReceiveError> {
            let (_, mut reply) = enqueue(
                driver,
                Kind::Input {
                    epoch,
                    event,
                    cursor: point(),
                },
                now,
            );
            pump(engine, backend, now);
            match reply.try_recv().unwrap()? {
                Reply::Ack(ack) => Ok(ack),
                _ => panic!("no submission reply"),
            }
        }
        fn release(
            driver: &mut ReceiveDriver,
            engine: &mut ReceiveEngine,
            backend: &mut Fake,
            epoch: CaptureEpoch,
            now: u64,
        ) -> ReceiveAck {
            let (_, mut reply) = enqueue(
                driver,
                Kind::Release {
                    epoch,
                    cursor: None,
                },
                now,
            );
            pump(engine, backend, now);
            match reply.try_recv().unwrap().unwrap() {
                Reply::Ack(ack) => ack,
                _ => panic!("no cleanup reply"),
            }
        }

        #[test]
        fn an_expired_data_command_reports_its_guard_reason_and_still_retires() {
            let (mut driver, mut engine, mut backend, _) = setup(8);
            let epoch = begin(&mut driver, &mut engine, &mut backend, 0);
            let (_, mut reply) = enqueue(
                &mut driver,
                Kind::Pointer {
                    epoch,
                    point: point(),
                },
                0,
            );
            pump(&mut engine, &mut backend, COMMAND_MS + 1);
            assert!(matches!(
                reply.try_recv().unwrap(),
                Err(ReceiveError::Stale)
            ));
            assert_eq!(backend.guard_failures, vec![GuardFailure::Time]);
            assert_ne!(driver.snapshot(epoch), ReceiveSnapshot::Active);
            assert!(!backend.effects.contains(&Effect::Pointer));
        }

        #[tokio::test]
        async fn closed_release_is_idempotent_only_after_the_observed_owner_retires() {
            let (mut driver, mut engine, mut backend, _) = setup(8);
            let epoch = begin(&mut driver, &mut engine, &mut backend, 0);
            assert_eq!(
                input(
                    &mut driver,
                    &mut engine,
                    &mut backend,
                    epoch,
                    Input::Key {
                        usage: 4,
                        down: true,
                    },
                    1,
                ),
                Ok(ReceiveAck::Submitted)
            );
            // The caller's Active observation precedes the Native stop/exit.
            assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::Active);
            driver.control().request_stop();
            pump(&mut engine, &mut backend, 2);
            assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::Retired);
            assert_eq!(driver.control().outcome(), ReceiveAck::Retired);
            assert!(engine.can_exit());
            assert!(backend.effects.contains(&Effect::Key(4, false)));
            assert!(backend.effects.contains(&Effect::Leave));
            let effects = backend.effects.clone();
            drop(engine);
            assert_eq!(
                driver.release(epoch, Some(point())).await,
                Ok(ReceiveAck::Retired)
            );
            assert_eq!(
                backend.effects, effects,
                "closed cleanup must not replay effects"
            );
            assert_eq!(
                driver
                    .release(
                        epoch,
                        Some(ReceivePoint {
                            x: f64::NAN,
                            y: 0.5,
                        }),
                    )
                    .await,
                Err(ReceiveError::Invalid)
            );
        }

        #[tokio::test]
        async fn closed_release_never_confirms_draining_failed_or_unknown_owners() {
            for scenario in ["draining", "failed", "source_lost", "unknown", "new_owner"] {
                let (mut driver, mut engine, mut backend, _) = setup(8);
                let epoch = begin(&mut driver, &mut engine, &mut backend, 0);
                let mut released = epoch;
                match scenario {
                    "draining" => {
                        backend.modifiers = true;
                        driver.control().request_stop();
                        pump(&mut engine, &mut backend, 1);
                        assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::Draining);
                    }
                    "failed" => {
                        engine.fail();
                        assert_eq!(driver.control().outcome(), ReceiveAck::RecoveryRequired);
                    }
                    "source_lost" => {
                        backend.alive = false;
                        pump(&mut engine, &mut backend, 1);
                        assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::RecoveryRequired);
                    }
                    "unknown" => {
                        assert_eq!(
                            release(&mut driver, &mut engine, &mut backend, epoch, 1),
                            ReceiveAck::Submitted
                        );
                        assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::Retired);
                        released.instance += 1;
                        assert_eq!(driver.snapshot(released), ReceiveSnapshot::RecoveryRequired);
                        assert_eq!(driver.control().outcome(), ReceiveAck::Retired);
                    }
                    "new_owner" => {
                        assert_eq!(
                            release(&mut driver, &mut engine, &mut backend, epoch, 1),
                            ReceiveAck::Submitted
                        );
                        assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::Retired);
                        assert_eq!(driver.control().outcome(), ReceiveAck::Retired);
                        let current = begin(&mut driver, &mut engine, &mut backend, 2);
                        assert_eq!(driver.snapshot(current), ReceiveSnapshot::Active);
                        assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::Retired);
                        assert_eq!(driver.control().outcome(), ReceiveAck::Submitted);
                    }
                    _ => unreachable!(),
                }
                drop(engine);
                let effects = backend.effects.clone();
                assert_eq!(
                    driver.release(released, None).await,
                    Err(ReceiveError::Closed)
                );
                assert_eq!(backend.effects, effects);
            }
        }

        #[tokio::test]
        async fn retired_owner_does_not_hide_nonclosed_release_errors() {
            use std::{
                future::{poll_fn, Future},
                task::Poll,
            };
            for error in [
                ReceiveError::Timeout,
                ReceiveError::Stale,
                ReceiveError::QueueFull,
            ] {
                let (mut driver, mut engine, mut backend, _) = setup(8);
                let epoch = begin(&mut driver, &mut engine, &mut backend, 0);
                let control = driver.control();
                let mut pending = Box::pin(driver.release(epoch, None));
                poll_fn(|cx| {
                    assert!(matches!(pending.as_mut().poll(cx), Poll::Pending));
                    Poll::Ready(())
                })
                .await;
                let command = engine.inbox.try_recv().unwrap();
                control.request_stop();
                pump(&mut engine, &mut backend, 1);
                assert_eq!(control.snapshot(epoch), ReceiveSnapshot::Retired);
                assert_eq!(control.outcome(), ReceiveAck::Retired);
                assert!(command.reply.unwrap().send(Err(error)).is_ok());
                assert_eq!(pending.await, Err(error));
            }
        }

        #[test]
        fn takeover_cleans_only_owned_inputs_and_waits_for_suppressed_modifiers_before_local() {
            let (mut driver, mut engine, mut backend, _) = setup(8);
            let epoch = begin(&mut driver, &mut engine, &mut backend, 0);
            assert_eq!(
                input(
                    &mut driver,
                    &mut engine,
                    &mut backend,
                    epoch,
                    Input::Key {
                        usage: 0xe0,
                        down: true
                    },
                    1
                ),
                Ok(ReceiveAck::Submitted)
            );
            backend.modifiers = true;
            engine.control().request_recovery(epoch);
            pump(&mut engine, &mut backend, 2);
            assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::Draining);
            assert!(!engine.can_exit());
            assert!(backend.effects.contains(&Effect::Key(0xe0, false)));
            assert!(
                !backend.effects.contains(&Effect::Key(6, true)),
                "the takeover C must not become an injected action"
            );
            assert!(!backend.effects.contains(&Effect::Leave));
            assert_eq!(
                release(&mut driver, &mut engine, &mut backend, epoch, 3),
                ReceiveAck::Submitted
            );
            backend.modifiers = false;
            pump(&mut engine, &mut backend, 4);
            assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::Retired);
            assert!(engine.can_exit());
            let before = backend.effects.len();
            assert_eq!(
                release(&mut driver, &mut engine, &mut backend, epoch, 5),
                ReceiveAck::Retired
            );
            assert_eq!(
                backend.effects.len(),
                before,
                "idempotent cleanup must not replay Up"
            );
        }

        #[test]
        fn watchdog_stop_and_queued_old_heartbeat_cannot_resurrect_receiving() {
            let (mut driver, mut engine, mut backend, _) = setup(8);
            let epoch = begin(&mut driver, &mut engine, &mut backend, 0);
            input(
                &mut driver,
                &mut engine,
                &mut backend,
                epoch,
                Input::Button {
                    button: 1,
                    down: true,
                },
                1,
            )
            .unwrap();
            assert!(driver
                .sender
                .try_send(Command {
                    request: 0,
                    expires: 0,
                    kind: Kind::Heartbeat {
                        epoch,
                        observed_at: 999
                    },
                    reply: None
                })
                .is_ok());
            pump(&mut engine, &mut backend, 1000);
            assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::Retired);
            assert!(backend.effects.contains(&Effect::Button(1, false)));
            let next = begin(&mut driver, &mut engine, &mut backend, 1001);
            input(
                &mut driver,
                &mut engine,
                &mut backend,
                next,
                Input::Key {
                    usage: 4,
                    down: true,
                },
                1002,
            )
            .unwrap();
            driver.control().request_stop();
            pump(&mut engine, &mut backend, 1003);
            assert_eq!(driver.snapshot(next), ReceiveSnapshot::Retired);
            assert!(backend.effects.contains(&Effect::Key(4, false)));
            assert!(engine.can_exit());
        }

        #[test]
        fn old_data_cleanup_and_cancellation_do_not_revoke_or_mutate_a_new_epoch() {
            let (mut driver, mut engine, mut backend, _) = setup(8);
            let old = begin(&mut driver, &mut engine, &mut backend, 0);
            release(&mut driver, &mut engine, &mut backend, old, 1);
            let current = begin(&mut driver, &mut engine, &mut backend, 2);
            let before = backend.effects.len();
            assert_eq!(
                input(
                    &mut driver,
                    &mut engine,
                    &mut backend,
                    old,
                    Input::Key {
                        usage: 4,
                        down: true
                    },
                    3
                ),
                Err(ReceiveError::Stale)
            );
            assert!(driver.is_current(current));
            assert_eq!(backend.effects.len(), before);
            let request = driver.next_request;
            driver.next_request += 1;
            drop(CancelRequest {
                control: driver.control(),
                request,
                epoch: Some(old),
                armed: true,
            });
            pump(&mut engine, &mut backend, 4);
            assert!(driver.is_current(current));
            assert_eq!(
                release(&mut driver, &mut engine, &mut backend, old, 5),
                ReceiveAck::Retired
            );
            assert!(driver.is_current(current));
        }

        #[test]
        fn cancellation_before_or_after_begin_publication_never_leaves_an_orphan_admission() {
            let (mut driver, mut engine, mut backend, _) = setup(8);
            let (request, mut reply) = enqueue(&mut driver, Kind::Begin, 0);
            drop(CancelRequest {
                control: driver.control(),
                request,
                epoch: None,
                armed: true,
            });
            pump(&mut engine, &mut backend, 1);
            assert!(matches!(
                reply.try_recv().unwrap(),
                Err(ReceiveError::Timeout)
            ));
            assert!(backend.effects.is_empty());
            let admission = driver.next_request;
            let epoch = begin(&mut driver, &mut engine, &mut backend, 2);
            drop(CancelRequest {
                control: driver.control(),
                request: admission,
                epoch: None,
                armed: true,
            });
            assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::Draining);
            pump(&mut engine, &mut backend, 3);
            assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::Retired);
        }

        #[test]
        fn takeover_or_deadline_between_cursor_and_down_prevents_the_late_down() {
            for deadline in [false, true] {
                let (mut driver, mut engine, mut backend, _) = setup(8);
                let epoch = begin(&mut driver, &mut engine, &mut backend, 0);
                if deadline {
                    backend.advance_pointer = 300;
                } else {
                    backend.recover_in_pointer = Some(engine.control());
                }
                assert_eq!(
                    input(
                        &mut driver,
                        &mut engine,
                        &mut backend,
                        epoch,
                        Input::Key {
                            usage: 4,
                            down: true
                        },
                        1
                    ),
                    Err(ReceiveError::Stale)
                );
                assert!(!backend.effects.contains(&Effect::Key(4, true)));
                assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::Retired);
            }
        }

        #[test]
        fn any_suppressed_modifier_domain_blocks_new_combinations_before_leaving_receiving() {
            let (mut driver, mut engine, mut backend, _) = setup(8);
            let epoch = begin(&mut driver, &mut engine, &mut backend, 0);
            backend.modifiers = true;
            assert_eq!(
                input(
                    &mut driver,
                    &mut engine,
                    &mut backend,
                    epoch,
                    Input::Key {
                        usage: 6,
                        down: true
                    },
                    1
                ),
                Err(ReceiveError::Stale)
            );
            assert!(!backend.effects.contains(&Effect::Pointer));
            assert!(!backend.effects.contains(&Effect::Key(6, true)));
            assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::Draining);
            backend.modifiers = false;
            pump(&mut engine, &mut backend, 2);
            assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::Retired);
        }

        #[test]
        fn normal_terminal_cursor_is_ordered_before_owned_up_but_not_replayed_after_takeover() {
            let (mut driver, mut engine, mut backend, _) = setup(8);
            let epoch = begin(&mut driver, &mut engine, &mut backend, 0);
            input(
                &mut driver,
                &mut engine,
                &mut backend,
                epoch,
                Input::Button {
                    button: 1,
                    down: true,
                },
                1,
            )
            .unwrap();
            let before = backend.effects.len();
            let (_, mut reply) = enqueue(
                &mut driver,
                Kind::Release {
                    epoch,
                    cursor: Some(point()),
                },
                2,
            );
            pump(&mut engine, &mut backend, 2);
            assert!(matches!(reply.try_recv().unwrap(), Ok(Reply::Ack(_))));
            assert_eq!(
                &backend.effects[before..],
                [Effect::Pointer, Effect::Button(1, false), Effect::Leave]
            );
            let before = backend.effects.len();
            let (_, mut reply) = enqueue(
                &mut driver,
                Kind::Release {
                    epoch,
                    cursor: Some(point()),
                },
                3,
            );
            pump(&mut engine, &mut backend, 3);
            assert!(matches!(
                reply.try_recv().unwrap(),
                Ok(Reply::Ack(ReceiveAck::Retired))
            ));
            assert_eq!(backend.effects.len(), before);
        }

        #[test]
        fn unknown_down_and_failed_ups_remain_uncertain_force_only_clears_protection_without_injection(
        ) {
            let (mut driver, mut engine, mut backend, _) = setup(8);
            let epoch = begin(&mut driver, &mut engine, &mut backend, 0);
            backend.fail_down = Some(NativeFailure::UnknownOutcome);
            backend.fail_up = true;
            assert_eq!(
                input(
                    &mut driver,
                    &mut engine,
                    &mut backend,
                    epoch,
                    Input::Key {
                        usage: 0xe0,
                        down: true
                    },
                    1
                ),
                Err(ReceiveError::Native(NativeFailure::UnknownOutcome))
            );
            assert_eq!(
                backend
                    .effects
                    .iter()
                    .filter(|effect| **effect == Effect::Key(0xe0, false))
                    .count(),
                3
            );
            assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::RecoveryRequired);
            assert!(!engine.can_exit());
            backend.modifiers = true;
            assert!(driver.control().request_force_return(epoch));
            pump(&mut engine, &mut backend, 2);
            assert!(!backend.effects.contains(&Effect::Force));
            backend.modifiers = false;
            pump(&mut engine, &mut backend, 3);
            assert!(backend.effects.contains(&Effect::Force));
            assert!(engine.can_exit());
            assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::RecoveryRequired);
            assert_eq!(engine.outcome(), ReceiveAck::RecoveryRequired);
            let before = backend.effects.len();
            assert_eq!(
                release(&mut driver, &mut engine, &mut backend, epoch, 4),
                ReceiveAck::RecoveryRequired
            );
            assert_eq!(
                input(
                    &mut driver,
                    &mut engine,
                    &mut backend,
                    epoch,
                    Input::Key {
                        usage: 5,
                        down: true
                    },
                    5
                ),
                Err(ReceiveError::Stale)
            );
            assert_eq!(
                backend.effects.len(),
                before,
                "force-return must never inject further events"
            );
        }

        #[test]
        fn one_failed_release_does_not_prevent_other_owned_keys_buttons_or_modifiers_from_cleanup()
        {
            let (mut driver, mut engine, mut backend, _) = setup(16);
            let epoch = begin(&mut driver, &mut engine, &mut backend, 0);
            for event in [
                Input::Key {
                    usage: 4,
                    down: true,
                },
                Input::Key {
                    usage: 0xe0,
                    down: true,
                },
                Input::Button {
                    button: 1,
                    down: true,
                },
            ] {
                input(&mut driver, &mut engine, &mut backend, epoch, event, 1).unwrap();
            }
            backend.fail_key_up = Some(4);
            engine.control().request_recovery(epoch);
            pump(&mut engine, &mut backend, 2);
            assert_eq!(
                backend
                    .effects
                    .iter()
                    .filter(|effect| **effect == Effect::Key(4, false))
                    .count(),
                3
            );
            assert!(backend.effects.contains(&Effect::Key(0xe0, false)));
            assert!(backend.effects.contains(&Effect::Button(1, false)));
            assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::RecoveryRequired);
            assert!(!engine.can_exit());
        }

        #[test]
        fn known_before_submission_failure_does_not_invent_an_owned_up_and_source_loss_never_blindly_cleans(
        ) {
            let (mut driver, mut engine, mut backend, _) = setup(8);
            let epoch = begin(&mut driver, &mut engine, &mut backend, 0);
            backend.fail_down = Some(NativeFailure::BeforeSubmission);
            assert!(input(
                &mut driver,
                &mut engine,
                &mut backend,
                epoch,
                Input::Key {
                    usage: 4,
                    down: true
                },
                1
            )
            .is_err());
            assert!(!backend.effects.contains(&Effect::Key(4, false)));
            let (mut driver, mut engine, mut backend, _) = setup(8);
            let epoch = begin(&mut driver, &mut engine, &mut backend, 0);
            input(
                &mut driver,
                &mut engine,
                &mut backend,
                epoch,
                Input::Key {
                    usage: 4,
                    down: true,
                },
                1,
            )
            .unwrap();
            backend.alive = false;
            pump(&mut engine, &mut backend, 2);
            assert!(!backend.effects.contains(&Effect::Key(4, false)));
            assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::RecoveryRequired);
            assert!(
                engine.can_exit(),
                "a lost source cannot wait forever for unobservable Up"
            );
        }

        #[tokio::test]
        async fn queue_full_recovers_atomically_and_every_async_request_wakes_the_loop() {
            let (mut driver, mut engine, mut backend, wakes) = setup(1);
            let epoch = begin(&mut driver, &mut engine, &mut backend, 0);
            input(
                &mut driver,
                &mut engine,
                &mut backend,
                epoch,
                Input::Key {
                    usage: 0xe0,
                    down: true,
                },
                1,
            )
            .unwrap();
            assert!(driver.heartbeat(epoch));
            assert!(wakes.load(Ordering::Relaxed) > 0);
            assert_eq!(
                driver
                    .input(
                        epoch,
                        Input::Key {
                            usage: 6,
                            down: true
                        },
                        point()
                    )
                    .await,
                Err(ReceiveError::QueueFull)
            );
            assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::Draining);
            pump(&mut engine, &mut backend, 2);
            assert!(backend.effects.contains(&Effect::Key(0xe0, false)));
            assert!(!backend.effects.contains(&Effect::Key(6, true)));
        }

        #[cfg(any(windows, target_os = "macos"))]
        #[tokio::test]
        async fn missing_pointer_receipt_records_the_first_timeout_and_drains() {
            use crate::input_diagnostics::{Phase, ReceiveLoopPhase};

            let (mut driver, mut engine, mut backend, _) = setup(8);
            let diagnostics = Arc::new(InputDiagnostics::default());
            driver.diagnostics = Some(diagnostics.clone());
            let epoch = begin(&mut driver, &mut engine, &mut backend, now_ms());
            diagnostics.set_receive_phase(ReceiveLoopPhase::Wait);
            let mut polls = 0;
            let result = tokio::select! {
                result = driver.stop_pointer(epoch) => result,
                () = async {
                    loop {
                        tokio::time::sleep(Duration::from_millis(1)).await;
                        if let Ok(command) = engine.inbox.try_recv() {
                            assert!(matches!(command.kind, Kind::StopPointer { .. }));
                            let reply = command.reply.unwrap();
                            assert!(reply.send(Ok(Reply::PointerStopped(false))).is_ok());
                            polls += 1;
                        }
                    }
                } => unreachable!(),
            };
            assert!(polls > 0);
            assert_eq!(result, Err(ReceiveError::Timeout));
            assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::Draining);
            diagnostics.set_receive_phase(ReceiveLoopPhase::Pump);
            diagnostics.record_receive_timeout(ReceiveCommand::Drain);
            let summary = diagnostics.snapshot(Phase::End).to_string();
            assert!(crate::input_diagnostics::is_summary(&summary));
            assert!(summary.ends_with(" first_rx_to=24"));
            pump(&mut engine, &mut backend, now_ms());
            assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::Retired);
        }

        #[tokio::test]
        async fn bounded_timeout_cancels_late_begin_and_down_even_without_any_native_pump_progress()
        {
            let (mut driver, mut engine, mut backend, _) = setup(8);
            #[cfg(target_os = "macos")]
            {
                let diagnostics = Arc::new(InputDiagnostics::default());
                diagnostics.set_receive_phase(crate::input_diagnostics::ReceiveLoopPhase::Pump);
                driver.diagnostics = Some(diagnostics);
            }
            let result = tokio::time::timeout(Duration::from_secs(2), driver.begin())
                .await
                .unwrap();
            assert_eq!(result, Err(ReceiveError::Timeout));
            #[cfg(target_os = "macos")]
            assert!(driver
                .diagnostics
                .as_ref()
                .unwrap()
                .snapshot(crate::input_diagnostics::Phase::End)
                .to_string()
                .ends_with(" first_rx_to=12"));
            let clock = now_ms();
            pump(&mut engine, &mut backend, clock);
            assert!(backend.effects.is_empty());
            let epoch = begin(&mut driver, &mut engine, &mut backend, clock);
            let result = tokio::time::timeout(
                Duration::from_secs(2),
                driver.input(
                    epoch,
                    Input::Key {
                        usage: 4,
                        down: true,
                    },
                    point(),
                ),
            )
            .await
            .unwrap();
            assert_eq!(result, Err(ReceiveError::Timeout));
            assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::Draining);
            let clock = now_ms();
            pump(&mut engine, &mut backend, clock);
            assert!(!backend.effects.contains(&Effect::Key(4, true)));
            assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::Retired);
        }

        #[tokio::test]
        async fn timed_out_scroll_does_not_disconnect_a_receiver_already_draining() {
            let (mut driver, mut engine, mut backend, _) = setup(8);
            let start = now_ms();
            let epoch = begin(&mut driver, &mut engine, &mut backend, start);
            let down = key_down();
            input(&mut driver, &mut engine, &mut backend, epoch, down, start).unwrap();

            // Pause the native pump for one real command deadline.
            let scroll = Input::Scroll { x: 0, y: 1 };
            let result = driver.input(epoch, scroll, point()).await;
            assert_eq!(result, Err(ReceiveError::Timeout));
            assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::Draining);

            // The native owner acknowledges recovery, issues the owed Up, and
            // keeps protection while a Windows injection is still outstanding.
            backend.pending = true;
            let now = now_ms();
            pump(&mut engine, &mut backend, now);
            assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::Draining);
            assert_eq!(up_count(&backend, false), 1);
            assert!(!backend.effects.contains(&Effect::Scroll));
            let effects = backend.effects.clone();
            let release = driver.release(epoch, Some(point())).await;
            let ack = release.unwrap_or_else(|error| panic!("{error}"));
            assert_eq!(ack, ReceiveAck::Submitted);
            assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::Draining);
            assert!(!driver.is_current(epoch));
            assert_eq!(engine.outcome(), ReceiveAck::Submitted);
            assert_eq!(driver.begin().await, Err(ReceiveError::Busy));
            assert!(matches!(engine.inbox.try_recv(), Err(TryRecvError::Empty)));

            backend.pending = false;
            pump(&mut engine, &mut backend, now + 1);
            assert_eq!(&backend.effects[..effects.len()], effects.as_slice());
            assert_eq!(&backend.effects[effects.len()..], &[Effect::Leave]);
            assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::Retired);
            let next = begin(&mut driver, &mut engine, &mut backend, now + 2);
            assert_ne!(epoch, next);
            assert!(driver.is_current(next));
        }

        #[tokio::test]
        async fn release_observes_native_drain_started_after_its_first_poll() {
            use std::future::{poll_fn, Future};
            use std::task::Poll;

            let (mut driver, mut engine, mut backend, _) = setup(8);
            let epoch = begin(&mut driver, &mut engine, &mut backend, now_ms());
            let control = driver.control();
            control.request_recovery(epoch);
            let mut release = Box::pin(driver.release(epoch, None));
            poll_fn(|cx| {
                assert!(release.as_mut().poll(cx).is_pending());
                Poll::Ready(())
            })
            .await;
            // The normal priority check runs before the inbox and SDK cleanup.
            engine.priority(&mut backend, now_ms());
            let ack = release.await.unwrap_or_else(|error| panic!("{error}"));
            assert_eq!(ack, ReceiveAck::Submitted);
            assert_eq!(control.snapshot(epoch), ReceiveSnapshot::Draining);
            assert!(matches!(engine.inbox.try_recv(), Err(TryRecvError::Empty)));
        }

        #[tokio::test]
        async fn requested_recovery_alone_cannot_acknowledge_release() {
            let (mut driver, mut engine, mut backend, _) = setup(8);
            let epoch = begin(&mut driver, &mut engine, &mut backend, now_ms());
            let control = driver.control();
            control.request_recovery(epoch);
            pump(&mut engine, &mut backend, now_ms());
            assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::Retired);
            backend.effects.clear();

            let epoch = begin(&mut driver, &mut engine, &mut backend, now_ms());
            control.request_recovery(epoch);
            assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::Draining);
            let release = driver.release(epoch, None).await;
            assert_eq!(release, Err(ReceiveError::Timeout));
            assert!(!backend.effects.contains(&Effect::Leave));
            pump(&mut engine, &mut backend, now_ms());
            assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::Retired);
        }

        #[tokio::test]
        async fn native_failure_after_drain_starts_still_requires_recovery() {
            let (mut driver, mut engine, mut backend, _) = setup(8);
            let epoch = begin(&mut driver, &mut engine, &mut backend, now_ms());
            let control = driver.control();
            control.request_recovery(epoch);
            let (release, ()) = tokio::join!(
                biased;
                driver.release(epoch, None),
                async {
                    engine.priority(&mut backend, now_ms());
                    backend.alive = false;
                    pump(&mut engine, &mut backend, now_ms());
                },
            );
            assert_eq!(release, Ok(ReceiveAck::RecoveryRequired));
            assert_eq!(control.snapshot(epoch), ReceiveSnapshot::RecoveryRequired);
            assert!(!backend.effects.contains(&Effect::Leave));
        }

        #[tokio::test]
        async fn dropping_an_actually_polled_begin_future_cancels_its_queued_admission() {
            use std::{
                future::{poll_fn, Future},
                task::Poll,
            };
            let (mut driver, mut engine, mut backend, _) = setup(8);
            let mut pending = Box::pin(driver.begin());
            poll_fn(|cx| {
                assert!(matches!(pending.as_mut().poll(cx), Poll::Pending));
                Poll::Ready(())
            })
            .await;
            drop(pending);
            let clock = now_ms();
            pump(&mut engine, &mut backend, clock);
            assert!(backend.effects.is_empty());
            assert!(engine.can_exit());
        }

        #[test]
        fn a_slow_pointer_cannot_hide_a_source_gap_before_owned_modifier_cleanup() {
            let (mut driver, mut engine, mut backend, _) = setup(8);
            backend.observation = Some(crate::SourceObservation::at(
                0,
                std::time::SystemTime::UNIX_EPOCH,
            ));
            let epoch = begin(&mut driver, &mut engine, &mut backend, 0);
            input(
                &mut driver,
                &mut engine,
                &mut backend,
                epoch,
                Input::Key {
                    usage: 0xe0,
                    down: true,
                },
                1,
            )
            .unwrap();
            backend.advance_pointer = 1501;
            let (_, mut reply) = enqueue(
                &mut driver,
                Kind::Pointer {
                    epoch,
                    point: point(),
                },
                2,
            );
            pump(&mut engine, &mut backend, 2);
            // The in-flight SDK request may already have completed; this check
            // promises only to reject subsequent effects, never to interrupt it.
            assert!(matches!(
                reply.try_recv().unwrap(),
                Ok(Reply::Ack(ReceiveAck::Submitted))
            ));
            assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::RecoveryRequired);
            assert!(
                engine.can_exit(),
                "source loss detaches instead of waiting for an unobservable physical Up"
            );
            assert!(engine.active.as_ref().unwrap().ledger.held(Input::Key {
                usage: 0xe0,
                down: true
            }));
            assert!(
                !backend.effects.contains(&Effect::Key(0xe0, false)),
                "no blind owned Up after the 1.5s gap"
            );
        }
        #[test]
        fn cleanup_checks_the_same_observation_after_each_sdk_return_and_stops_before_modifier_up()
        {
            let (mut driver, mut engine, mut backend, _) = setup(8);
            backend.observation = Some(crate::SourceObservation::at(
                0,
                std::time::SystemTime::UNIX_EPOCH,
            ));
            let epoch = begin(&mut driver, &mut engine, &mut backend, 0);
            input(
                &mut driver,
                &mut engine,
                &mut backend,
                epoch,
                Input::Key {
                    usage: 0xe0,
                    down: true,
                },
                1,
            )
            .unwrap();
            input(
                &mut driver,
                &mut engine,
                &mut backend,
                epoch,
                Input::Key {
                    usage: 4,
                    down: true,
                },
                2,
            )
            .unwrap();
            backend.advance_input = 1501;
            driver.control().request_recovery(epoch);
            pump(&mut engine, &mut backend, 3);
            assert!(
                backend.effects.contains(&Effect::Key(4, false)),
                "the first cleanup SDK call was already in flight"
            );
            assert!(
                !backend.effects.contains(&Effect::Key(0xe0, false)),
                "the next owned modifier Up must not be submitted"
            );
            assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::RecoveryRequired);
            assert!(engine.can_exit());
            assert!(engine.active.as_ref().unwrap().ledger.held(Input::Key {
                usage: 0xe0,
                down: true
            }));
        }
        #[test]
        fn begin_refusal_is_busy_only_before_publication_and_permission_failure_stays_required() {
            let (mut driver, mut engine, mut backend, _) = setup(8);
            backend.enter_error = Some(NativeFailure::BeforeSubmission);
            let (_, mut reply) = enqueue(&mut driver, Kind::Begin, 0);
            pump(&mut engine, &mut backend, 0);
            assert!(matches!(reply.try_recv().unwrap(), Err(ReceiveError::Busy)));
            assert!(backend.epoch.is_none());
            assert!(backend.effects.is_empty());
            assert_eq!(driver.control().outcome(), ReceiveAck::Retired);
            backend.enter_error = None;
            let epoch = begin(&mut driver, &mut engine, &mut backend, 1);
            assert!(
                driver.is_current(epoch),
                "ordinary physical-held refusal can be retried"
            );

            let (mut driver, mut engine, mut backend, _) = setup(8);
            backend.enter_error = Some(NativeFailure::PermissionLost);
            let (_, mut reply) = enqueue(&mut driver, Kind::Begin, 0);
            pump(&mut engine, &mut backend, 0);
            assert!(matches!(
                reply.try_recv().unwrap(),
                Err(ReceiveError::Native(NativeFailure::PermissionLost))
            ));
            assert!(backend.epoch.is_none());
            assert!(backend.effects.is_empty());
            assert_eq!(driver.control().outcome(), ReceiveAck::RecoveryRequired);
        }
        fn pair(down: bool, button: bool) -> Input {
            if button {
                Input::Button { button: 1, down }
            } else {
                Input::Key { usage: 4, down }
            }
        }
        fn up_count(backend: &Fake, button: bool) -> usize {
            let expected = if button {
                Effect::Button(1, false)
            } else {
                Effect::Key(4, false)
            };
            backend
                .effects
                .iter()
                .filter(|effect| **effect == expected)
                .count()
        }
        #[test]
        fn owned_normal_up_survives_cursor_failure_and_successful_cleanup_up_is_not_replayed() {
            for button in [false, true] {
                let (mut driver, mut engine, mut backend, _) = setup(8);
                let epoch = begin(&mut driver, &mut engine, &mut backend, 0);
                input(
                    &mut driver,
                    &mut engine,
                    &mut backend,
                    epoch,
                    pair(true, button),
                    1,
                )
                .unwrap();
                backend.fail_pointer = true;
                assert_eq!(
                    input(
                        &mut driver,
                        &mut engine,
                        &mut backend,
                        epoch,
                        pair(false, button),
                        2
                    ),
                    Err(ReceiveError::Native(NativeFailure::BeforeSubmission))
                );
                assert_eq!(
                    up_count(&backend, button),
                    1,
                    "failed cursor skipped normal Up, so Native cleanup still owns one Up"
                );
                assert!(!engine
                    .active
                    .as_ref()
                    .unwrap()
                    .ledger
                    .held(pair(false, button)));
                pump(&mut engine, &mut backend, 3);
                assert_eq!(up_count(&backend, button), 1);
                assert_eq!(
                    driver.snapshot(epoch),
                    ReceiveSnapshot::RecoveryRequired,
                    "error remains visible even after cleanup SDK request"
                );
            }
        }
        #[test]
        fn failed_normal_up_retains_owned_debt_for_cleanup_but_successful_up_never_repeats() {
            for button in [false, true] {
                let (mut driver, mut engine, mut backend, _) = setup(8);
                let epoch = begin(&mut driver, &mut engine, &mut backend, 0);
                input(
                    &mut driver,
                    &mut engine,
                    &mut backend,
                    epoch,
                    pair(true, button),
                    1,
                )
                .unwrap();
                backend.up_failures_remaining = 1;
                assert_eq!(
                    input(
                        &mut driver,
                        &mut engine,
                        &mut backend,
                        epoch,
                        pair(false, button),
                        2
                    ),
                    Err(ReceiveError::Native(NativeFailure::PermissionLost))
                );
                assert_eq!(
                    up_count(&backend, button),
                    2,
                    "one failed normal submission and one owned cleanup request"
                );
                assert!(!engine
                    .active
                    .as_ref()
                    .unwrap()
                    .ledger
                    .held(pair(false, button)));
                pump(&mut engine, &mut backend, 3);
                assert_eq!(up_count(&backend, button), 2);

                let (mut driver, mut engine, mut backend, _) = setup(8);
                let epoch = begin(&mut driver, &mut engine, &mut backend, 0);
                input(
                    &mut driver,
                    &mut engine,
                    &mut backend,
                    epoch,
                    pair(true, button),
                    1,
                )
                .unwrap();
                input(
                    &mut driver,
                    &mut engine,
                    &mut backend,
                    epoch,
                    pair(false, button),
                    2,
                )
                .unwrap();
                driver.control().request_recovery(epoch);
                pump(&mut engine, &mut backend, 3);
                pump(&mut engine, &mut backend, 4);
                assert_eq!(
                    up_count(&backend, button),
                    1,
                    "successfully submitted normal Up retired the owned bit"
                );
                assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::Retired);
            }
        }
        #[test]
        fn definite_before_submission_rolls_back_only_new_down_and_preserves_repeat_owned_debt() {
            for button in [false, true] {
                for already_owned in [false, true] {
                    let (mut driver, mut engine, mut backend, _) = setup(8);
                    let epoch = begin(&mut driver, &mut engine, &mut backend, 0);
                    if already_owned {
                        input(
                            &mut driver,
                            &mut engine,
                            &mut backend,
                            epoch,
                            pair(true, button),
                            1,
                        )
                        .unwrap();
                    }
                    backend.fail_down = Some(NativeFailure::BeforeSubmission);
                    assert_eq!(
                        input(
                            &mut driver,
                            &mut engine,
                            &mut backend,
                            epoch,
                            pair(true, button),
                            2
                        ),
                        Err(ReceiveError::Native(NativeFailure::BeforeSubmission))
                    );
                    assert_eq!(up_count(&backend,button),usize::from(already_owned),
                    "fresh rejected Down invents no Up; rejected repeat retains the original Down");
                    assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::RecoveryRequired);
                }
            }
        }
        fn key_down() -> Input {
            Input::Key {
                usage: 4,
                down: true,
            }
        }
        #[test]
        fn async_fence_keeps_protection_until_effects_return_or_times_out() {
            for settles in [true, false] {
                let (mut driver, mut engine, mut backend, _) = setup(8);
                let epoch = begin(&mut driver, &mut engine, &mut backend, 0);
                let down = key_down();
                let result = input(&mut driver, &mut engine, &mut backend, epoch, down, 1);
                assert_eq!(result, Ok(ReceiveAck::Submitted));
                backend.pending = true;
                let ack = release(&mut driver, &mut engine, &mut backend, epoch, 2);
                assert_eq!(ack, ReceiveAck::Submitted);
                assert!(backend.effects.contains(&Effect::Key(4, false)));
                assert!(!backend.effects.contains(&Effect::Leave));
                assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::Draining);
                if settles {
                    backend.pending = false;
                    pump(&mut engine, &mut backend, 3);
                    assert_eq!(backend.effects.last(), Some(&Effect::Leave));
                    assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::Retired);
                } else {
                    pump(&mut engine, &mut backend, 2 + FENCE_MS);
                    assert!(!backend.effects.contains(&Effect::Leave));
                    assert_eq!(engine.outcome(), ReceiveAck::RecoveryRequired);
                }
            }
        }
        #[test]
        fn an_asynchronously_failed_release_is_owned_again_and_retried() {
            let (mut driver, mut engine, mut backend, _) = setup(8);
            let epoch = begin(&mut driver, &mut engine, &mut backend, 0);
            let down = key_down();
            let result = input(&mut driver, &mut engine, &mut backend, epoch, down, 1);
            assert_eq!(result, Ok(ReceiveAck::Submitted));
            backend.async_up_failures = 1;
            let ack = release(&mut driver, &mut engine, &mut backend, epoch, 2);
            assert_eq!(ack, ReceiveAck::Submitted);
            let up = Effect::Key(4, false);
            let ups = backend.effects.iter().filter(|e| **e == up).count();
            assert_eq!(ups, 2);
            assert_eq!(backend.effects.last(), Some(&Effect::Leave));
            assert_eq!(engine.outcome(), ReceiveAck::RecoveryRequired);
        }
        #[test]
        fn repeated_asynchronous_release_failures_stop_at_the_retry_limit() {
            let (mut driver, mut engine, mut backend, _) = setup(8);
            let epoch = begin(&mut driver, &mut engine, &mut backend, 0);
            let down = key_down();
            let result = input(&mut driver, &mut engine, &mut backend, epoch, down, 1);
            assert_eq!(result, Ok(ReceiveAck::Submitted));
            backend.async_up_failures = 10;
            release(&mut driver, &mut engine, &mut backend, epoch, 2);
            pump(&mut engine, &mut backend, 3);
            let up = Effect::Key(4, false);
            let ups = backend.effects.iter().filter(|e| **e == up).count();
            assert_eq!(ups, usize::from(RETRIES), "retries must not restart");
            assert!(!backend.effects.contains(&Effect::Leave));
            assert_eq!(engine.outcome(), ReceiveAck::RecoveryRequired);
            assert!(engine.active.as_ref().unwrap().ledger.held(key_down()));
        }
        #[test]
        fn a_fresh_down_after_a_clean_release_starts_with_full_retries() {
            let mut ledger = Ledger::default();
            let down = key_down();
            ledger.mark(down, true);
            ledger.failed(down);
            ledger.failed(down);
            ledger.mark(down, false);
            ledger.mark(down, true);
            assert_eq!(ledger.attempts(down), 0);
            ledger.failed(down);
            ledger.reown(down);
            assert_eq!(ledger.attempts(down), 1);
            assert!(ledger.held(down));
        }
        #[test]
        fn an_asynchronous_failure_retires_even_without_another_command() {
            let (mut driver, mut engine, mut backend, _) = setup(8);
            let epoch = begin(&mut driver, &mut engine, &mut backend, 0);
            let down = key_down();
            let result = input(&mut driver, &mut engine, &mut backend, epoch, down, 1);
            assert_eq!(result, Ok(ReceiveAck::Submitted));
            backend.async_failed = true;
            pump(&mut engine, &mut backend, 2);
            assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::RecoveryRequired);
            assert!(backend.effects.contains(&Effect::Key(4, false)));
            assert_eq!(engine.outcome(), ReceiveAck::RecoveryRequired);
        }
        #[test]
        fn unconfirmed_injector_shutdown_reports_recovery_required() {
            let (_driver, mut engine, _backend, _) = setup(8);
            assert_eq!(engine.outcome(), ReceiveAck::Retired);
            engine.mark_unconfirmed();
            assert_eq!(engine.outcome(), ReceiveAck::RecoveryRequired);
        }
        #[tokio::test]
        async fn actual_async_driver_gets_a_reply_without_fixed_per_event_sleep() {
            let (mut driver, mut engine, mut backend, wakes) = setup(8);
            let service = async {
                tokio::task::yield_now().await;
                let clock = now_ms();
                pump(&mut engine, &mut backend, clock);
            };
            let (epoch, ()) = tokio::join!(driver.begin(), service);
            let epoch = epoch.unwrap();
            let service = async {
                tokio::task::yield_now().await;
                let clock = now_ms();
                pump(&mut engine, &mut backend, clock);
            };
            let (ack, ()) = tokio::join!(
                driver.input(
                    epoch,
                    Input::Key {
                        usage: 4,
                        down: true
                    },
                    point()
                ),
                service
            );
            assert_eq!(ack, Ok(ReceiveAck::Submitted));
            assert!(wakes.load(Ordering::Relaxed) >= 2);
            let service = async {
                tokio::task::yield_now().await;
                let clock = now_ms();
                pump(&mut engine, &mut backend, clock);
            };
            let (ack, ()) = tokio::join!(driver.release(epoch, None), service);
            assert!(ack.is_ok());
            assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::Retired);
        }
    }
}

#[cfg(all(test, not(any(windows, target_os = "macos"))))]
pub(crate) use implementation::channel;
#[cfg(any(windows, target_os = "macos"))]
pub(crate) use implementation::{channel, GuardFailure, ReceiveBackend, ReceiveEngine};
#[cfg(any(windows, target_os = "macos", test))]
pub use implementation::{ReceiveControl, ReceiveDriver};

// Unsupported hosts still compile the public session API. They never construct
// a native service, report ready, allocate an input queue or submit an OS event.
#[cfg(not(any(windows, target_os = "macos", test)))]
mod unsupported {
    use super::*;
    use std::{
        cell::Cell,
        marker::PhantomData,
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        },
    };
    #[derive(Clone)]
    pub struct ReceiveControl {
        stop: Arc<AtomicBool>,
    }
    impl ReceiveControl {
        pub(crate) fn pointer_stopped(&self, _epoch: CaptureEpoch) -> bool {
            false
        }
        pub fn snapshot(&self, _epoch: CaptureEpoch) -> ReceiveSnapshot {
            ReceiveSnapshot::RecoveryRequired
        }
        pub fn outcome(&self) -> ReceiveAck {
            ReceiveAck::RecoveryRequired
        }
        pub fn request_recovery(&self, _epoch: CaptureEpoch) -> bool {
            false
        }
        pub fn request_stop(&self) {
            self.stop.store(true, Ordering::Release);
        }
        pub fn stop_requested(&self) -> bool {
            self.stop.load(Ordering::Acquire)
        }
        pub fn can_force_return(&self, _epoch: CaptureEpoch) -> bool {
            false
        }
        pub fn request_force_return(&self, _epoch: CaptureEpoch) -> bool {
            false
        }
        pub fn wake_loop(&self) {}
    }
    pub struct ReceiveDriver {
        control: ReceiveControl,
        _single: PhantomData<Cell<()>>,
    }
    impl ReceiveDriver {
        pub fn control(&self) -> ReceiveControl {
            self.control.clone()
        }
        pub fn snapshot(&self, epoch: CaptureEpoch) -> ReceiveSnapshot {
            self.control.snapshot(epoch)
        }
        pub fn is_current(&self, _epoch: CaptureEpoch) -> bool {
            false
        }
        pub async fn resume_pointer(&mut self, _epoch: CaptureEpoch) -> Result<(), ReceiveError> {
            Err(ReceiveError::Closed)
        }
        pub async fn stop_pointer(&mut self, _epoch: CaptureEpoch) -> Result<(), ReceiveError> {
            Err(ReceiveError::Closed)
        }
        pub async fn begin(&mut self) -> Result<CaptureEpoch, ReceiveError> {
            Err(ReceiveError::Closed)
        }
        pub async fn pointer(
            &mut self,
            _epoch: CaptureEpoch,
            point: ReceivePoint,
        ) -> Result<ReceiveAck, ReceiveError> {
            if !point.valid() {
                return Err(ReceiveError::Invalid);
            }
            Err(ReceiveError::Closed)
        }
        pub async fn input(
            &mut self,
            _epoch: CaptureEpoch,
            event: Input,
            point: ReceivePoint,
        ) -> Result<ReceiveAck, ReceiveError> {
            if !point.valid() || !event.valid() {
                return Err(ReceiveError::Invalid);
            }
            Err(ReceiveError::Closed)
        }
        pub async fn release(
            &mut self,
            _epoch: CaptureEpoch,
            point: Option<ReceivePoint>,
        ) -> Result<ReceiveAck, ReceiveError> {
            if point.is_some_and(|point| !point.valid()) {
                return Err(ReceiveError::Invalid);
            }
            Err(ReceiveError::Closed)
        }
        pub fn heartbeat(&mut self, _epoch: CaptureEpoch) -> bool {
            false
        }
    }
}
#[cfg(not(any(windows, target_os = "macos", test)))]
pub use unsupported::{ReceiveControl, ReceiveDriver};
