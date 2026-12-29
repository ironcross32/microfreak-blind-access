//! The Presets and Samples tabs, and the transfer progress dialog.
//!
//! Each list always has one row per slot (512 presets, 128 samples), so a
//! row's index is its slot.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use mfba_ipc::{Event, ExportDest, ImportTarget, Request};
use wxdragon::prelude::*;

use crate::window::Ui;

const ID_PRESET_NEXT: i32 = 6101;
const ID_PRESET_OVERWRITE: i32 = 6102;
const ID_SAMPLE_NEXT: i32 = 6111;
const ID_SAMPLE_OVERWRITE: i32 = 6112;
const ID_TRANSFER_CANCEL: i32 = 6103;
const WXK_ESCAPE: i32 = 27;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Presets,
    Samples,
}

impl Kind {
    fn noun(self, n: usize) -> &'static str {
        match (self, n) {
            (Kind::Presets, 1) => "preset",
            (Kind::Presets, _) => "presets",
            (Kind::Samples, 1) => "sample",
            (Kind::Samples, _) => "samples",
        }
    }
    fn title(self) -> &'static str {
        match self {
            Kind::Presets => "Presets",
            Kind::Samples => "Samples",
        }
    }
    fn import_files(self) -> &'static str {
        match self {
            Kind::Presets => "MicroFreak presets (*.mbp)|*.mbp|All files (*.*)|*.*",
            Kind::Samples => {
                "Sounds (*.wav;*.mfs)|*.wav;*.mfs|WAV files (*.wav)|*.wav|MicroFreak samples (*.mfs)|*.mfs|All files (*.*)|*.*"
            }
        }
    }
    fn export_files(self) -> &'static str {
        match self {
            Kind::Presets => "MicroFreak presets (*.mbp)|*.mbp|All files (*.*)|*.*",
            Kind::Samples => "MicroFreak samples (*.mfs)|*.mfs|WAV files (*.wav)|*.wav",
        }
    }
    fn extension(self) -> &'static str {
        match self {
            Kind::Presets => "mbp",
            Kind::Samples => "mfs",
        }
    }
    fn menu_ids(self) -> (i32, i32) {
        match self {
            Kind::Presets => (ID_PRESET_NEXT, ID_PRESET_OVERWRITE),
            Kind::Samples => (ID_SAMPLE_NEXT, ID_SAMPLE_OVERWRITE),
        }
    }
}

/// One list row.
#[derive(Debug, Clone)]
pub struct Row {
    pub empty: bool,
    pub name: String,
    pub label: String,
}

pub struct SlotsTab {
    pub page: Panel,
    summary: StaticText,
    list: ListCtrl,
    import: Button,
    export: Button,
    delete: Button,
    up: Button,
    down: Button,
    rows: RefCell<Vec<Row>>,
    /// Extra text after the slot counts, such as free space.
    extra: RefCell<String>,
    /// The slot the Import menu was opened for.
    import_from: Cell<u16>,
}

/// The open progress dialog, and the result once the agent reports it.
#[derive(Default)]
pub struct Transfer {
    dialog: Option<(Dialog, Gauge, StaticText, Button)>,
    title: String,
    finished: Option<(String, Vec<String>, Option<u16>)>,
}

