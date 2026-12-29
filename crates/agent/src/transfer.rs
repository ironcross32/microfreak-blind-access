//! Preset transfer jobs. Each job runs on its own thread with blocking
//! request and reply calls; the engine forwards its frames to the synth and
//! the synth's SysEx back, and keeps polling paused until the job ends.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
use mfba_core::transfer::{self, Client, Link, PresetHeader, Protect};
use mfba_ipc::{Event, ExportDest, ImportTarget, PresetEntry};
use tracing::{info, warn};

use crate::engine::Msg;

#[derive(Debug, Clone)]
pub enum Job {
    ListPresets,
    Import { files: Vec<String>, target: ImportTarget },
    Export { slots: Vec<u16>, dest: ExportDest },
    Delete { slots: Vec<u16> },
    Move { slot: u16, up: bool },
    ListSamples,
    ImportSamples { files: Vec<String>, target: ImportTarget },
    ExportSamples { slots: Vec<u16>, dest: ExportDest },
    DeleteSamples { slots: Vec<u16> },
    MoveSample { slot: u16, up: bool },
}

impl Job {
    /// Whether the window shows a progress dialog for it.
    pub fn has_dialog(&self) -> bool {
        !matches!(self, Job::ListPresets | Job::ListSamples)
    }
}

/// From a job's thread to the engine.
pub enum WorkerMsg {
    Send(Vec<u8>),
    Event(Box<Event>),
    Say(String),
    Error(String),
    Done { serial: u8 },
}

/// The engine's handle on a running job.
pub struct Worker {
    pub replies: Sender<Vec<u8>>,
    pub cancel: Arc<AtomicBool>,
}

pub(crate) struct AgentLink {
    to_engine: Sender<Msg>,
    replies: Receiver<Vec<u8>>,
}

impl Link for AgentLink {
    fn exchange(&mut self, frame: &[u8], accept: &mut dyn FnMut(&[u8]) -> bool, timeout: u64) -> Option<Vec<u8>> {
        while self.replies.try_recv().is_ok() {}
        self.to_engine.send(Msg::Worker(WorkerMsg::Send(frame.to_vec()))).ok()?;
        let deadline = Instant::now() + Duration::from_millis(timeout);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.replies.recv_timeout(left) {
                Ok(d) if accept(&d) => return Some(d),
                Ok(_) => {}
                Err(_) => return None,
            }
        }
    }
}

pub fn spawn(job: Job, to_engine: Sender<Msg>, serial: u8) -> Worker {
    let (replies_tx, replies_rx) = crossbeam_channel::unbounded();
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let tx = to_engine.clone();
    let spawned = std::thread::Builder::new().name("transfer".into()).spawn(move || {
        let link = AgentLink { to_engine: tx.clone(), replies: replies_rx };
        let mut run = Run { client: Client::new(link, serial), tx: tx.clone(), cancel: flag };
        run.job(job);
        let serial = run.serial();
        let _ = tx.send(Msg::Worker(WorkerMsg::Done { serial }));
    });
    if let Err(e) = spawned {
        warn!("transfer thread failed to start: {e}");
        let _ = to_engine.send(Msg::Worker(WorkerMsg::Done { serial }));
    }
    Worker { replies: replies_tx, cancel }
}

pub fn entry(h: &PresetHeader) -> PresetEntry {
    PresetEntry {
        slot: h.slot,
        empty: h.empty,
        name: if h.empty { String::new() } else { h.name.clone() },
        category: if h.empty { String::new() } else { h.category_name().into() },
    }
}

pub(crate) fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {many}") }
}

/// A preset name made safe as a file name.
pub fn file_stem(name: &str, slot: u16) -> String {
    stem_or(name, || format!("Preset slot {}", slot + 1))
}

/// A name made safe as a file name, or `fallback` if nothing is left.
pub(crate) fn stem_or(name: &str, fallback: impl FnOnce() -> String) -> String {
    let cleaned: String =
        name.chars().map(|c| if c.is_ascii_alphanumeric() || " -_.()".contains(c) { c } else { '_' }).collect();
    let cleaned = cleaned.trim().trim_end_matches('.').to_string();
    if cleaned.is_empty() { fallback() } else { cleaned }
}

/// `dir/stem.ext`, or `dir/stem (2).ext` and so on if taken.
pub(crate) fn free_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let first = dir.join(format!("{stem}.{ext}"));
    if !first.exists() {
        return first;
    }
    (2..).map(|n| dir.join(format!("{stem} ({n}).{ext}"))).find(|p| !p.exists()).unwrap_or(first)
}

