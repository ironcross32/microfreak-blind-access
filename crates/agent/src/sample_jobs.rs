//! Sample transfer jobs, run on the transfer thread like the preset jobs.
//! Samples are large, so progress is reported within each sample and Cancel
//! takes effect at once; a cancelled upload leaves its slot empty.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;
use mfba_core::samples::{self, CANCELLED, FileError, Sample, SampleEntry, Space};
use mfba_core::wav;
use mfba_ipc::{Event, ExportDest, ImportTarget, SampleInfo};
use tracing::info;

use crate::engine::Msg;
use crate::transfer::{Outcome, Run, WorkerMsg, file_name, free_path, plural, stem_or};

/// Each item is this many gauge steps, so progress within a sample shows.
const STEPS: usize = 1000;

pub fn info(e: &SampleEntry) -> SampleInfo {
    SampleInfo { slot: e.slot as u16, empty: !e.used, name: e.name.clone(), seconds: e.seconds() as f32 }
}

fn megabytes(bytes: u32) -> String {
    format!("{:.1} MB", bytes as f64 / 1_000_000.0)
}

fn seconds_of(bytes: u32) -> f64 {
    bytes.saturating_sub(samples::HEADER_LEN as u32) as f64 / 2.0 / samples::RATE as f64
}

/// Sends progress from inside a sample, at most a few times a second.
struct Reporter {
    tx: Sender<Msg>,
    cancel: Arc<AtomicBool>,
    last: Instant,
    item: usize,
    count: usize,
    text: String,
}

impl Reporter {
    /// `fraction` of the current item done; false once Cancel was pressed.
    fn report(&mut self, fraction: f64) -> bool {
        if self.last.elapsed() >= Duration::from_millis(200) {
            self.last = Instant::now();
            let done = self.item * STEPS + (fraction.clamp(0.0, 1.0) * STEPS as f64) as usize;
            let e = Event::TransferProgress {
                done: done as u32,
                total: (self.count * STEPS) as u32,
                item: self.text.clone(),
            };
            let _ = self.tx.send(Msg::Worker(WorkerMsg::Event(Box::new(e))));
        }
        !self.cancel.load(Ordering::Relaxed)
    }
}

/// Reads a `.wav` or `.mfs` file as a sample named after the file.
fn load(path: &str) -> Result<Sample, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let stem = Path::new(path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let r = if bytes.starts_with(b"RIFF") {
        wav::import(&bytes, &stem)
    } else {
        match std::str::from_utf8(&bytes) {
            Ok(text) => samples::parse_mfs(text),
            Err(_) => Err(FileError::NotSample),
        }
    };
    r.map_err(|e| match e {
        FileError::NotSample => "not a WAV file or MicroFreak sample".to_string(),
        e => e.to_string(),
    })
}

impl Run {
    fn reporter(&self, item: usize, count: usize, text: String) -> Reporter {
        let r = Reporter {
            tx: self.tx.clone(),
            cancel: self.cancel.clone(),
            last: Instant::now(),
            item,
            count,
            text: format!("{} of {count}: {text}", item + 1),
        };
        self.step(item * STEPS, count * STEPS, r.text.clone());
        r
    }

    fn sample_list(&mut self) -> Result<Vec<SampleEntry>, String> {
        self.client.read_sample_list().map_err(|e| format!("Samples could not be read: {e}."))
    }

    /// Reads the directory and sends it to the window.
    pub(crate) fn send_sample_list(&mut self) -> Option<Vec<SampleEntry>> {
        match self.sample_list() {
            Ok(list) => {
                self.event(Event::Samples {
                    entries: list.iter().map(info).collect(),
                    free: samples::free_bytes(&list),
                    largest: samples::largest_gap(&list),
                    error: None,
                });
                Some(list)
            }
            Err(e) => {
                self.event(Event::Samples { entries: Vec::new(), free: 0, largest: 0, error: Some(e) });
                None
            }
        }
    }

