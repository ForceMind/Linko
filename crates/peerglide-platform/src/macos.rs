//! CoreGraphics event tap and tagged event injection. No permission bypasses.
use super::*;
use crate::display_layout::{Bounds, Display, DisplayId, Layout, Rotation};
use anyhow::{ensure, Context};
use input_diagnostics::ReceiveLoopPhase;
use std::cell::Cell;
use std::{cell::RefCell, ffi::c_void, ptr::null_mut, sync::Mutex};
mod display_query;
mod display_watch;
pub(super) use display_watch::DisplayWatch;
type Ref = *mut c_void;
#[repr(C)]
#[derive(Clone, Copy)]
struct Point {
    x: f64,
    y: f64,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Size {
    width: f64,
    height: f64,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Rect {
    origin: Point,
    size: Size,
}
const TAG: i64 = 0x50474c44;
const KEYBOARD_AUTOREPEAT: u32 = 8;
const WHEEL_AXIS1: u32 = 11;
const WHEEL_AXIS2: u32 = 12;
const WHEEL_CONTINUOUS: u32 = 88;
const WHEEL_FIXED_AXIS1: u32 = 93;
const WHEEL_FIXED_AXIS2: u32 = 94;
const WHEEL_PHASE: u32 = 99;
const WHEEL_MOMENTUM: u32 = 123;
const ONE_LINE: i64 = 1 << 16;
#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn CGMainDisplayID() -> u32;
    fn CGDisplayBounds(display: u32) -> Rect;
    fn CGGetActiveDisplayList(max_displays: u32, displays: *mut u32, count: *mut u32) -> i32;
    fn CGDisplayRotation(display: u32) -> f64;
    fn CGDisplayCopyDisplayMode(display: u32) -> Ref;
    fn CGDisplayModeGetWidth(mode: Ref) -> usize;
    fn CGDisplayModeGetPixelWidth(mode: Ref) -> usize;
    fn CGEventTapCreate(
        location: u32,
        place: u32,
        options: u32,
        mask: u64,
        callback: unsafe extern "C" fn(Ref, u32, Ref, Ref) -> Ref,
        user: Ref,
    ) -> Ref;
    fn CGEventTapEnable(tap: Ref, enable: bool);
    fn CGEventGetLocation(event: Ref) -> Point;
    fn CGEventGetIntegerValueField(event: Ref, field: u32) -> i64;
    fn CGEventGetDoubleValueField(event: Ref, field: u32) -> f64;
    fn CGEventSetIntegerValueField(event: Ref, field: u32, value: i64);
    fn CGEventGetFlags(event: Ref) -> u64;
    fn CGEventSetFlags(event: Ref, flags: u64);
    fn CGEventSourceKeyState(state: i32, key: u16) -> bool;
    fn CGEventSourceButtonState(state: i32, button: u32) -> bool;
    fn CGEventCreateKeyboardEvent(source: Ref, key: u16, down: bool) -> Ref;
    fn CGEventCreateMouseEvent(source: Ref, kind: u32, point: Point, button: u32) -> Ref;
    // Fixed-arity variant. The variadic CGEventCreateScrollWheelEvent names wheel1, and
    // on Apple arm64 a named argument travels in a register but a variadic one on the
    // stack, so declaring wheel1 as variadic delivered a garbage vertical delta.
    fn CGEventCreateScrollWheelEvent2(
        source: Ref,
        unit: u32,
        count: u32,
        wheel1: i32,
        wheel2: i32,
        wheel3: i32,
    ) -> Ref;
    fn CGEventCreate(source: Ref) -> Ref;
    fn CGEventPost(tap: u32, event: Ref);
    // boolean_t is a 32-bit integer on every supported macOS target; CGError is int32_t.
    fn CGAssociateMouseAndMouseCursorPosition(connected: i32) -> i32;
}
extern "C" {
    fn atexit(callback: extern "C" fn()) -> i32;
}
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFRunLoopCommonModes: Ref;
    fn CFMachPortCreateRunLoopSource(allocator: Ref, port: Ref, order: isize) -> Ref;
    fn CFRunLoopGetCurrent() -> Ref;
    fn CFRunLoopAddSource(loop_: Ref, source: Ref, mode: Ref);
    fn CFRunLoopRemoveSource(loop_: Ref, source: Ref, mode: Ref);
    fn CFRunLoopSourceCreate(allocator: Ref, order: isize, context: *mut SourceContext) -> Ref;
    fn CFRunLoopSourceSignal(source: Ref);
    fn CFRunLoopWakeUp(loop_: Ref);
    fn CFRetain(value: *const c_void) -> Ref;
    fn CFRunLoopRunInMode(mode: Ref, seconds: f64, return_after_source: bool) -> i32;
    static kCFRunLoopDefaultMode: Ref;
    fn CFRelease(value: *const c_void);
}
const MAX_ACTIVE_DISPLAYS: usize = 64;

fn active_display_ids() -> Result<Vec<u32>> {
    Ok(active_ids_in(&mut [0; MAX_ACTIVE_DISPLAYS + 1])?.to_vec())
}

fn active_ids_in(ids: &mut [u32; MAX_ACTIVE_DISPLAYS + 1]) -> Result<&[u32]> {
    // One extra element detects a truncated list instead of accepting a partial desktop.
    let mut count = 0;
    // SAFETY: ids has room for the requested capacity and count is writable.
    let result = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
    ensure!(result == 0, "macOS display enumeration failed ({result})");
    let count = count as usize;
    ensure!(
        (1..=MAX_ACTIVE_DISPLAYS).contains(&count),
        "macOS display count outside the snapshot limit"
    );
    Ok(&ids[..count])
}

fn display_metrics(
    id: u32,
    rect: Rect,
    angle: f64,
    width: usize,
    pixel_width: usize,
) -> Result<Display> {
    let rotation = match angle.rem_euclid(360.0) {
        0.0 => Rotation::Upright,
        90.0 => Rotation::Clockwise90,
        180.0 => Rotation::Clockwise180,
        270.0 => Rotation::Clockwise270,
        _ => anyhow::bail!("unsupported macOS display rotation"),
    };
    ensure!(width > 0 && pixel_width > 0, "invalid macOS display mode");
    Ok(Display {
        id: DisplayId(u64::from(id)),
        bounds: Bounds {
            left: rect.origin.x,
            top: rect.origin.y,
            right: rect.origin.x + rect.size.width,
            bottom: rect.origin.y + rect.size.height,
        },
        scale: pixel_width as f64 / width as f64,
        rotation,
    })
}

fn active_display(id: u32) -> Result<Display> {
    // SAFETY: the display ID came from CoreGraphics. Copy returns either a
    // retained mode or null. Release the retained mode after querying it.
    let (rect, angle, width, pixel_width) = unsafe {
        let mode = CGDisplayCopyDisplayMode(id);
        ensure!(
            !mode.is_null(),
            "macOS display mode changed during enumeration"
        );
        let metrics = (
            CGDisplayBounds(id),
            CGDisplayRotation(id),
            CGDisplayModeGetWidth(mode),
            CGDisplayModeGetPixelWidth(mode),
        );
        CFRelease(mode);
        metrics
    };
    display_metrics(id, rect, angle, width, pixel_width)
}

pub(super) fn read_display_layout() -> Result<Layout> {
    let ids = active_display_ids()?;
    let primary = DisplayId(u64::from(*ids.first().context("no active macOS display")?));
    let displays = ids
        .iter()
        .map(|id| active_display(*id))
        .collect::<Result<Vec<_>>>()?;
    ensure!(
        ids == active_display_ids()?,
        "macOS display set changed during enumeration"
    );
    Layout::new(primary, displays)
        .map_err(|error| anyhow::anyhow!("invalid macOS layout: {error:?}"))
}

// ABI from Apple's CFRunLoop.h, version-0 source. The perform callback has
// no input/state work; it just makes RunInMode(returnAfterSource=true) return.
#[repr(C)]
struct SourceContext {
    version: isize,
    info: Ref,
    retain: Option<unsafe extern "C" fn(*const c_void) -> *const c_void>,
    release: Option<unsafe extern "C" fn(*const c_void)>,
    description: Option<unsafe extern "C" fn(*const c_void) -> Ref>,
    equal: Option<unsafe extern "C" fn(*const c_void, *const c_void) -> bool>,
    hash: Option<unsafe extern "C" fn(*const c_void) -> usize>,
    schedule: Option<unsafe extern "C" fn(Ref, Ref, Ref)>,
    cancel: Option<unsafe extern "C" fn(Ref, Ref, Ref)>,
    perform: Option<unsafe extern "C" fn(Ref)>,
}
unsafe extern "C" fn wake_perform(_: Ref) {}
#[derive(Default)]
pub(super) struct ReceiveWake {
    refs: Mutex<Option<(usize, usize)>>,
}
impl ReceiveWake {
    pub(super) fn wake(&self) {
        if let Ok(refs) = self.refs.lock() {
            if let Some((loop_, source)) = *refs {
                // Registration owns retained refs while this mutex is held.
                // Signal+WakeUp are CoreFoundation's cross-thread wake path.
                unsafe {
                    CFRunLoopSourceSignal(source as Ref);
                    CFRunLoopWakeUp(loop_ as Ref);
                }
            }
        }
    }
    unsafe fn register(self: &Arc<Self>) -> Option<WakeRegistration> {
        let mut context = SourceContext {
            version: 0,
            info: null_mut(),
            retain: None,
            release: None,
            description: None,
            equal: None,
            hash: None,
            schedule: None,
            cancel: None,
            perform: Some(wake_perform),
        };
        let source = CFRunLoopSourceCreate(null_mut(), 0, &mut context);
        if source.is_null() {
            return None;
        }
        let loop_ = CFRetain(CFRunLoopGetCurrent());
        CFRunLoopAddSource(loop_, source, kCFRunLoopCommonModes);
        match self.refs.lock() {
            Ok(mut refs) => {
                *refs = Some((loop_ as usize, source as usize));
            }
            Err(_) => {
                CFRunLoopRemoveSource(loop_, source, kCFRunLoopCommonModes);
                CFRelease(source);
                CFRelease(loop_);
                return None;
            }
        }
        Some(WakeRegistration {
            wake: self.clone(),
            loop_,
            source,
        })
    }
}
struct WakeRegistration {
    wake: Arc<ReceiveWake>,
    loop_: Ref,
    source: Ref,
}
impl Drop for WakeRegistration {
    fn drop(&mut self) {
        // First detach cross-thread users, then release on the owning thread.
        *self
            .wake
            .refs
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = None;
        unsafe {
            CFRunLoopRemoveSource(self.loop_, self.source, kCFRunLoopCommonModes);
            CFRelease(self.source);
            CFRelease(self.loop_);
        }
    }
}
pub(super) fn pop_shared_key() -> Option<shared_keyboard::LocalKey> {
    STATE.with_borrow_mut(|state| state.as_mut()?.pairs.local_keys.as_mut()?.pop())
}

pub(super) fn shared_keys_pending() -> bool {
    STATE.with_borrow(|state| {
        state
            .as_ref()
            .and_then(|state| state.pairs.local_keys.as_ref())
            .is_some_and(|queue| !queue.is_empty())
    })
}