pub(crate) fn file_name(path: &str) -> String {
    Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string())
}

pub(crate) struct Run {
    pub(crate) client: Client<AgentLink>,
    pub(crate) tx: Sender<Msg>,
    pub(crate) cancel: Arc<AtomicBool>,
}

pub(crate) struct Outcome {
    pub(crate) done: usize,
    pub(crate) errors: Vec<String>,
    pub(crate) cancelled: bool,
    pub(crate) select: Option<u16>,
}

impl Run {
    /// The client's counter continues the engine's, so the next session
    /// does not reuse numbers a late reply might still carry.
    fn serial(&self) -> u8 {
        self.client.serial()
    }

    pub(crate) fn event(&self, e: Event) {
        let _ = self.tx.send(Msg::Worker(WorkerMsg::Event(Box::new(e))));
    }
    /// `item` is shown as "2 of 5: item" while items are counted.
    fn progress(&self, done: usize, total: usize, item: String) {
        let item = if item.is_empty() { item } else { format!("{} of {total}: {item}", (done + 1).min(total)) };
        self.step(done, total, item);
    }
    /// Progress with the dialog text given whole.
    pub(crate) fn step(&self, done: usize, total: usize, text: String) {
        self.event(Event::TransferProgress { done: done as u32, total: total as u32, item: text });
    }
    pub(crate) fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub(crate) fn finish(&self, summary: String, o: Outcome) {
        let summary = if o.cancelled { format!("Cancelled. {summary}") } else { summary };
        info!("transfer finished: {summary}; {} errors", o.errors.len());
        for e in &o.errors {
            warn!("transfer error: {e}");
        }
        if o.errors.is_empty() {
            let _ = self.tx.send(Msg::Worker(WorkerMsg::Say(summary.clone())));
        } else {
            let _ = self.tx.send(Msg::Worker(WorkerMsg::Error(format!(
                "{summary} {}.",
                plural(o.errors.len(), "error", "errors")
            ))));
        }
        self.event(Event::TransferFinished { summary, errors: o.errors, select: o.select });
    }

    fn job(&mut self, job: Job) {
        info!("transfer job: {job:?}");
        match job {
            Job::ListPresets => {
                let r = self.list();
                match r {
                    Ok(entries) => self.event(Event::Presets { entries, error: None }),
                    Err(e) => self.event(Event::Presets { entries: Vec::new(), error: Some(e) }),
                }
            }
            Job::Import { files, target } => self.import(files, target),
            Job::Export { slots, dest } => self.export(slots, dest),
            Job::Delete { slots } => self.delete(slots),
            Job::Move { slot, up } => self.move_preset(slot, up),
            Job::ListSamples => {
                self.send_sample_list();
            }
            Job::ImportSamples { files, target } => self.import_samples(files, target),
            Job::ExportSamples { slots, dest } => self.export_samples(slots, dest),
            Job::DeleteSamples { slots } => self.delete_samples(slots),
            Job::MoveSample { slot, up } => self.move_sample(slot, up),
        }
    }

    fn list(&mut self) -> Result<Vec<PresetEntry>, String> {
        let mut entries = Vec::with_capacity(transfer::SLOTS as usize);
        for slot in 0..transfer::SLOTS {
            let h = self.client.read_header(slot).map_err(|e| format!("Presets could not be read: {e}."))?;
            entries.push(entry(&h));
        }
        Ok(entries)
    }

    fn protect(&mut self) -> Result<Protect, String> {
        self.client.read_protect().map_err(|e| format!("Memory Protect could not be read: {e}."))
    }

    fn refused(slot: u16, protect: Protect) -> String {
        format!("Slot {} is protected by Memory Protect, {}.", slot + 1, protect.describe())
    }

