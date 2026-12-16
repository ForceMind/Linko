//! Source cursor ownership lives exclusively on the existing capture thread.
//! The session publishes one epoch, then waits outside all hook callbacks.
use super::*;
use std::mem::size_of;
use std::ptr::null_mut;
use std::time::Duration;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

#[cfg(test)]
pub(super) static REJECT_NEXT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
pub(super) static DEFER_BASELINE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

const CLASS: *const u16 = windows_sys::w!("LinkoActiveSourceCursor");

fn info() -> Option<CURSORINFO> {
    let mut state = CURSORINFO {
        cbSize: size_of::<CURSORINFO>() as u32,
        ..CURSORINFO::default()
    };
    // SAFETY: caller-owned storage with a matching size.
    (unsafe { GetCursorInfo(&mut state) } != 0).then_some(state)
}

unsafe extern "system" fn panel_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_SETCURSOR && wparam == hwnd as usize && lparam as u16 == HTCLIENT as u16 {
        // Keep the owner's current selection during both baseline and hide.
        return 1;
    }
    DefWindowProcW(hwnd, message, wparam, lparam)
}

struct Panel {
    hwnd: HWND,
    front: HWND,
    previous: HCURSOR,
    since: u64,
    waiting: bool,
    baseline_attempts: u32,
}

impl Panel {
    unsafe fn open() -> Option<Self> {
        static REGISTERED: OnceLock<bool> = OnceLock::new();
        let module = GetModuleHandleW(std::ptr::null());
        if !*REGISTERED.get_or_init(|| {
            let class = WNDCLASSW {
                lpfnWndProc: Some(panel_proc),
                hInstance: module,
                lpszClassName: CLASS,
                ..WNDCLASSW::default()
            };
            RegisterClassW(&class) != 0
        }) {
            return None;
        }
        let before = info()?;
        let front = GetForegroundWindow();
        if front.is_null() || before.flags == CURSOR_SUPPRESSED {
            eprintln!(
                "Windows cursor admission: foreground={} flags={} handle={}",
                !front.is_null(),
                before.flags,
                !before.hCursor.is_null()
            );
            return None;
        }
        let point = before.ptScreenPos;
        let hwnd = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            CLASS,
            std::ptr::null(),
            WS_POPUP,
            point.x.saturating_sub(5),
            point.y.saturating_sub(5),
            11,
            11,
            null_mut(),
            null_mut(),
            module,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return None;
        }
        let mut panel = Self {
            hwnd,
            front,
            previous: before.hCursor,
            // Each phase starts its own clock once the window is ready.
            since: 0,
            baseline_attempts: 0,
            waiting: before.flags != CURSOR_SHOWING || before.hCursor.is_null(),
        };
        // On the disposable hosted desktop, delay panel preparation before
        // the first baseline request, independent of the deferred readback.
        #[cfg(test)]
        if DEFER_BASELINE.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(55));
        }
        // Zero alpha would also remove the window from hit testing.
        if SetLayeredWindowAttributes(hwnd, 0, 1, LWA_ALPHA) == 0 {
            return None;
        }
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        if GetForegroundWindow() != front || WindowFromPoint(info()?.ptScreenPos) != hwnd {
            eprintln!("Windows cursor admission: panel missed or focus changed");
            return None;
        }
        // A preceding key or desktop transition can leave no cursor at all.
        // Establish a visible client cursor on our own window before hiding
        // it. Never count an inherited hidden state as a successful handoff.
        #[cfg(test)]
        if DEFER_BASELINE.load(Ordering::Acquire) {
            panel.waiting = true;
        }
        if panel.waiting {
            let arrow = LoadCursorW(null_mut(), IDC_ARROW);
            if arrow.is_null() {
                return None;
            }
            panel.previous = arrow;
            panel.since = now_ms();
        } else if !panel.hide() {
            return None;
        }
        Some(panel)
    }

    fn hide(&mut self) -> bool {
        self.waiting = false;
        self.since = now_ms();
        // SAFETY: the owner just verified the hit and foreground.
        unsafe { SetCursor(null_mut()) };
        #[cfg(test)]
        {
            !REJECT_NEXT.swap(false, Ordering::AcqRel)
        }
        #[cfg(not(test))]
        {
            true
        }
    }

    fn advance(&mut self) -> bool {
        if !self.waiting {
            return true;
        }
        if now_ms().saturating_sub(self.since) >= 50 {
            eprintln!(
                "Windows cursor admission: client cursor unavailable after {} attempts",
                self.baseline_attempts
            );
            return false;
        }
        // SAFETY: the window and shared arrow belong to this message loop.
        let owns = |s: CURSORINFO| unsafe {
            s.flags != CURSOR_SUPPRESSED
                && WindowFromPoint(s.ptScreenPos) == self.hwnd
                && GetForegroundWindow() == self.front
        };
        if !info().is_some_and(owns) {
            return false;
        }
        self.baseline_attempts = self.baseline_attempts.saturating_add(1);
        unsafe { SetCursor(self.previous) };
        #[cfg(test)]
        if DEFER_BASELINE.swap(false, Ordering::AcqRel) {
            return true;
        }
        let Some(state) = info() else {
            return false;
        };
        if !owns(state) {
            return false;
        }
        // Pump messages before another observation. A pending baseline
        // cannot acknowledge the request, even when the cursor is null.
        state.flags != CURSOR_SHOWING || state.hCursor != self.previous || self.hide()
    }

    fn hidden(&self) -> bool {
        // SAFETY: read-only observations of our live window on its owning thread.
        info().is_some_and(|state| unsafe {
            state.flags == 0
                && state.hCursor.is_null()
                && WindowFromPoint(state.ptScreenPos) == self.hwnd
                && GetForegroundWindow() == self.front
        })
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        // SAFETY: same thread as creation. Do not overwrite a new cursor
        // selected by another window. No ShowCursor counter is modified.
        unsafe {
            if info().is_some_and(|s| WindowFromPoint(s.ptScreenPos) == self.hwnd)
                && GetCursor().is_null()
            {
                SetCursor(self.previous);
            }
            DestroyWindow(self.hwnd);
        }
    }
}

