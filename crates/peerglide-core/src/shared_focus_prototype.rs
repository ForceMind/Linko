//! Executable decisions for ADR-0020. The product's native input uses its existing owner.
use crate::input_owner::{Direction, Owner, Route, Ticket};
use peerglide_protocol::Input;
use std::collections::{BTreeMap, BTreeSet};

const HANDOVER_IDLE_MS: u64 = 500;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Computer {
    Mac,
    Windows,
}

#[derive(Clone, Copy)]
enum Origin {
    Physical(Computer),
    Injected,
}

#[derive(Clone, Copy)]
struct Movement {
    device: Computer,
    screen: Computer,
}

#[derive(Clone, Copy)]
struct Pointer {
    ticket: Ticket,
    device: Computer,
    last_motion: u64,
    sequence: u64,
}

#[derive(Clone, Copy)]
struct MovePermit {
    ticket: Ticket,
    sequence: u64,
    screen: Computer,
}

struct Retirement {
    ticket: Ticket,
    next: Option<Movement>,
}

enum MoveDecision {
    Suppressed,
    Forwarded(MovePermit),
    Recovering(Ticket),
    RestoreLocal(Vec<(Computer, Input)>),
}

#[derive(Default)]
struct Focus {
    owner: Owner,
    session: Option<u64>,
    last_session: u64,
    pointer: Option<Pointer>,
    retirement: Option<Retirement>,
    screen: Option<Computer>,
    keys: BTreeMap<(Computer, u16), Computer>,
    buttons: BTreeMap<u8, Computer>,
}

impl Focus {
    // The session number comes from the test's authenticated connection lifecycle.
    fn open(&mut self, session: u64, authorized: bool) -> bool {
        if !authorized
            || session <= self.last_session
            || self.session.is_some()
            || self.retirement.is_some()
        {
            return false;
        }
        self.last_session = session;
        self.session = Some(session);
        true
    }

    fn begin(&mut self, motion: Movement, now: u64, native_ready: bool) -> MoveDecision {
        let connection = self.session.expect("an open prototype session");
        if !native_ready {
            return MoveDecision::RestoreLocal(self.close(connection));
        }
        let route = Route {
            connection,
            lease: 1,
            direction: Direction::Sending,
        };
        let ticket = self.owner.reserve(route, now, true).unwrap();
        assert!(self.owner.commit(ticket, now, true));
        self.pointer = Some(Pointer {
            ticket,
            device: motion.device,
            last_motion: now,
            sequence: 1,
        });
        self.screen = Some(motion.screen);
        MoveDecision::Forwarded(MovePermit {
            ticket,
            sequence: 1,
            screen: motion.screen,
        })
    }

    fn movement(
        &mut self,
        session: u64,
        origin: Origin,
        screen: Computer,
        delta: (f64, f64),
        now: u64,
        native_ready: bool,
    ) -> MoveDecision {
        let Origin::Physical(device) = origin else {
            return MoveDecision::Suppressed;
        };
        if self.session != Some(session)
            || self.retirement.is_some()
            || !delta.0.is_finite()
            || !delta.1.is_finite()
            || delta == (0.0, 0.0)
        {
            return MoveDecision::Suppressed;
        }
        let motion = Movement { device, screen };
        let Some(pointer) = self.pointer.as_mut() else {
            return self.begin(motion, now, native_ready);
        };
        if now < pointer.last_motion || !self.owner.allows(pointer.ticket, now, true) {
            return MoveDecision::Suppressed;
        }
        if pointer.device == device {
            pointer.last_motion = now;
            pointer.sequence += 1;
            self.screen = Some(screen);
            return MoveDecision::Forwarded(MovePermit {
                ticket: pointer.ticket,
                sequence: pointer.sequence,
                screen,
            });
        }
        if now.saturating_sub(pointer.last_motion) < HANDOVER_IDLE_MS || !self.buttons.is_empty() {
            return MoveDecision::Suppressed;
        }

        let ticket = pointer.ticket;
        assert!(self.owner.release(ticket));
        self.pointer = None;
        self.retirement = Some(Retirement {
            ticket,
            next: Some(motion),
        });
        MoveDecision::Recovering(ticket)
    }

    fn recovered(&mut self, ticket: Ticket, now: u64, native_ready: bool) -> MoveDecision {
        if !self.owner.recovered(ticket) {
            return MoveDecision::Suppressed;
        }
        let retirement = self.retirement.take().unwrap();
        assert!(retirement.ticket == ticket);
        if let Some(next) = retirement.next.filter(|_| self.session.is_some()) {
            return self.begin(next, now, native_ready);
        }
        MoveDecision::Suppressed
    }