    fn import(&mut self, files: Vec<String>, target: ImportTarget) {
        let total = files.len();
        let mut o = Outcome { done: 0, errors: Vec::new(), cancelled: false, select: None };
        let start = match self.protect().and_then(|p| self.list().map(|l| (p, l))) {
            Ok(v) => Some(v),
            Err(e) => {
                o.errors.push(e);
                None
            }
        };
        if let Some((protect, mut entries)) = start {
            self.event(Event::Presets { entries: entries.clone(), error: None });
            for (i, path) in files.iter().enumerate() {
                if self.cancelled() {
                    o.cancelled = true;
                    break;
                }
                let name = file_name(path);
                self.progress(i, total, name.clone());
                let preset = match std::fs::read_to_string(path)
                    .map_err(|e| e.to_string())
                    .and_then(|t| transfer::parse_mbp(&t).map_err(|e| e.to_string()))
                {
                    Ok(p) => p,
                    Err(e) => {
                        o.errors.push(format!("{name}: {e}."));
                        continue;
                    }
                };
                let slot = match target {
                    ImportTarget::Overwrite { from } => {
                        let slot = from as usize + i;
                        if slot >= transfer::SLOTS as usize {
                            o.errors.push(format!("{name}: no slot after 512."));
                            continue;
                        }
                        let slot = slot as u16;
                        if protect.protects(slot) {
                            o.errors.push(format!("{name}: {}", Self::refused(slot, protect)));
                            continue;
                        }
                        slot
                    }
                    ImportTarget::NextEmpty { from } => {
                        let n = transfer::SLOTS;
                        let found = (0..n)
                            .map(|k| (from + k) % n)
                            .find(|&s| entries[s as usize].empty && !protect.protects(s));
                        match found {
                            Some(s) => s,
                            None => {
                                o.errors.push(format!("{name}: no empty unprotected slot is left."));
                                break;
                            }
                        }
                    }
                };
                match self.client.write_preset(slot, &preset) {
                    Ok(()) => {
                        let h = PresetHeader {
                            slot,
                            empty: false,
                            category: preset.category,
                            kind: preset.kind,
                            name: preset.name.clone(),
                        };
                        entries[slot as usize] = entry(&h);
                        self.event(Event::PresetChanged(entry(&h)));
                        o.done += 1;
                        o.select.get_or_insert(slot);
                    }
                    Err(e) => {
                        o.errors.push(format!("{} to slot {}: {e}.", preset.name, slot + 1));
                        // The slot may now hold part of the preset.
                        if let Ok(h) = self.client.read_header(slot) {
                            entries[slot as usize] = entry(&h);
                            self.event(Event::PresetChanged(entry(&h)));
                        }
                    }
                }
            }
            self.progress(total, total, String::new());
        }
        self.finish(format!("{} imported.", plural(o.done, "preset", "presets")), o);
    }

    fn export(&mut self, slots: Vec<u16>, dest: ExportDest) {
        let total = slots.len();
        let mut o = Outcome { done: 0, errors: Vec::new(), cancelled: false, select: None };
        for (i, &slot) in slots.iter().enumerate() {
            if self.cancelled() {
                o.cancelled = true;
                break;
            }
            self.progress(i, total, format!("Slot {}", slot + 1));
            let preset = match self.client.read_preset(slot) {
                Ok((_, Some(p))) => p,
                Ok((_, None)) => {
                    o.errors.push(format!("Slot {} is empty.", slot + 1));
                    continue;
                }
                Err(e) => {
                    o.errors.push(format!("Slot {}: {e}.", slot + 1));
                    continue;
                }
            };
            let path = match &dest {
                ExportDest::File(p) => PathBuf::from(p),
                ExportDest::Folder(d) => free_path(Path::new(d), &file_stem(&preset.name, slot), "mbp"),
            };
            match std::fs::write(&path, transfer::write_mbp(&preset)) {
                Ok(()) => o.done += 1,
                Err(e) => o.errors.push(format!("{} could not be saved: {e}.", path.display())),
            }
        }
        self.progress(total, total, String::new());
        self.finish(format!("{} exported.", plural(o.done, "preset", "presets")), o);
    }

    fn delete(&mut self, slots: Vec<u16>) {
        let total = slots.len();
        let mut o = Outcome { done: 0, errors: Vec::new(), cancelled: false, select: slots.first().copied() };
        match self.protect() {
            Err(e) => o.errors.push(e),
            Ok(protect) => {
                for (i, &slot) in slots.iter().enumerate() {
                    if self.cancelled() {
                        o.cancelled = true;
                        break;
                    }
                    self.progress(i, total, format!("Slot {}", slot + 1));
                    if protect.protects(slot) {
                        o.errors.push(Self::refused(slot, protect));
                        continue;
                    }
                    match self.client.delete_preset(slot) {
                        Ok(()) => o.done += 1,
                        Err(e) => o.errors.push(format!("Slot {}: {e}.", slot + 1)),
                    }
                    if let Ok(h) = self.client.read_header(slot) {
                        self.event(Event::PresetChanged(entry(&h)));
                    }
                }
                self.progress(total, total, String::new());
            }
        }
        self.finish(format!("{} deleted.", plural(o.done, "preset", "presets")), o);
    }

