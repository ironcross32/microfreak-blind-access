//! The control window: Live edit, Matrix and Status tabs, and the menus.
//!
//! Every control is a standard native control with a text label placed
//! just before it. Sliders use natural keys so Up raises the value.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::mpsc;

use mfba_core::live::{self, Scale};
use mfba_core::patcher;
use mfba_ipc::{BackendInfo, EditKey, Event, MatrixField, Request, Settings, Shared, Status};
use wxdragon::prelude::*;

const ID_PREFERENCES: i32 = 6001;
const ID_PATCH: i32 = 6002;
const ID_LOGS: i32 = 6003;

const WXK_ESCAPE: i32 = 27;
const WXK_RETURN: i32 = 13;
const WXK_NUMPAD_ENTER: i32 = 370;

/// A matrix column as last read: its assigned target and the depth of each source.
type ColumnState = (Option<u16>, [i32; 5]);
/// Called by the open Preferences dialog when the backend list arrives.
pub type BackendsCallback = Box<dyn Fn(&[BackendInfo])>;

pub struct Ui {
    app: App,
    pub frame: Frame,
    conn: RefCell<Option<Shared>>,
    params: Vec<(&'static str, Slider)>,
    m_column: Choice,
    m_source: Choice,
    m_depth: Slider,
    m_target: Choice,
    m_summary: TextCtrl,
    columns: RefCell<HashMap<u8, ColumnState>>,
    status_text: TextCtrl,
    screen_reader: CheckBox,
    focused: RefCell<Option<EditKey>>,
    pub settings: RefCell<Settings>,
    pub backends: RefCell<Vec<BackendInfo>>,
    pub on_backends: RefCell<Option<BackendsCallback>>,
    status: RefCell<Option<Status>>,
    notes: RefCell<Vec<String>>,
    exiting: Cell<bool>,
    prefs_open: Cell<bool>,
    timer: RefCell<Option<Timer<Frame>>>,
    pub presets: crate::slots::SlotsTab,
    pub samples: crate::slots::SlotsTab,
    pub transfer: RefCell<crate::slots::Transfer>,
}

impl Ui {
    pub fn send(&self, r: Request) {
        let mut conn = self.conn.borrow_mut();
        if let Some(c) = conn.as_mut()
            && mfba_ipc::send(c, &r).is_err()
        {
            *conn = None;
        }
    }

    pub(crate) fn connected(&self) -> bool {
        self.conn.borrow().is_some()
    }

    pub(crate) fn note(&self, text: &str) {
        let mut notes = self.notes.borrow_mut();
        notes.push(text.to_string());
        if notes.len() > 5 {
            notes.remove(0);
        }
        drop(notes);
        self.refresh_status();
    }

    fn refresh_status(&self) {
        let mut lines = Vec::new();
        match (self.connected(), self.status.borrow().as_ref()) {
            (false, _) => lines.push("The MicroFreak Blind Access agent is not running. Restart the app to start it.".into()),
            (true, None) => lines.push("Waiting for the agent.".into()),
            (true, Some(s)) => {
                lines.push(format!("MicroFreak screen reader: {}.", if s.screen_reader_on { "on" } else { "off" }));
                lines.push(format!("Synth: {}.", if s.connected { "connected" } else { "not connected" }));
                lines.push(format!("Firmware: {}.", s.firmware));
                lines.push(format!("This app builds patch {}.", s.bundled_patch));
                lines.push(format!("Speech: {}.", if s.backend.is_empty() { "starting" } else { &s.backend }));
                lines.push(format!("App version {}.", s.app_version));
            }
        }
        lines.extend(self.notes.borrow().iter().cloned());
        self.status_text.set_value(&lines.join("\n"));
    }

    fn show(&self) {
        self.frame.show(true);
        self.frame.iconize(false);
        self.frame.raise();
        self.frame.set_focus();
    }

    fn hide(&self) {
        self.frame.show(false);
        self.send(Request::WindowHidden);
    }

    // Matrix ---------------------------------------------------------------

    fn column(&self) -> u8 {
        self.m_column.get_selection().unwrap_or(0) as u8
    }
    fn source(&self) -> u8 {
        self.m_source.get_selection().unwrap_or(0) as u8
    }