pub(super) fn transfer_shared_keys(
    epoch: CaptureEpoch,
    retained: &shared_keyboard::Keys,
    forced: bool,
) {
    STATE.with_borrow_mut(|state| {
        if let Some(state) = state.as_mut() {
            state.transfer_shared_keys(epoch, retained, forced);
        }
    });
}

pub(super) fn suppressed_modifiers_held() -> bool {
    STATE.with_borrow(|state| state.as_ref().is_none_or(HookState::suppressed_modifiers))
}
struct NativeCursor<'a>(Option<&'a input_diagnostics::InputDiagnostics>);
impl source_cursor::CursorBackend for NativeCursor<'_> {
    fn associate(&mut self, connected: bool) -> bool {
        // Synchronous WindowServer request: never called from the tap callback.
        let result = unsafe { CGAssociateMouseAndMouseCursorPosition(i32::from(connected)) };
        if let Some(diagnostics) = self.0.filter(|_| !connected) {
            diagnostics.record_cursor_freeze(result);
        }
        result == 0
    }
}
static SOURCE_CURSOR: Mutex<source_cursor::FreezeState> =
    Mutex::new(source_cursor::FreezeState::new());
extern "C" fn release_source_cursor_at_exit() {
    match SOURCE_CURSOR.try_lock() {
        Ok(mut state) => {
            state.release(&mut NativeCursor(None));
        }
        Err(std::sync::TryLockError::Poisoned(error)) => {
            error.into_inner().release(&mut NativeCursor(None));
        }
        // Another thread is mid-request; reconnecting is the only safe exit state.
        Err(std::sync::TryLockError::WouldBlock) => {
            source_cursor::CursorBackend::associate(&mut NativeCursor(None), true);
        }
    }
}
/// Session-side handoff path, outside callbacks. `current` is evaluated under
/// the same lock as every release, so a stale phase can never disconnect late.
pub(super) fn freeze_source_cursor(
    current: impl FnOnce() -> bool,
    diagnostics: Option<&input_diagnostics::InputDiagnostics>,
) {
    static EXIT_HOOK: std::sync::Once = std::sync::Once::new();
    EXIT_HOOK.call_once(|| unsafe {
        let _ = atexit(release_source_cursor_at_exit);
    });
    let mut state = SOURCE_CURSOR
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    state.freeze(current(), &mut NativeCursor(diagnostics));
}
pub(super) fn release_source_cursor() -> Result<()> {
    let mut state = SOURCE_CURSOR
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    ensure!(
        state.release(&mut NativeCursor(None)),
        "source cursor association could not be restored"
    );
    Ok(())
}
/// Capture loop only, between run-loop slices. Never waits for the session.
/// `remote` is read under the same lock as freeze, so a phase committed and frozen
/// between an early read and this lock can never be reconnected by a stale answer.
fn reconcile_source_cursor(remote: impl FnOnce() -> bool) {
    let mut state = match SOURCE_CURSOR.try_lock() {
        Ok(state) => state,
        Err(std::sync::TryLockError::Poisoned(error)) => error.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return,
    };
    state.reconcile(remote(), &mut NativeCursor(None));
}
struct FractionalWheel {
    route: Option<CaptureRoute>,
    remainder: [i64; 2],
}

impl FractionalWheel {
    const fn new() -> Self {
        Self {
            route: None,
            remainder: [0; 2],
        }
    }

    fn sample(
        &mut self,
        route: CaptureRoute,
        continuous: bool,
        integer: [i16; 2],
        fixed: [i64; 2],
        phase: i64,
        momentum: i64,
    ) -> Option<[i16; 2]> {
        // Inertia belongs to the original remote lease. Never let its tail
        // initiate recovery on a receiver or move a newly selected target.
        if momentum != 0 && self.route != Some(route) {
            return None;
        }
        if phase & (1 | 128) != 0 {
            self.remainder = [0; 2];
        }
        if phase & 8 != 0 {
            *self = Self::new();
            return None;
        }
        let empty = integer == [0; 2] && fixed == [0; 2];
        if empty && self.route != Some(route) {
            *self = Self::new();
            return None;
        }
        let delta = self.steps(route, continuous, integer, fixed);
        if momentum == 3 {
            *self = Self::new();
        } else if phase & 4 != 0 {
            // Keep the owner for a possible inertial continuation.
            self.remainder = [0; 2];
        }
        (!empty).then_some(delta)
    }

    fn steps(
        &mut self,
        route: CaptureRoute,
        continuous: bool,
        integer: [i16; 2],
        fixed: [i64; 2],
    ) -> [i16; 2] {
        if !continuous || !route.remote() {
            self.route = None;
            self.remainder = [0; 2];
            return integer;
        }
        if self.route != Some(route) {
            self.route = Some(route);
            self.remainder = [0; 2];
        }
        std::array::from_fn(|axis| {
            let remainder = &mut self.remainder[axis];
            // Keep native whole-line events and ignore ambiguous fixed-point
            // values that are not fractional when the whole-line field is zero.
            if integer[axis] != 0 || fixed[axis].unsigned_abs() >= ONE_LINE as u64 {
                *remainder = 0;
                return integer[axis];
            }
            let total = *remainder + fixed[axis];
            *remainder = total % ONE_LINE;
            (total / ONE_LINE) as i16
        })
    }
}