    fn heartbeat(&mut self, session: u64, now: u64) -> bool {
        if self.session != Some(session) {
            return false;
        }
        self.pointer.is_none_or(|pointer| {
            self.owner.allows(pointer.ticket, now, true)
                && self.owner.renew(pointer.ticket, now, true)
        })
    }

    fn lease_active(&self, ticket: Ticket, now: u64) -> bool {
        self.session == Some(ticket.route().connection) && self.owner.allows(ticket, now, true)
    }

    fn can_apply_move(&self, motion: MovePermit, now: u64) -> bool {
        self.lease_active(motion.ticket, now)
            && self.screen == Some(motion.screen)
            && self
                .pointer
                .is_some_and(|pointer| pointer.sequence == motion.sequence)
    }

    fn timeout(&mut self, session: u64, now: u64) -> Option<Vec<(Computer, Input)>> {
        if self.session != Some(session) || self.owner.expire(now).is_none() {
            return None;
        }
        Some(self.close(session))
    }

    fn key(
        &mut self,
        session: u64,
        source: Computer,
        usage: u16,
        down: bool,
        now: u64,
    ) -> Option<(Computer, Input)> {
        let event = Input::Key { usage, down };
        if self.session != Some(session) || !event.valid() {
            return None;
        }
        let key = (source, usage);
        let screen = if down {
            let pointer = self.pointer?;
            if !self.lease_active(pointer.ticket, now) || self.keys.contains_key(&key) {
                return None;
            }
            self.screen?
        } else {
            self.keys.remove(&key)?
        };
        let held_by_another = self
            .keys
            .iter()
            .any(|((_, code), target)| *code == usage && *target == screen);
        if down {
            self.keys.insert(key, screen);
        }
        (!held_by_another).then_some((screen, event))
    }

    fn button(
        &mut self,
        session: u64,
        source: Computer,
        button: u8,
        down: bool,
        now: u64,
    ) -> Option<(Computer, Input)> {
        let event = Input::Button { button, down };
        let pointer = self.pointer?;
        if self.session != Some(session)
            || source != pointer.device
            || !self.lease_active(pointer.ticket, now)
            || !event.valid()
        {
            return None;
        }
        if down && self.buttons.contains_key(&button) {
            return None;
        }
        let screen = if down {
            let screen = self.screen?;
            self.buttons.insert(button, screen);
            screen
        } else {
            self.buttons.remove(&button)?
        };
        Some((screen, event))
    }

    // Loss, permission withdrawal, and emergency stop use the same transition.
    fn close(&mut self, session: u64) -> Vec<(Computer, Input)> {
        if self.session != Some(session) {
            return Vec::new();
        }
        self.session = None;
        self.screen = None;
        if let Some(pointer) = self.pointer.take() {
            self.owner.disconnect(session);
            self.retirement = Some(Retirement {
                ticket: pointer.ticket,
                next: None,
            });
        } else if let Some(retirement) = self.retirement.as_mut() {
            retirement.next = None;
        }
        let distinct_keys = std::mem::take(&mut self.keys)
            .into_iter()
            .map(|((_, usage), screen)| (screen, usage))
            .collect::<BTreeSet<_>>();
        distinct_keys
            .into_iter()
            .map(|(screen, usage)| (screen, Input::Key { usage, down: false }))
            .chain(
                std::mem::take(&mut self.buttons)
                    .into_iter()
                    .map(|(button, screen)| {
                        (
                            screen,
                            Input::Button {
                                button,
                                down: false,
                            },
                        )
                    }),
            )
            .collect()
    }
}

fn open() -> Focus {
    let mut focus = Focus::default();
    assert!(focus.open(1, true));
    focus
}

fn motion(focus: &mut Focus, device: Computer, screen: Computer, now: u64) -> MoveDecision {
    focus.movement(1, Origin::Physical(device), screen, (1.0, 0.0), now, true)
}

fn permit(decision: MoveDecision) -> MovePermit {
    let MoveDecision::Forwarded(permit) = decision else {
        panic!("expected an authorized motion");
    };
    permit
}