    pub(crate) fn import_samples(&mut self, files: Vec<String>, target: ImportTarget) {
        let count = files.len();
        let mut o = Outcome { done: 0, errors: Vec::new(), cancelled: false, select: None };
        let Some(mut list) = self.send_sample_list() else {
            o.errors.push("The sample list could not be read.".into());
            return self.finish("No samples imported.".into(), o);
        };
        for (i, path) in files.iter().enumerate() {
            if self.cancelled() {
                o.cancelled = true;
                break;
            }
            let file = file_name(path);
            let mut rep = self.reporter(i, count, file.clone());
            let sample = match load(path) {
                Ok(s) => s,
                Err(e) => {
                    o.errors.push(format!("{file}: {e}."));
                    continue;
                }
            };
            let slot = match target {
                ImportTarget::Overwrite { from } => {
                    let s = from as usize + i;
                    if s >= samples::SAMPLE_SLOTS as usize {
                        o.errors.push(format!("{file}: no sample slot after 128."));
                        continue;
                    }
                    s as u8
                }
                ImportTarget::NextEmpty { from } => {
                    let n = samples::SAMPLE_SLOTS as usize;
                    match (0..n).map(|k| (from as usize + k) % n).find(|&s| !list[s].used) {
                        Some(s) => s as u8,
                        None => {
                            o.errors.push(format!("{file}: all 128 sample slots are in use."));
                            break;
                        }
                    }
                }
            };
            let size = (sample.data.len() + samples::HEADER_LEN) as u32;
            match self.client.sample_space(slot, size) {
                Ok(Space::Fits) => {}
                Ok(space) => {
                    let free = samples::free_bytes(&list);
                    let largest = samples::largest_gap(&list);
                    o.errors.push(if space == Space::Fragmented {
                        format!(
                            "{file}: {:.1} seconds long. {} is free in total, but the largest free piece holds only {:.1} seconds. Deleting a sample next to that gap would make room.",
                            sample.data.len() as f64 / 2.0 / samples::RATE as f64,
                            megabytes(free),
                            seconds_of(largest)
                        )
                    } else {
                        format!(
                            "{file}: not enough free space. It needs {}, and {} is free.",
                            megabytes(size),
                            megabytes(free)
                        )
                    });
                    continue;
                }
                Err(e) => {
                    o.errors.push(format!("{file}: {e}."));
                    continue;
                }
            }
            let len = sample.data.len().max(1);
            let id = samples::new_id(&sample.data, slot, &list);
            info!("importing {file} as {:?} into sample slot {} with ID {id:#06x}", sample.name, slot + 1);
            let result = self.client.write_sample(slot, &sample, id, &mut |n| rep.report(n as f64 / len as f64));
            match result {
                Ok(()) => {
                    o.done += 1;
                    o.select.get_or_insert(slot as u16);
                }
                Err(e) if e == CANCELLED => {
                    o.cancelled = true;
                    o.errors.push(format!("{file}: stopped part way, so slot {} was left empty.", slot + 1));
                }
                Err(e) => o.errors.push(format!("{file} to slot {}: {e}. The slot was left empty.", slot + 1)),
            }
            if let Ok(e) = self.client.read_sample_entry(slot) {
                list[slot as usize] = e;
            }
            if o.cancelled {
                break;
            }
        }
        self.step(count * STEPS, count * STEPS, String::new());
        self.send_sample_list();
        self.finish(format!("{} imported.", plural(o.done, "sample", "samples")), o);
    }