thread_local! {
    static WHEEL: RefCell<FractionalWheel> = const { RefCell::new(FractionalWheel::new()) };
    static STARTUP_KEYS: Cell<StartupKeys> = const { Cell::new(StartupKeys::EMPTY) };
}
thread_local! {static STATE:RefCell<Option<HookState>>=const {RefCell::new(None)};}
static MODIFIERS: Mutex<u64> = Mutex::new(0);
static BUTTONS: AtomicU64 = AtomicU64::new(0);
pub(super) fn capture_receiving(
    tx: CaptureEventSender,
    gate: CaptureGate,
    target: InputCapabilities,
    mut engine: receive_driver::ReceiveEngine,
    wake: Arc<ReceiveWake>,
) -> Result<CaptureThread> {
    ensure!(unsafe {AXIsProcessTrusted()},"grant Accessibility and Input Monitoring permissions in System Settings, then restart PeerGlide");
    let reservation = capture_thread::Reservation::acquire()?;
    let (ready, rx) = std::sync::mpsc::sync_channel(1);
    let thread = CaptureThread::spawn_reserved(
        move |stop| unsafe {
            let receive_gate = gate.clone();
            let mut source_health = SourceHealth::new();
            let display_watch = gate
                .0
                .receive_display
                .get()
                .and_then(|selection| DisplayWatch::register(selection.target.display().id));
            let mut backend = NativeReceiveBackend {
                gate: gate.clone(),
                observation: source_health.observation,
                display_watch,
            };
            let mask = [1, 2, 3, 4, 5, 6, 7, 10, 11, 12, 22, 25, 26, 27]
                .iter()
                .fold(0, |a, n| a | 1u64 << n);
            let tap = CGEventTapCreate(0, 0, 0, mask, callback, null_mut());
            if tap.is_null() {
                let _ = ready.send(false);
                return;
            }
            let source = CFMachPortCreateRunLoopSource(null_mut(), tap, 0);
            if source.is_null() {
                CFRelease(tap);
                let _ = ready.send(false);
                return;
            }
            let Some(_wake_registration) = wake.register() else {
                CFRelease(source);
                CFRelease(tap);
                let _ = ready.send(false);
                return;
            };
            // Observe transitions during the startup snapshot. The tap's source is
            // scheduled on this thread only after the initial holds are published.
            CGEventTapEnable(tap, true);
            let startup_keys = initial_startup_keys();
            STARTUP_KEYS.set(startup_keys);
            let state = HookState {
                pairs: PairLedger::with_shared_keyboard(
                    gate.0.shared_keyboard.load(Ordering::Relaxed),
                ),
                stopping: false,
                toggle_route: None,
                tx,
                gate,
                keys: startup_keys.into_tokens().into_iter().collect(),
                buttons: initial_buttons().into_iter().collect(),
                toggle_armed: false,
                target,
            };
            state.update_held();
            STATE.set(Some(state));
            CFRunLoopAddSource(CFRunLoopGetCurrent(), source, kCFRunLoopCommonModes);
            let _ = ready.send(true);
            let mut trace_retirement = std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
                && std::env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted");
            let mut last_turn = std::time::Instant::now();
            loop {
                backend.mark_receive(ReceiveLoopPhase::Desktop);
                super::note_loop_gap(&receive_gate, &mut last_turn);
                // Fail-open path independent of the async session: a watchdog,
                // Emergency, fault or stop that leaves Remote reconnects here.
                reconcile_source_cursor(|| receive_gate.remote_live().is_some());
                reconcile_startup_keys(|code| CGEventSourceKeyState(HID_SYSTEM_STATE, code));
                let debt = STATE
                    .with_borrow(|state| state.as_ref().is_some_and(|s| s.pairs.debt != 0))
                    || receive_gate.receiving_epoch().is_some();
                source_health.sample(&mut backend, debt);
                // SDK posts can reenter callback; never hold STATE across pump.
                backend.mark_receive(ReceiveLoopPhase::Pump);
                let immediate = engine.pump(&mut backend, now_ms(), stop.load(Ordering::Acquire));
                let stopping = stop.load(Ordering::Acquire) || engine.control().stop_requested();
                let keep = STATE.with_borrow_mut(|state| {
                    state.as_mut().is_some_and(|s| s.keep_running(stopping))
                });
                if stopping && trace_retirement {
                    trace_retirement = false;
                    // Aggregate ownership only, outside the event tap.
                    let debt = STATE.with_borrow(|s| s.as_ref().map_or(0, |s| s.pairs.debt));
                    eprintln!(
                        "hosted mac retirement: debt={debt} pending={} engine_ready={}",
                        shared_keys_pending(),
                        engine.can_exit()
                    );
                }
                if !keep && engine.can_exit() {
                    break;
                }
                if !receive_gate.0.healthy.load(Ordering::Acquire) {
                    break;
                }
                backend.mark_receive(ReceiveLoopPhase::Wait);
                let result = CFRunLoopRunInMode(
                    kCFRunLoopDefaultMode,
                    if immediate { 0.0 } else { 0.05 },
                    true,
                );
                STATE.with_borrow_mut(|state| {
                    if let Some(state) = state {
                        state.tx.notify_after_callbacks();
                    }
                });
                if result == 1 || result == 2 {
                    receive_gate.source_lost();
                    break;
                }
            }
            backend.mark_receive(ReceiveLoopPhase::Shutdown);
            engine.pump(&mut backend, now_ms(), true);
            let _ = engine.outcome();
            CGEventTapEnable(tap, false);
            STARTUP_KEYS.set(StartupKeys::EMPTY);
            STATE.with_borrow(|s| {
                if let Some(s) = s {
                    s.gate.disable();
                }
            });
            // The tap is disabled: waiting for an in-flight session request is safe.
            SOURCE_CURSOR
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .finish_capture(&receive_gate, &mut NativeCursor(None));
            CFRunLoopRemoveSource(CFRunLoopGetCurrent(), source, kCFRunLoopCommonModes);
            CFRelease(source);
            CFRelease(tap);
        },
        reservation,
    );
    ensure!(
        rx.recv_timeout(std::time::Duration::from_secs(3))?,
        "CoreGraphics event tap unavailable; check Input Monitoring permission"
    );
    Ok(thread)
}
unsafe extern "C" fn callback(_: Ref, kind: u32, event: Ref, _: Ref) -> Ref {
    if kind >= 0xffff_fffe {
        STATE.with_borrow_mut(|s| {
            if let Some(s) = s {
                if s.stopping && s.pairs.debt == 0 {
                    s.gate.disable();
                } else {
                    s.source_lost();
                }
                s.emit(Captured::Emergency);
            }
        });
        return event;
    }
    let tag = CGEventGetIntegerValueField(event, 42);
    if let Some(ordinal) = macos_pointer_receipt::ordinal(tag) {
        if matches!(kind, 5..=7 | 27) {
            const SOURCE_UNIX_PROCESS_ID: u32 = 41;
            let pid = CGEventGetIntegerValueField(event, SOURCE_UNIX_PROCESS_ID);
            STATE.with_borrow(|state| {
                if let Some((probe, epoch)) = state.as_ref().and_then(|state| {
                    Some((
                        state.gate.0.pointer_receipt.get()?,
                        state.gate.receiving_epoch()?,
                    ))
                }) {
                    probe.observe(epoch, pid, ordinal);
                }
            });
        }
        // Even an old injection must stay out of the physical route.
        return event;
    }
    if tag == TAG {
        if matches!(kind, 5..=7 | 22 | 27) {
            STATE.with(|state| {
                if let Ok(state) = state.try_borrow() {
                    if let Some(diagnostics) =
                        state.as_ref().and_then(|s| s.gate.0.diagnostics.get())
                    {
                        // Our own tagged scroll comes back through the tap as well;
                        // an untagged one would be treated as local physical input.
                        diagnostics.increment(if kind == 22 {
                            input_diagnostics::Count::WheelInjected
                        } else {
                            input_diagnostics::Count::Filtered
                        });
                    }
                }
            });
        }
        return event;
    }
    let block = STATE.with_borrow_mut(|s| {
        let Some(s) = s else {
            return false;
        };
        let callback = s.gate.begin_event();
        let route = callback.route;
        match kind {
            10..=12 => {
                if let Some(diagnostics) = s.gate.0.diagnostics.get().filter(|_| route.remote()) {
                    diagnostics.increment_lease(input_diagnostics::LeaseCount::KeyCaptured);
                }
                let code = CGEventGetIntegerValueField(event, 9) as u16;
                let usage = from_code(code);
                if kind == 12 {
                    if let Some(usage) = usage.filter(|usage| (0xe0..=0xe7).contains(usage)) {
                        clear_startup_key(code);
                        let down = modifier_changed_down(
                            usage,
                            CGEventGetFlags(event),
                            s.physical_key_held(usage),
                        );
                        return s.key_routed(usage, down, route);
                    }
                    // Non-modifier FlagsChanged (such as kVK_CapsLock lock
                    // notifications, lock-guard kVK=255, or companion flags) is
                    // not a reliably paired key stream, and CGEventSourceKeyState
                    // reports Caps Lock as a latched toggle rather than a press.
                    if matches!(route, CaptureRoute::Receiving(_)) {
                        s.gate
                            .request_takeover(route, input_diagnostics::LeaseCount::InputTakeover);
                        return true;
                    }
                    return false;
                }
                let down = kind == 10;
                if (!down || CGEventGetIntegerValueField(event, KEYBOARD_AUTOREPEAT) != 0)
                    && !has_key_down(s, code, usage)
                {
                    // The original Down went to macOS before this tap observed it.
                    // Leave its repeat and Up with the same owner across route changes.
                    return false;
                }
                clear_startup_key(code);
                return match usage {
                    Some(usage) => s.key_routed(usage, down, route),
                    None => s.unsupported_key(code, down),
                };
            }
            5..=7 | 27 => {
                let captured = if route.remote() || matches!(route, CaptureRoute::Receiving(_)) {
                    Captured::Motion {
                        dx: CGEventGetDoubleValueField(event, 4),
                        dy: CGEventGetDoubleValueField(event, 5),
                        route,
                    }
                } else {
                    let p = CGEventGetLocation(event);
                    let b = CGDisplayBounds(CGMainDisplayID());
                    let (x, y) = if s.gate.0.routed_target.get().is_some() {
                        (p.x, p.y)
                    } else {
                        (p.x - b.origin.x, p.y - b.origin.y)
                    };
                    Captured::Position {
                        x,
                        y,
                        width: b.size.width,
                        height: b.size.height,
                        route,
                        primary: s.gate.primary_for_position(route),
                    }
                };
                return s.movement(captured, route);
            }
            1..=4 | 25 | 26 => {
                if kind == 25 || kind == 26 {
                    let number = CGEventGetIntegerValueField(event, 3);
                    if number != 2 {
                        if (3..=31).contains(&number) {
                            let button = (number + 1) as u8;
                            return s.unsupported_button(button, kind == 25, route);
                        }
                        s.gate.disable();
                        s.emit(Captured::UnsupportedInput);
                        return false;
                    }
                }
                let (button, down) = match kind {
                    1 => (1, true),
                    2 => (1, false),
                    3 => (2, true),
                    4 => (2, false),
                    25 => (3, true),
                    _ => (3, false),
                };
                return s.button_routed(button, down, route);
            }
            22 => {
                if let Some(diagnostics) = s.gate.0.diagnostics.get() {
                    diagnostics.increment(input_diagnostics::Count::WheelPhysical);
                }
                let integer = [
                    CGEventGetIntegerValueField(event, WHEEL_AXIS2).clamp(-1200, 1200) as i16,
                    CGEventGetIntegerValueField(event, WHEEL_AXIS1).clamp(-1200, 1200) as i16,
                ];
                let continuous = CGEventGetIntegerValueField(event, WHEEL_CONTINUOUS) != 0;
                let fixed = if continuous {
                    [
                        CGEventGetIntegerValueField(event, WHEEL_FIXED_AXIS2),
                        CGEventGetIntegerValueField(event, WHEEL_FIXED_AXIS1),
                    ]
                } else {
                    [0; 2]
                };
                let phase = CGEventGetIntegerValueField(event, WHEEL_PHASE);
                let momentum = CGEventGetIntegerValueField(event, WHEEL_MOMENTUM);
                let (delta, old_tail) = WHEEL.with_borrow_mut(|wheel| {
                    // A remote gesture can end after the cursor returns. Its
                    // last delta and inertia must not scroll a local window.
                    if wheel.route.is_some_and(|owner| owner != route)
                        && (momentum != 0 || phase & (4 | 8) != 0)
                    {
                        if momentum == 3 || phase & 8 != 0 {
                            *wheel = FractionalWheel::new();
                        }
                        return (None, true);
                    }
                    let delta = wheel.sample(route, continuous, integer, fixed, phase, momentum);
                    (delta, false)
                });
                if let Some([x, y]) = delta {
                    return s.scroll_routed(x, y, route);
                }
                return old_tail
                    || match route {
                        CaptureRoute::Receiving(epoch) => !s.gate.local_pointer(epoch),
                        _ => route.remote(),
                    };
            }
            _ => (),
        }
        if matches!(route, CaptureRoute::Receiving(_)) {
            s.gate
                .request_takeover(route, input_diagnostics::LeaseCount::InputTakeover);
            return true;
        }
        route.remote()
    });
    if block {
        null_mut()
    } else {
        event
    }
}
struct OwnedEvent(Ref);
pub(super) fn cursor_position() -> Option<[f64; 2]> {
    // Read the current position from a private, unposted CoreGraphics event.
    let event = OwnedEvent::created(unsafe { CGEventCreate(null_mut()) }).ok()?;
    let point = unsafe { CGEventGetLocation(event.0) };
    Some([point.x, point.y])
}
impl OwnedEvent {
    fn created(
        event: Ref,
    ) -> std::result::Result<Self, peerglide_actions::execution::NativeFailure> {
        if event.is_null() {
            Err(peerglide_actions::execution::NativeFailure::BeforeSubmission)
        } else {
            Ok(Self(event))
        }
    }
    unsafe fn submit(&self, flags: u64) {
        self.submit_tagged(flags, TAG);
    }

    unsafe fn submit_tagged(&self, flags: u64, tag: i64) {
        CGEventSetFlags(self.0, flags);
        CGEventSetIntegerValueField(self.0, 42, tag);
        // CGEventPost has no result. This is an SDK request, never confirmation
        // that the OS/app accepted it or that a physical key has been released.
        CGEventPost(0, self.0);
    }
}
impl Drop for OwnedEvent {
    fn drop(&mut self) {
        unsafe {
            CFRelease(self.0);
        }
    }
}
fn next_button_state(current: u64, button: u8, down: bool) -> u64 {
    let bit = 1u64 << (button - 1);
    if down {
        current | bit
    } else {
        current & !bit
    }
}
fn commit_created<T>(
    created: Option<T>,
    commit: impl FnOnce(&T),
) -> std::result::Result<T, peerglide_actions::execution::NativeFailure> {
    let event = created.ok_or(peerglide_actions::execution::NativeFailure::BeforeSubmission)?;
    commit(&event);
    Ok(event)
}
pub fn pointer(x: f64, y: f64) -> Result<()> {
    receive_pointer(x, y, || true)
        .map_err(|error| anyhow::anyhow!("native pointer request failed: {error:?}"))
}
pub(super) fn receive_pointer(
    x: f64,
    y: f64,
    still_current: impl FnOnce() -> bool,
) -> std::result::Result<(), peerglide_actions::execution::NativeFailure> {
    use peerglide_actions::execution::NativeFailure;
    if !(ReceivePoint { x, y }).valid() {
        return Err(NativeFailure::BeforeSubmission);
    }
    #[cfg(test)]
    let started = std::time::Instant::now();
    let b = unsafe { CGDisplayBounds(CGMainDisplayID()) };
    receive_global_pointer(
        Point {
            x: b.origin.x + x * (b.size.width - 1.0),
            y: b.origin.y + y * (b.size.height - 1.0),
        },
        still_current,
        #[cfg(test)]
        started,
    )
}

#[cfg(test)]
fn timed_display_call<T>(
    probe: Option<&crate::mouse_handoff_probe::Probe>,
    index: usize,
    call: impl FnOnce() -> T,
) -> T {
    let Some(probe) = probe else {
        return call();
    };
    probe
        .display_call
        .store(index as u64 + 1, Ordering::Release);
    let start = std::time::Instant::now();
    let value = call();
    let us = start.elapsed().as_micros() as u64;
    probe.display_call.store(0, Ordering::Release);
    if index == 0 {
        probe.active_queries.fetch_add(1, Ordering::Relaxed);
    }
    probe.display_last_us[index].store(us, Ordering::Relaxed);
    probe.display_max_us[index].fetch_max(us, Ordering::Relaxed);
    if index == 2 {
        probe.display_checks.fetch_add(1, Ordering::Relaxed);
    }
    value
}

