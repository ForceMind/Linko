//! One explicit request per click. No saved authorization, no automatic retry.
use super::{Checker, Duration, Instant, Observation, OwnedChild, Readiness};
use eframe::egui;
use std::process::{Command, Stdio};

const TIMEOUT: Duration = Duration::from_secs(120);
const FALLBACK: &str = "请在系统设置 → 隐私与安全性中添加当前屏跃，检查辅助功能和输入监控。";

pub(super) struct Prompt {
    child: Option<OwnedChild>,
    started: Instant,
    left_app: bool,
    finished: Option<Instant>,
}

#[derive(Debug, PartialEq)]
enum Step {
    Wait,
    Recheck,
    Timeout,
}

impl Prompt {
    fn step(&mut self, focused: bool, now: Instant) -> Step {
        self.left_app |= !focused;
        if now.duration_since(self.started) >= TIMEOUT {
            return Step::Timeout;
        }
        // The worker may exit either side of the focus transition. Allow time
        // for Settings to appear, but don't wait forever if it never takes focus.
        if focused
            && self.finished.is_some_and(|end| {
                self.left_app || now.duration_since(end) >= Duration::from_secs(1)
            })
        {
            return Step::Recheck;
        }
        Step::Wait
    }
}

impl Checker {
    pub(crate) fn permission_button(&mut self, ui: &mut egui::Ui, idle: bool) {
        if self.prompt.is_some() {
            ui.weak("请在系统设置中允许屏跃，返回后自动复查。");
        } else if matches!(
            self.readiness(),
            Readiness::Unchecked | Readiness::Accessibility | Readiness::InputMonitoring
        ) && ui
            .add_enabled(idle, egui::Button::new("检查并申请权限…"))
            .clicked()
        {
            self.request_permission();
        }
    }

    pub(crate) fn request_permission(&mut self) {
        if self.needs_poll() {
            return;
        }
        self.result = None;
        let child = std::env::current_exe().and_then(|exe| {
            Command::new(exe.with_file_name("peerglide"))
                .arg("request-input-permission")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
        });
        match child {
            Ok(child) => {
                self.prompt = Some(Prompt {
                    child: Some(OwnedChild(child)),
                    started: Instant::now(),
                    left_app: false,
                    finished: None,
                });
            }
            Err(_) => self.prompt_failed(),
        }
    }

    fn prompt_failed(&mut self) {
        self.cancel_permission();
        self.result = Some(Observation {
            outcome: Err(FALLBACK),
            finished: Instant::now(),
        });
    }

    pub(crate) fn cancel_permission(&mut self) {
        self.prompt = None;
    }

    pub(crate) fn poll_permission(&mut self, ctx: &egui::Context) {
        let Some(prompt) = self.prompt.as_mut() else {
            return;
        };
        let now = Instant::now();
        if let Some(child) = prompt.child.as_mut() {
            match child.0.try_wait() {
                Ok(None) => (),
                Ok(Some(status)) if status.success() => {
                    prompt.child = None;
                    prompt.finished = Some(now);
                }
                _ => return self.prompt_failed(),
            }
        }
        match prompt.step(ctx.input(|i| i.focused), now) {
            Step::Wait => ctx.request_repaint_after(Duration::from_millis(150)),
            Step::Timeout => self.prompt_failed(),
            Step::Recheck => {
                self.cancel_permission();
                self.start();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn returning_and_worker_exit_in_either_order_require_a_fresh_check() {
        let start = Instant::now();
        for early_exit in [true, false] {
            let mut prompt = Prompt {
                child: None,
                started: start,
                left_app: false,
                finished: early_exit.then_some(start),
            };
            assert_eq!(prompt.step(false, start), Step::Wait);
            if !early_exit {
                assert_eq!(prompt.step(true, start), Step::Wait);
                prompt.finished = Some(start);
            }
            assert_eq!(prompt.step(true, start), Step::Recheck);
        }
    }

    #[test]
    fn prompt_is_exclusive_bounded_and_never_grants_input() {
        let now = Instant::now();
        let mut checker = Checker {
            prompt: Some(Prompt {
                child: None,
                started: now,
                left_app: false,
                finished: Some(now),
            }),
            receiver: None,
            cancel: None,
            task: None,
            result: None,
        };
        checker.request_permission();
        checker.start();
        assert!(checker.receiver.is_none() && checker.prompt.as_ref().unwrap().child.is_none());
        assert_eq!(checker.readiness(), Readiness::Checking);
        let prompt = checker.prompt.as_mut().unwrap();
        assert_eq!(prompt.step(true, now), Step::Wait);
        let later = now + Duration::from_secs(2);
        assert_eq!(prompt.step(true, later), Step::Recheck);
        assert_eq!(prompt.step(false, now + TIMEOUT), Step::Timeout);
        checker.prompt_failed();
        assert!(!checker.needs_poll());
        assert_eq!(checker.readiness(), Readiness::Failed);
    }
}