#[test]
fn first_confirmed_physical_source_wins_and_echoes_cannot_compete() {
    use Computer::{Mac, Windows};

    for (first, other) in [(Mac, Windows), (Windows, Mac)] {
        let mut focus = open();
        for (origin, delta) in [
            (Origin::Injected, (10.0, 0.0)),
            (Origin::Physical(other), (0.0, 0.0)),
            (Origin::Physical(other), (f64::NAN, 0.0)),
        ] {
            assert!(matches!(
                focus.movement(1, origin, other, delta, 0, true),
                MoveDecision::Suppressed
            ));
        }
        let first_ticket = permit(motion(&mut focus, first, other, 1));
        assert!(matches!(
            motion(&mut focus, other, first, 1),
            MoveDecision::Suppressed
        ));
        assert_eq!(focus.screen, Some(other));
        assert!(focus.can_apply_move(first_ticket, 1));
    }
}

#[test]
fn continuous_movement_and_500_ms_idle_have_distinct_outcomes() {
    use Computer::{Mac, Windows};

    let mut focus = open();
    let first = permit(motion(&mut focus, Mac, Windows, 0));
    for now in [249, 498, 747, 996, 1245, 1494, 1743] {
        assert!(focus.heartbeat(1, now));
        assert!(permit(motion(&mut focus, Mac, Windows, now)).ticket == first.ticket);
        assert!(matches!(
            motion(&mut focus, Windows, Mac, now + 1),
            MoveDecision::Suppressed
        ));
    }
    assert!(matches!(
        motion(&mut focus, Windows, Mac, 2242),
        MoveDecision::Suppressed
    ));
    let MoveDecision::Recovering(old) = motion(&mut focus, Windows, Mac, 2243) else {
        panic!("the next physical mouse may claim the pointer at the idle limit");
    };
    assert!(old == first.ticket);
    assert!(!focus.can_apply_move(first, 2243));
    assert!(matches!(
        motion(&mut focus, Mac, Windows, 2244),
        MoveDecision::Suppressed
    ));
    let second = permit(focus.recovered(old, 2245, true));
    assert!(second.ticket != first.ticket);
    assert!(focus.can_apply_move(second, 2245));
    assert_eq!(focus.screen, Some(Mac));
    assert!(matches!(
        focus.recovered(old, 2246, true),
        MoveDecision::Suppressed
    ));
}

#[test]
fn both_keyboards_follow_focus_and_release_uses_the_original_screen() {
    use Computer::{Mac, Windows};

    let mut focus = open();
    permit(motion(&mut focus, Mac, Windows, 0));
    assert_eq!(focus.key(1, Mac, 4, true, 1).unwrap().0, Windows);
    assert!(focus.key(1, Windows, 4, true, 2).is_none());
    assert_eq!(focus.key(1, Windows, 5, true, 3).unwrap().0, Windows);

    permit(motion(&mut focus, Mac, Mac, 4));
    assert!(focus.key(1, Mac, 4, false, 5).is_none());
    assert_eq!(focus.key(1, Windows, 4, false, 6).unwrap().0, Windows);
    assert_eq!(focus.key(1, Windows, 5, false, 7).unwrap().0, Windows);
    assert_eq!(focus.key(1, Windows, 5, true, 8).unwrap().0, Mac);
}

#[test]
fn a_drag_keeps_the_pointer_owner_and_original_button_target() {
    use Computer::{Mac, Windows};

    let mut focus = open();
    let first = permit(motion(&mut focus, Mac, Windows, 0));
    assert_eq!(focus.button(1, Mac, 1, true, 1).unwrap().0, Windows);
    assert!(focus.button(1, Windows, 1, false, 2).is_none());
    assert!(matches!(
        motion(&mut focus, Windows, Mac, 700),
        MoveDecision::Suppressed
    ));
    let crossed = permit(motion(&mut focus, Mac, Mac, 701));
    assert!(crossed.ticket == first.ticket);
    assert!(!focus.can_apply_move(first, 701));
    assert!(focus.can_apply_move(crossed, 701));
    assert_eq!(focus.button(1, Mac, 1, false, 702).unwrap().0, Windows);
    assert!(matches!(
        motion(&mut focus, Windows, Windows, 1201),
        MoveDecision::Recovering(old) if old == first.ticket
    ));
}