    fn move_preset(&mut self, slot: u16, up: bool) {
        let mut o = Outcome { done: 0, errors: Vec::new(), cancelled: false, select: Some(slot) };
        let target = if up { slot.checked_sub(1) } else { Some(slot + 1).filter(|&s| s < transfer::SLOTS) };
        let summary = match target {
            None => {
                o.errors.push(format!("Slot {} is already {}.", slot + 1, if up { "first" } else { "last" }));
                "Not moved.".to_string()
            }
            Some(target) => match self.swap(slot, target) {
                Ok(summary) => {
                    o.done = 1;
                    o.select = Some(target);
                    summary
                }
                Err(e) => {
                    o.errors.push(e);
                    "Not moved.".to_string()
                }
            },
        };
        self.finish(summary, o);
    }

    /// Swaps two slots. Returns what now holds what, in words.
    fn swap(&mut self, a: u16, b: u16) -> Result<String, String> {
        self.step(0, 4, format!("Reading slot {}.", a + 1));
        let protect = self.protect()?;
        for s in [a, b] {
            if protect.protects(s) {
                return Err(Self::refused(s, protect));
            }
        }
        let (_, pa) = self.client.read_preset(a).map_err(|e| format!("Slot {} could not be read: {e}.", a + 1))?;
        self.step(1, 4, format!("Reading slot {}.", b + 1));
        let (_, pb) = self.client.read_preset(b).map_err(|e| format!("Slot {} could not be read: {e}.", b + 1))?;
        let name = |p: &Option<transfer::Preset>| p.as_ref().map(|p| p.name.clone());
        let moved = name(&pa).unwrap_or_else(|| "Empty".into());
        let other = match name(&pb) {
            Some(n) => format!("{n} is now in slot {}.", a + 1),
            None => format!("Slot {} is now empty.", a + 1),
        };
        let summary = format!("{moved} moved from slot {} to slot {}. {other}", a + 1, b + 1);
        if pa.is_none() && pb.is_none() {
            return Ok(summary);
        }
        let backup = backup(&[(a, pa.as_ref()), (b, pb.as_ref())]);
        self.step(2, 4, format!("Writing {moved} to slot {}.", b + 1));
        let mut result = self.client.put(b, pa.as_ref());
        if result.is_ok() {
            self.step(3, 4, format!("Writing {} to slot {}.", name(&pb).unwrap_or_else(|| "Empty".into()), a + 1));
            result = self.client.put(a, pb.as_ref());
        }
        let outcome = match result {
            Ok(()) => {
                for f in &backup {
                    let _ = std::fs::remove_file(f);
                }
                Ok(summary)
            }
            Err(e) => {
                warn!("move failed ({e}), restoring slots {} and {}", a + 1, b + 1);
                let restored = self.client.put(a, pa.as_ref()).and_then(|_| self.client.put(b, pb.as_ref()));
                match restored {
                    Ok(()) => Err(format!("The move failed and both slots were restored: {e}.")),
                    Err(r) => Err(format!(
                        "The move failed ({e}) and restoring also failed ({r}). Copies of both presets are in {}.",
                        backup_dir().display()
                    )),
                }
            }
        };
        for s in [a, b] {
            if let Ok(h) = self.client.read_header(s) {
                self.event(Event::PresetChanged(entry(&h)));
            }
        }
        self.step(4, 4, String::new());
        outcome
    }
}

fn backup_dir() -> PathBuf {
    mfba_ipc::local_dir().join("preset backups")
}

/// Saves the presets about to be overwritten. Returns the files written.
fn backup(items: &[(u16, Option<&transfer::Preset>)]) -> Vec<PathBuf> {
    let dir = backup_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return Vec::new();
    }
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    items
        .iter()
        .filter_map(|(slot, p)| {
            let p = (*p)?;
            let path = dir.join(format!("{stamp} slot {} {}.mbp", slot + 1, file_stem(&p.name, *slot)));
            std::fs::write(&path, transfer::write_mbp(p)).ok().map(|_| path)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names() {
        assert_eq!(file_stem("Revert to Iron", 0), "Revert to Iron");
        assert_eq!(file_stem("A/B:C*", 3), "A_B_C_");
        assert_eq!(file_stem("  ", 3), "Preset slot 4");
        assert_eq!(file_stem("Dots...", 0), "Dots");
    }
}