    pub(crate) fn export_samples(&mut self, slots: Vec<u16>, dest: ExportDest) {
        let count = slots.len();
        let mut o = Outcome { done: 0, errors: Vec::new(), cancelled: false, select: None };
        for (i, &slot) in slots.iter().enumerate() {
            if self.cancelled() {
                o.cancelled = true;
                break;
            }
            let entry = match self.client.read_sample_entry(slot as u8) {
                Ok(e) if e.used => e,
                Ok(_) => {
                    o.errors.push(format!("Slot {} is empty.", slot + 1));
                    continue;
                }
                Err(e) => {
                    o.errors.push(format!("Slot {}: {e}.", slot + 1));
                    continue;
                }
            };
            let mut rep = self.reporter(i, count, entry.name.clone());
            let len = entry.data_len().max(1);
            let data = match self.client.read_sample(&entry, &mut |n| rep.report(n as f64 / len as f64)) {
                Ok(d) => d,
                Err(e) if e == CANCELLED => {
                    o.cancelled = true;
                    break;
                }
                Err(e) => {
                    o.errors.push(format!("{}: {e}.", entry.name));
                    continue;
                }
            };
            let sample = Sample { name: entry.name.clone(), data };
            let path = match &dest {
                ExportDest::File(p) => p.into(),
                ExportDest::Folder(d) => {
                    free_path(Path::new(d), &stem_or(&entry.name, || format!("Sample slot {}", slot + 1)), "mfs")
                }
            };
            let wav_file = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav"));
            let written = if wav_file {
                std::fs::write(&path, wav::export(&sample))
            } else {
                std::fs::write(&path, samples::write_mfs(&sample))
            };
            match written {
                Ok(()) => o.done += 1,
                Err(e) => o.errors.push(format!("{} could not be saved: {e}.", path.display())),
            }
        }
        self.step(count * STEPS, count * STEPS, String::new());
        self.finish(format!("{} exported.", plural(o.done, "sample", "samples")), o);
    }

    pub(crate) fn delete_samples(&mut self, slots: Vec<u16>) {
        let count = slots.len();
        let mut o = Outcome { done: 0, errors: Vec::new(), cancelled: false, select: slots.first().copied() };
        for (i, &slot) in slots.iter().enumerate() {
            if self.cancelled() {
                o.cancelled = true;
                break;
            }
            self.step(i * STEPS, count * STEPS, format!("{} of {count}: slot {}", i + 1, slot + 1));
            match self.client.delete_sample(slot as u8) {
                Ok(()) => o.done += 1,
                Err(e) => o.errors.push(format!("Slot {}: {e}.", slot + 1)),
            }
        }
        self.step(count * STEPS, count * STEPS, String::new());
        self.send_sample_list();
        self.finish(format!("{} deleted.", plural(o.done, "sample", "samples")), o);
    }

    pub(crate) fn move_sample(&mut self, slot: u16, up: bool) {
        let mut o = Outcome { done: 0, errors: Vec::new(), cancelled: false, select: Some(slot) };
        let target = if up { slot.checked_sub(1) } else { Some(slot + 1).filter(|&s| s < samples::SAMPLE_SLOTS as u16) };
        let summary = match target {
            None => {
                o.errors.push(format!("Slot {} is already {}.", slot + 1, if up { "first" } else { "last" }));
                "Not moved.".to_string()
            }
            Some(target) => {
                self.step(0, 1, format!("Moving slot {} to slot {}.", slot + 1, target + 1));
                let names = (self.client.read_sample_entry(slot as u8), self.client.read_sample_entry(target as u8));
                let result = self.client.swap_samples(slot as u8, target as u8);
                match (result, names) {
                    (Ok(()), (Ok(a), Ok(b))) => {
                        o.done = 1;
                        o.select = Some(target);
                        let moved = if a.used { a.name } else { "Empty".into() };
                        let other = if b.used {
                            format!("{} is now in slot {}.", b.name, slot + 1)
                        } else {
                            format!("Slot {} is now empty.", slot + 1)
                        };
                        format!("{moved} moved from slot {} to slot {}. {other}", slot + 1, target + 1)
                    }
                    (Err(e), _) | (_, (Err(e), _)) | (_, (_, Err(e))) => {
                        o.errors.push(format!("{e}."));
                        "Not moved.".to_string()
                    }
                }
            }
        };
        self.step(1, 1, String::new());
        self.send_sample_list();
        self.finish(summary, o);
    }
}