pub(super) fn receive_on_display(
    expected: display_layout::Display,
    _desktop: display_layout::Bounds,
    placement: display_layout::Placement,
    isolated: bool,
    motion: Option<(&DisplayWatch, CaptureEpoch)>,
    mut still_current: impl FnMut() -> bool,
) -> std::result::Result<(), peerglide_actions::execution::NativeFailure> {
    loop {
        let sample = motion
            .map(|(watch, epoch)| watch.begin(expected.id, epoch))
            .transpose()?;
        let mut expired = false;
        let result = checked_display_post(expected, placement, sample, isolated, || {
            expired = sample.is_some_and(|s| s.expired());
            !expired && still_current()
        });
        if expired {
            // The previous sample was consumed by begin. Retry once with a
            // synchronous check, still against the original command deadline.
            continue;
        }
        result?;
        if let (Some((watch, _)), Some(sample)) = (motion, sample) {
            watch.remember(sample);
        }
        return Ok(());
    }
}

fn checked_display_post(
    expected: display_layout::Display,
    placement: display_layout::Placement,
    sample: Option<display_watch::Sample>,
    isolated: bool,
    mut still_current: impl FnMut() -> bool,
) -> std::result::Result<(), peerglide_actions::execution::NativeFailure> {
    use peerglide_actions::execution::NativeFailure;
    let id = u32::try_from(expected.id.0).map_err(|_| NativeFailure::TargetLost)?;
    #[cfg(test)]
    let started = std::time::Instant::now();
    let query = display_query::Query::new(id, sample.is_some_and(|s| s.reused));
    let (rect, rotation) = if isolated {
        query.wait(&mut still_current)?
    } else {
        // Local source return must never queue behind a stalled remote query.
        query.read()?
    };
    #[cfg(test)]
    if STATE.with_borrow(|s| {
        s.as_ref()
            .and_then(|s| s.gate.0.mouse_handoff_probe.get())
            .is_some_and(|p| p.replay_slow_display.swap(false, Ordering::AcqRel))
    }) {
        // Keep the original after-query stall to exercise the final post guard.
        std::thread::sleep(std::time::Duration::from_millis(398));
    }
    let actual = display_layout::Bounds {
        left: rect.origin.x,
        top: rect.origin.y,
        right: rect.origin.x + rect.size.width,
        bottom: rect.origin.y + rect.size.height,
    };
    let angle = match expected.rotation {
        display_layout::Rotation::Upright => 0.0,
        display_layout::Rotation::Clockwise90 => 90.0,
        display_layout::Rotation::Clockwise180 => 180.0,
        display_layout::Rotation::Clockwise270 => 270.0,
    };
    if actual != expected.bounds || rotation.rem_euclid(360.0) != angle {
        return Err(NativeFailure::TargetLost);
    }
    receive_global_pointer(
        Point {
            x: placement.desktop_x,
            y: placement.desktop_y,
        },
        || sample.is_none_or(|s| s.unchanged()) && still_current(),
        #[cfg(test)]
        started,
    )
}

fn receive_global_pointer(
    point: Point,
    still_current: impl FnOnce() -> bool,
    #[cfg(test)] started: std::time::Instant,
) -> std::result::Result<(), peerglide_actions::execution::NativeFailure> {
    use peerglide_actions::execution::NativeFailure;
    #[cfg(test)]
    let located = std::time::Instant::now();
    unsafe {
        let buttons = BUTTONS.load(Ordering::Acquire);
        let (kind, button) = if buttons & 1 != 0 {
            (6, 0)
        } else if buttons & 2 != 0 {
            (7, 1)
        } else if buttons & 4 != 0 {
            (27, 2)
        } else {
            (5, 0)
        };
        let event = OwnedEvent::created(CGEventCreateMouseEvent(null_mut(), kind, point, button))?;
        #[cfg(test)]
        let created = std::time::Instant::now();
        let modifiers = MODIFIERS
            .lock()
            .map_err(|_| NativeFailure::BeforeSubmission)?;
        // CoreGraphics can stall past cancellation. Do not publish a tap ordinal
        // or post a late event even if the display itself still matches.
        if !still_current() {
            return Err(NativeFailure::BeforeSubmission);
        }
        let tag = STATE.with_borrow(|state| {
            let Some(state) = state else {
                return Ok(TAG);
            };
            let gate = &state.gate;
            match (gate.0.pointer_receipt.get(), gate.receiving_epoch()) {
                (Some(tap), Some(epoch)) => {
                    tap.publish(epoch).ok_or(NativeFailure::BeforeSubmission)
                }
                _ => Ok(TAG),
            }
        })?;
        #[cfg(test)]
        let prepared = std::time::Instant::now();
        event.submit_tagged(modifier_flags(*modifiers), tag);
        #[cfg(test)]
        {
            let posted = std::time::Instant::now();
            drop(modifiers);
            drop(event);
            let released = std::time::Instant::now();
            let times = [started, located, created, prepared, posted, released];
            STATE.with_borrow(|state| {
                let gate = state.as_ref().map(|s| &s.gate);
                let Some(probe) = gate.and_then(|g| g.0.mouse_handoff_probe.get()) else {
                    return;
                };
                probe.pointer_posts.fetch_add(1, Ordering::Relaxed);
                for (index, pair) in times.windows(2).enumerate() {
                    let elapsed = pair[1].duration_since(pair[0]).as_micros() as u64;
                    probe.pointer_max_us[index].fetch_max(elapsed, Ordering::Relaxed);
                    probe.pointer_last_us[index].store(elapsed, Ordering::Relaxed);
                }
            });
        }
        Ok(())
    }
}
pub fn inject(event: Input) -> Result<()> {
    receive_inject(event).map_err(|error| anyhow::anyhow!("native input request failed: {error:?}"))
}
pub(super) fn receive_inject(
    event: Input,
) -> std::result::Result<(), peerglide_actions::execution::NativeFailure> {
    use peerglide_actions::execution::NativeFailure;
    if !event.valid() {
        return Err(NativeFailure::BeforeSubmission);
    }
    unsafe {
        // The RAII event exists before any state commit, so allocation failure
        // or a poisoned modifier lock cannot pollute BUTTONS/MODIFIERS or leak.
        match event {
            Input::Key { usage, down } => {
                let code = to_code(usage).ok_or(NativeFailure::BeforeSubmission)?;
                let event =
                    OwnedEvent::created(CGEventCreateKeyboardEvent(null_mut(), code, down))?;
                let mut modifiers = MODIFIERS
                    .lock()
                    .map_err(|_| NativeFailure::BeforeSubmission)?;
                let mut next = *modifiers;
                if (0xe0..=0xe7).contains(&usage) {
                    let bit = 1u64 << (usage - 0xe0);
                    if down {
                        next |= bit;
                    } else {
                        next &= !bit;
                    }
                }
                *modifiers = next;
                event.submit(modifier_flags(next));
            }
            Input::Button { button, down } => {
                let (kind, b) = match (button, down) {
                    (1, true) => (1, 0),
                    (1, false) => (2, 0),
                    (2, true) => (3, 1),
                    (2, false) => (4, 1),
                    (3, true) => (25, 2),
                    (3, false) => (26, 2),
                    _ => return Err(NativeFailure::BeforeSubmission),
                };
                let pos = OwnedEvent::created(CGEventCreate(null_mut()))?;
                let point = CGEventGetLocation(pos.0);
                let modifiers = MODIFIERS
                    .lock()
                    .map_err(|_| NativeFailure::BeforeSubmission)?;
                let next = next_button_state(BUTTONS.load(Ordering::Acquire), button, down);
                let event =
                    OwnedEvent::created(CGEventCreateMouseEvent(null_mut(), kind, point, b)).ok();
                let event = commit_created(event, |_| BUTTONS.store(next, Ordering::Release))?;
                event.submit(modifier_flags(*modifiers));
            }
            Input::Scroll { x, y } => {
                let event = OwnedEvent::created(CGEventCreateScrollWheelEvent2(
                    null_mut(),
                    1,
                    2,
                    i32::from(y),
                    i32::from(x),
                    0,
                ))?;
                let modifiers = MODIFIERS
                    .lock()
                    .map_err(|_| NativeFailure::BeforeSubmission)?;
                event.submit(modifier_flags(*modifiers));
            }
        }
        Ok(())
    }
}
// USB HID usages to documented macOS virtual key positions; intentionally finite MVP coverage.
const KEYS: &[(u16, u16)] = &[
    (4, 0),
    (5, 11),
    (6, 8),
    (7, 2),
    (8, 14),
    (9, 3),
    (10, 5),
    (11, 4),
    (12, 34),
    (13, 38),
    (14, 40),
    (15, 37),
    (16, 46),
    (17, 45),
    (18, 31),
    (19, 35),
    (20, 12),
    (21, 15),
    (22, 1),
    (23, 17),
    (24, 32),
    (25, 9),
    (26, 13),
    (27, 7),
    (28, 16),
    (29, 6),
    (30, 18),
    (31, 19),
    (32, 20),
    (33, 21),
    (34, 23),
    (35, 22),
    (36, 26),
    (37, 28),
    (38, 25),
    (39, 29),
    (40, 36),
    (41, 53),
    (42, 51),
    (43, 48),
    (44, 49),
    (45, 27),
    (46, 24),
    (47, 33),
    (48, 30),
    (49, 42),
    (51, 41),
    (52, 39),
    (53, 50),
    (54, 43),
    (55, 47),
    (56, 44),
    (57, 57),
    (58, 122),
    (59, 120),
    (60, 99),
    (61, 118),
    (62, 96),
    (63, 97),
    (64, 98),
    (65, 100),
    (66, 101),
    (67, 109),
    (68, 103),
    (69, 111),
    (73, 114),
    (74, 115),
    (75, 116),
    (76, 117),
    (77, 119),
    (78, 121),
    (79, 124),
    (80, 123),
    (81, 125),
    (82, 126),
    (0x53, 71),
    (0x54, 75),
    (0x55, 67),
    (0x56, 78),
    (0x57, 69),
    (0x58, 76),
    (0x59, 83),
    (0x5a, 84),
    (0x5b, 85),
    (0x5c, 86),
    (0x5d, 87),
    (0x5e, 88),
    (0x5f, 89),
    (0x60, 91),
    (0x61, 92),
    (0x62, 82),
    (0x63, 65),
    (0x64, 10),
    (0x67, 81),
    (0x68, 105),
    (0x69, 107),
    (0x6a, 113),
    (0x6b, 106),
    (0x6c, 64),
    (0x6d, 79),
    (0x6e, 80),
    (0x6f, 90),
    (0xe0, 59),
    (0xe1, 56),
    (0xe2, 58),
    (0xe3, 55),
    (0xe4, 62),
    (0xe5, 60),
    (0xe6, 61),
    (0xe7, 54),
];
pub(super) fn key_usages() -> Vec<u16> {
    KEYS.iter().map(|k| k.0).collect()
}
fn to_code(u: u16) -> Option<u16> {
    KEYS.iter().find(|p| p.0 == u).map(|p| p.1)
}
fn from_code(c: u16) -> Option<u16> {
    KEYS.iter().find(|p| p.1 == c).map(|p| p.0)
}

