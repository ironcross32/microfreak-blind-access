//! The Preferences dialog: speech backend and its parameters, the debounce
//! slider and the hotkeys. Speech changes apply at once with a sample phrase;
//! Cancel restores what was there before.

use std::cell::Cell;
use std::rc::Rc;

use mfba_ipc::{
    BackendInfo, DEBOUNCE_MAX_MS, DEBOUNCE_STEP_MS, HOTKEY_KEYS, HotkeyAction, HotkeyParts, Request, Settings,
    SpeechSettings,
};
use wxdragon::prelude::*;

use crate::window::Ui;

const AUTOMATIC: &str = "Automatic";
const DEFAULT_VOICE: &str = "Backend default";
const NO_KEY: &str = "None";

struct HotkeyRow {
    action: HotkeyAction,
    ctrl: CheckBox,
    alt: CheckBox,
    shift: CheckBox,
    win: CheckBox,
    key: Choice,
}

impl HotkeyRow {
    fn text(&self) -> String {
        let key = self.key.get_string_selection().filter(|k| k != NO_KEY).unwrap_or_default();
        HotkeyParts {
            ctrl: self.ctrl.is_checked(),
            alt: self.alt.is_checked(),
            shift: self.shift.is_checked(),
            win: self.win.is_checked(),
            key,
        }
        .text()
    }
}

struct Controls {
    backend: Choice,
    voice_label: StaticText,
    voice: Choice,
    rate_label: StaticText,
    rate: Slider,
    pitch_label: StaticText,
    pitch: Slider,
    volume_label: StaticText,
    volume: Slider,
    debounce: Slider,
    debounce_label: StaticText,
    touched_rate: Cell<bool>,
    touched_pitch: Cell<bool>,
    touched_volume: Cell<bool>,
    original: SpeechSettings,
}

fn level(v: Option<f32>) -> i32 {
    (v.unwrap_or(0.5).clamp(0.0, 1.0) * 100.0).round() as i32
}

impl Controls {
    fn selected_backend<'a>(&self, list: &'a [BackendInfo]) -> Option<&'a BackendInfo> {
        let name = self.backend.get_string_selection()?;
        list.iter().find(|b| b.name == name)
    }

    fn speech(&self) -> SpeechSettings {
        let backend = self.backend.get_string_selection().filter(|b| b != AUTOMATIC).unwrap_or_default();
        let voice = self.voice.get_string_selection().filter(|v| v != DEFAULT_VOICE).unwrap_or_default();
        let value = |touched: &Cell<bool>, slider: &Slider, old: Option<f32>| {
            if touched.get() { Some(slider.get_value() as f32 / 100.0) } else { old }
        };
        SpeechSettings {
            backend,
            voice,
            rate: value(&self.touched_rate, &self.rate, self.original.rate),
            pitch: value(&self.touched_pitch, &self.pitch, self.original.pitch),
            volume: value(&self.touched_volume, &self.volume, self.original.volume),
            debounce_ms: mfba_ipc::clamp_debounce(self.debounce.get_value().max(0) as u32),
        }
    }

    /// Moves the debounce slider to the next 25 ms step in the direction it moved.
    fn snap_debounce(&self, previous: &Cell<i32>) {
        let v = self.debounce.get_value();
        let step = DEBOUNCE_STEP_MS as i32;
        let snapped = if v > previous.get() { (v + step - 1) / step * step } else { v / step * step };
        let snapped = snapped.clamp(0, DEBOUNCE_MAX_MS as i32);
        if snapped != v {
            self.debounce.set_value(snapped);
        }
        previous.set(snapped);
        let _ = &self.debounce_label;
    }

    /// Shows only the parameters the selected backend supports.
    fn fit_backend(&self, list: &[BackendInfo], voice: &str) {
        let info = self.selected_backend(list);
        let voices = info.map(|b| b.voices.clone()).unwrap_or_default();
        self.voice.clear();
        self.voice.append(DEFAULT_VOICE);
        let mut selected = 0;
        for (i, v) in voices.iter().enumerate() {
            self.voice.append(v);
            if v == voice {
                selected = i as u32 + 1;
            }
        }
        self.voice.set_selection(selected);
        let has_voices = !voices.is_empty();
        self.voice_label.show(has_voices);
        self.voice.show(has_voices);
        let rate = info.is_some_and(|b| b.rate);
        let pitch = info.is_some_and(|b| b.pitch);
        let volume = info.is_some_and(|b| b.volume);
        self.rate_label.show(rate);
        self.rate.show(rate);
        self.pitch_label.show(pitch);
        self.pitch.show(pitch);
        self.volume_label.show(volume);
        self.volume.show(volume);
    }
}

