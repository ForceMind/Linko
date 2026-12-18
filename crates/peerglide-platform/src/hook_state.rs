//! State shared by the single native keyboard and mouse capture lifecycle.
use super::*;

pub(super) struct HookState {
    pub(super) pairs: PairLedger,
    pub(super) stopping: bool,
    pub(super) toggle_route: Option<CaptureRoute>,
    #[cfg(windows)]
    pub(super) local_gestures: Option<gesture_capture::CallbackBroker>,
    pub(super) tx: CaptureEventSender,
    pub(super) gate: CaptureGate,
    pub(super) keys: held_inputs::HeldKeys,
    pub(super) buttons: held_inputs::HeldButtons,
    pub(super) toggle_armed: bool,
    pub(super) target: InputCapabilities,
}
impl HookState {
    pub(super) fn keep_running(&mut self, stop: bool) -> bool {
        if !self.gate.0.healthy.load(Ordering::Acquire) {
            return false;
        }
        if stop && !self.stopping {
            self.stopping = true;
            self.toggle_armed = false;
            self.toggle_route = None;
            self.gate.disable();
        }
        !self.stopping || self.pairs.debt != 0
    }
    pub(super) fn source_lost(&mut self) {
        self.gate.source_lost();
    }
    pub(super) fn suppressed_modifiers(&self) -> bool {
        self.pairs.keys[0xe0..=0xe7]
            .iter()
            .any(|owner| owner.suppressed() && !matches!(owner, PairOwner::SharedLocal(_)))
            // Unknown keys cannot safely be proved non-modifiers.
            || self.pairs.unknown_debt != 0
    }
    pub(super) fn physical_key_held(&self, usage: u16) -> bool {
        self.keys.contains(&usage)
            || (usize::from(usage) < self.pairs.keys.len()
                && matches!(self.pairs.keys[usize::from(usage)], PairOwner::Protected(_)))
    }
    #[cfg(target_os = "macos")]
    pub(super) fn clear_unowned_startup_key(&mut self, token: u16) -> bool {
        let index = usize::from(token);
        let owned =
            index < self.pairs.keys.len() && !matches!(self.pairs.keys[index], PairOwner::Empty);
        let unknown_owned =
            token >= 0x8000 && self.pairs.unknown[index / 64] & (1u64 << (index % 64)) != 0;
        if owned || unknown_owned {
            return false;
        }
        self.keys.remove(&token)
    }
    fn finish_force_chord(&mut self) {
        if self.pairs.force_pending && !self.suppressed_modifiers() && !self.physical_key_held(0x29)
        {
            self.pairs.force_pending = false;
            self.pairs.force_armed = false;
            if let (Some(epoch), Some(control)) =
                (self.gate.receiving_epoch(), self.gate.0.receive.get())
            {
                // The second, fresh complete escape chord authorizes dropping
                // new-input protection only. Native owned debt stays Unknown.
                control.request_force_return(epoch);
            }
        }
    }
    fn protect_pair(
        &mut self,
        key: bool,
        index: usize,
        down: bool,
        route: CaptureRoute,
    ) -> Option<bool> {
        let old = if key {
            self.pairs.keys[index]
        } else {
            self.pairs.buttons[index]
        };
        if matches!(old, PairOwner::Protected(_)) {
            if !down {
                self.pairs.replace(key, index, PairOwner::Empty);
                self.update_held();
                self.finish_force_chord();
            }
            return Some(true);
        }
        let held = if key {
            self.keys.contains(&(index as u16))
        } else {
            self.buttons.contains(&(index as u8))
        };
        let protected = matches!(route, CaptureRoute::Receiving(epoch) if key || !self.gate.local_pointer(epoch))
            || (!route.remote() && self.suppressed_modifiers());
        if !down || !matches!(old, PairOwner::Empty) || held || !protected {
            return None;
        }
        if key && (0xe0..=0xe7).contains(&index) && !self.suppressed_modifiers() {
            self.pairs.force_armed = self.gate.receiving_epoch().is_some_and(|epoch| {
                self.gate
                    .0
                    .receive
                    .get()
                    .is_some_and(|control| control.can_force_return(epoch))
            });
        }
        self.pairs.replace(key, index, PairOwner::Protected(route));
        self.update_held();
        if key || !self.gate.0.pointer_stop.load(Ordering::Relaxed) {
            self.gate
                .request_takeover(route, input_diagnostics::LeaseCount::InputTakeover);
        }
        if key
            && index == 0x29
            && (self.physical_key_held(0xe0) || self.physical_key_held(0xe4))
            && (self.physical_key_held(0xe2) || self.physical_key_held(0xe6))
        {
            self.pairs.force_pending = self.pairs.force_armed;
            self.gate.disable();
            self.emit(Captured::Emergency);
        }
        Some(true)
    }
    fn pair_input(
        &mut self,
        event: Input,
        key: bool,
        index: usize,
        down: bool,
        route: CaptureRoute,
    ) -> bool {
        let old = if key {
            self.pairs.keys[index]
        } else {
            self.pairs.buttons[index]
        };
        let empty = matches!(old, PairOwner::Empty);
        let owner = if empty && down {
            if route.remote() {
                PairOwner::Remote(route.epoch())
            } else {
                PairOwner::Local(route.epoch())
            }
        } else if empty {
            PairOwner::Local(route.epoch())
        } else {
            old
        };
        let sent = self.emit(Captured::Input {
            event,
            route: owner.route(route),
        });
        let owner = if empty && down && owner.suppressed() && !sent {
            if self.suppressed_modifiers() {
                PairOwner::Consumed(route)
            } else {
                PairOwner::Local(route.epoch())
            }
        } else {
            owner
        };
        let suppress = owner.suppressed();
        self.pairs
            .replace(key, index, if down { owner } else { PairOwner::Empty });
        suppress
    }
    #[cfg(test)]
    pub(super) fn button(&mut self, button: u8, down: bool) -> bool {
        self.button_routed(button, down, self.gate.snapshot())
    }
    pub(super) fn button_routed(&mut self, button: u8, down: bool, route: CaptureRoute) -> bool {
        if let Some(block) = self.protect_pair(false, usize::from(button), down, route) {
            return block;
        }
        if button == 1 && !down && matches!(route, CaptureRoute::Local(_)) {
            if let Some(hold) = self.gate.held_primary() {
                self.gate
                    .0
                    .released_primary
                    .store(hold.stamp, Ordering::Release);
            }
        }
        let bridge_up = button == 1
            && !down
            && matches!(self.pairs.buttons[1], PairOwner::Local(_))
            && self.gate.primary_bridge(route);
        let route = if button != 1 {
            self.stop_primary_bridge(route)
        } else {
            route
        };
        let fresh = if down {
            self.buttons.insert(button)
        } else {
            self.buttons.remove(&button);
            false
        };
        self.update_held();
        if usize::from(button) >= self.pairs.buttons.len() {
            self.gate.disable();
            self.emit(Captured::UnsupportedInput);
            return false;
        }
        if self.reject_target(Input::Button { button, down }) {
            return self.rejected_pair(false, usize::from(button), down, route);
        }
        let suppress = self.pair_input(
            Input::Button { button, down },
            false,
            usize::from(button),
            down,
            route,
        );
        if fresh && button == 1 && matches!(self.pairs.buttons[1], PairOwner::Local(_)) {
            self.gate.update_held(self.held_count(), true);
        }
        if bridge_up {
            // The original physical Down belonged to the local OS. Its Up
            // must reach that OS as well as the lease that got a bridged Down.
            self.emit(Captured::Input {
                event: Input::Button { button, down },
                route,
            });
        }
        suppress
    }
    fn stop_primary_bridge(&mut self, route: CaptureRoute) -> CaptureRoute {
        if !self.gate.primary_bridge(route) {
            return route;
        }
        self.gate.disable();
        self.emit(Captured::Emergency);
        self.gate
            .route_from(self.gate.0.control.load(Ordering::Acquire))
    }
    fn rejected_pair(&mut self, key: bool, index: usize, down: bool, route: CaptureRoute) -> bool {
        let old = if key {
            self.pairs.keys[index]
        } else {
            self.pairs.buttons[index]
        };
        let owner = if down && matches!(old, PairOwner::Empty) {
            if self.suppressed_modifiers() {
                PairOwner::Consumed(route)
            } else {
                PairOwner::Local(route.epoch())
            }
        } else {
            old
        };
        self.pairs
            .replace(key, index, if down { owner } else { PairOwner::Empty });
        owner.suppressed()
    }
    pub(super) fn unsupported_button(
        &mut self,
        button: u8,
        down: bool,
        route: CaptureRoute,
    ) -> bool {
        if let Some(block) = self.protect_pair(false, usize::from(button), down, route) {
            return block;
        }
        if down {
            self.buttons.insert(button);
        } else {
            self.buttons.remove(&button);
        }
        self.update_held();
        self.gate.disable();
        self.toggle_armed = false;
        self.toggle_route = None;
        self.emit(Captured::UnsupportedInput);
        if usize::from(button) < self.pairs.buttons.len() {
            self.rejected_pair(false, usize::from(button), down, route)
        } else {
            false
        }
    }
    fn reject_target(&mut self, event: Input) -> bool {
        if !self.gate.active() {
            return false;
        }
        let supported = self.gate.0.routed_target.get().map_or_else(
            || self.target.supports(event),
            |target| target.supports(event),
        );
        if !supported {
            self.gate.disable();
            self.toggle_armed = false;
            self.toggle_route = None;
            self.emit(Captured::UnsupportedInput);
            true
        } else {
            false
        }
    }
    #[cfg(test)]
    pub(super) fn scroll(&mut self, x: i16, y: i16) -> bool {
        self.scroll_routed(x, y, self.gate.snapshot())
    }
    pub(super) fn scroll_routed(&mut self, x: i16, y: i16, route: CaptureRoute) -> bool {
        if matches!(route, CaptureRoute::Receiving(epoch) if self.gate.local_pointer(epoch)) {
            return false;
        }
        if matches!(route, CaptureRoute::Receiving(_))
            || (!route.remote() && self.suppressed_modifiers())
        {
            if matches!(route, CaptureRoute::Receiving(_))
                && self.gate.0.pointer_stop.load(Ordering::Relaxed)
            {
                return true;
            }
            self.gate
                .request_takeover(route, input_diagnostics::LeaseCount::InputTakeover);
            return true;
        }
        if self.reject_target(Input::Scroll { x, y }) {
            return false;
        }
        if x == 0 && y == 0 {
            // The native wheel accumulator still owns the remainder. This
            // sample has nothing to forward and must not fill the queue.
            let remote = route.remote();
            if let Some(diagnostics) = self.gate.0.diagnostics.get().filter(|_| remote) {
                diagnostics.increment(input_diagnostics::Count::ScrollZero);
            }
            return remote;
        }
        self.emit(Captured::Input {
            event: Input::Scroll { x, y },
            route,
        }) && route.remote()
    }
    pub(super) fn movement(&mut self, event: Captured, route: CaptureRoute) -> bool {
        use input_diagnostics::Count;
        let remote_motion = matches!(event, Captured::Motion { .. });
        if let Captured::Motion { dx, dy, .. } = event {
            let zero = dx == 0.0 && dy == 0.0;
            if let Some(diagnostics) = self.gate.0.diagnostics.get().filter(|_| route.remote()) {
                diagnostics.increment(Count::Captured);
                if zero {
                    diagnostics.increment(Count::ZeroDelta);
                }
            }
            // A no-op must neither request takeover nor occupy the source queue.
            if zero {
                return true;
            }
        }
        #[cfg(test)]
        if let (Some(probe), CaptureRoute::Receiving(epoch), Captured::Motion { dx, dy, .. }) =
            (self.gate.0.mouse_handoff_probe.get(), route, event)
        {
            if self
                .gate
                .0
                .receive
                .get()
                .is_some_and(|control| control.snapshot(epoch) == ReceiveSnapshot::Active)
            {
                probe.local_motion(dx, dy);
            }
            // The probe observes eligibility without ending the current lease.
            return true;
        }
        if self.gate.0.pointer_stop.load(Ordering::Relaxed) {
            if let Captured::Motion { dx, dy, .. } = event {
                if dx.is_finite() && dy.is_finite() {
                    self.gate
                        .0
                        .pointer_activity
                        .store(now_ms(), Ordering::Release);
                }
            }
            if let CaptureRoute::Receiving(epoch) = route {
                return !self.gate.local_pointer(epoch);
            }
        }
        if matches!(route, CaptureRoute::Receiving(_)) {
            self.gate
                .request_takeover(route, input_diagnostics::LeaseCount::MotionTakeover);
            return true;
        }
        let debt = self.pairs.mouse_debt();
        if !route.remote() && debt {
            return true;
        }
        let sent = self.emit(event);
        if remote_motion && !sent {
            if let Some(diagnostics) = self.gate.0.diagnostics.get() {
                diagnostics.increment(Count::QueueFull);
            }
        }
        route.remote() && (sent || debt)
    }
    fn held_count(&self) -> u64 {
        (self.keys.len() + self.buttons.len() + self.pairs.extra_held) as u64
    }
    pub(super) fn update_held(&self) {
        self.gate.update_held(self.held_count(), false);
        if let Some(diagnostics) = self.gate.0.diagnostics.get() {
            diagnostics.record_held(self.held_totals());
        }
    }
    /// Category totals for diagnostics: fixed-word counts, no allocation.
    fn held_totals(&self) -> input_diagnostics::HeldTotals {
        let table = self.keys.count_range(0, 0x100);
        let modifiers = self.keys.count_range(0xe0, 0xe8);
        let mut buttons = 0u16;
        for button in 0..15u8 {
            if self.buttons.contains(&button) {
                buttons |= 1 << button;
            }
        }
        if self.buttons.count_range(15, 256) != 0 {
            buttons |= 1 << 15;
        }
        let total = |count: usize| u32::try_from(count).unwrap_or(u32::MAX);
        input_diagnostics::HeldTotals {
            modifiers: total(modifiers),
            keys: total(table - modifiers),
            unknown: total(self.keys.len() - table),
            buttons,
            extra: total(self.pairs.extra_held),
        }
    }
    pub(super) fn emit(&mut self, event: Captured) -> bool {
        if self.tx.try_push(event).is_err() {
            self.gate.disable();
            false
        } else {
            true
        }
    }
    pub(super) fn unsupported_key(&mut self, code: u16, down: bool) -> bool {
        #[cfg(windows)]
        if let Some(broker) = self.local_gestures.as_mut() {
            broker.key(0x8000 | (code & 0x7fff), down);
            return false;
        }
        let token = 0x8000 | (code & 0x7fff);
        let route = self
            .gate
            .route_from(self.gate.0.control.load(Ordering::Acquire));
        let word = usize::from(token) / 64;
        let bit = 1u64 << (token % 64);
        let consumed = self.pairs.unknown[word] & bit != 0;
        if consumed
            || (down
                && !self.keys.contains(&token)
                && (matches!(route, CaptureRoute::Receiving(_))
                    || (!route.remote() && self.suppressed_modifiers())))
        {
            if down && !consumed {
                self.pairs.unknown[word] |= bit;
                self.pairs.unknown_debt += 1;
                self.pairs.debt += 1;
                self.pairs.extra_held += 1;
            } else if !down && consumed {
                self.pairs.unknown[word] &= !bit;
                self.pairs.unknown_debt -= 1;
                self.pairs.debt -= 1;
                self.pairs.extra_held -= 1;
            }
            self.update_held();
            self.gate
                .request_takeover(route, input_diagnostics::LeaseCount::InputTakeover);
            self.finish_force_chord();
            return true;
        }
        if down {
            self.keys.insert(token);
        } else {
            self.keys.remove(&token);
        }
        self.update_held();
        self.gate.disable();
        self.toggle_armed = false;
        self.toggle_route = None;
        self.emit(Captured::UnsupportedInput);
        false
    }
    fn shared_key(&mut self, usage: u16, down: bool, route: CaptureRoute) -> bool {
        use crate::shared_keyboard::LocalKey;

        let index = usize::from(usage);
        let old = self.pairs.keys[index];
        let epoch = match (old, route) {
            (PairOwner::SharedLocal(epoch), _) => epoch,
            (PairOwner::Empty, CaptureRoute::Receiving(epoch))
                if down
                    && (Input::Key { usage, down }).valid()
                    && self.pairs.local_keys.is_some()
                    && self.gate.0.receive.get().is_some_and(|control| {
                        control.snapshot(epoch) == ReceiveSnapshot::Active
                    }) =>
            {
                epoch
            }
            _ => return false,
        };
        let ctrl = self.keys.contains(&0xe0) || self.keys.contains(&0xe4);
        let alt = self.keys.contains(&0xe2) || self.keys.contains(&0xe6);
        if down && usage == 0x29 && ctrl && alt {
            self.gate.disable();
            self.emit(Captured::Emergency);
            if matches!(old, PairOwner::Empty) {
                self.pairs.replace(true, index, PairOwner::Consumed(route));
            }
            return true;
        }
        let Some(queue) = self.pairs.local_keys.as_mut() else {
            return false;
        };
        let event = LocalKey { epoch, usage, down };
        if down {
            let fresh = matches!(old, PairOwner::Empty);
            if !queue.down(event, fresh) {
                // Up capacity is reserved. Drop a pressured repeat; for a new
                // Down use the existing protected takeover and cleanup path.
                return !fresh;
            }
            self.keys.insert(usage);
            self.pairs
                .replace(true, index, PairOwner::SharedLocal(epoch));
        } else {
            queue.up(event);
            self.keys.remove(&usage);
            self.pairs.replace(true, index, PairOwner::Empty);
        }
        self.update_held();
        true
    }