// Zero is idle. Even tokens request ownership, the low bit acknowledges it.
// Gate instances never share this slot and committed generations start at one.
pub(super) fn confirmed(gate: &CaptureGate, epoch: CaptureEpoch) -> bool {
    gate.remote_live() == Some(epoch)
        && gate.0.cursor_request.load(Ordering::Acquire) == ((epoch.generation << 1) | 1)
        && info().is_some_and(|s| s.flags == 0 && s.hCursor.is_null())
        && gate.remote_live() == Some(epoch)
}

fn wake(gate: &CaptureGate) {
    if let Some(control) = gate.0.receive.get() {
        control.wake_loop();
    }
}

pub(super) fn acquire(gate: &CaptureGate, epoch: CaptureEpoch) -> bool {
    let slot = &gate.0.cursor_request;
    let request = epoch.generation << 1;
    if gate.remote_live() != Some(epoch)
        || slot
            .compare_exchange(0, request, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
    {
        return false;
    }
    wake(gate);
    let until = now_ms().saturating_add(250);
    while gate.remote_live() == Some(epoch) && now_ms() < until {
        if slot.load(Ordering::Acquire) != request {
            return confirmed(gate, epoch);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    eprintln!("Windows cursor admission: expired or cancelled");
    false
}

pub(super) fn restored(gate: &CaptureGate) -> bool {
    let slot = &gate.0.cursor_request;
    if slot.load(Ordering::Acquire) == 0 {
        return true;
    }
    wake(gate);
    let until = now_ms().saturating_add(250);
    while slot.load(Ordering::Acquire) != 0 {
        if now_ms() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    true
}

fn parked() -> bool {
    // SAFETY: the capture thread runs in the same PMv2 space as pointer().
    unsafe {
        let mut point = POINT::default();
        GetCursorPos(&mut point) != 0
            && point.x.abs_diff(GetSystemMetrics(SM_CXSCREEN) / 2) <= 2
            && point.y.abs_diff(GetSystemMetrics(SM_CYSCREEN) / 2) <= 2
    }
}

#[derive(Default)]
pub(super) struct Owner {
    panel: Option<Panel>,
}

impl Owner {
    pub(super) fn wait_ms(&self) -> u32 {
        // The ordinary idle wait would consume the entire baseline deadline.
        if self.panel.as_ref().is_some_and(|panel| panel.waiting) {
            5
        } else {
            50
        }
    }

    pub(super) fn tick(&mut self, gate: &CaptureGate, stopping: bool) {
        let slot = &gate.0.cursor_request;
        let token = slot.load(Ordering::Acquire);
        if token == 0 {
            return;
        }
        let epoch = CaptureEpoch {
            instance: gate.0.instance,
            generation: token >> 1,
        };
        if !stopping && gate.remote_live() == Some(epoch) {
            if self.panel.is_none() && token & 1 == 0 {
                // Wait for the submitted parking motion to reach the desktop.
                if !parked() {
                    return;
                }
                // SAFETY: called from the hook owner's ordinary message loop,
                // never inside a hook callback or with STATE borrowed.
                self.panel = unsafe { Panel::open() };
            }
            if self.panel.as_mut().is_some_and(|panel| !panel.advance()) {
                drop(self.panel.take());
            }
            if let Some(panel) = &self.panel {
                if panel.waiting {
                    return;
                }
                if panel.hidden() && gate.remote_live() == Some(epoch) {
                    if token & 1 == 0 && now_ms().saturating_sub(panel.since) >= 20 {
                        slot.store(token | 1, Ordering::Release);
                    }
                    return;
                }
                if token & 1 == 0 && now_ms().saturating_sub(panel.since) < 50 {
                    return;
                }
                if let Some(s) = info() {
                    eprintln!(
                        "Windows cursor lost: flags={} handle={} hit={} foreground={}",
                        s.flags,
                        !s.hCursor.is_null(),
                        unsafe { WindowFromPoint(s.ptScreenPos) == panel.hwnd },
                        unsafe { GetForegroundWindow() == panel.front }
                    );
                }
            }
        }
        if gate.source_commit_current(epoch) {
            gate.disable();
        }
        drop(self.panel.take());
        if info().is_some_and(|s| s.flags == CURSOR_SHOWING && !s.hCursor.is_null()) {
            slot.store(0, Ordering::Release);
        } else if stopping {
            gate.source_lost();
        }
    }
}