    fn refresh_matrix(&self) {
        let column = self.column();
        let assignable = column >= 4;
        self.m_target.enable(assignable);
        let state = self.columns.borrow().get(&column).copied();
        let Some((target, depths)) = state else {
            self.m_summary.set_value(&format!("{}: reading from the synth.", live::MATRIX_COLUMNS[column as usize]));
            return;
        };
        self.m_depth.set_value(depths[self.source() as usize].clamp(0, live::MAX_DEPTH_PERCENT as i32));
        if let Some(t) = target
            && let Some(i) = live::MATRIX_TARGETS.iter().position(|(id, _)| *id == t)
        {
            self.m_target.set_selection(i as u32);
        }
        let mut text = live::MATRIX_COLUMNS[column as usize].to_string();
        if let Some(t) = target {
            text += &format!(", destination {}", live::matrix_target_name(t));
        }
        text += ". ";
        let routes: Vec<String> = depths
            .iter()
            .enumerate()
            .map(|(i, d)| format!("{} {d} percent", live::MATRIX_SOURCES[i]))
            .collect();
        text += &routes.join(". ");
        text += ".";
        self.m_summary.set_value(&text);
    }

    // Events from the agent ------------------------------------------------

    fn event(self: &Rc<Self>, e: Event) {
        match e {
            Event::Status(s) => {
                self.screen_reader.set_value(s.screen_reader_on);
                *self.status.borrow_mut() = Some(s);
                self.refresh_status();
            }
            Event::Settings(s) => *self.settings.borrow_mut() = s,
            Event::Backends(list) => {
                *self.backends.borrow_mut() = list.clone();
                if let Some(f) = self.on_backends.borrow().as_ref() {
                    f(&list);
                }
            }
            Event::Value { key, value } => match &key {
                EditKey::Param(k) => {
                    if let Some((_, s)) = self.params.iter().find(|(p, _)| p == k) {
                        s.set_value(value);
                    }
                }
                EditKey::Matrix(MatrixField::Depth { column, source }) => {
                    if let Some(c) = self.columns.borrow_mut().get_mut(column)
                        && let Some(d) = c.1.get_mut(*source as usize)
                    {
                        *d = value;
                    }
                    self.refresh_matrix();
                }
                EditKey::Matrix(MatrixField::Assign { column }) => {
                    if let Some(c) = self.columns.borrow_mut().get_mut(column) {
                        c.0 = Some(value as u16);
                    }
                    self.refresh_matrix();
                }
            },
            Event::NotPending(_) => {}
            Event::MatrixColumn { column, target, depths } => {
                self.columns.borrow_mut().insert(column, (target, depths));
                if column == self.column() {
                    self.refresh_matrix();
                }
            }
            Event::ShowWindow => self.show(),
            Event::ToggleWindow => {
                if self.frame.is_shown() && !self.frame.is_iconized() {
                    self.hide();
                } else {
                    self.show();
                }
            }
            Event::ShowPreferences => {
                self.show();
                self.open_preferences();
            }
            Event::Quit => self.exit(),
            e => {
                self.transfer_event(&e);
            }
        }
    }

    pub fn open_preferences(self: &Rc<Self>) {
        if self.prefs_open.replace(true) {
            return;
        }
        crate::prefs::run(self);
        self.prefs_open.set(false);
    }

    fn exit(&self) {
        self.exiting.set(true);
        if let Some(t) = self.timer.borrow().as_ref() {
            t.stop();
        }
        self.frame.close(true);
        self.app.exit_main_loop();
    }

    // Keys -----------------------------------------------------------------

    fn key(&self, code: i32) -> bool {
        let Some(key) = self.focused.borrow().clone() else { return false };
        match code {
            WXK_RETURN | WXK_NUMPAD_ENTER => {
                self.send(Request::CommitNow(key));
                true
            }
            WXK_ESCAPE => {
                self.send(Request::Cancel(key.clone()));
                match key {
                    EditKey::Param(_) => self.send(Request::ReadParams),
                    EditKey::Matrix(_) => self.send(Request::ReadMatrixColumn(self.column())),
                }
                true
            }
            _ => false,
        }
    }

    // Firmware -------------------------------------------------------------

