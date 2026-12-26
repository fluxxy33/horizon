//! Output follows the SDL instance used for input, never a default gamepad.
use super::super::{Grips, PadId};
use super::{JoystickId, READER, SteamSdl};
use horizon_client::gamepad::Pulse;
use std::time::{Duration, Instant};

pub(crate) fn supported(vendor: Option<u16>, product: Option<u16>) -> bool {
    matches!(
        (vendor, product),
        (Some(0x28de), Some(0x1205 | 0x1302 | 0x1303)) | (Some(0x057e), Some(0x2069))
    )
}

fn levels(pulse: Pulse) -> (u16, u16, u32) {
    let motor = |level: f32| (level.clamp(0.0, 1.0) * f32::from(u16::MAX)).round() as u16;
    (motor(pulse.strong), motor(pulse.weak), pulse.millis)
}

impl SteamSdl {
    fn motor_key(&self, gilrs: &gilrs::Gilrs, id: gilrs::GamepadId) -> Option<JoystickId> {
        let (key, pad, _) = self.pads.get(&id)?;
        let model = (pad.vendor_id(), pad.product_id());
        let source = gilrs.connected_gamepad(id)?;
        if (source.vendor_id(), source.product_id()) != model
            || gilrs
                .gamepads()
                .any(|(other, p)| other != id && (p.vendor_id(), p.product_id()) == model)
        {
            return None;
        }
        let matches = self.gamepad.gamepads().ok()?.into_iter().filter(|&k| {
            (
                self.gamepad.vendor_for_id(k),
                self.gamepad.product_for_id(k),
            ) == model
        });
        unique_source(*key, matches).then_some(*key)
    }

    fn write_rumble(&mut self, key: JoystickId, levels: (u16, u16, u32)) -> bool {
        let Some((_, pad, _)) = self
            .pads
            .values_mut()
            .chain(self.solo.iter_mut())
            .find(|(id, pad, _)| *id == key && pad.connected())
        else {
            return false;
        };
        if !supported(pad.vendor_id(), pad.product_id()) {
            return false;
        }
        match pad.set_rumble(levels.0, levels.1, levels.2) {
            Ok(()) => true,
            Err(error) => {
                log::debug!("SDL controller rumble unavailable: {error}");
                false
            }
        }
    }
}

// A single match is still unsafe if it is a replacement for the input device.
fn unique_source(key: JoystickId, mut matching: impl Iterator<Item = JoystickId>) -> bool {
    matching.next() == Some(key) && matching.next().is_none()
}

#[derive(Default)]
pub(crate) struct Motor {
    playing: Option<(JoystickId, Instant)>,
    #[cfg(windows)]
    pending: Option<(PadId, JoystickId, Pulse, Instant)>,
}

impl Motor {
    // Both the local reader and the split-screen router own a Grips fallback.
    // Stop only this pad's writer, and only when SDL has a usable target.
    pub(in super::super) fn play_mapped(
        &mut self,
        grips: &mut Grips,
        gilrs: &mut gilrs::Gilrs,
        id: PadId,
        pulse: Pulse,
    ) -> bool {
        #[cfg(windows)]
        {
            self.pending = None;
            if horizon_dualsense::output_allowed()
                && let Some(key) = mapped_key(gilrs, id)
                && let Some(target) = super::super::xbox_target(gilrs, id)
            {
                grips.stop(|pad| pad == id);
                // Dropping a WGI link signals its worker; it does not join it.
                if horizon_dualsense::xbox::Link::stopping(target) {
                    self.pending = Some((
                        id,
                        key,
                        pulse,
                        Instant::now() + Duration::from_millis(pulse.millis.into()),
                    ));
                    return true;
                }
            }
        }
        if self.play(Some((gilrs, id)), pulse) {
            return true;
        }
        grips.play(gilrs, id, pulse);
        false
    }

    #[cfg(windows)]
    pub(in super::super) fn resume(
        &mut self,
        grips: &mut Grips,
        gilrs: &mut gilrs::Gilrs,
        active: Option<PadId>,
    ) {
        let Some((id, key, mut pulse, until)) = self.pending else {
            return;
        };
        let remaining = until.saturating_duration_since(Instant::now()).as_millis() as u32;
        if active != Some(id) || remaining == 0 || mapped_key(gilrs, id) != Some(key) {
            self.pending = None;
            return;
        }
        if super::super::xbox_target(gilrs, id).is_some_and(horizon_dualsense::xbox::Link::stopping)
        {
            return;
        }
        self.pending = None;
        pulse.millis = remaining;
        if !self.play(Some((gilrs, id)), pulse) {
            grips.play(gilrs, id, pulse);
        }
    }