// IOLLEvent.h group, left and right flags in HID Control, Shift, Option, Command order.
const MODIFIER_FLAGS: [(u64, u64, u64); 4] = [
    (1 << 18, 0x0001, 0x2000),
    (1 << 17, 0x0002, 0x0004),
    (1 << 19, 0x0020, 0x0040),
    (1 << 20, 0x0008, 0x0010),
];

fn modifier_changed_down(usage: u16, flags: u64, was_down: bool) -> bool {
    let index = usize::from(usage - 0xe0);
    let (group, left, right) = MODIFIER_FLAGS[index % 4];
    if flags & (left | right) != 0 {
        let side = if index < 4 { left } else { right };
        return flags & side != 0;
    }
    // A cleared group is an Up even if its Down preceded capture. With only an
    // active aggregate bit, the other side or a synthetic modifier can keep it set.
    flags & group != 0 && !was_down
}

fn modifier_flags(bits: u64) -> u64 {
    let mut flags = 0;
    for (index, (group, _, _)) in MODIFIER_FLAGS.into_iter().enumerate() {
        if bits & (0x11 << index) != 0 {
            flags |= group;
        }
    }
    flags
}
/// Quartz HID event-source state (`kCGEventSourceStateHIDSystemState`).
const HID_SYSTEM_STATE: i32 = 1;

fn has_key_down(state: &HookState, code: u16, usage: Option<u16>) -> bool {
    if let Some(usage) = usage {
        return state.keys.contains(&usage)
            || !matches!(state.pairs.keys[usize::from(usage)], PairOwner::Empty);
    }
    let token = 0x8000 | (code & 0x7fff);
    state.keys.contains(&token)
        || state.pairs.unknown[usize::from(token / 64)] & (1u64 << (token % 64)) != 0
}

fn sampled_key_token(code: u16) -> u16 {
    from_code(code).unwrap_or(0x8000 | code)
}

#[derive(Clone, Copy, Default)]
struct StartupKeys([u64; 2]);

impl StartupKeys {
    const EMPTY: Self = Self([0, 0]);

    fn sample(mut key_down: impl FnMut(u16) -> bool) -> Self {
        // Only modifiers need a startup snapshot for chord protection. Ordinary
        // keys acquire ownership when the tap observes the initial Down.
        let mut bits = [0u64; 2];
        for &(usage, code) in KEYS {
            if (0xe0..=0xe7).contains(&usage) && key_down(code) {
                bits[usize::from(code / 64)] |= 1u64 << (code % 64);
            }
        }
        Self(bits)
    }

    fn is_empty(self) -> bool {
        self.0 == [0, 0]
    }

    fn clear_code(&mut self, code: u16) {
        if code < 128 {
            self.0[usize::from(code / 64)] &= !(1u64 << (code % 64));
        }
    }

    fn into_tokens(self) -> std::collections::BTreeSet<u16> {
        (0u16..128)
            .filter(|code| self.0[usize::from(*code / 64)] & (1u64 << (*code % 64)) != 0)
            .map(sampled_key_token)
            .collect()
    }

    /// Reconcile startup-polled holds outside callbacks against physical HID
    /// state so a key released before the tap attached (or whose Up was dropped
    /// by another tap/IME) cannot lock `CaptureGate` forever.
    fn reconcile(&mut self, state: &mut HookState, mut key_down: impl FnMut(u16) -> bool) {
        if self.is_empty() {
            return;
        }
        let mut changed = false;
        for code in 0u16..128 {
            let word = usize::from(code / 64);
            let bit = 1u64 << (code % 64);
            if self.0[word] & bit == 0 {
                continue;
            }
            if !key_down(code) {
                self.0[word] &= !bit;
                if state.clear_unowned_startup_key(sampled_key_token(code)) {
                    changed = true;
                }
            }
        }
        if changed {
            state.update_held();
        }
    }
}

fn clear_startup_key(code: u16) {
    let mut startup = STARTUP_KEYS.get();
    if !startup.is_empty() {
        startup.clear_code(code);
        STARTUP_KEYS.set(startup);
    }
}

fn reconcile_startup_keys(key_down: impl FnMut(u16) -> bool) {
    let mut startup = STARTUP_KEYS.get();
    if startup.is_empty() {
        return;
    }
    STATE.with_borrow_mut(|state| {
        if let Some(state) = state {
            startup.reconcile(state, key_down);
        }
    });
    STARTUP_KEYS.set(startup);
}

#[cfg(test)]
fn sampled_keys(key_down: impl FnMut(u16) -> bool) -> std::collections::BTreeSet<u16> {
    StartupKeys::sample(key_down).into_tokens()
}

unsafe fn initial_startup_keys() -> StartupKeys {
    StartupKeys::sample(|code| CGEventSourceKeyState(HID_SYSTEM_STATE, code))
}
fn sampled_buttons(held: u64) -> std::collections::BTreeSet<u8> {
    // Match the existing callback's 0..31 native button numbers. No additional
    // remote button capability or physical-origin proof is created here.
    (0u8..32)
        .filter(|number| held & (1u64 << number) != 0)
        .map(|number| number + 1)
        .collect()
}
unsafe fn initial_buttons() -> std::collections::BTreeSet<u8> {
    // NSEvent's one-time snapshot can include synthesized state. It is used only
    // conservatively to refuse admission while held, never for event tracking or
    // physical provenance. Query physical HID state for the primary buttons.
    let mut held =
        objc2::rc::autoreleasepool(|_| objc2_app_kit::NSEvent::pressedMouseButtons() as u64);
    for number in 0..3 {
        if CGEventSourceButtonState(HID_SYSTEM_STATE, number) {
            held |= 1u64 << number;
        }
    }
    sampled_buttons(held)
}

#[cfg(test)]
mod tests {
    #[test]
    fn failed_button_event_creation_does_not_commit_drag_state() {
        use std::cell::Cell;
        let buttons = Cell::new(1u64);
        let next = super::next_button_state(buttons.get(), 2, true);
        let result = super::commit_created::<()>(None, |_| buttons.set(next));
        assert_eq!(
            result,
            Err(peerglide_actions::execution::NativeFailure::BeforeSubmission)
        );
        assert_eq!(buttons.get(), 1);
        super::commit_created(Some(()), |_| buttons.set(next)).unwrap();
        assert_eq!(buttons.get(), 3);
        let next = super::next_button_state(buttons.get(), 1, false);
        assert_eq!(next, 2, "releasing one button preserves another owned drag");
    }

    use super::*;
    #[test]
    fn startup_other_button_hold_blocks_receiving_until_its_local_up() {
        for number in 3u8..32 {
            let button = number + 1;
            let (tx, mut rx) = capture_events::channel(8).unwrap();
            let mut state = HookState {
                pairs: PairLedger::default(),
                stopping: false,
                toggle_route: None,
                tx,
                gate: CaptureGate::default(),
                keys: Default::default(),
                buttons: sampled_buttons(1u64 << number).into_iter().collect(),
                toggle_armed: false,
                target: InputCapabilities::new(&key_usages(), true, 7, true).unwrap(),
            };
            state.update_held();
            assert!(!state.gate.idle());
            assert!(state.gate.enter_receiving().is_none());
            let local = state.gate.route().unwrap();
            assert!(!state.unsupported_button(button, false, local));
            assert_eq!(state.pairs.debt, 0, "startup Down belonged to the local OS");
            assert!(state.gate.idle());
            assert!(state.gate.enter_receiving().is_some());
            assert!(!state.target.supports(Input::Button { button, down: true }));
            assert!(matches!(rx.try_recv().unwrap(), Captured::UnsupportedInput));
            assert!(
                rx.try_recv().is_err(),
                "other-button input was never forwarded"
            );
        }
    }
    #[test]
    fn key_positions_roundtrip() {
        assert_eq!(from_code(24), Some(0x2e));
        assert_eq!(from_code(81), Some(0x67));
        assert_eq!(to_code(0x66), None);
        for &(u, c) in KEYS {
            assert_eq!(to_code(u), Some(c));
            assert_eq!(from_code(c), Some(u));
        }
    }
    #[test]
    fn both_modifier_sides_preserve_shared_flag() {
        assert_eq!(modifier_flags(0x11), 1 << 18);
        assert_eq!(modifier_flags(0x10), 1 << 18);
        assert_eq!(modifier_flags(0), 0);
    }

    #[tokio::test]
    async fn hosted_mouse_handoff_eligibility_uses_the_existing_event_tap() -> Result<()> {
        if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
            || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
        {
            return Ok(());
        }
        for mapped in [false, true] {
            hosted_pointer_probes(mapped)
                .await
                .with_context(|| format!("macOS handoff mapped={mapped}"))?;
        }
        replay_slow_display().await
    }