    fn create_patched_firmware(&self) {
        let descriptor = patcher::bundled();
        let open = FileDialog::builder(&self.frame)
            .with_message("Choose the official MicroFreak 5.0.0.2084 update from Arturia")
            .with_wildcard("MicroFreak update (*.mff)|*.mff|All files (*.*)|*.*")
            .with_style(FileDialogStyle::Open | FileDialogStyle::FileMustExist)
            .build();
        if open.show_modal() != ID_OK {
            return;
        }
        let Some(input) = open.get_path() else { return };
        let result = std::fs::read(&input)
            .map_err(|e| format!("The update file could not be read: {e}"))
            .and_then(|stock| patcher::apply(&descriptor, &stock).map_err(|e| e.to_string()));
        let patched = match result {
            Ok(p) => p,
            Err(e) => {
                self.note(&e);
                self.send(Request::Announce { text: e, error: true });
                return;
            }
        };
        let name = format!("MicroFreak-Blind-Access-{}.mff", descriptor.patch_version);
        let save = FileDialog::builder(&self.frame)
            .with_message("Save the patched firmware")
            .with_default_file(&name)
            .with_wildcard("MicroFreak update (*.mff)|*.mff")
            .with_style(FileDialogStyle::Save | FileDialogStyle::OverwritePrompt)
            .build();
        if save.show_modal() != ID_OK {
            return;
        }
        let Some(output) = save.get_path() else { return };
        match std::fs::write(&output, &patched) {
            Ok(()) => {
                let text = format!(
                    "Patched firmware {} saved to {output}. Flash it with MIDI Control Center. SHA-256 {}.",
                    descriptor.patch_version,
                    patcher::sha256_hex(&patched)
                );
                self.note(&text);
                self.send(Request::Announce {
                    text: format!("Patched firmware {} saved. Flash it with MIDI Control Center.", descriptor.patch_version),
                    error: false,
                });
            }
            Err(e) => {
                let text = format!("The patched firmware could not be saved: {e}");
                self.note(&text);
                self.send(Request::Announce { text, error: true });
            }
        }
    }