#[test]
fn disconnect_releases_each_target_once_and_blocks_stale_motion_after_reconnect() {
    use Computer::{Mac, Windows};

    let mut focus = open();
    let first = permit(motion(&mut focus, Mac, Windows, 0));
    assert!(focus.key(1, Mac, 4, true, 1).is_some());
    assert!(focus.key(1, Windows, 4, true, 2).is_none());
    assert!(focus.button(1, Mac, 1, true, 3).is_some());
    let released = focus.close(1);
    assert_eq!(released.len(), 2);
    assert!(released.contains(&(
        Windows,
        Input::Key {
            usage: 4,
            down: false
        }
    )));
    assert!(released.contains(&(
        Windows,
        Input::Button {
            button: 1,
            down: false
        }
    )));
    assert_eq!(focus.screen, None);
    assert!(focus.close(1).is_empty());
    assert!(!focus.can_apply_move(first, 4));
    assert!(!focus.open(2, true));
    assert!(matches!(
        focus.recovered(first.ticket, 5, true),
        MoveDecision::Suppressed
    ));

    assert!(!focus.open(1, true));
    assert!(!focus.open(2, false));
    assert!(focus.open(2, true));
    assert!(matches!(
        motion(&mut focus, Mac, Windows, 6),
        MoveDecision::Suppressed
    ));
    let second = permit(focus.movement(2, Origin::Physical(Windows), Mac, (1.0, 0.0), 7, true));
    assert!(focus.can_apply_move(second, 7));
    assert!(!focus.can_apply_move(first, 7));
    assert!(focus.key(1, Mac, 4, true, 8).is_none());
}

#[test]
fn handoff_during_disconnect_cannot_revive_the_waiting_source() {
    use Computer::{Mac, Windows};

    let mut focus = open();
    let first = permit(motion(&mut focus, Mac, Windows, 0));
    assert!(matches!(
        motion(&mut focus, Windows, Mac, HANDOVER_IDLE_MS),
        MoveDecision::Recovering(_)
    ));
    assert!(focus.close(1).is_empty());
    assert!(matches!(
        focus.recovered(first.ticket, HANDOVER_IDLE_MS + 1, true),
        MoveDecision::Suppressed
    ));
    assert_eq!(focus.screen, None);
    assert!(focus.open(2, true));
}

#[test]
fn missing_native_readiness_keeps_the_pointer_local() {
    use Computer::{Mac, Windows};

    let mut focus = open();
    assert!(matches!(
        focus.movement(1, Origin::Physical(Mac), Windows, (1.0, 0.0), 0, false),
        MoveDecision::RestoreLocal(releases) if releases.is_empty()
    ));
    assert_eq!(focus.screen, None);
    assert!(focus.key(1, Mac, 4, true, 1).is_none());
    assert!(focus.open(2, true));
    let first = permit(focus.movement(2, Origin::Physical(Mac), Windows, (1.0, 0.0), 2, true));
    assert!(focus.can_apply_move(first, 2));
}

#[test]
fn move_activity_cannot_replace_heartbeats_and_timeout_releases_local_control() {
    use Computer::{Mac, Windows};

    let mut focus = open();
    let mut last = permit(motion(&mut focus, Mac, Windows, 0));
    assert_eq!(focus.key(1, Mac, 4, true, 0).unwrap().0, Windows);
    for now in [300, 600, 900, 1200, peerglide_protocol::LEASE_MS - 1] {
        let next = permit(motion(&mut focus, Mac, Windows, now));
        assert!(!focus.can_apply_move(last, now));
        last = next;
    }
    assert!(!focus.can_apply_move(last, peerglide_protocol::LEASE_MS));
    assert!(!focus.heartbeat(1, peerglide_protocol::LEASE_MS));
    assert_eq!(
        focus
            .timeout(1, peerglide_protocol::LEASE_MS)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(focus.screen, None);
    assert!(focus.timeout(1, peerglide_protocol::LEASE_MS + 1).is_none());
}

#[test]
fn a_failed_native_handoff_releases_held_keys_and_revokes_the_session() {
    use Computer::{Mac, Windows};

    let mut focus = open();
    let first = permit(motion(&mut focus, Mac, Windows, 0));
    assert_eq!(focus.key(1, Mac, 4, true, 0).unwrap().0, Windows);
    let MoveDecision::Recovering(old) = motion(&mut focus, Windows, Mac, HANDOVER_IDLE_MS) else {
        panic!("expected to wait for the old native owner");
    };
    assert!(matches!(
        focus.recovered(old, HANDOVER_IDLE_MS + 1, false),
        MoveDecision::RestoreLocal(releases)
            if releases.contains(&(Windows, Input::Key { usage: 4, down: false }))
    ));
    assert_eq!(focus.screen, None);
    assert!(matches!(
        motion(&mut focus, Windows, Mac, HANDOVER_IDLE_MS + 2),
        MoveDecision::Suppressed
    ));
    assert!(!focus.can_apply_move(first, HANDOVER_IDLE_MS + 2));
}