    async fn replay_slow_display() -> Result<()> {
        let gate = CaptureGate::default();
        let probe = Arc::new(crate::mouse_handoff_probe::Probe::default());
        gate.0.pointer_stop.store(true, Ordering::Relaxed);
        assert!(gate.0.mouse_handoff_probe.set(probe.clone()).is_ok());
        let (events, _received) = capture_event_channel();
        let mut session = capture_with_gate(
            events,
            input_capabilities(),
            None,
            Some(Arc::new(ReceiveDisplay::select((0.0, 0.0))?)),
            gate,
        )?;
        let mut driver = session.take_receive_driver()?.context("missing driver")?;
        let epoch = driver.begin().await?;
        let point = ReceivePoint { x: 0.5, y: 0.5 };
        probe.replay_slow_display.store(true, Ordering::Release);
        let result = driver.pointer(epoch, point).await;
        ensure!(result == Err(ReceiveError::Timeout), "replay: {result:?}");
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while driver.snapshot(epoch) != ReceiveSnapshot::Retired {
                tokio::time::sleep(std::time::Duration::from_millis(3)).await;
            }
        })
        .await?;
        ensure!(!probe.replay_slow_display.load(Ordering::Acquire));
        let posts = probe.pointer_posts.load(Ordering::Relaxed);
        ensure!(posts == 0, "398ms replay: late pointer posts={posts}");
        let blocked = driver.begin().await?;
        let control = driver.control();
        probe.hold_query.store(true, Ordering::Release);
        let started = std::time::Instant::now();
        let cancel = async {
            while !probe.query_waiting.load(Ordering::Acquire) {
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
            control.request_recovery(blocked)
        };
        let (result, cancelled) = tokio::time::timeout(std::time::Duration::from_secs(1), async {
            tokio::join!(driver.pointer(blocked, point), cancel)
        })
        .await?;
        ensure!(cancelled && result == Err(ReceiveError::Stale));
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            while driver.snapshot(blocked) != ReceiveSnapshot::Retired {
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
        })
        .await?;
        ensure!(probe.query_waiting.load(Ordering::Acquire));
        ensure!(probe.pointer_posts.load(Ordering::Relaxed) == 0);
        let elapsed = started.elapsed();
        // Hold the same reader through one queued and one backpressured
        // command. Neither may inherit the prior result or poison recovery.
        for _ in 0..2 {
            let waiting = driver.begin().await?;
            let result = driver.pointer(waiting, point).await;
            ensure!(matches!(
                result,
                Err(ReceiveError::Stale | ReceiveError::Timeout)
            ));
            tokio::time::timeout(std::time::Duration::from_secs(1), async {
                while driver.snapshot(waiting) != ReceiveSnapshot::Retired {
                    tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                }
            })
            .await?;
            ensure!(probe.query_waiting.load(Ordering::Acquire));
            ensure!(probe.pointer_posts.load(Ordering::Relaxed) == 0);
        }
        probe.hold_query.store(false, Ordering::Release);
        std::io::Write::write_all(
            &mut std::io::stdout().lock(),
            format!("macOS blocked query: retired={elapsed:?} expired=2 posts=0\n").as_bytes(),
        )?;
        let fresh = driver.begin().await?;
        ensure!(fresh != epoch);
        ensure!(fresh != blocked);
        ensure!(driver.pointer(fresh, point).await? == ReceiveAck::Submitted);
        driver.stop_pointer(fresh).await?;
        ensure!(probe.pointer_posts.load(Ordering::Relaxed) == 1);
        driver.release(fresh, None).await?;
        session.shutdown()?;
        std::io::Write::write_all(
            &mut std::io::stdout().lock(),
            b"macOS 398ms replay: timeout, no late post, retired, fresh tap receipt passed\n",
        )?;
        Ok(())
    }

    async fn check_renewals(driver: &mut ReceiveDriver, observer: &CaptureGate) -> Result<()> {
        let tap = observer.0.pointer_receipt.get().context("missing tap")?;
        let mut previous = None;
        for round in 1..=16 {
            let result: Result<()> = async {
                let epoch = driver.begin().await.context("renewal begin")?;
                ensure!(tap.latest(epoch).is_none());
                let x = if round % 2 == 0 { 0.55 } else { 0.45 };
                let point = ReceivePoint { x, y: 0.5 };
                let ack = driver.pointer(epoch, point).await.context("first move")?;
                ensure!(ack == ReceiveAck::Submitted);
                if let Some(old) = previous {
                    ensure!(driver.pointer(old, point).await == Err(ReceiveError::Stale));
                }
                let receipt = tap.latest(epoch).context("missing first ordinal")?;
                driver.stop_pointer(epoch).await.context("first receipt")?;
                ensure!(tap.observed(receipt));
                ensure!(driver.is_current(epoch));
                let ack = driver
                    .release(epoch, None)
                    .await
                    .context("renewal release")?;
                ensure!(ack != ReceiveAck::RecoveryRequired);
                tokio::time::timeout(std::time::Duration::from_millis(500), async {
                    while driver.snapshot(epoch) != ReceiveSnapshot::Retired {
                        tokio::time::sleep(std::time::Duration::from_millis(3)).await;
                    }
                })
                .await
                .context("renewal retirement")?;
                previous = Some(epoch);
                Ok(())
            }
            .await;
            result.with_context(|| format!("renewal round {round}"))?;
        }
        Ok(())
    }

    async fn mapped_handoffs(driver: &mut ReceiveDriver, observer: &CaptureGate) -> Result<()> {
        let epoch = driver.begin().await?;
        let tap = observer.0.pointer_receipt.get().context("missing tap")?;
        for round in 0..4 {
            for step in 0..30 {
                if step % 10 == 0 {
                    ensure!(driver.heartbeat(epoch));
                }
                let x = if step % 2 == 0 { 0.51 } else { 0.49 };
                let ack = driver
                    .pointer(epoch, ReceivePoint { x, y: 0.5 })
                    .await
                    .with_context(|| format!("mapped burst {round} step {step}"))?;
                ensure!(ack == ReceiveAck::Submitted);
                tokio::time::sleep(std::time::Duration::from_millis(16)).await;
            }
            let receipt = tap.latest(epoch).context("missing burst receipt")?;
            driver.stop_pointer(epoch).await?;
            ensure!(tap.observed(receipt));
            ensure!(driver.heartbeat(epoch));
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            driver.resume_pointer(epoch).await?;
        }
        ensure!(driver.release(epoch, None).await? != ReceiveAck::RecoveryRequired);
        Ok(())
    }

    async fn hosted_pointer_probes(mapped: bool) -> Result<()> {
        let gate = CaptureGate::default();
        let probe = Arc::new(crate::mouse_handoff_probe::Probe::default());
        gate.0.shared_keyboard.store(!mapped, Ordering::Relaxed);
        gate.0.pointer_stop.store(true, Ordering::Relaxed);
        assert!(gate.0.mouse_handoff_probe.set(probe.clone()).is_ok());
        let observer = gate.clone();
        let display = if mapped {
            Some(Arc::new(ReceiveDisplay::select((0.0, 0.0))?))
        } else {
            None
        };
        let (events, _received) = capture_event_channel();
        let diagnostics = Arc::new(input_diagnostics::InputDiagnostics::default());
        let mut session = capture_with_gate(
            events,
            input_capabilities(),
            Some(diagnostics.clone()),
            display,
            gate,
        )?;
        let mut driver = session
            .take_receive_driver()?
            .context("missing macOS receive driver")?;
        let result: Result<()> = async {
            let epoch = driver.begin().await.context("receipt begin")?;
            let tap = observer.0.pointer_receipt.get().context("missing tap")?;
            ensure!(tap.latest(epoch).is_none());
            ensure!(!observer.admit_local_pointer(epoch));
            for (index, x) in [0.55, 0.65].into_iter().enumerate() {
                ensure!(
                    driver.pointer(epoch, ReceivePoint { x, y: 0.55 }).await.with_context(|| format!("initial post {index}"))?
                        == ReceiveAck::Submitted
                );
            }
            driver.stop_pointer(epoch).await.context("initial stop")?;
            ensure!(
                driver.pointer(epoch, ReceivePoint { x: 0.75, y: 0.55 }).await
                    == Err(ReceiveError::PointerStopped)
            );
            let receipt = tap.latest(epoch).context("missing submitted macOS pointer ordinal")?;
            ensure!(tap.observed(receipt));
            ensure!(driver.is_current(epoch));
            ensure!(observer.admit_local_pointer(epoch));
            ensure!(observer.pause_local_pointer(epoch, observer.pointer_activity()));
            driver.resume_pointer(epoch).await.context("resume")?;
            ensure!(!observer.admit_local_pointer(epoch));
            ensure!(
                driver.pointer(epoch, ReceivePoint { x: 0.75, y: 0.55 }).await.context("resumed post")?
                    == ReceiveAck::Submitted
            );
            driver.stop_pointer(epoch).await.context("resumed stop")?;
            driver.release(epoch, None).await.context("receipt release")?;
            tokio::time::timeout(std::time::Duration::from_millis(500), async {
                while driver.snapshot(epoch) != ReceiveSnapshot::Retired {
                    tokio::time::sleep(std::time::Duration::from_millis(3)).await;
                }
            })
            .await?;
            let fresh = driver.begin().await.context("receipt fresh begin")?;
            ensure!(!tap.observed(receipt));
            ensure!(!observer.admit_local_pointer(epoch));
            ensure!(tap.latest(fresh).is_none());
            ensure!(driver.stop_pointer(epoch).await == Err(ReceiveError::Stale));
            driver.stop_pointer(fresh).await.context("fresh stop")?;
            driver.release(fresh, None).await.context("receipt fresh release")?;
            tokio::time::timeout(std::time::Duration::from_millis(500), async {
                while driver.snapshot(fresh) != ReceiveSnapshot::Retired {
                    tokio::time::sleep(std::time::Duration::from_millis(3)).await;
                }
            })
            .await?;
            std::io::Write::write_all(
                &mut std::io::stdout().lock(),
                format!("macOS pointer tap receipt: mapped={mapped} last_observed=true old_epoch_rejected=true stopped=true\n").as_bytes(),
            )?;
            check_renewals(&mut driver, &observer).await?;
            std::io::Write::write_all(
                &mut std::io::stdout().lock(),
                format!("macOS first move receipts: mapped={mapped} rounds=16\n").as_bytes(),
            )?;
            if mapped {
                return mapped_handoffs(&mut driver, &observer).await;
            }
            crate::mouse_handoff_probe::exercise(&mut driver, &probe, async || {
                unsafe {
                let cursor =
                    OwnedEvent::created(CGEventCreate(null_mut())).map_err(ReceiveError::Native)?;
                let Point { x, y } = CGEventGetLocation(cursor.0);
                let motion = OwnedEvent::created(CGEventCreateMouseEvent(
                    null_mut(),
                    5,
                    Point { x: x + 4.0, y },
                    0,
                ))
                .map_err(ReceiveError::Native)?;
                CGEventSetIntegerValueField(motion.0, 4, 4);
                CGEventPost(0, motion.0);
            }
                Ok(())
            })
            .await
        }
        .await;
        let pending = probe.display_call.load(Ordering::Acquire);
        let shutdown = session.shutdown();
        if mapped {
            let peaks = probe.display_max_us.each_ref();
            let max = peaks.map(|v| v.load(Ordering::Relaxed));
            let stages = probe.display_last_us.each_ref();
            let last = stages.map(|v| v.load(Ordering::Relaxed));
            let calls = probe.display_checks.load(Ordering::Relaxed);
            let active = probe.active_queries.load(Ordering::Relaxed);
            let names = [
                "none",
                "CGGetActiveDisplayList",
                "CGDisplayBounds",
                "CGDisplayRotation",
            ];
            let pending = names[pending as usize];
            std::io::Write::write_all(
                &mut std::io::stdout().lock(),
                format!("macOS display checks={calls} active_queries={active} pending={pending} list_bounds_rotation_max_us={max:?} last_us={last:?}\n").as_bytes(),
            )?;
            if result.is_ok() {
                ensure!(calls >= 139, "missing mapped display checks");
                ensure!(active >= 22 && active < calls, "mapped query reuse missing");
            }
        }
        if result.is_err() {
            let stages = probe.pointer_last_us.each_ref();
            let last = stages.map(|v| v.load(Ordering::Relaxed));
            eprintln!("macOS last completed pointer stages_us: {last:?}");
        }
        let peaks = probe.pointer_max_us.each_ref();
        let [display, create, prepare, post, release] = peaks.map(|v| v.load(Ordering::Relaxed));
        std::io::Write::write_all(
            &mut std::io::stdout().lock(),
            format!("macOS pointer max_us: mapped={mapped} display={display} create={create} prepare={prepare} tag_post={post} release={release}\n").as_bytes(),
        )?;
        let summary = diagnostics
            .snapshot(input_diagnostics::Phase::End)
            .to_string();
        result.with_context(|| summary.clone())?;
        shutdown?;
        ensure!(!summary.contains("first_rx_to="), "{summary}");
        Ok(())
    }

    fn callback_gate() -> (CaptureGate, CaptureEvents) {
        let (state, events) = crate::hook_tests::state(32);
        let gate = state.gate.clone();
        STATE.set(Some(state));
        (gate, events)
    }

    fn flags_changed_code(code: u16, flags: u64, tagged: bool) -> bool {
        extern "C" {
            fn CGEventSetType(event: Ref, kind: u32);
        }
        // Deliver an unposted CoreGraphics event to the real callback on this test thread.
        unsafe {
            let raw = CGEventCreateKeyboardEvent(null_mut(), code, true);
            let event = OwnedEvent::created(raw).unwrap();
            CGEventSetType(event.0, 12);
            CGEventSetFlags(event.0, flags);
            CGEventSetIntegerValueField(event.0, 42, if tagged { TAG } else { 0 });
            callback(null_mut(), 12, event.0, null_mut()).is_null()
        }
    }

    fn flags_changed(usage: u16, flags: u64, tagged: bool) -> bool {
        flags_changed_code(to_code(usage).unwrap(), flags, tagged)
    }

    fn keyboard_event(code: u16, down: bool, repeat: bool) -> bool {
        unsafe {
            let raw = CGEventCreateKeyboardEvent(null_mut(), code, down);
            let event = OwnedEvent::created(raw).unwrap();
            CGEventSetIntegerValueField(event.0, KEYBOARD_AUTOREPEAT, i64::from(repeat));
            callback(null_mut(), if down { 10 } else { 11 }, event.0, null_mut()).is_null()
        }
    }

    #[test]
    fn ordinary_keys_require_an_observed_down_and_keep_their_owner() {
        let code = to_code(4).unwrap();
        let unknown = 127;
        assert_eq!(from_code(unknown), None);
        let (gate, mut events) = callback_gate();
        let token = gate.prepare_commit(gate.snapshot().epoch()).unwrap();
        assert!(matches!(
            gate.commit_from(token, u64::MAX, now_ms()),
            CaptureCommit::Committed(_)
        ));
        for key in [code, unknown] {
            assert!(!keyboard_event(key, true, true));
            assert!(!keyboard_event(key, false, false));
        }
        let outgoing = gate.snapshot();
        assert!(outgoing.remote());
        assert_eq!(gate.held_inputs(), 0);
        assert!(events.try_recv().is_err());

        let diagnostics = Arc::new(input_diagnostics::InputDiagnostics::default());
        assert!(gate.0.diagnostics.set(diagnostics.clone()).is_ok());
        for down in [true, false] {
            assert!(keyboard_event(code, down, false));
            assert!(matches!(
                events.try_recv().unwrap(),
                Captured::Input {
                    event: Input::Key { usage: 4, down: pressed },
                    route,
                } if pressed == down && route == outgoing
            ));
        }
        assert_eq!(
            diagnostics
                .snapshot(input_diagnostics::Phase::End)
                .lease()
                .count(input_diagnostics::LeaseCount::KeyCaptured),
            2
        );
        assert_eq!(gate.held_inputs(), 0);

        gate.disable();
        let epoch = gate.enter_receiving().unwrap();
        for key in [code, unknown] {
            assert!(!keyboard_event(key, true, true));
            assert!(!keyboard_event(key, false, false));
            assert_eq!(gate.receiving_epoch(), Some(epoch));
            assert_eq!(gate.held_inputs(), 0);
            assert!(events.try_recv().is_err());

            assert!(keyboard_event(key, true, false));
            assert!(keyboard_event(key, true, true));
            assert_eq!(gate.held_inputs(), 1);
            assert!(keyboard_event(key, false, false));
            assert_eq!(gate.held_inputs(), 0);
        }
        assert!(gate.leave_receiving(epoch, false));

        assert!(!keyboard_event(code, true, false));
        assert!(!keyboard_event(code, true, true));
        assert_eq!(gate.held_inputs(), 1);
        assert!(gate.prepare_commit(gate.snapshot().epoch()).is_none());
        assert!(gate.enter_receiving().is_none());
        assert!(!keyboard_event(code, false, false));
        assert!(gate.prepare_commit(gate.snapshot().epoch()).is_some());
        assert!(gate.enter_receiving().is_some());
        let _ = STATE.take();
    }

    #[test]
    fn startup_ordinary_key_stuck_down_allows_handoff_and_receiving() {
        let non_modifiers = sampled_keys(|code| matches!(code, 0 | 57 | 71 | 127));
        assert!(non_modifiers.is_empty());
        assert_eq!(sampled_keys(|_| true), (0xe0..=0xe7).collect());

        let (tx, _rx) = capture_events::channel(8).unwrap();
        let state = HookState {
            pairs: PairLedger::default(),
            stopping: false,
            toggle_route: None,
            tx,
            gate: CaptureGate::default(),
            keys: non_modifiers.into_iter().collect(),
            buttons: Default::default(),
            toggle_armed: false,
            target: InputCapabilities::new(&key_usages(), true, 7, true).unwrap(),
        };
        state.update_held();
        assert!(state.gate.idle());
        assert_eq!(state.gate.held_inputs(), 0);
        assert!(state
            .gate
            .prepare_commit(state.gate.snapshot().epoch())
            .is_some());
        assert!(state.gate.enter_receiving().is_some());
    }

    #[test]
    fn startup_key_reconciliation_clears_released_holds_and_keeps_live_pairs() {
        let ctrl = to_code(0xe0).unwrap();
        let shift = to_code(0xe1).unwrap();
        let mut startup = StartupKeys::sample(|code| code == ctrl || code == shift);
        let (tx, _rx) = capture_events::channel(8).unwrap();
        let mut state = HookState {
            pairs: PairLedger::default(),
            stopping: false,
            toggle_route: None,
            tx,
            gate: CaptureGate::default(),
            keys: startup.into_tokens().into_iter().collect(),
            buttons: Default::default(),
            toggle_armed: false,
            target: InputCapabilities::new(&key_usages(), true, 7, true).unwrap(),
        };
        state.update_held();
        assert_eq!(state.gate.held_inputs(), 2);

        // The tap now owns Shift, while Control only has a startup sample.
        let local = state.gate.route().unwrap();
        assert!(!state.key_routed(0xe1, true, local));
        startup.clear_code(shift);

        startup.reconcile(&mut state, |_| false);
        assert_eq!(state.gate.held_inputs(), 1);
        assert!(state.physical_key_held(0xe1));
        assert!(!state.physical_key_held(0xe0));

        assert!(!state.key_routed(0xe1, false, local));
        assert_eq!(state.gate.held_inputs(), 0);
        assert!(state.gate.idle());
    }

    #[test]
    fn companion_flags_do_not_clear_a_sampled_modifier() {
        struct ResetState;
        impl Drop for ResetState {
            fn drop(&mut self) {
                STARTUP_KEYS.set(StartupKeys::EMPTY);
                let _ = STATE.take();
            }
        }

        let (gate, mut events) = callback_gate();
        let _reset = ResetState;
        let code = to_code(0xe1).unwrap();
        let startup = StartupKeys::sample(|candidate| candidate == code);
        STARTUP_KEYS.set(startup);
        STATE.with_borrow_mut(|state| {
            let state = state.as_mut().unwrap();
            state.keys = startup.into_tokens().into_iter().collect();
            state.update_held();
        });

        assert!(!flags_changed(4, 0, false));
        reconcile_startup_keys(|candidate| candidate == code);
        assert_eq!(gate.held_inputs(), 1);
        assert!(gate.prepare_commit(gate.snapshot().epoch()).is_none());
        assert!(gate.enter_receiving().is_none());

        reconcile_startup_keys(|_| false);
        assert_eq!(gate.held_inputs(), 0);
        assert!(gate.prepare_commit(gate.snapshot().epoch()).is_some());
        assert!(gate.enter_receiving().is_some());
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn caps_lock_and_non_modifier_flags_changed_do_not_hold_the_gate() {
        const ALPHA_SHIFT: u64 = 1 << 16;
        struct ResetState;
        impl Drop for ResetState {
            fn drop(&mut self) {
                let _ = STATE.take();
            }
        }
        let (gate, mut events) = callback_gate();
        let _reset = ResetState;

        assert!(!flags_changed(57, ALPHA_SHIFT, false));
        assert!(!flags_changed(57, 0, false));
        assert!(!flags_changed_code(48, ALPHA_SHIFT, false));
        assert!(!flags_changed_code(255, ALPHA_SHIFT, false));
        assert_eq!(gate.held_inputs(), 0);
        assert!(gate.idle());
        assert!(events.try_recv().is_err());
        assert!(gate.prepare_commit(gate.snapshot().epoch()).is_some());

        let epoch = gate.enter_receiving().unwrap();
        assert!(flags_changed(57, ALPHA_SHIFT, false));
        assert_eq!(gate.held_inputs(), 0);
        assert!(gate.leave_receiving(epoch, false));
    }

    #[test]
    fn modifier_release_without_a_captured_down_keeps_mouse_handoff_available() {
        let (gate, _events) = callback_gate();
        for usage in 0xe0..=0xe7 {
            assert!(!flags_changed(usage, 0, false));
            assert_eq!(
                gate.held_inputs(),
                0,
                "an unmatched release invented a hold"
            );
        }
        assert!(gate.prepare_commit(gate.snapshot().epoch()).is_some());
        let _ = STATE.take();
    }

    #[test]
    fn repeated_and_two_sided_shift_flags_preserve_the_mouse_admission_guard() {
        const SHIFT: u64 = 1 << 17;
        let (gate, _events) = callback_gate();
        assert!(!flags_changed(0xe1, SHIFT | 2, false));
        assert!(!flags_changed(0xe1, SHIFT | 2, false));
        assert_eq!(gate.held_inputs(), 1, "repeated left Shift is still down");
        assert!(gate.prepare_commit(gate.snapshot().epoch()).is_none());
        assert!(!flags_changed(0xe5, SHIFT | 2 | 4, false));
        assert_eq!(gate.held_inputs(), 2);
        assert!(!flags_changed(0xe1, SHIFT | 4, false));
        assert!(!flags_changed(0xe1, SHIFT | 4, false));
        assert!(!flags_changed(0xe5, 0, true));
        assert_eq!(gate.held_inputs(), 1, "right Shift remains physically held");
        assert!(gate.enter_receiving().is_none());
        assert!(!flags_changed(0xe5, 0, false));
        assert!(gate.enter_receiving().is_some());
        let _ = STATE.take();
    }

    #[test]
    fn modifier_release_allows_committed_source_motion_into_the_capture_queue() {
        struct ResetState;
        impl Drop for ResetState {
            fn drop(&mut self) {
                let _ = STATE.take();
            }
        }
        fn filtered_count(diagnostics: &input_diagnostics::InputDiagnostics) -> u32 {
            diagnostics
                .snapshot(input_diagnostics::Phase::Sample)
                .to_string()
                .split_ascii_whitespace()
                .find_map(|field| field.strip_prefix("filtered="))
                .unwrap()
                .parse()
                .unwrap()
        }
        fn mouse_moved(point: Point, delta: (i64, i64), tagged: bool) -> bool {
            // Deliver an unposted CoreGraphics move to the real callback on this test thread.
            unsafe {
                let raw = CGEventCreateMouseEvent(null_mut(), 5, point, 0);
                let event = OwnedEvent::created(raw).unwrap();
                CGEventSetIntegerValueField(event.0, 4, delta.0);
                CGEventSetIntegerValueField(event.0, 5, delta.1);
                CGEventSetIntegerValueField(event.0, 42, if tagged { TAG } else { 0 });
                callback(null_mut(), 5, event.0, null_mut()).is_null()
            }
        }

        let (gate, mut events) = callback_gate();
        let _reset = ResetState;
        let diagnostics = Arc::new(input_diagnostics::InputDiagnostics::default());
        assert!(gate.0.diagnostics.set(diagnostics.clone()).is_ok());

        let local = gate.route().unwrap();
        let CaptureRoute::Local(local_epoch) = local else {
            panic!("expected local capture route");
        };
        assert!(!flags_changed(0xe1, 0, false));
        assert!(matches!(
            events.try_recv().unwrap(),
            Captured::Input {
                event: Input::Key { down: false, .. },
                route: CaptureRoute::Local(epoch),
            } if epoch == local_epoch
        ));

        let bounds = unsafe { CGDisplayBounds(CGMainDisplayID()) };
        let left = Point {
            x: bounds.origin.x,
            y: bounds.origin.y + bounds.size.height * 0.5,
        };
        assert!(!mouse_moved(left, (-12, 0), false));
        let Captured::Position { x, route, .. } = events.try_recv().unwrap() else {
            panic!("left edge did not reach the local position queue");
        };
        assert_eq!(route, local);
        assert!(x.abs() <= 1.0);
        let edge = Point {
            x: bounds.origin.x + (bounds.size.width - 1.0).max(0.0),
            y: bounds.origin.y + bounds.size.height * 0.5,
        };
        assert!(!mouse_moved(edge, (0, 0), false));
        let Captured::Position {
            x,
            y,
            width,
            height,
            route,
            primary,
        } = events.try_recv().unwrap()
        else {
            panic!("expected local edge position before commit");
        };
        assert_eq!(route, local);
        assert_eq!(primary, None);
        assert!((x - (edge.x - bounds.origin.x)).abs() <= 1.0);
        assert!((y - (edge.y - bounds.origin.y)).abs() <= 1.0);
        assert_eq!((width, height), (bounds.size.width, bounds.size.height));

        assert!(!mouse_moved(edge, (5, -2), true));
        assert!(events.try_recv().is_err());
        assert_eq!(filtered_count(&diagnostics), 1);

        let token = gate.prepare_commit(local_epoch).unwrap();
        let CaptureCommit::Committed(epoch) = gate.commit_from(token, u64::MAX, now_ms()) else {
            panic!("released source must admit the handoff");
        };
        assert!(!mouse_moved(edge, (9, 4), true));
        assert!(events.try_recv().is_err());
        assert_eq!(filtered_count(&diagnostics), 2);

        for _ in 0..64 {
            assert!(mouse_moved(edge, (0, 0), false));
        }
        assert!(events.try_recv().is_err());
        assert_eq!(gate.route(), Some(CaptureRoute::Remote(epoch)));
        assert!(mouse_moved(Point { x: 0.0, y: 10.0 }, (-12, 3), false));
        let Captured::Motion { dx, dy, route } = events.try_recv().unwrap() else {
            panic!("expected remote motion after the handoff");
        };
        assert_eq!(route, CaptureRoute::Remote(epoch));
        assert_eq!((dx, dy), (-12.0, 3.0));

        gate.disable();
        let restored = gate.route().unwrap();
        let CaptureRoute::Local(restored_epoch) = restored else {
            panic!("expected local route after release");
        };
        assert_ne!(restored_epoch, local_epoch);
        assert_ne!(restored_epoch, epoch);
        let interior = Point {
            x: bounds.origin.x + bounds.size.width * 0.5,
            y: bounds.origin.y + bounds.size.height * 0.5,
        };
        assert!(!mouse_moved(interior, (0, 0), false));
        let Captured::Position { x, y, route, .. } = events.try_recv().unwrap() else {
            panic!("expected local position after release");
        };
        assert_eq!(route, restored);
        assert!((x - (interior.x - bounds.origin.x)).abs() <= 1.0);
        assert!((y - (interior.y - bounds.origin.y)).abs() <= 1.0);
    }

    #[test]
    fn protected_modifier_with_only_group_flags_keeps_its_physical_up() {
        const SHIFT: u64 = 1 << 17;
        let (gate, _events) = callback_gate();
        let epoch = gate.enter_receiving().unwrap();
        assert!(flags_changed(0xe1, SHIFT, false));
        assert!(!flags_changed(0xe1, 0, true));
        assert_eq!(gate.held_inputs(), 1);
        assert!(suppressed_modifiers_held());
        // An injected modifier can keep the aggregate bit set on the physical Up.
        assert!(flags_changed(0xe1, SHIFT, false));
        assert_eq!(gate.held_inputs(), 0);
        assert!(!suppressed_modifiers_held());
        assert!(gate.leave_receiving(epoch, false));
        let _ = STATE.take();
    }
}