    fn about(&self) {
        let status = self.status.borrow().clone();
        let text = format!(
            "{} {}\nPatch this app builds: {}\nPatch found on the synth: {}\n\nUnofficial. Not affiliated with Arturia.\nMIT License. Uses Prism (MPL-2.0) and wxWidgets (wxWindows Library Licence).",
            mfba_ipc::APP_NAME,
            mfba_ipc::APP_VERSION,
            patcher::bundled().patch_version,
            status.map(|s| s.firmware).unwrap_or_else(|| "unknown".into()),
        );
        let dialog = Dialog::builder(&self.frame, "About MicroFreak Blind Access").build();
        let sizer = BoxSizer::builder(Orientation::Vertical).build();
        let label = StaticText::builder(&dialog).with_label("Version information").build();
        let body = TextCtrl::builder(&dialog)
            .with_value(&text)
            .with_style(TextCtrlStyle::MultiLine | TextCtrlStyle::ReadOnly)
            .with_size(Size::new(460, 160))
            .build();
        body.set_accessibility_label("Version information");
        let ok = Button::builder(&dialog).with_id(ID_OK).with_label("OK").build();
        sizer.add(&label, 0, SizerFlag::All, 8);
        sizer.add(&body, 1, SizerFlag::Expand | SizerFlag::All, 8);
        sizer.add(&ok, 0, SizerFlag::AlignRight | SizerFlag::All, 8);
        dialog.set_sizer_and_fit(sizer, true);
        body.set_focus();
        dialog.show_modal();
        dialog.destroy();
    }
}

fn open_log_folder() {
    let dir = mfba_ipc::log_dir();
    let _ = std::fs::create_dir_all(&dir);
    let program = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(program).arg(dir).spawn();
}

fn labelled_slider(parent: &Panel, sizer: &BoxSizer, label: &str, min: i32, max: i32) -> Slider {
    let text = StaticText::builder(parent).with_label(label).build();
    let slider = Slider::builder(parent).with_min_value(min).with_max_value(max).with_natural_keys(true).build();
    slider.set_accessibility_label(label);
    sizer.add(&text, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Top, 8);
    sizer.add(&slider, 0, SizerFlag::Expand | SizerFlag::Left | SizerFlag::Right, 8);
    slider
}

fn labelled_choice(parent: &Panel, sizer: &BoxSizer, label: &str, items: &[&str]) -> Choice {
    let text = StaticText::builder(parent).with_label(label).build();
    let choice = Choice::builder(parent).build();
    for item in items {
        choice.append(item);
    }
    if !items.is_empty() {
        choice.set_selection(0);
    }
    choice.set_accessibility_label(label);
    sizer.add(&text, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Top, 8);
    sizer.add(&choice, 0, SizerFlag::Expand | SizerFlag::Left | SizerFlag::Right, 8);
    choice
}

pub fn build(app: App, conn: Option<Shared>, events: Option<mpsc::Receiver<Option<Event>>>, preferences: bool) {
    let frame = Frame::builder().with_title(mfba_ipc::APP_NAME).with_size(Size::new(560, 720)).build();

    let file = Menu::builder()
        .append_item(ID_PREFERENCES, "&Preferences...\tCtrl+,", "Speech and hotkey settings")
        .append_item(ID_PATCH, "&Create patched firmware...", "Build the patched update from Arturia's file")
        .append_separator()
        .append_item(ID_EXIT, "E&xit window", "Close this window; speech keeps running")
        .build();
    let help = Menu::builder()
        .append_item(ID_LOGS, "Open &log folder", "Open the folder with the agent's logs")
        .append_item(ID_ABOUT, "&About", "Versions and licences")
        .build();
    frame.set_menu_bar(MenuBar::builder().append(file, "&File").append(help, "&Help").build());

    let root = Panel::builder(&frame).build();
    let notebook = Notebook::builder(&root).build();

    // Live edit
    let live_page = Panel::builder(&notebook).build();
    let live_sizer = BoxSizer::builder(Orientation::Vertical).build();
    let intro = StaticText::builder(&live_page)
        .with_label("Each value is sent 2 seconds after you stop changing it. Enter sends now, Escape cancels.")
        .build();
    live_sizer.add(&intro, 0, SizerFlag::All, 8);
    let mut params = Vec::new();
    for p in live::PARAMS.iter() {
        let label = match p.scale {
            Scale::Bipolar => format!("{}, 64 is zero", p.name),
            Scale::Unipolar => p.name.to_string(),
        };
        let s = labelled_slider(&live_page, &live_sizer, &label, 0, 127);
        params.push((p.key, s));
    }
    let read_values = Button::builder(&live_page).with_label("Read values from the synth").build();
    live_sizer.add(&read_values, 0, SizerFlag::All, 8);
    live_page.set_sizer(live_sizer, true);

    // Matrix
    let matrix_page = Panel::builder(&notebook).build();
    let msizer = BoxSizer::builder(Orientation::Vertical).build();
    let m_column = labelled_choice(&matrix_page, &msizer, "Column", &live::MATRIX_COLUMNS);
    let m_source = labelled_choice(&matrix_page, &msizer, "Source", &live::MATRIX_SOURCES);
    let m_depth = labelled_slider(&matrix_page, &msizer, "Route depth, percent", 0, live::MAX_DEPTH_PERCENT as i32);
    let target_names: Vec<&str> = live::MATRIX_TARGETS.iter().map(|(_, n)| *n).collect();
    let m_target = labelled_choice(&matrix_page, &msizer, "Assign destination", &target_names);
    let summary_label = StaticText::builder(&matrix_page).with_label("Column summary").build();
    let m_summary = TextCtrl::builder(&matrix_page)
        .with_style(TextCtrlStyle::MultiLine | TextCtrlStyle::ReadOnly)
        .with_size(Size::new(-1, 110))
        .build();
    m_summary.set_accessibility_label("Column summary");
    msizer.add(&summary_label, 0, SizerFlag::Left | SizerFlag::Top, 8);
    msizer.add(&m_summary, 0, SizerFlag::Expand | SizerFlag::Left | SizerFlag::Right, 8);
    let read_column = Button::builder(&matrix_page).with_label("Read column from the synth").build();
    msizer.add(&read_column, 0, SizerFlag::All, 8);
    let negative = StaticText::builder(&matrix_page)
        .with_label("Depths from 0 to 99 percent can be sent. Negative depths need a later firmware.")
        .build();
    msizer.add(&negative, 0, SizerFlag::All, 8);
    matrix_page.set_sizer(msizer, true);

    // Status
    let status_page = Panel::builder(&notebook).build();
    let ssizer = BoxSizer::builder(Orientation::Vertical).build();
    let screen_reader = CheckBox::builder(&status_page).with_label("MicroFreak screen reader").build();
    let status_label = StaticText::builder(&status_page).with_label("Status").build();
    let status_text = TextCtrl::builder(&status_page)
        .with_style(TextCtrlStyle::MultiLine | TextCtrlStyle::ReadOnly)
        .with_size(Size::new(-1, 240))
        .build();
    status_text.set_accessibility_label("Status");
    let read_tempo = Button::builder(&status_page).with_label("Read tempo").build();
    let read_rates = Button::builder(&status_page).with_label("Read both rates").build();
    let training = Button::builder(&status_page).with_label("Training mode on or off").build();
    ssizer.add(&screen_reader, 0, SizerFlag::All, 8);
    ssizer.add(&status_label, 0, SizerFlag::Left | SizerFlag::Top, 8);
    ssizer.add(&status_text, 1, SizerFlag::Expand | SizerFlag::Left | SizerFlag::Right, 8);
    for b in [&read_tempo, &read_rates, &training] {
        ssizer.add(b, 0, SizerFlag::All, 8);
    }
    status_page.set_sizer(ssizer, true);

    notebook.add_page(&live_page, "Live edit", true, None);
    notebook.add_page(&matrix_page, "Matrix", false, None);
    let presets = crate::slots::SlotsTab::build(&notebook, crate::slots::Kind::Presets);
    notebook.add_page(&presets.page, "Presets", false, None);
    let samples = crate::slots::SlotsTab::build(&notebook, crate::slots::Kind::Samples);
    notebook.add_page(&samples.page, "Samples", false, None);
    const PRESETS_PAGE: i32 = 2;
    const SAMPLES_PAGE: i32 = 3;
    notebook.add_page(&status_page, "Status", false, None);
    let root_sizer = BoxSizer::builder(Orientation::Vertical).build();
    root_sizer.add(&notebook, 1, SizerFlag::Expand, 0);
    root.set_sizer(root_sizer, true);

    let ui = Rc::new(Ui {
        app,
        frame,
        conn: RefCell::new(conn),
        params,
        m_column,
        m_source,
        m_depth,
        m_target,
        m_summary,
        columns: RefCell::new(HashMap::new()),
        status_text,
        screen_reader,
        focused: RefCell::new(None),
        settings: RefCell::new(Settings::default()),
        backends: RefCell::new(Vec::new()),
        on_backends: RefCell::new(None),
        status: RefCell::new(None),
        notes: RefCell::new(Vec::new()),
        exiting: Cell::new(false),
        prefs_open: Cell::new(false),
        timer: RefCell::new(None),
        presets,
        samples,
        transfer: RefCell::new(Default::default()),
    });

    // Presets events
    crate::slots::connect(&ui, crate::slots::Kind::Presets);
    crate::slots::connect(&ui, crate::slots::Kind::Samples);
    {
        let u = ui.clone();
        notebook.on_page_changed(move |e| {
            let page = e.get_selection();
            if page == Some(PRESETS_PAGE) || page == Some(SAMPLES_PAGE) {
                // Enter and Escape mean nothing special on these pages.
                *u.focused.borrow_mut() = None;
                u.send(if page == Some(PRESETS_PAGE) { Request::ListPresets } else { Request::ListSamples });
            }
        });
    }

    // Live edit events
    for (key, slider) in &ui.params {
        let key = EditKey::Param(key.to_string());
        let u = ui.clone();
        let k = key.clone();
        let s = *slider;
        slider.on_slider(move |_| u.send(Request::Stage { key: k.clone(), value: s.get_value() }));
        let u = ui.clone();
        slider.on_set_focus(move |e| {
            *u.focused.borrow_mut() = Some(key.clone());
            e.skip(true);
        });
    }
    {
        let u = ui.clone();
        read_values.on_click(move |_| u.send(Request::ReadParams));
    }

    // Matrix events
    {
        let u = ui.clone();
        ui.m_column.on_selection_changed(move |_| {
            u.refresh_matrix();
            u.send(Request::ReadMatrixColumn(u.column()));
        });
        let u = ui.clone();
        ui.m_source.on_selection_changed(move |_| u.refresh_matrix());
        let u = ui.clone();
        ui.m_depth.on_slider(move |_| {
            let key = EditKey::Matrix(MatrixField::Depth { column: u.column(), source: u.source() });
            u.send(Request::Stage { key, value: u.m_depth.get_value() });
        });
        let u = ui.clone();
        ui.m_depth.on_set_focus(move |e| {
            *u.focused.borrow_mut() = Some(EditKey::Matrix(MatrixField::Depth { column: u.column(), source: u.source() }));
            e.skip(true);
        });
        let u = ui.clone();
        ui.m_target.on_selection_changed(move |_| {
            let column = u.column();
            if column < 4 {
                return;
            }
            let Some(i) = u.m_target.get_selection() else { return };
            let value = live::MATRIX_TARGETS[i as usize].0 as i32;
            u.send(Request::Stage { key: EditKey::Matrix(MatrixField::Assign { column }), value });
        });
        let u = ui.clone();
        ui.m_target.on_set_focus(move |e| {
            *u.focused.borrow_mut() = Some(EditKey::Matrix(MatrixField::Assign { column: u.column() }));
            e.skip(true);
        });
        let u = ui.clone();
        read_column.on_click(move |_| u.send(Request::ReadMatrixColumn(u.column())));
    }
    for c in [ui.m_column, ui.m_source] {
        let u = ui.clone();
        c.on_set_focus(move |e| {
            *u.focused.borrow_mut() = None;
            e.skip(true);
        });
    }

    // Status events
    {
        let u = ui.clone();
        ui.screen_reader.on_toggled(move |_| u.send(Request::SetScreenReader(u.screen_reader.is_checked())));
        let u = ui.clone();
        read_tempo.on_click(move |_| u.send(Request::ReadTempo));
        let u = ui.clone();
        read_rates.on_click(move |_| u.send(Request::ReadRates));
        let u = ui.clone();
        training.on_click(move |_| u.send(Request::ToggleTraining));
    }

    // Keys, menus, close
    {
        let u = ui.clone();
        ui.frame.on_char_hook(move |e| {
            if let WindowEventData::Keyboard(k) = &e
                && let Some(code) = k.get_key_code()
                && !k.control_down()
                && !k.alt_down()
                && u.key(code)
            {
                return;
            }
            e.skip(true);
        });
        let u = ui.clone();
        ui.frame.on_menu(move |e| match e.get_id() {
            ID_PREFERENCES => u.open_preferences(),
            ID_PATCH => u.create_patched_firmware(),
            ID_LOGS => open_log_folder(),
            ID_ABOUT => u.about(),
            ID_EXIT => u.exit(),
            id => {
                u.slots_menu(id);
            }
        });
        let u = ui.clone();
        ui.frame.on_close(move |e| {
            if !u.exiting.get()
                && let WindowEventData::General(g) = &e
                && g.can_veto()
            {
                g.veto();
                u.hide();
                return;
            }
            e.skip(true);
        });
    }

    // Agent events
    if let Some(rx) = events {
        let timer = Timer::new(&ui.frame);
        let u = ui.clone();
        timer.on_tick(move |_| {
            while let Ok(item) = rx.try_recv() {
                match item {
                    Some(e) => u.event(e),
                    None => {
                        *u.conn.borrow_mut() = None;
                        u.refresh_status();
                        u.transfer_event(&Event::TransferFinished {
                            summary: "The agent stopped during the transfer.".into(),
                            errors: Vec::new(),
                            select: None,
                        });
                    }
                }
            }
        });
        timer.start(40, false);
        *ui.timer.borrow_mut() = Some(timer);
    }

    ui.send(Request::Hello { show: true });
    ui.send(Request::ReadParams);
    ui.send(Request::ReadMatrixColumn(0));
    ui.refresh_status();
    ui.refresh_matrix();
    ui.frame.show(true);
    ui.frame.centre();
    if preferences {
        ui.open_preferences();
    }
}