    pub(crate) fn follow(&mut self, active: Option<gilrs::GamepadId>, solo: bool) {
        let Some((playing, until)) = self.playing else {
            return;
        };
        if Instant::now() >= until {
            self.playing = None;
            return;
        }
        let current = READER.with(|reader| {
            let reader = reader.borrow();
            let sdl = reader.0.as_ref()?;
            if solo {
                sdl.selected
            } else {
                sdl.pads.get(&active?).map(|(key, _, _)| *key)
            }
        });
        if current != Some(playing) {
            self.stop();
        }
    }

    pub(crate) fn stop(&mut self) {
        #[cfg(windows)]
        {
            self.pending = None;
        }
        let Some((key, _)) = self.playing else {
            return;
        };
        READER.with(|reader| {
            if let Some(sdl) = reader.borrow_mut().0.as_mut() {
                let newest = sdl.pulses.get(&key).copied();
                self.stop_with(newest, |key| sdl.write_rumble(key, (0, 0, 0)));
            }
        });
    }

    // SDL stops timed pulses itself. Retry a refused stop only until that
    // deadline, and only while the controller's `newest` pulse is this one:
    // a stale owner must not silence a later player's pulse.
    fn stop_with(&mut self, newest: Option<Instant>, write: impl FnOnce(JoystickId) -> bool) {
        if let Some((key, until)) = self.playing
            && (Instant::now() >= until || newest != Some(until) || write(key))
        {
            self.playing = None;
        }
    }

    // None means the SDL-only reader supplied this player's input.
    pub(crate) fn play(
        &mut self,
        source: Option<(&gilrs::Gilrs, gilrs::GamepadId)>,
        pulse: Pulse,
    ) -> bool {
        if !horizon_dualsense::output_allowed() {
            return false;
        }
        READER.with(|reader| {
            let mut reader = reader.borrow_mut();
            let Some(sdl) = reader.0.as_mut() else {
                return false;
            };
            let key = if let Some((gilrs, id)) = source {
                let Some(key) = sdl.motor_key(gilrs, id) else {
                    return false;
                };
                key
            } else if let Some(key) = sdl.selected {
                key
            } else {
                return false;
            };
            if let Some((old, _)) = self.playing
                && old != key
            {
                let newest = sdl.pulses.get(&old).copied();
                self.stop_with(newest, |old| sdl.write_rumble(old, (0, 0, 0)));
                if self.playing.is_some() {
                    return false;
                }
            }
            if !sdl.write_rumble(key, levels(pulse)) {
                return false;
            }
            let until = Instant::now() + Duration::from_millis(pulse.millis.into());
            sdl.pulses.insert(key, until);
            self.playing = Some((key, until));
            true
        })
    }
}

#[cfg(windows)]
fn mapped_key(gilrs: &gilrs::Gilrs, id: PadId) -> Option<JoystickId> {
    READER.with(|reader| reader.borrow().0.as_ref()?.motor_key(gilrs, id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routed_pulse_survives_idle_reader_release_and_retries_a_failed_stop() {
        let mut pads = super::super::super::Pads::default();
        let key = JoystickId::new(9);
        let until = Instant::now() + Duration::from_secs(10);
        pads.devices.sdl_motor.playing = Some((key, until));
        pads.release_hardware();
        let motor = &mut pads.devices.sdl_motor;
        assert!(motor.playing.is_some());
        motor.stop_with(Some(until), |_| false);
        assert!(motor.playing.is_some());
        motor.stop_with(Some(until), |target| target == key);
        assert!(motor.playing.is_none());
    }

    #[test]
    fn a_retried_stop_leaves_another_players_newer_pulse_playing() {
        let key = JoystickId::new(9);
        let [first, second] = [5, 10].map(|secs| Instant::now() + Duration::from_secs(secs));
        let [mut old, mut new]: [Motor; 2] = Default::default();
        old.playing = Some((key, first));
        old.stop_with(Some(first), |_| false);
        assert!(old.playing.is_some());
        new.playing = Some((key, second));
        old.stop_with(Some(second), |_| panic!("silenced the newer pulse"));
        assert!(old.playing.is_none());
        let mut stopped = false;
        new.stop_with(Some(second), |target| {
            stopped = target == key;
            stopped
        });
        assert!(stopped && new.playing.is_none());
    }

    #[test]
    fn a_replacement_or_second_identical_pad_never_takes_the_pulse() {
        let a = JoystickId::new(7);
        let b = JoystickId::new(9);
        assert!(unique_source(a, [a].into_iter()));
        assert!(!unique_source(a, [b].into_iter()));
        assert!(!unique_source(a, [a, b].into_iter()));
        assert!(!unique_source(a, [b, a].into_iter()));
    }

    #[test]
    fn sdl_uses_scaled_grip_levels_and_original_duration() {
        let pulse = Pulse {
            strong: 1.0,
            weak: 0.5,
            triggers: [1.0; 2],
            millis: 75,
        };
        assert_eq!(levels(pulse.scaled(0.5, 1.0)), (16384, 8192, 75));
        assert_eq!(levels(pulse.scaled(0.0, 1.0)), (0, 0, 75));
    }
}