#[cfg(test)]
mod display_layout_tests {
    use super::*;

    #[test]
    fn macos_display_metrics_keep_oriented_bounds_and_backing_scale() -> Result<()> {
        let rect = Rect {
            origin: Point { x: -700.0, y: 30.0 },
            size: Size {
                width: 700.0,
                height: 1200.0,
            },
        };
        let display = display_metrics(19, rect, 90.0, 700, 1400)?;
        assert_eq!(display.id, DisplayId(19));
        assert!((display.bounds.left + 700.0).abs() < f64::EPSILON);
        assert!(display.bounds.right.abs() < f64::EPSILON);
        assert!((display.bounds.bottom - 1230.0).abs() < f64::EPSILON);
        assert!((display.scale - 2.0).abs() < f64::EPSILON);
        assert_eq!(display.rotation, Rotation::Clockwise90);
        assert!(display_metrics(19, rect, 45.0, 700, 1400).is_err());
        assert!(display_metrics(19, rect, 0.0, 0, 1400).is_err());
        Ok(())
    }
}

#[cfg(test)]
pub(super) fn probe_scroll(gate: &CaptureGate, phase: i64, momentum: i64, fixed: i64) -> bool {
    let (mut state, _events) = crate::hook_tests::state(32);
    state.gate = gate.clone();
    STATE.set(Some(state));
    let blocked = unsafe {
        let raw = CGEventCreateScrollWheelEvent2(null_mut(), 0, 2, 0, 0, 0);
        let event = OwnedEvent::created(raw).unwrap();
        CGEventSetIntegerValueField(event.0, WHEEL_CONTINUOUS, 1);
        CGEventSetIntegerValueField(event.0, WHEEL_PHASE, phase);
        CGEventSetIntegerValueField(event.0, WHEEL_MOMENTUM, momentum);
        CGEventSetIntegerValueField(event.0, WHEEL_FIXED_AXIS1, fixed);
        callback(null_mut(), 22, event.0, null_mut()).is_null()
    };
    let _ = STATE.take();
    blocked
}

