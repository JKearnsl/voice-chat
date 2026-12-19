use super::widgets::{INK, INK_FAINT, INK_SOFT};
use super::{Action, ComboKind, Menu, Out, View};
use crate::i18n::{fmt, game_translation, strings};
use crate::{Activation, SpatialMode};

impl Menu {
    pub(super) fn draw_controls(
        &mut self,
        out: &mut Out<'_>,
        view: &View,
        x: f32,
        top: f32,
        w: f32,
        compact: bool,
    ) {
        let s = &view.settings;
        let (devices_h, levels_h, hotkeys_h, gap) = if compact {
            (48.0, 106.0, 57.0, 2.0)
        } else {
            (56.0, 122.0, 99.0, 4.0)
        };
        let ix = x + 8.0;
        let iw = w - 16.0;
        let picker_w = iw - 58.0;
        let mut y = top;

        out.settings_card([x, y, w, devices_h], strings().devices);
        let input_y = y + if compact { 16.0 } else { 21.0 };
        let input = s
            .input_device
            .clone()
            .unwrap_or_else(|| strings().default_device.to_owned());
        out.device_picker(
            ix,
            input_y,
            picker_w,
            strings().microphone,
            &input,
            Action::OpenCombo(ComboKind::InputDevice),
        );
        out.button(
            [ix + iw - 54.0, input_y, 54.0, 14.0],
            if view.mic_test {
                strings().stop
            } else {
                strings().start
            },
            Action::ToggleMicTest,
            None,
        );
        let output_y = y + if compact { 32.0 } else { 38.0 };
        let output = s
            .output_device
            .clone()
            .unwrap_or_else(|| strings().default_device.to_owned());
        out.device_picker(
            ix,
            output_y,
            picker_w,
            strings().speakers,
            &output,
            Action::OpenCombo(ComboKind::OutputDevice),
        );
        out.button(
            [ix + iw - 54.0, output_y, 54.0, 14.0],
            if view.speaker_test {
                strings().stop
            } else {
                strings().start
            },
            Action::ToggleSpeakerTest,
            None,
        );
        y += devices_h + gap;

        out.settings_card([x, y, w, levels_h], strings().levels);
        let volume_y = y + if compact { 18.0 } else { 21.0 };
        out.stepper(
            [ix, volume_y],
            iw,
            strings().voice_volume,
            &format!("{}%", s.volume),
            Action::Volume(-25),
            Action::Volume(25),
        );
        let gain_y = y + if compact { 31.0 } else { 37.0 };
        let gain = if s.auto_gain {
            strings().automatic.to_owned()
        } else {
            format!("{}%", s.mic_gain)
        };
        out.stepper(
            [ix, gain_y],
            iw,
            strings().mic_gain,
            &gain,
            if s.auto_gain {
                Action::ToggleAutoGain
            } else {
                Action::Gain(-25)
            },
            if s.auto_gain {
                Action::ToggleAutoGain
            } else {
                Action::Gain(25)
            },
        );
        let noise_y = y + if compact { 45.0 } else { 53.0 };
        let toggle_gap = 4.0;
        let toggle_w = (iw - toggle_gap) / 2.0;
        out.toggle(
            [ix, noise_y, toggle_w, 14.0],
            strings().noise_suppression,
            if s.noise_suppression {
                strings().on
            } else {
                strings().off
            },
            Action::ToggleNoise,
        );
        out.toggle(
            [ix + toggle_w + toggle_gap, noise_y, toggle_w, 14.0],
            strings().auto_gain,
            if s.auto_gain {
                strings().on
            } else {
                strings().off
            },
            Action::ToggleAutoGain,
        );
        let method_y = y + if compact { 64.0 } else { 75.0 };
        let combo_w = (iw * 0.40).clamp(92.0, 112.0);
        out.combobox_row(
            [ix, method_y, iw, 14.0],
            iw - combo_w,
            strings().activation_method,
            match s.activation {
                Activation::Threshold => strings().threshold,
                Activation::Speech => strings().speech,
            },
            Action::OpenCombo(ComboKind::Activation),
        );
        let activation_y = y + if compact { 81.0 } else { 96.0 };
        let meter_y = y + if compact { 92.0 } else { 107.0 };
        match s.activation {
            Activation::Threshold => {
                out.text(strings().activation_level, [ix, activation_y], INK);
                let value = format!("{} dB", s.threshold);
                out.text(
                    &value,
                    [ix + iw - out.width(&value), activation_y],
                    INK_SOFT,
                );
                out.vu_meter(
                    ix,
                    meter_y,
                    iw,
                    view.level_db,
                    s.threshold,
                    self.threshold_drag,
                );
            }
            Activation::Speech => {
                out.text(strings().speech_probability, [ix, activation_y], INK);
                let value = format!("{}%", (view.speech * 100.0).round() as u32);
                out.text(
                    &value,
                    [ix + iw - out.width(&value), activation_y],
                    INK_SOFT,
                );
                out.speech_meter(ix, meter_y, iw, view.speech);
            }
        }
        y += levels_h + gap;

        out.settings_card([x, y, w, hotkeys_h], strings().hotkeys);
        if compact {
            let column_gap = 6.0;
            let column_w = (iw - column_gap) / 2.0;
            for (i, (what, key)) in view.hotkeys.iter().take(5).enumerate() {
                let column = i / 3;
                let row = i % 3;
                let rx = ix + column as f32 * (column_w + column_gap);
                let ry = y + 18.0 + row as f32 * 12.0;
                let bound = *key != strings().not_bound && key != "not bound";
                let key_w = out.key_cap(rx + column_w, ry, column_w * 0.55, key, bound);
                out.text(
                    &out.fit(&hotkey_desc(what), column_w - key_w - 6.0),
                    [rx, ry],
                    INK_SOFT,
                );
            }
        } else {
            for (i, (what, key)) in view.hotkeys.iter().take(5).enumerate() {
                let ry = y + 21.0 + i as f32 * 13.0;
                let bound = *key != strings().not_bound && key != "not bound";
                let key_w = out.key_cap(ix + iw, ry, 90.0, key, bound);
                out.text(
                    &out.fit(&hotkey_desc(what), iw - key_w - 8.0),
                    [ix, ry],
                    INK_SOFT,
                );
            }
        }
        if !compact {
            let change_keys = fmt(strings().change_keys, &[crate::engine::NAME]);
            out.text(&out.fit(&change_keys, iw), [ix, y + 86.0], INK_FAINT);
        }
    }