impl SlotsTab {
    pub fn build(notebook: &Notebook, kind: Kind) -> SlotsTab {
        let page = Panel::builder(notebook).build();
        let sizer = BoxSizer::builder(Orientation::Vertical).build();
        let summary =
            StaticText::builder(&page).with_label(&format!("{} have not been read yet.", kind.title())).build();
        let label = StaticText::builder(&page).with_label(kind.title()).build();
        let list = ListCtrl::builder(&page).with_style(ListCtrlStyle::Report).with_size(Size::new(-1, 420)).build();
        list.insert_column(0, kind.title(), ListColumnFormat::Left, 420);
        list.set_accessibility_label(kind.title());
        let row = BoxSizer::builder(Orientation::Horizontal).build();
        let import = Button::builder(&page).with_label("&Import").build();
        let export = Button::builder(&page).with_label("&Export").build();
        let delete = Button::builder(&page).with_label("&Delete").build();
        let up = Button::builder(&page).with_label("Move &up").build();
        let down = Button::builder(&page).with_label("Move Do&wn").build();
        for b in [&import, &export, &delete, &up, &down] {
            row.add(b, 0, SizerFlag::All, 4);
        }
        sizer.add(&summary, 0, SizerFlag::All, 8);
        sizer.add(&label, 0, SizerFlag::Left | SizerFlag::Right, 8);
        sizer.add(&list, 1, SizerFlag::Expand | SizerFlag::Left | SizerFlag::Right, 8);
        sizer.add_sizer(&row, 0, SizerFlag::All, 4);
        page.set_sizer(sizer, true);
        let tab = SlotsTab {
            page,
            summary,
            list,
            import,
            export,
            delete,
            up,
            down,
            rows: RefCell::new(Vec::new()),
            extra: RefCell::new(String::new()),
            import_from: Cell::new(0),
        };
        tab.update_buttons();
        tab
    }

    /// Selected slots, in order.
    pub fn selected(&self) -> Vec<u16> {
        let mut out = Vec::new();
        let mut i = -1i64;
        loop {
            let next = self.list.get_next_item(i, ListNextItemFlag::All, ListItemState::Selected);
            if next < 0 {
                break;
            }
            out.push(next as u16);
            i = next as i64;
        }
        out
    }

    fn row(&self, slot: u16) -> Option<Row> {
        self.rows.borrow().get(slot as usize).cloned()
    }

    /// Selected slots that hold something.
    fn selected_used(&self) -> Vec<u16> {
        self.selected().into_iter().filter(|&s| self.row(s).is_some_and(|r| !r.empty)).collect()
    }

    pub fn update_buttons(&self) {
        let selected = self.selected();
        let any_used = selected.iter().any(|&s| self.row(s).is_some_and(|r| !r.empty));
        let loaded = !self.rows.borrow().is_empty();
        self.import.enable(loaded);
        self.export.enable(any_used);
        self.delete.enable(any_used);
        let one = selected.len() == 1;
        self.up.enable(one && selected[0] > 0);
        self.down.enable(one && (selected[0] as usize) + 1 < self.rows.borrow().len());
    }

    fn refresh_summary(&self, error: Option<&str>) {
        let rows = self.rows.borrow();
        let text = match error {
            Some(e) => e.to_string(),
            None => {
                let used = rows.iter().filter(|r| !r.empty).count();
                format!("{} slots, {used} used, {} empty.{}", rows.len(), rows.len() - used, self.extra.borrow())
            }
        };
        self.summary.set_label(&text);
    }

    /// Replaces the rows; an empty list with an error keeps the old rows.
    pub fn set_rows(&self, rows: Vec<Row>, extra: String, error: Option<String>) {
        if rows.is_empty() {
            self.refresh_summary(error.as_deref());
            self.update_buttons();
            return;
        }
        let count = self.list.get_item_count() as usize;
        if count != rows.len() {
            self.list.delete_all_items();
            for (i, r) in rows.iter().enumerate() {
                self.list.insert_item(i as i64, &r.label, None);
            }
        } else {
            for (i, r) in rows.iter().enumerate() {
                if self.list.get_item_text(i as i64, 0) != r.label {
                    self.list.set_item_text(i as i64, &r.label);
                }
            }
        }
        *self.rows.borrow_mut() = rows;
        *self.extra.borrow_mut() = extra;
        self.refresh_summary(None);
        self.update_buttons();
    }

    pub fn set_row(&self, slot: u16, r: Row) {
        if (slot as usize) < self.list.get_item_count() as usize {
            self.list.set_item_text(slot as i64, &r.label);
        }
        if let Some(old) = self.rows.borrow_mut().get_mut(slot as usize) {
            *old = r;
        }
        self.refresh_summary(None);
        self.update_buttons();
    }