fn label(dialog: &Dialog, sizer: &BoxSizer, text: &str) -> StaticText {
    let t = StaticText::builder(dialog).with_label(text).build();
    sizer.add(&t, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Top, 8);
    t
}

fn slider(dialog: &Dialog, sizer: &BoxSizer, name: &str, value: i32, max: i32) -> (StaticText, Slider) {
    let l = label(dialog, sizer, name);
    let s = Slider::builder(dialog).with_min_value(0).with_max_value(max).with_value(value).with_natural_keys(true).build();
    s.set_accessibility_label(name);
    sizer.add(&s, 0, SizerFlag::Expand | SizerFlag::Left | SizerFlag::Right, 8);
    (l, s)
}

pub fn run(ui: &Rc<Ui>) {
    let original: Settings = ui.settings.borrow().clone();
    let dialog = Dialog::builder(&ui.frame, "Preferences").build();
    let sizer = BoxSizer::builder(Orientation::Vertical).build();

    label(&dialog, &sizer, "Speech");
    label(&dialog, &sizer, "Speech backend");
    let backend = Choice::builder(&dialog).build();
    backend.set_accessibility_label("Speech backend");
    sizer.add(&backend, 0, SizerFlag::Expand | SizerFlag::Left | SizerFlag::Right, 8);
    let voice_label = label(&dialog, &sizer, "Voice");
    let voice = Choice::builder(&dialog).build();
    voice.set_accessibility_label("Voice");
    sizer.add(&voice, 0, SizerFlag::Expand | SizerFlag::Left | SizerFlag::Right, 8);
    let s = &original.speech;
    let (rate_label, rate) = slider(&dialog, &sizer, "Rate", level(s.rate), 100);
    let (pitch_label, pitch) = slider(&dialog, &sizer, "Pitch", level(s.pitch), 100);
    let (volume_label, volume) = slider(&dialog, &sizer, "Volume", level(s.volume), 100);
    // The slider holds milliseconds so screen readers speak real values;
    // on_slider snaps each move to the next 25 ms step.
    let (debounce_label, debounce) =
        slider(&dialog, &sizer, "Speech debounce, milliseconds", s.debounce_ms as i32, DEBOUNCE_MAX_MS as i32);
    let test = Button::builder(&dialog).with_label("Test speech").build();
    sizer.add(&test, 0, SizerFlag::All, 8);

    label(&dialog, &sizer, "Hotkeys. Stop speech only works when speech is not a screen reader.");
    let mut rows = Vec::new();
    let keys = original.hotkeys.clone();
    for action in HotkeyAction::ALL {
        let parts = HotkeyParts::parse(keys.get(action));
        label(&dialog, &sizer, action.label());
        let row = BoxSizer::builder(Orientation::Horizontal).build();
        let check = |name: &str, on: bool| {
            // The action is part of the visible label: screen readers take
            // a checkbox's name from its text.
            let c = CheckBox::builder(&dialog).with_label(&format!("{}: {name}", action.label())).build();
            c.set_value(on);
            row.add(&c, 0, SizerFlag::All, 4);
            c
        };
        let ctrl = check("Ctrl", parts.ctrl);
        let alt = check("Alt", parts.alt);
        let shift = check("Shift", parts.shift);
        let win = check("Win", parts.win);
        let key_label = StaticText::builder(&dialog).with_label(&format!("{}: key", action.label())).build();
        let key = Choice::builder(&dialog).build();
        key.append(NO_KEY);
        let mut selected = 0;
        for (i, k) in HOTKEY_KEYS.iter().enumerate() {
            key.append(k);
            if *k == parts.key {
                selected = i as u32 + 1;
            }
        }
        key.set_selection(selected);
        key.set_accessibility_label(&format!("{}: key", action.label()));
        sizer.add_sizer(&row, 0, SizerFlag::Expand | SizerFlag::Left | SizerFlag::Right, 4);
        sizer.add(&key_label, 0, SizerFlag::Left | SizerFlag::Right, 8);
        sizer.add(&key, 0, SizerFlag::Expand | SizerFlag::Left | SizerFlag::Right, 8);
        rows.push(HotkeyRow { action, ctrl, alt, shift, win, key });
    }

    let buttons = BoxSizer::builder(Orientation::Horizontal).build();
    let ok = Button::builder(&dialog).with_id(ID_OK).with_label("OK").build();
    let cancel = Button::builder(&dialog).with_id(ID_CANCEL).with_label("Cancel").build();
    buttons.add(&ok, 0, SizerFlag::All, 4);
    buttons.add(&cancel, 0, SizerFlag::All, 4);
    sizer.add_sizer(&buttons, 0, SizerFlag::AlignRight | SizerFlag::All, 8);

    let controls = Rc::new(Controls {
        backend,
        voice_label,
        voice,
        rate_label,
        rate,
        pitch_label,
        pitch,
        volume_label,
        volume,
        debounce,
        debounce_label,
        touched_rate: Cell::new(false),
        touched_pitch: Cell::new(false),
        touched_volume: Cell::new(false),
        original: original.speech.clone(),
    });

    let fill = {
        let c = controls.clone();
        let wanted_backend = original.speech.backend.clone();
        let wanted_voice = original.speech.voice.clone();
        move |list: &[BackendInfo]| {
            let current = c.backend.get_string_selection().unwrap_or_else(|| wanted_backend.clone());
            c.backend.clear();
            c.backend.append(AUTOMATIC);
            let mut selected = 0;
            for (i, b) in list.iter().enumerate() {
                c.backend.append(&b.name);
                if b.name == current {
                    selected = i as u32 + 1;
                }
            }
            c.backend.set_selection(selected);
            c.fit_backend(list, &wanted_voice);
            dialog.layout();
            dialog.fit();
        }
    };
    {
        let initial: Vec<BackendInfo> = ui.backends.borrow().clone();
        fill(&initial);
    }
    *ui.on_backends.borrow_mut() = Some(Box::new(fill));
    ui.send(Request::ListBackends);

    let previewed = Rc::new(Cell::new(false));
    let preview = {
        let c = controls.clone();
        let u = ui.clone();
        let p = previewed.clone();
        move || {
            p.set(true);
            u.send(Request::PreviewSpeech(c.speech()));
        }
    };
    {
        let c = controls.clone();
        let u = ui.clone();
        let pv = preview.clone();
        controls.backend.on_selection_changed(move |_| {
            let list = u.backends.borrow().clone();
            c.fit_backend(&list, "");
            pv();
        });
        let pv = preview.clone();
        controls.voice.on_selection_changed(move |_| pv());
        for (s, touched) in [
            (controls.rate, 0usize),
            (controls.pitch, 1),
            (controls.volume, 2),
        ] {
            let c = controls.clone();
            let pv = preview.clone();
            s.on_slider(move |_| {
                [&c.touched_rate, &c.touched_pitch, &c.touched_volume][touched].set(true);
                pv();
            });
        }
        let c = controls.clone();
        let previous = Cell::new(c.debounce.get_value());
        controls.debounce.on_slider(move |_| c.snap_debounce(&previous));
        let pv = preview.clone();
        test.on_click(move |_| pv());
    }

    dialog.set_sizer_and_fit(sizer, true);
    controls.backend.set_focus();
    let result = dialog.show_modal();
    *ui.on_backends.borrow_mut() = None;
    if result == ID_OK {
        let mut new = original.clone();
        new.speech = controls.speech();
        for row in &rows {
            new.hotkeys.set(row.action, row.text());
        }
        *ui.settings.borrow_mut() = new.clone();
        ui.send(Request::SetSettings(new));
    } else if previewed.get() {
        ui.send(Request::SetSettings(original));
    }
    dialog.destroy();
}