    pub(super) fn draw_advanced(&self, out: &mut Out<'_>, view: &View, x: f32, top: f32, w: f32) {
        out.settings_card([x, top, w, 106.0], strings().advanced);
        let ix = x + 8.0;
        let iw = w - 16.0;
        let settings = &view.settings;
        out.stepper(
            [ix, top + 22.0],
            iw,
            strings().output_buffer,
            &format!("{} ms", settings.output_buffer * 20),
            Action::OutputBuffer(-1),
            Action::OutputBuffer(1),
        );
        out.text(
            &out.fit(strings().output_buffer_hint, iw),
            [ix, top + 40.0],
            INK_FAINT,
        );
        out.toggle(
            [ix, top + 57.0, iw, 14.0],
            strings().reorder_packets,
            if settings.packet_buffering {
                strings().on
            } else {
                strings().off
            },
            Action::TogglePacketBuffering,
        );
        let spatial_combo_w = (iw * 0.40).clamp(92.0, 112.0);
        out.combobox_row(
            [ix, top + 76.0, iw, 14.0],
            iw - spatial_combo_w,
            strings().spatial_audio,
            match settings.spatial_mode {
                SpatialMode::Normal => strings().kind_normal,
                SpatialMode::Reduced => strings().reduced,
                SpatialMode::Disabled => strings().off,
            },
            Action::OpenCombo(ComboKind::Spatial),
        );
    }

    /// The list under the open combobox, filled for its kind.
    pub(super) fn draw_combo(&self, out: &mut Out<'_>, view: &View) {
        let Some(combo) = self.combo else { return };
        let Some(anchor) = out
            .widgets
            .iter()
            .rev()
            .find(|w| w.action == Action::OpenCombo(combo.kind))
            .map(|w| w.rect)
        else {
            return;
        };
        match combo.kind {
            ComboKind::InputDevice | ComboKind::OutputDevice => {
                let input = combo.kind == ComboKind::InputDevice;
                let devices = if input {
                    &view.devices.0
                } else {
                    &view.devices.1
                };
                let mut entries = vec![strings().default_device.to_owned()];
                entries.extend(devices.iter().cloned());
                let current = if input {
                    view.settings.input_device.as_deref()
                } else {
                    view.settings.output_device.as_deref()
                };
                let current = match current {
                    None => Some(0),
                    Some(name) => devices
                        .iter()
                        .position(|device| device == name)
                        .map(|i| i + 1),
                };
                let names = devices.clone();
                out.combo_popup(
                    anchor,
                    &entries,
                    current,
                    combo.scroll,
                    |index| Action::PickDevice {
                        input,
                        name: (index > 0).then(|| names[index - 1].clone()),
                    },
                    Action::ScrollCombo,
                );
            }
            ComboKind::Activation => {
                let entries = vec![strings().threshold.to_owned(), strings().speech.to_owned()];
                let current = Some(match view.settings.activation {
                    Activation::Threshold => 0,
                    Activation::Speech => 1,
                });
                out.combo_popup(
                    anchor,
                    &entries,
                    current,
                    combo.scroll,
                    |index| match index {
                        0 => Action::PickActivation(Activation::Threshold),
                        _ => Action::PickActivation(Activation::Speech),
                    },
                    Action::ScrollCombo,
                );
            }
            ComboKind::Spatial => {
                let entries = vec![
                    strings().kind_normal.to_owned(),
                    strings().reduced.to_owned(),
                    strings().off.to_owned(),
                ];
                let current = Some(match view.settings.spatial_mode {
                    SpatialMode::Normal => 0,
                    SpatialMode::Reduced => 1,
                    SpatialMode::Disabled => 2,
                });
                out.combo_popup(
                    anchor,
                    &entries,
                    current,
                    combo.scroll,
                    |index| match index {
                        0 => Action::PickSpatial(SpatialMode::Normal),
                        1 => Action::PickSpatial(SpatialMode::Reduced),
                        _ => Action::PickSpatial(SpatialMode::Disabled),
                    },
                    Action::ScrollCombo,
                );
            }
            ComboKind::GroupKind => {
                let entries = vec![
                    strings().kind_normal.to_owned(),
                    strings().kind_open.to_owned(),
                    strings().kind_isolated.to_owned(),
                ];
                out.combo_popup(
                    anchor,
                    &entries,
                    Some(self.kind.rem_euclid(3) as usize),
                    combo.scroll,
                    |index| Action::PickGroupKind(index as i16),
                    Action::ScrollCombo,
                );
            }
        }
    }
}

/// The localised description corresponding to a label in `HOTKEYS`.
fn hotkey_desc(what: &str) -> String {
    game_translation(what).unwrap_or_else(|| what.to_owned())
}