    /// Selects and focuses one slot, clearing any other selection.
    pub fn select_only(&self, slot: u16) {
        for s in self.selected() {
            self.list.set_item_state(s as i64, ListItemState::None, ListItemState::Selected);
        }
        if (slot as usize) < self.list.get_item_count() as usize {
            let both = ListItemState::Selected | ListItemState::Focused;
            self.list.set_item_state(slot as i64, both, both);
            self.list.ensure_visible(slot as i64);
        }
        self.list.set_focus();
        self.update_buttons();
    }
}

fn megabytes(bytes: u32) -> String {
    format!("{:.1} MB", bytes as f64 / 1_000_000.0)
}

/// Seconds of audio a sample of `bytes` (with its 24-byte header) holds.
fn seconds(bytes: u32) -> f64 {
    bytes.saturating_sub(24) as f64 / 64_000.0
}

impl Ui {
    fn tab(&self, kind: Kind) -> &SlotsTab {
        match kind {
            Kind::Presets => &self.presets,
            Kind::Samples => &self.samples,
        }
    }

    /// Handles the transfer events. Returns false for other events.
    pub fn transfer_event(&self, e: &Event) -> bool {
        match e {
            Event::Presets { entries, error } => {
                let rows =
                    entries.iter().map(|e| Row { empty: e.empty, name: e.name.clone(), label: e.label() }).collect();
                self.presets.set_rows(rows, String::new(), error.clone());
            }
            Event::PresetChanged(e) => {
                self.presets.set_row(e.slot, Row { empty: e.empty, name: e.name.clone(), label: e.label() })
            }
            Event::Samples { entries, free, largest, error } => {
                let rows =
                    entries.iter().map(|e| Row { empty: e.empty, name: e.name.clone(), label: e.label() }).collect();
                let extra = format!(
                    " {} free, about {:.0} seconds. The longest sample that fits now is {:.1} seconds.",
                    megabytes(*free),
                    *free as f64 / 64_000.0,
                    seconds(*largest)
                );
                self.samples.set_rows(rows, extra, error.clone());
            }
            Event::TransferProgress { done, total, item } => {
                if let Some((_, gauge, text, _)) = &self.transfer.borrow().dialog {
                    gauge.set_range((*total).max(1) as i32);
                    gauge.set_value(*done as i32);
                    if !item.is_empty() {
                        text.set_label(item);
                    }
                }
            }
            Event::TransferFinished { summary, errors, select } => {
                let mut t = self.transfer.borrow_mut();
                t.finished = Some((summary.clone(), errors.clone(), *select));
                if let Some((dialog, ..)) = &t.dialog {
                    dialog.end_modal(ID_OK);
                }
            }
            _ => return false,
        }
        true
    }

