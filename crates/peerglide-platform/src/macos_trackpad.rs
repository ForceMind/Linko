//! Main-thread, pass-through observation during the opt-in gesture lab only.
use block2::RcBlock;
use objc2::{rc::Retained, runtime::AnyObject, MainThreadMarker};
use objc2_app_kit::{NSApplication, NSEvent, NSEventMask, NSEventPhase, NSEventType};
use std::{cell::RefCell, ptr::NonNull, rc::Rc};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Waiting,
    Began,
    Changed,
    Ended,
    Cancelled,
}

impl Phase {
    fn advance(&mut self, phase: NSEventPhase) {
        if phase == NSEventPhase::Began {
            *self = Self::Began;
        } else if matches!(*self, Self::Began | Self::Changed) {
            if phase == NSEventPhase::Changed {
                *self = Self::Changed;
            } else if phase == NSEventPhase::Ended {
                *self = Self::Ended;
            } else if phase == NSEventPhase::Cancelled {
                *self = Self::Cancelled;
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Swipe {
    Left,
    Right,
    Up,
    Down,
}

impl Swipe {
    fn direction(dx: f64, dy: f64) -> Option<Self> {
        match (dx, dy) {
            (1., 0.) => Some(Self::Left),
            (-1., 0.) => Some(Self::Right),
            (0., 1.) => Some(Self::Up),
            (0., -1.) => Some(Self::Down),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
enum Raw {
    Continuous(NSEventType, NSEventPhase),
    Swipe(f64, f64),
}

#[derive(Clone, Copy)]
struct Sample {
    raw: Raw,
    x: f64,
    y: f64,
}

#[derive(Default)]
struct Buffer {
    window: Option<isize>,
    events: [Option<Sample>; 32],
    len: usize,
    phases: [Phase; 2],
    swipe: Option<Swipe>,
}

impl Buffer {
    fn push(&mut self, sample: Sample) {
        if self.len == self.events.len() {
            self.reset();
        }
        self.events[self.len] = Some(sample);
        self.len += 1;
    }

    fn reset(&mut self) {
        self.len = 0;
        self.events.fill(None);
        self.phases = [Phase::Waiting; 2];
        self.swipe = None;
    }

    fn drain(&mut self, [left, bottom, right, top]: [f64; 4]) -> [Phase; 2] {
        for slot in &mut self.events[..self.len] {
            let Some(event) = slot.take() else {
                continue;
            };
            if !(left..right).contains(&event.x) || !(bottom..top).contains(&event.y) {
                self.phases = [Phase::Waiting; 2];
                self.swipe = None;
                continue;
            }
            match event.raw {
                Raw::Continuous(kind, phase) => {
                    let index = usize::from(kind == NSEventType::Rotate);
                    self.phases[index].advance(phase);
                }
                Raw::Swipe(dx, dy) => self.swipe = Swipe::direction(dx, dy),
            }
        }
        self.len = 0;
        self.phases
    }
}

pub struct WindowGestures {
    main: MainThreadMarker,
    token: Retained<AnyObject>,
    buffer: Rc<RefCell<Buffer>>,
}

impl WindowGestures {
    pub fn start() -> Option<Self> {
        let main = MainThreadMarker::new()?;
        let buffer = Rc::new(RefCell::new(Buffer::default()));
        let sink = Rc::clone(&buffer);
        let handler = RcBlock::new(move |ptr: NonNull<NSEvent>| {
            // SAFETY: AppKit lends this event for the duration of local dispatch.
            let event = unsafe { ptr.as_ref() };
            if let Ok(mut queue) = sink.try_borrow_mut() {
                if queue.window == Some(event.windowNumber()) {
                    let point = event.locationInWindow();
                    let kind = event.r#type();
                    let raw = if kind == NSEventType::Swipe {
                        Raw::Swipe(event.deltaX(), event.deltaY())
                    } else {
                        Raw::Continuous(kind, event.phase())
                    };
                    queue.push(Sample {
                        raw,
                        x: point.x,
                        y: point.y,
                    });
                }
            }
            ptr.as_ptr()
        });
        // SAFETY: AppKit copies the block and dispatches it on the main thread.
        // Observe only local gesture events, never suppress them.
        let token = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                NSEventMask::Magnify | NSEventMask::Rotate | NSEventMask::Swipe,
                &handler,
            )
        }?;
        Some(Self {
            main,
            token,
            buffer,
        })
    }

    /// Bounds in logical AppKit points relative to the top left of the content.
    pub fn poll(&mut self, canvas: Option<[f64; 4]>) -> [Phase; 2] {
        let window = NSApplication::sharedApplication(self.main).keyWindow();
        let target = canvas.and_then(|rect| {
            let window = window?;
            let height = window.contentView()?.bounds().size.height;
            Some((window.windowNumber(), height, rect))
        });
        let mut queue = self.buffer.borrow_mut();
        let Some((number, height, [left, top, right, bottom])) = target else {
            *queue = Buffer::default();
            return queue.phases;
        };
        if queue.window != Some(number) {
            queue.reset();
            queue.window = Some(number);
        }
        queue.drain([left, height - bottom, right, height - top])
    }

    pub fn last_swipe(&self) -> Option<Swipe> {
        self.buffer.borrow().swipe
    }
}

impl Drop for WindowGestures {
    fn drop(&mut self) {
        // SAFETY: unique registration token, removed once on its creating thread.
        unsafe { NSEvent::removeMonitor(&self.token) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RECT: [f64; 4] = [0., 0., 10., 10.];

    fn sample(kind: NSEventType, phase: NSEventPhase) -> Sample {
        Sample {
            raw: Raw::Continuous(kind, phase),
            x: 5.,
            y: 5.,
        }
    }

    #[test]
    fn window_gestures_swipe_requires_one_axis_and_stays_inside_canvas() {
        let mut queue = Buffer::default();
        for (dx, dy, expected) in [
            (1., 0., Some(Swipe::Left)),
            (-1., 0., Some(Swipe::Right)),
            (0., 1., Some(Swipe::Up)),
            (0., -1., Some(Swipe::Down)),
            (0., 0., None),
            (1., 1., None),
            (f64::NAN, 0., None),
        ] {
            let event = Sample {
                raw: Raw::Swipe(dx, dy),
                x: 1.,
                y: 1.,
            };
            queue.push(event);
            assert_eq!(queue.drain(RECT), [Phase::Waiting; 2]);
            assert_eq!(queue.swipe, expected);
            queue.push(Sample { y: 10., ..event });
            queue.drain(RECT);
            assert_eq!(queue.swipe, None);
            queue.push(event);
            queue.drain(RECT);
            queue.reset();
            assert_eq!(queue.swipe, None);
        }
    }

    #[test]
    fn window_gestures_keep_independent_terminal_phases_without_deltas() {
        use NSEventPhase as P;
        use NSEventType as T;

        let mut queue = Buffer::default();
        queue.push(sample(T::Magnify, P::Began));
        queue.push(sample(T::Rotate, P::Began));
        queue.push(sample(T::Rotate, P::Changed));
        assert_eq!(queue.drain(RECT), [Phase::Began, Phase::Changed]);
        queue.push(sample(T::Rotate, P::Cancelled));
        queue.push(sample(T::Magnify, P::Ended));
        queue.push(sample(T::Rotate, P::Changed));
        assert_eq!(queue.drain(RECT), [Phase::Ended, Phase::Cancelled]);
    }

    #[test]
    fn window_gestures_require_fresh_start_after_exit_or_overflow() {
        let mut queue = Buffer::default();
        let start = sample(NSEventType::Magnify, NSEventPhase::Began);
        let change = sample(NSEventType::Magnify, NSEventPhase::Changed);
        queue.push(start);
        queue.push(Sample { x: 11., ..change });
        queue.push(change);
        assert_eq!(queue.drain(RECT), [Phase::Waiting; 2]);
        queue.push(start);
        for _ in 0..32 {
            queue.push(change);
        }
        assert_eq!(queue.drain(RECT), [Phase::Waiting; 2]);
    }
}
