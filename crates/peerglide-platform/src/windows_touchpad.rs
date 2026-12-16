//! Window-local Precision Touchpad API check. Never opt the input thread in.
use anyhow::{ensure, Result};
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::HWND,
    System::LibraryLoader::{GetModuleHandleW, GetProcAddress},
    UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_EX_NOACTIVATE, WS_POPUP},
};

type RegisterWindow = unsafe extern "system" fn(HWND, i32) -> i32;

/// Probe only documented named exports. A missing entry point must not
/// prevent older systems from loading Linko or change v5 scroll support.
pub fn probe_window() -> Result<&'static str> {
    // SAFETY: the process imports user32 for the window operations below.
    // The module is borrowed for the duration of this synchronous call.
    let register = unsafe {
        let module = GetModuleHandleW(windows_sys::w!("user32.dll"));
        ensure!(!module.is_null(), "user32 unavailable");
        let Some(entry) = GetProcAddress(module, windows_sys::s!("RegisterTouchpadCapableWindow"))
        else {
            return Ok("window_api_missing");
        };
        if GetProcAddress(module, windows_sys::s!("GetPointerTouchpadInfo")).is_none() {
            return Ok("contact_api_missing");
        }
        // winuser.h: BOOL WINAPI RegisterTouchpadCapableWindow(HWND, BOOL).
        std::mem::transmute::<unsafe extern "system" fn() -> isize, RegisterWindow>(entry)
    };
    // SAFETY: a new hidden window using a predefined class, never presented
    // or activated. Registration and destruction stay on its creating thread.
    unsafe {
        let hwnd = CreateWindowExW(
            WS_EX_NOACTIVATE,
            windows_sys::w!("STATIC"),
            null(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        ensure!(!hwnd.is_null(), "touchpad probe window creation failed");
        let result = registration(|enable| register(hwnd, i32::from(enable)) != 0);
        ensure!(DestroyWindow(hwnd) != 0, "touchpad window cleanup failed");
        result
    }
}

fn registration(mut set: impl FnMut(bool) -> bool) -> Result<&'static str> {
    if !set(true) {
        return Ok("registration_rejected");
    }
    ensure!(set(false), "touchpad window unregister failed");
    Ok("registered_and_removed")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_successful_registration_requires_removal() {
        for (enabled, removed) in [(false, false), (true, false), (true, true)] {
            let mut calls = Vec::new();
            let result = registration(|on| {
                calls.push(on);
                if on {
                    enabled
                } else {
                    removed
                }
            });
            if !enabled {
                assert_eq!(calls, [true]);
                assert_eq!(result.unwrap(), "registration_rejected");
            } else {
                assert_eq!(calls, [true, false]);
                if removed {
                    assert_eq!(result.unwrap(), "registered_and_removed");
                } else {
                    assert!(result.is_err());
                }
            }
        }
    }
}