    /// Sends a transfer request and shows the progress dialog until the agent
    /// reports the end. Escape and the close box are ignored; only Cancel stops it.
    fn run_transfer(self: &Rc<Self>, kind: Kind, title: &str, request: Request) {
        if !self.connected() {
            self.note("The agent is not running, so nothing was transferred.");
            return;
        }
        *self.transfer.borrow_mut() = Transfer { title: title.into(), ..Default::default() };
        self.send(request);
        let dialog = Dialog::builder(&self.frame, title).build();
        let sizer = BoxSizer::builder(Orientation::Vertical).build();
        let text = StaticText::builder(&dialog).with_label("Starting.").build();
        let gauge = Gauge::builder(&dialog).with_range(1).with_size(Size::new(360, -1)).build();
        gauge.set_accessibility_label(title);
        let cancel = Button::builder(&dialog).with_id(ID_TRANSFER_CANCEL).with_label("Cancel").build();
        sizer.add(&text, 0, SizerFlag::All, 8);
        sizer.add(&gauge, 0, SizerFlag::Expand | SizerFlag::Left | SizerFlag::Right, 8);
        sizer.add(&cancel, 0, SizerFlag::AlignRight | SizerFlag::All, 8);
        dialog.set_sizer_and_fit(sizer, true);
        dialog.set_escape_id(wxdragon::id::ID_NONE);
        dialog.on_char_hook(move |e| {
            if let WindowEventData::Keyboard(k) = &e
                && k.get_key_code() == Some(WXK_ESCAPE)
            {
                return;
            }
            e.skip(true);
        });
        dialog.on_close(move |e| {
            if let WindowEventData::General(g) = &e
                && g.can_veto()
            {
                g.veto();
                return;
            }
            e.skip(true);
        });
        let u = self.clone();
        cancel.on_click(move |_| {
            u.send(Request::CancelTransfer);
            if let Some((_, _, text, button)) = &u.transfer.borrow().dialog {
                text.set_label(match kind {
                    Kind::Presets => "Cancelling after the current preset.",
                    Kind::Samples => "Cancelling.",
                });
                button.enable(false);
            }
        });
        let already_done = {
            let mut t = self.transfer.borrow_mut();
            t.dialog = Some((dialog, gauge, text, cancel));
            t.finished.is_some()
        };
        cancel.set_focus();
        if !already_done {
            dialog.centre();
            dialog.show_modal();
        }
        let (finished, dialog) = {
            let mut t = self.transfer.borrow_mut();
            (t.finished.take(), t.dialog.take())
        };
        if let Some((d, ..)) = dialog {
            d.destroy();
        }
        let tab = self.tab(kind);
        let Some((summary, errors, select)) = finished else {
            tab.list.set_focus();
            return;
        };
        self.note(&summary);
        if !errors.is_empty() {
            let text = format!("{summary}\n\n{}", errors.join("\n"));
            let title = format!("{} problems", self.transfer.borrow().title);
            MessageDialog::builder(&self.frame, &text, &title)
                .with_style(MessageDialogStyle::OK | MessageDialogStyle::IconWarning)
                .build()
                .show_modal();
        }
        match select {
            Some(slot) => tab.select_only(slot),
            None => tab.list.set_focus(),
        }
    }

    fn slots_import(self: &Rc<Self>, kind: Kind) {
        let tab = self.tab(kind);
        match tab.selected().first() {
            None => self.import_files(kind, ImportTarget::NextEmpty { from: 0 }),
            Some(&slot) => {
                tab.import_from.set(slot);
                let (next, overwrite) = kind.menu_ids();
                let mut menu = Menu::builder()
                    .append_item(next, "Add to next empty slot", "")
                    .append_item(overwrite, &format!("Overwrite slot {}", slot + 1), "")
                    .build();
                let b = &tab.import;
                let at = b.client_to_screen(Point::new(0, b.get_size().height));
                self.frame.popup_menu(&mut menu, Some(at));
            }
        }
    }

    /// Called by the frame's menu handler; true if `id` was an Import menu item.
    pub fn slots_menu(self: &Rc<Self>, id: i32) -> bool {
        for kind in [Kind::Presets, Kind::Samples] {
            let (next, overwrite) = kind.menu_ids();
            let from = self.tab(kind).import_from.get();
            if id == next {
                self.import_files(kind, ImportTarget::NextEmpty { from });
                return true;
            }
            if id == overwrite {
                self.import_files(kind, ImportTarget::Overwrite { from });
                return true;
            }
        }
        false
    }

    fn import_files(self: &Rc<Self>, kind: Kind, target: ImportTarget) {
        let open = FileDialog::builder(&self.frame)
            .with_message(&format!("Choose {} to import", kind.noun(2)))
            .with_wildcard(kind.import_files())
            .with_style(FileDialogStyle::Open | FileDialogStyle::FileMustExist | FileDialogStyle::Multiple)
            .build();
        if open.show_modal() != ID_OK {
            return;
        }
        let files = open.get_paths();
        if files.is_empty() {
            return;
        }
        let (title, request) = match kind {
            Kind::Presets => ("Importing presets", Request::ImportPresets { files, target }),
            Kind::Samples => ("Importing samples", Request::ImportSamples { files, target }),
        };
        self.run_transfer(kind, title, request);
    }