    pub(super) fn transfer_shared_keys(
        &mut self,
        epoch: CaptureEpoch,
        retained: &crate::shared_keyboard::Keys,
        forced: bool,
    ) {
        let Some(CaptureRoute::Local(local)) = self.gate.route() else {
            return;
        };
        for (index, old) in self.pairs.keys.into_iter().enumerate() {
            if matches!(old, PairOwner::SharedLocal(owner) if owner == epoch) {
                let owner = if forced || crate::shared_keyboard::held(retained, index as u16) {
                    PairOwner::Local(local)
                } else {
                    PairOwner::Consumed(CaptureRoute::Local(local))
                };
                self.pairs.replace(true, index, owner);
            }
        }
        if let Some(queue) = &mut self.pairs.local_keys {
            queue.transferred();
        }
    }

    #[cfg(any(windows, test))]
    pub(super) fn key(&mut self, usage: u16, down: bool) -> bool {
        self.key_routed(usage, down, self.gate.snapshot())
    }
    pub(super) fn key_routed(&mut self, usage: u16, down: bool, route: CaptureRoute) -> bool {
        #[cfg(windows)]
        if let Some(broker) = self.local_gestures.as_mut() {
            broker.key(usage, down);
            return false;
        }
        if usize::from(usage) >= self.pairs.keys.len() {
            return self.unsupported_key(usage, down);
        }
        let route = self.stop_primary_bridge(route);
        if self.shared_key(usage, down, route) {
            return true;
        }
        if let Some(block) = self.protect_pair(true, usize::from(usage), down, route) {
            return block;
        }
        let fresh = if down {
            self.keys.insert(usage)
        } else {
            self.keys.remove(&usage);
            false
        };
        self.update_held();
        let ctrl = self.keys.contains(&0xe0) || self.keys.contains(&0xe4);
        let alt = self.keys.contains(&0xe2) || self.keys.contains(&0xe6);
        let old = self.pairs.keys[usize::from(usage)];
        if ctrl && alt && down && usage == 0x29 {
            self.gate.disable();
            self.toggle_armed = false;
            self.toggle_route = None;
            self.emit(Captured::Emergency);
            if matches!(old, PairOwner::Empty) {
                self.pairs
                    .replace(true, usize::from(usage), PairOwner::Consumed(route));
                return true;
            }
            return old.suppressed();
        }
        if ctrl
            && alt
            && fresh
            && usage == 0x4f
            && (self.target.motion()
                || (route.remote() && self.gate.0.routed_target.get().is_some()))
            && (route.remote() || self.pairs.debt == 0)
            && !self.stopping
        {
            self.toggle_armed = true;
            self.toggle_route = Some(route);
            self.pairs
                .replace(true, usize::from(usage), PairOwner::Consumed(route));
        }
        let owner = self.pairs.keys[usize::from(usage)];
        let suppress = if matches!(owner, PairOwner::Consumed(_)) {
            if !down {
                self.pairs
                    .replace(true, usize::from(usage), PairOwner::Empty);
            }
            true
        } else if self.reject_target(Input::Key { usage, down }) {
            self.rejected_pair(true, usize::from(usage), down, route)
        } else {
            self.pair_input(
                Input::Key { usage, down },
                true,
                usize::from(usage),
                down,
                route,
            )
        };
        if self.toggle_armed && self.keys.is_empty() {
            self.toggle_armed = false;
            if let Some(route) = self.toggle_route.take() {
                self.emit(Captured::Toggle { route });
            }
        }
        suppress
    }
}