#[cfg(test)]
mod fractional_wheel_tests {
    use super::*;

    fn epoch(generation: u64) -> CaptureEpoch {
        CaptureEpoch {
            instance: 1,
            generation,
        }
    }

    #[test]
    fn returned_cursor_drops_remote_tail_and_allows_new_local_scroll() {
        let gate = CaptureGate::default();
        let token = gate.prepare_commit(gate.snapshot().epoch()).unwrap();
        assert!(matches!(
            gate.commit_from(token, u64::MAX, now_ms()),
            CaptureCommit::Committed(_)
        ));
        assert!(probe_scroll(&gate, 1, 0, ONE_LINE / 2));
        gate.disable();
        assert!(!gate.snapshot().remote());
        assert!(probe_scroll(&gate, 4, 0, ONE_LINE / 2));
        for momentum in 1..=3 {
            assert!(probe_scroll(&gate, 0, momentum, ONE_LINE / 2));
        }
        assert!(!probe_scroll(&gate, 1, 0, ONE_LINE / 2));
        assert!(!probe_scroll(&gate, 4, 0, 0));
        assert!(!probe_scroll(&gate, 0, 1, ONE_LINE / 2));
        assert!(!probe_scroll(&gate, 0, 3, 0));
    }

    #[test]
    fn fractions_and_inertia_are_scoped_to_one_gesture_and_lease() {
        let mut wheel = FractionalWheel::new();
        let a = CaptureRoute::Remote(epoch(1));
        let b = CaptureRoute::Remote(epoch(2));
        let mut half = |route, phase, momentum| {
            wheel.sample(route, true, [0; 2], [ONE_LINE / 2, 0], phase, momentum)
        };
        assert_eq!(half(a, 1, 0), Some([0, 0]));
        assert_eq!(half(a, 8, 0), None);
        assert_eq!(half(a, 0, 1), None);
        assert_eq!(half(a, 1, 0), Some([0, 0]));
        assert_eq!(half(a, 1, 0), Some([0, 0]));
        assert_eq!(half(a, 4, 0), Some([1, 0]));
        assert_eq!(half(a, 0, 1), Some([0, 0]));
        assert_eq!(half(a, 0, 2), Some([1, 0]));
        assert_eq!(half(b, 0, 2), None);
        assert_eq!(half(b, 0, 3), None);
        assert_eq!(half(b, 1, 0), Some([0, 0]));
    }

    #[test]
    fn sub_line_scroll_accumulates_independent_axes_and_preserves_sign() {
        let mut wheel = FractionalWheel::new();
        let route = CaptureRoute::Remote(epoch(1));
        let fixed = [-ONE_LINE / 2, ONE_LINE / 4];
        assert_eq!(wheel.steps(route, true, [0; 2], fixed), [0, 0]);
        assert_eq!(wheel.steps(route, true, [0; 2], fixed), [-1, 0]);
        assert_eq!(wheel.steps(route, true, [0; 2], fixed), [0, 0]);
        assert_eq!(wheel.steps(route, true, [0; 2], fixed), [-1, 1]);
    }

    #[test]
    fn routing_discrete_input_and_ambiguous_fixed_values_reset_remainders() {
        let mut wheel = FractionalWheel::new();
        let first = CaptureRoute::Remote(epoch(1));
        let next = CaptureRoute::Remote(epoch(2));
        let local = CaptureRoute::Local(epoch(3));
        let fixed = [ONE_LINE / 2, -ONE_LINE / 2];
        assert_eq!(wheel.steps(first, true, [0; 2], fixed), [0, 0]);
        assert_eq!(wheel.steps(next, true, [0; 2], fixed), [0, 0]);
        assert_eq!(wheel.steps(local, true, [2, 3], fixed), [2, 3]);
        assert_eq!(wheel.steps(next, true, [0; 2], fixed), [0, 0]);
        assert_eq!(wheel.steps(next, false, [4, -5], fixed), [4, -5]);
        assert_eq!(wheel.steps(next, true, [0; 2], fixed), [0, 0]);
        assert_eq!(
            wheel.steps(next, true, [0; 2], [i64::MAX, i64::MIN]),
            [0, 0]
        );
        assert_eq!(wheel.steps(next, true, [0; 2], fixed), [0, 0]);
    }
}