    fn slots_export(self: &Rc<Self>, kind: Kind) {
        let tab = self.tab(kind);
        let slots = tab.selected_used();
        let dest = match slots.as_slice() {
            [] => return,
            [slot] => {
                let name = tab.row(*slot).map(|r| r.name).unwrap_or_default();
                let save = FileDialog::builder(&self.frame)
                    .with_message(&format!("Export {}", kind.noun(1)))
                    .with_default_file(&format!("{}.{}", file_stem(&name, *slot, kind), kind.extension()))
                    .with_wildcard(kind.export_files())
                    .with_style(FileDialogStyle::Save | FileDialogStyle::OverwritePrompt)
                    .build();
                if save.show_modal() != ID_OK {
                    return;
                }
                let Some(path) = save.get_path() else { return };
                ExportDest::File(path)
            }
            _ => {
                let pick =
                    DirDialog::builder(&self.frame, &format!("Choose a folder for the {}", kind.noun(2)), "").build();
                if pick.show_modal() != ID_OK {
                    return;
                }
                let Some(path) = pick.get_path() else { return };
                ExportDest::Folder(path)
            }
        };
        let (title, request) = match kind {
            Kind::Presets => ("Exporting presets", Request::ExportPresets { slots, dest }),
            Kind::Samples => ("Exporting samples", Request::ExportSamples { slots, dest }),
        };
        self.run_transfer(kind, title, request);
    }

    fn slots_delete(self: &Rc<Self>, kind: Kind) {
        let tab = self.tab(kind);
        let slots = tab.selected_used();
        let question = match slots.as_slice() {
            [] => return,
            [slot] => format!(
                "Delete {}? This cannot be undone.",
                tab.row(*slot).map(|r| r.label).unwrap_or_default()
            ),
            _ => format!("Delete {} {}? This cannot be undone.", slots.len(), kind.noun(2)),
        };
        let answer = MessageDialog::builder(&self.frame, &question, &format!("Delete {}", kind.noun(2)))
            .with_style(
                MessageDialogStyle::YesNo | MessageDialogStyle::NoDefault | MessageDialogStyle::IconWarning,
            )
            .build()
            .show_modal();
        if answer != ID_YES {
            return;
        }
        let (title, request) = match kind {
            Kind::Presets => ("Deleting presets", Request::DeletePresets { slots }),
            Kind::Samples => ("Deleting samples", Request::DeleteSamples { slots }),
        };
        self.run_transfer(kind, title, request);
    }

    fn slots_move(self: &Rc<Self>, kind: Kind, up: bool) {
        if let [slot] = self.tab(kind).selected().as_slice() {
            let slot = *slot;
            let (title, request) = match kind {
                Kind::Presets => ("Moving preset", Request::MovePreset { slot, up }),
                Kind::Samples => ("Moving sample", Request::MoveSample { slot, up }),
            };
            self.run_transfer(kind, title, request);
        }
    }
}

/// A name made safe as a file name (the agent uses the same rule).
fn file_stem(name: &str, slot: u16, kind: Kind) -> String {
    let cleaned: String =
        name.chars().map(|c| if c.is_ascii_alphanumeric() || " -_.()".contains(c) { c } else { '_' }).collect();
    let cleaned = cleaned.trim().trim_end_matches('.').to_string();
    if !cleaned.is_empty() {
        return cleaned;
    }
    match kind {
        Kind::Presets => format!("Preset slot {}", slot + 1),
        Kind::Samples => format!("Sample slot {}", slot + 1),
    }
}

/// Wires a tab's controls to the window.
pub fn connect(ui: &Rc<Ui>, kind: Kind) {
    let tab = ui.tab(kind);
    let u = ui.clone();
    tab.list.on_item_selected(move |_| u.tab(kind).update_buttons());
    let u = ui.clone();
    tab.list.on_item_deselected(move |_| u.tab(kind).update_buttons());
    let u = ui.clone();
    tab.import.on_click(move |_| u.slots_import(kind));
    let u = ui.clone();
    tab.export.on_click(move |_| u.slots_export(kind));
    let u = ui.clone();
    tab.delete.on_click(move |_| u.slots_delete(kind));
    let u = ui.clone();
    tab.up.on_click(move |_| u.slots_move(kind, true));
    let u = ui.clone();
    tab.down.on_click(move |_| u.slots_move(kind, false));
}
