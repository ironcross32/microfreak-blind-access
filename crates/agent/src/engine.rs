//! The agent's engine thread: owns the MIDI ports, the polling session, the
//! firmware detector, live edits and the settings. Everything else talks to
//! it through [`Msg`].

use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use mfba_core::firmware::{self, Detector, Firmware, Version};
use mfba_core::live::{self, Failure, LiveEvent, LiveWriter, Op};
use mfba_core::{Command, Output, Session, patcher};
use mfba_ipc::{BackendInfo, EditKey, Event, HotkeyAction, MatrixField, Request, Settings, Status};
use std::sync::atomic::Ordering;
use tracing::{debug, info, warn};

use crate::midi::{self, Ports};
use crate::speech::SpeechMsg;
use crate::transfer::{self, Job, Worker, WorkerMsg};

/// Edits are sent after this long without a further change.
pub const COMMIT_DELAY_MS: u64 = 2000;
/// How often to look for the synth or check it is still there.
const SCAN_MS: u64 = 2000;
/// Turning the screen reader off waits this long for pending edits.
const FLUSH_LIMIT_MS: u64 = 3000;
/// Consecutive missed polls before the synth counts as not responding.
const NOT_RESPONDING_AFTER: u32 = 3;
/// Polling stays paused this long after another program's transfer reply.
const FOREIGN_TRANSFER_MS: u64 = 3000;

#[allow(clippy::large_enum_variant)] // short-lived channel messages
pub enum Msg {
    Midi(Vec<u8>),
    ClientConnected(u64, Box<dyn Write + Send>),
    Request(u64, Request),
    ClientClosed(u64),
    Hotkey(HotkeyAction),
    Tray(TrayAction),
    HotkeyFailed(Vec<(HotkeyAction, String)>),
    SpeechBackend { name: String, screen_reader: bool },
    Backends(Vec<BackendInfo>),
    Worker(WorkerMsg),
}

#[derive(Debug, Clone, Copy)]
pub enum TrayAction {
    Open,
    Preferences,
    ToggleScreenReader,
    Quit,
}

/// Messages to the main (tray and hotkey) thread.
pub enum UiMsg {
    Hotkeys { keys: mfba_ipc::Hotkeys, stop_speech: bool },
    ScreenReader(bool),
    Quit,
}

enum TxKind {
    Write { key: EditKey, value: i32 },
    ReadParams,
    ReadColumn { column: u8, target: Option<u16>, depths: [i32; 5] },
}

struct Pending {
    value: i32,
    due: u64,
}

pub struct Engine {
    start: Instant,
    events: Sender<Msg>,
    speech: Sender<SpeechMsg>,
    ui: Sender<UiMsg>,
    settings: Settings,
    ports: Option<Ports>,
    session: Option<Session>,
    serial: u8,
    live: LiveWriter,
    detector: Option<Detector>,
    firmware: Firmware,
    bundled: Version,
    version_warned: bool,
    not_responding: bool,
    ever_connected: bool,
    last_scan: Option<u64>,
    last_open_error: String,
    pending: HashMap<EditKey, Pending>,
    in_flight: HashMap<u64, TxKind>,
    clients: HashMap<u64, Box<dyn Write + Send>>,
    backend_name: String,
    backend_screen_reader: bool,
    closing_until: Option<u64>,
    quit: bool,
    worker: Option<Worker>,
    jobs: VecDeque<Job>,
    /// Polling was stopped for a transfer and should start again after it.
    session_paused: bool,
    /// The ports were opened only for a transfer (screen reader off).
    transfer_ports: bool,
    /// Another program is transferring: polling stays paused until then.
    foreign_until: Option<u64>,
    /// Sample names by slot from the last directory read, for speaking the
    /// current sample (patch 1.0 on). Empty slots are left out.
    sample_names: Option<HashMap<u32, String>>,
}

fn key_name(key: &EditKey) -> String {
    match key {
        EditKey::Param(k) => live::param_by_key(k).map_or_else(|| k.clone(), |p| p.name.to_string()),
        EditKey::Matrix(MatrixField::Depth { column, source }) => format!(
            "{} to {} depth",
            live::MATRIX_SOURCES.get(*source as usize).unwrap_or(&"Source"),
            live::MATRIX_COLUMNS.get(*column as usize).unwrap_or(&"column")
        ),
        EditKey::Matrix(MatrixField::Assign { column }) => {
            format!("{} destination", live::MATRIX_COLUMNS.get(*column as usize).unwrap_or(&"Assign"))
        }
    }
}

/// Lets the window process take the foreground when the agent asks it to show.
#[cfg(windows)]
fn allow_foreground() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
    // SAFETY: plain flag call with no pointers.
    unsafe {
        AllowSetForegroundWindow(ASFW_ANY);
    }
}
#[cfg(not(windows))]
fn allow_foreground() {}

pub fn disconnect_message(lost_edits: usize) -> String {
    match lost_edits {
        0 => "MicroFreak disconnected.".into(),
        1 => "MicroFreak disconnected. One pending edit was lost.".into(),
        n => format!("MicroFreak disconnected. {n} pending edits were lost."),
    }
}

fn word_text(key: &EditKey, word: u16) -> String {
    match key {
        EditKey::Param(_) => live::value_from_word(word).to_string(),
        EditKey::Matrix(MatrixField::Depth { .. }) => format!("{} percent", live::depth_percent(word)),
        EditKey::Matrix(MatrixField::Assign { .. }) => live::matrix_target_name(word),
    }
}

fn word_value(key: &EditKey, word: u16) -> i32 {
    match key {
        EditKey::Param(_) => live::value_from_word(word) as i32,
        EditKey::Matrix(MatrixField::Depth { .. }) => live::depth_percent(word),
        EditKey::Matrix(MatrixField::Assign { .. }) => word as i32,
    }
}

impl Engine {
    pub fn new(events: Sender<Msg>, speech: Sender<SpeechMsg>, ui: Sender<UiMsg>) -> Self {
        let bundled = patcher::bundled().patch_version.parse().unwrap_or(Version::V0_6);
        Self {
            start: Instant::now(),
            events,
            speech,
            ui,
            settings: Settings::default(),
            ports: None,
            session: None,
            serial: 0,
            live: LiveWriter::new(),
            detector: None,
            firmware: Firmware::Unknown,
            bundled,
            version_warned: false,
            not_responding: false,
            ever_connected: false,
            last_scan: None,
            last_open_error: String::new(),
            pending: HashMap::new(),
            in_flight: HashMap::new(),
            clients: HashMap::new(),
            backend_name: String::new(),
            backend_screen_reader: false,
            closing_until: None,
            quit: false,
            worker: None,
            jobs: VecDeque::new(),
            session_paused: false,
            transfer_ports: false,
            foreign_until: None,
            sample_names: None,
        }
    }

    fn now(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    fn say(&self, text: impl Into<String>) {
        let _ = self.speech.send(SpeechMsg::Say(text.into()));
    }
    fn error(&self, text: impl Into<String>) {
        let _ = self.speech.send(SpeechMsg::Error(text.into()));
    }

    // Clients --------------------------------------------------------------

    fn broadcast(&mut self, event: &Event) {
        self.clients.retain(|_, w| mfba_ipc::send(w, event).is_ok());
    }
    fn reply(&mut self, client: u64, event: &Event) {
        if let Some(w) = self.clients.get_mut(&client)
            && mfba_ipc::send(w, event).is_err()
        {
            self.clients.remove(&client);
        }
    }

    fn status(&self) -> Status {
        let features = match self.firmware {
            Firmware::Patched { features, .. } => features,
            _ => 0,
        };
        Status {
            screen_reader_on: self.settings.screen_reader_on,
            connected: self.ports.is_some(),
            firmware: if self.ports.is_some() { self.firmware.describe() } else { "Not connected".into() },
            features,
            bundled_patch: self.bundled.to_string(),
            backend: self.backend_name.clone(),
            app_version: mfba_ipc::APP_VERSION.into(),
        }
    }
    fn broadcast_status(&mut self) {
        let s = Event::Status(self.status());
        self.broadcast(&s);
    }

    fn launch_window(&self, arg: &str) {
        allow_foreground();
        let name = if cfg!(windows) { "mfba.exe" } else { "mfba" };
        let path = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join(name)));
        match path.map(|p| std::process::Command::new(p).arg(arg).spawn()) {
            Some(Ok(_)) => {}
            Some(Err(e)) => self.error(format!("The control window could not be opened: {e}")),
            None => self.error("The control window could not be found."),
        }
    }

    // Startup and settings -------------------------------------------------

    pub fn start(&mut self) {
        match Settings::load() {
            Ok(s) => self.settings = s,
            Err(e) => {
                // Defaults for this session; the file is left as it is.
                self.error(format!("{e}. Using default settings."));
            }
        }
        let _ = self.speech.send(SpeechMsg::Configure(self.settings.speech.clone()));
        self.push_hotkeys();
        let _ = self.ui.send(UiMsg::ScreenReader(self.settings.screen_reader_on));
        if !self.settings.screen_reader_on {
            self.say("MicroFreak screen reader off");
        }
    }

    fn push_hotkeys(&self) {
        let _ = self
            .ui
            .send(UiMsg::Hotkeys { keys: self.settings.hotkeys.clone(), stop_speech: !self.backend_screen_reader });
    }

    fn save(&self) {
        if let Err(e) = self.settings.save() {
            warn!("saving settings failed: {e}");
        }
    }

    fn apply_settings(&mut self, mut new: Settings) {
        new.screen_reader_on = self.settings.screen_reader_on;
        new.speech.debounce_ms = mfba_ipc::clamp_debounce(new.speech.debounce_ms);
        let speech_changed = new.speech != self.settings.speech;
        let keys_changed = new.hotkeys != self.settings.hotkeys;
        self.settings = new;
        self.save();
        if speech_changed {
            let _ = self.speech.send(SpeechMsg::Configure(self.settings.speech.clone()));
        }
        if keys_changed {
            self.push_hotkeys();
        }
        let e = Event::Settings(self.settings.clone());
        self.broadcast(&e);
    }

    fn set_screen_reader(&mut self, on: bool) {
        if on == self.settings.screen_reader_on {
            return;
        }
        self.settings.screen_reader_on = on;
        self.save();
        let _ = self.ui.send(UiMsg::ScreenReader(on));
        if on {
            self.closing_until = None;
            self.say("MicroFreak screen reader on");
            if self.transfer_ports {
                // Keep the transfer's ports and poll once it is done.
                self.transfer_ports = false;
                self.session_paused = true;
                self.detector = Some(Detector::new(self.now()));
            }
            self.connect();
        } else {
            self.say("MicroFreak screen reader off");
            let now = self.now();
            // Stop speaking synth messages now; send pending edits, then close.
            if let Some(mut s) = self.session.take() {
                if let Some(p) = s.stop(now) {
                    self.send(&p);
                }
                self.serial = s.serial();
            }
            for p in self.pending.values_mut() {
                p.due = now;
            }
            self.closing_until = Some(now + FLUSH_LIMIT_MS);
            self.tick();
        }
        self.broadcast_status();
    }

    // Connection -----------------------------------------------------------

    fn connect(&mut self) {
        if !self.settings.screen_reader_on || self.ports.is_some() || self.closing_until.is_some() {
            return;
        }
        match midi::open(self.events.clone()) {
            Ok(p) => {
                let now = self.now();
                self.ports = Some(p);
                self.last_open_error.clear();
                let mut s = Session::live(now, self.serial);
                s.start(now);
                s.send_selector(firmware::VERSION_SELECTOR);
                self.session = Some(s);
                self.detector = Some(Detector::new(now));
                self.firmware = Firmware::Unknown;
                self.version_warned = false;
                self.not_responding = false;
                self.live = LiveWriter::new();
                if self.ever_connected {
                    self.say("MicroFreak connected.");
                }
                self.ever_connected = true;
                info!("connected");
                self.flush_session();
                self.broadcast_status();
            }
            Err(e) => {
                if e != self.last_open_error {
                    info!("not connected: {e}");
                    self.last_open_error = e;
                }
            }
        }
    }

    /// Drops the connection. `lost` is true when the synth went away.
    fn close(&mut self, lost: bool) {
        let now = self.now();
        let mut dropped_edits = self.pending.len();
        let keys: Vec<EditKey> = self.pending.drain().map(|(k, _)| k).collect();
        for tx in self.live.abandon() {
            if let Some(TxKind::Write { key, .. }) = self.in_flight.remove(&tx) {
                dropped_edits += 1;
                self.broadcast(&Event::NotPending(key));
            }
        }
        self.in_flight.clear();
        for k in keys {
            self.broadcast(&Event::NotPending(k));
        }
        if let Some(mut s) = self.session.take() {
            if let Some(p) = s.stop(now)
                && !lost
            {
                self.send(&p);
            }
            self.serial = s.serial();
        }
        self.ports = None;
        self.detector = None;
        self.firmware = Firmware::Unknown;
        self.closing_until = None;
        self.session_paused = false;
        self.transfer_ports = false;
        self.foreign_until = None;
        self.sample_names = None;
        if lost {
            info!("disconnected, {dropped_edits} pending edits lost");
            self.error(disconnect_message(dropped_edits));
        } else {
            info!("ports closed");
        }
        self.broadcast_status();
    }

    fn send(&mut self, data: &[u8]) {
        let failed = match self.ports.as_mut() {
            Some(p) => p.send(data).is_err(),
            None => false,
        };
        if failed {
            warn!("MIDI send failed");
            self.close(true);
        }
    }

    // Session --------------------------------------------------------------

    fn flush_session(&mut self) {
        let outputs = match self.session.as_mut() {
            Some(s) => s.drain(),
            None => return,
        };
        for o in outputs {
            match o {
                Output::Send(p) => self.send(&p),
                Output::Speak(t) | Output::Lesson(t) => self.say(t),
                Output::PollTimeout(n) => {
                    debug!("missed matrix reply {n}");
                    if n == NOT_RESPONDING_AFTER && self.firmware.speech_supported() && !self.not_responding {
                        self.not_responding = true;
                        warn!("synth not responding");
                        self.error("MicroFreak not responding.");
                    }
                }
                Output::Resumed => {
                    if self.not_responding {
                        self.not_responding = false;
                        info!("synth responding again");
                        self.say("MicroFreak responding again.");
                    }
                }
                Output::Training(_) | Output::Waiting | Output::FirmwareSeen => {}
            }
            if self.ports.is_none() {
                return;
            }
        }
    }

    fn firmware_changed(&mut self, state: Firmware) {
        info!("firmware: {}", state.describe());
        self.firmware = state;
        match state {
            Firmware::Stock => {
                self.stop_session();
                self.say("Patched firmware not found. Live editing still works.");
            }
            Firmware::OldPatch => {
                self.stop_session();
                self.say("Firmware patch older than 0.6 found. Use File, Create patched firmware in the control window.");
            }
            Firmware::Patched { version, features } => {
                if let Some(s) = self.session.as_mut() {
                    s.use_features(features);
                }
                if features & firmware::feature::SAMPLE_SLOT != 0 && self.sample_names.is_none() {
                    // Names for the current sample; polling pauses while it reads.
                    self.queue_job(Job::ListSamples);
                }
                if version < self.bundled && !self.version_warned {
                    self.version_warned = true;
                    self.say(format!("Firmware {version} found, {} available: use File, Create patched firmware.", self.bundled));
                }
            }
            Firmware::Unknown => {}
        }
        self.broadcast_status();
    }

    fn stop_session(&mut self) {
        let now = self.now();
        if let Some(mut s) = self.session.take() {
            if let Some(p) = s.stop(now) {
                self.send(&p);
            }
            self.serial = s.serial();
        }
    }

    fn command(&mut self, c: Command) {
        let now = self.now();
        if let Some(s) = self.session.as_mut() {
            s.command(now, c);
            self.flush_session();
        }
    }

    // MIDI in --------------------------------------------------------------

    fn midi(&mut self, data: Vec<u8>) {
        let now = self.now();
        if self.ports.is_none() {
            return;
        }
        if let Some(w) = &self.worker {
            if data.first() == Some(&0xf0) {
                let _ = w.replies.send(data);
            }
            return;
        }
        if mfba_core::transfer::is_transfer_reply(&data) {
            if self.session.as_mut().is_some_and(|s| s.receive_destination(now, &data)) {
                self.flush_session();
                return;
            }
            // Another program, such as MIDI Control Center, is transferring.
            if self.foreign_until.is_none() {
                info!("another program is transferring; polling paused");
            }
            self.foreign_until = Some(now + FOREIGN_TRANSFER_MS);
            self.pause_session();
            return;
        }
        if self.live.midi(now, &data) {
            self.flush_live();
            return;
        }
        if data.first() == Some(&0xf0)
            && let Some(state) = self.detector.as_mut().and_then(|d| d.midi(now, &data))
        {
            self.firmware_changed(state);
        }
        if data.len() == 3
            && data[0] & 0xf0 == 0xb0
            && let Some(p) = live::param_by_cc(data[1])
        {
            let key = EditKey::Param(p.key.to_string());
            if !self.pending.contains_key(&key) {
                self.broadcast(&Event::Value { key, value: data[2] as i32 });
            }
        }
        if let Some(s) = self.session.as_mut() {
            s.midi(now, &data);
            self.flush_session();
        }
    }

    // Live edits -----------------------------------------------------------

    fn stage(&mut self, key: EditKey, value: i32) {
        if self.ports.is_none() || self.closing_until.is_some() {
            let msg = if self.settings.screen_reader_on {
                "The MicroFreak is not connected."
            } else {
                "MicroFreak screen reader is off."
            };
            self.say(msg);
            self.broadcast(&Event::NotPending(key));
            return;
        }
        let due = self.now() + COMMIT_DELAY_MS;
        self.pending.insert(key, Pending { value, due });
    }

    fn commit(&mut self, key: EditKey, value: i32) {
        let now = self.now();
        let op = match &key {
            EditKey::Param(k) => match live::param_by_key(k) {
                Some(p) => Op::Write { group: p.group, index: p.index, word: live::word_from_value(value.clamp(0, 127) as u8) },
                None => return,
            },
            EditKey::Matrix(MatrixField::Depth { column, source }) => {
                if value < 0 {
                    self.error(format!("{} not set: negative depths can't be sent yet.", key_name(&key)));
                    self.broadcast(&Event::NotPending(key));
                    return;
                }
                let (group, index) = live::route_address(*column, *source);
                Op::Write { group, index, word: live::depth_word(value.min(99) as u8) }
            }
            EditKey::Matrix(MatrixField::Assign { column }) => {
                let (group, index) = live::assign_address(*column);
                Op::Write { group, index, word: value.clamp(0, 0xffff) as u16 }
            }
        };
        info!("sending {} = {value}", key_name(&key));
        let tx = self.live.submit(now, vec![op]);
        self.in_flight.insert(tx, TxKind::Write { key, value });
        self.flush_live();
    }

    fn read_params(&mut self) {
        if self.ports.is_none() {
            return;
        }
        let ops = live::PARAMS.iter().map(|p| Op::Read { group: p.group, index: p.index }).collect();
        let tx = self.live.submit(self.now(), ops);
        self.in_flight.insert(tx, TxKind::ReadParams);
        self.flush_live();
    }

    fn read_column(&mut self, column: u8) {
        if self.ports.is_none() || column > 6 {
            return;
        }
        let mut ops = Vec::new();
        if column >= 4 {
            let (group, index) = live::assign_address(column);
            ops.push(Op::Read { group, index });
        }
        for source in 0..5 {
            let (group, index) = live::route_address(column, source);
            ops.push(Op::Read { group, index });
        }
        let tx = self.live.submit(self.now(), ops);
        self.in_flight.insert(tx, TxKind::ReadColumn { column, target: None, depths: [0; 5] });
        self.flush_live();
    }

    fn flush_live(&mut self) {
        let (sends, events) = self.live.drain();
        for s in sends {
            self.send(&s);
            if self.ports.is_none() {
                return;
            }
        }
        for e in events {
            match e {
                LiveEvent::Read { tx, op: Op::Read { group, index }, word } => match self.in_flight.get_mut(&tx) {
                    Some(TxKind::ReadParams) => {
                        if let Some(p) = live::PARAMS.iter().find(|p| p.group == group && p.index == index) {
                            let key = EditKey::Param(p.key.to_string());
                            if !self.pending.contains_key(&key) {
                                self.broadcast(&Event::Value { key, value: live::value_from_word(word) as i32 });
                            }
                        }
                    }
                    Some(TxKind::ReadColumn { target, depths, .. }) => {
                        if group == 9 {
                            *target = Some(word);
                        } else if let Some(d) = depths.get_mut(index as usize) {
                            *d = live::depth_percent(word);
                        }
                    }
                    _ => {}
                },
                LiveEvent::Read { .. } => {}
                LiveEvent::Verified { tx, .. } => {
                    if let Some(TxKind::Write { key, value }) = self.in_flight.get(&tx) {
                        let (key, value) = (key.clone(), *value);
                        info!("verified {}", key_name(&key));
                        self.broadcast(&Event::NotPending(key.clone()));
                        if !self.pending.contains_key(&key) {
                            self.broadcast(&Event::Value { key, value });
                        }
                    }
                }
                LiveEvent::Failed { tx, failure, written, .. } => match self.in_flight.get(&tx) {
                    Some(TxKind::Write { key, .. }) => {
                        let key = key.clone();
                        let name = key_name(&key);
                        let message = match failure {
                            Failure::Different(word) => {
                                format!("{name} not set: synth returned {}.", word_text(&key, word))
                            }
                            Failure::NoReply if written => format!("{name} not confirmed: no reply from the synth."),
                            Failure::NoReply => format!("{name} not set: no reply from the synth."),
                            Failure::Unsupported => format!("{name} not set: the value can't be sent."),
                            Failure::Disconnected => format!("{name} not set: MicroFreak disconnected."),
                        };
                        warn!("{message}");
                        self.error(message);
                        self.broadcast(&Event::NotPending(key.clone()));
                        if let Failure::Different(word) = failure
                            && !self.pending.contains_key(&key)
                        {
                            let value = word_value(&key, word);
                            self.broadcast(&Event::Value { key, value });
                        }
                    }
                    Some(_) => {
                        warn!("reading values failed: {failure:?}");
                        self.say("Could not read the current values from the synth.");
                    }
                    None => {}
                },
                LiveEvent::Done { tx } => {
                    if let Some(TxKind::ReadColumn { column, target, depths }) = self.in_flight.remove(&tx) {
                        self.broadcast(&Event::MatrixColumn { column, target, depths });
                    }
                }
            }
        }
    }

    // Transfers ------------------------------------------------------------

    /// Stops polling for a transfer; [`Self::resume_session`] starts it again.
    fn pause_session(&mut self) {
        let now = self.now();
        if let Some(mut s) = self.session.take() {
            if let Some(p) = s.stop(now) {
                self.send(&p);
            }
            self.serial = s.serial();
            self.session_paused = true;
        }
    }

    fn resume_session(&mut self) {
        if !self.session_paused || self.worker.is_some() || self.foreign_until.is_some() {
            return;
        }
        self.session_paused = false;
        if self.ports.is_none() || !self.settings.screen_reader_on || self.closing_until.is_some() {
            return;
        }
        let now = self.now();
        let mut s = Session::live(now, self.serial);
        s.start(now);
        match self.firmware {
            Firmware::Patched { features, .. } => s.use_features(features),
            Firmware::Unknown => s.send_selector(firmware::VERSION_SELECTOR),
            Firmware::Stock | Firmware::OldPatch => return,
        }
        if let Some(names) = &self.sample_names {
            s.set_sample_names(names.clone());
        }
        self.session = Some(s);
        self.flush_session();
    }

    fn queue_job(&mut self, job: Job) {
        let list = |j: &Job| matches!(j, Job::ListPresets | Job::ListSamples);
        if list(&job) && self.jobs.iter().any(|j| std::mem::discriminant(j) == std::mem::discriminant(&job)) {
            return;
        }
        self.jobs.push_back(job);
        self.start_job();
    }

    /// Ends a job that could not start, the way a finished one would.
    fn refuse_job(&mut self, job: &Job, reason: &str) {
        if job.has_dialog() {
            self.error(reason);
            self.broadcast(&Event::TransferFinished { summary: reason.into(), errors: Vec::new(), select: None });
        } else if matches!(job, Job::ListSamples) {
            self.broadcast(&Event::Samples { entries: Vec::new(), free: 0, largest: 0, error: Some(reason.into()) });
        } else {
            self.broadcast(&Event::Presets { entries: Vec::new(), error: Some(reason.into()) });
        }
    }

    fn start_job(&mut self) {
        if self.worker.is_some() {
            return;
        }
        let Some(job) = self.jobs.pop_front() else { return };
        if self.ports.is_none() {
            if self.settings.screen_reader_on {
                self.refuse_job(&job, "The MicroFreak is not connected.");
                return self.start_job();
            }
            match midi::open(self.events.clone()) {
                Ok(p) => {
                    self.ports = Some(p);
                    self.transfer_ports = true;
                }
                Err(e) => {
                    info!("ports for transfer: {e}");
                    self.refuse_job(&job, "The MicroFreak is not connected.");
                    return self.start_job();
                }
            }
        }
        self.pause_session();
        self.worker = Some(transfer::spawn(job, self.events.clone(), self.serial));
    }

    fn worker_msg(&mut self, m: WorkerMsg) {
        match m {
            WorkerMsg::Send(f) => self.send(&f),
            WorkerMsg::Event(e) => {
                if let Event::Samples { entries, error: None, .. } = e.as_ref() {
                    let names: HashMap<u32, String> = entries
                        .iter()
                        .filter(|i| !i.empty)
                        .map(|i| (u32::from(i.slot), if i.name.trim().is_empty() { "Unnamed".into() } else { i.name.clone() }))
                        .collect();
                    if let Some(s) = self.session.as_mut() {
                        s.set_sample_names(names.clone());
                    }
                    self.sample_names = Some(names);
                }
                self.broadcast(&e);
            }
            WorkerMsg::Say(t) => self.say(t),
            WorkerMsg::Error(t) => self.error(t),
            WorkerMsg::Done { serial } => {
                self.serial = (serial + 1) & 127;
                self.worker = None;
                if !self.jobs.is_empty() {
                    self.start_job();
                    return;
                }
                if self.transfer_ports && !self.settings.screen_reader_on {
                    self.ports = None;
                    info!("transfer ports closed");
                }
                self.transfer_ports = false;
                self.resume_session();
            }
        }
    }

    fn cancel_transfer(&mut self) {
        if let Some(w) = &self.worker {
            w.cancel.store(true, Ordering::Relaxed);
        }
        let before = self.jobs.len();
        self.jobs.retain(|j| !j.has_dialog());
        if self.jobs.len() != before {
            info!("queued transfers dropped");
        }
    }

    // Requests -------------------------------------------------------------

    fn request(&mut self, client: u64, r: Request) {
        match r {
            Request::Hello { .. } => {
                let s = Event::Status(self.status());
                self.reply(client, &s);
                let st = Event::Settings(self.settings.clone());
                self.reply(client, &st);
            }
            Request::SetScreenReader(on) => self.set_screen_reader(on),
            Request::ToggleTraining => self.command(Command::ToggleTraining),
            Request::ReadTempo => self.command(Command::ReadTempo),
            Request::ReadRates => self.command(Command::ReadRates),
            Request::GetSettings => {
                let st = Event::Settings(self.settings.clone());
                self.reply(client, &st);
            }
            Request::SetSettings(s) => self.apply_settings(s),
            Request::ListBackends => {
                let _ = self.speech.send(SpeechMsg::ListBackends);
            }
            Request::PreviewSpeech(s) => {
                let _ = self.speech.send(SpeechMsg::Preview(s));
            }
            Request::ReadParams => self.read_params(),
            Request::ReadMatrixColumn(c) => self.read_column(c),
            Request::Stage { key, value } => self.stage(key, value),
            Request::CommitNow(key) => {
                let now = self.now();
                if let Some(p) = self.pending.get_mut(&key) {
                    p.due = now;
                }
                self.tick();
            }
            Request::Cancel(key) => {
                if self.pending.remove(&key).is_some() {
                    self.broadcast(&Event::NotPending(key));
                }
            }
            Request::WindowHidden => {}
            Request::ShowWindow => {
                allow_foreground();
                self.broadcast(&Event::ShowWindow);
            }
            Request::Announce { text, error } => {
                if error {
                    self.error(text);
                } else {
                    self.say(text);
                }
            }
            Request::QuitAgent => self.quit_all(),
            Request::ListPresets => self.queue_job(Job::ListPresets),
            Request::ImportPresets { files, target } => self.queue_job(Job::Import { files, target }),
            Request::ExportPresets { slots, dest } => self.queue_job(Job::Export { slots, dest }),
            Request::DeletePresets { slots } => self.queue_job(Job::Delete { slots }),
            Request::MovePreset { slot, up } => self.queue_job(Job::Move { slot, up }),
            Request::ListSamples => self.queue_job(Job::ListSamples),
            Request::ImportSamples { files, target } => self.queue_job(Job::ImportSamples { files, target }),
            Request::ExportSamples { slots, dest } => self.queue_job(Job::ExportSamples { slots, dest }),
            Request::DeleteSamples { slots } => self.queue_job(Job::DeleteSamples { slots }),
            Request::MoveSample { slot, up } => self.queue_job(Job::MoveSample { slot, up }),
            Request::CancelTransfer => self.cancel_transfer(),
        }
    }

    fn hotkey(&mut self, a: HotkeyAction) {
        match a {
            HotkeyAction::ScreenReader => self.set_screen_reader(!self.settings.screen_reader_on),
            HotkeyAction::Window => {
                if self.clients.is_empty() {
                    self.launch_window("--show");
                } else {
                    allow_foreground();
                    self.broadcast(&Event::ToggleWindow);
                }
            }
            HotkeyAction::StopSpeech => {
                let _ = self.speech.send(SpeechMsg::Stop);
            }
            HotkeyAction::Training => self.command(Command::ToggleTraining),
            HotkeyAction::ReadTempo => self.command(Command::ReadTempo),
            HotkeyAction::ReadRates => self.command(Command::ReadRates),
        }
    }

    fn tray(&mut self, a: TrayAction) {
        match a {
            TrayAction::Open => {
                if self.clients.is_empty() {
                    self.launch_window("--show");
                } else {
                    allow_foreground();
                    self.broadcast(&Event::ShowWindow);
                }
            }
            TrayAction::Preferences => {
                if self.clients.is_empty() {
                    self.launch_window("--preferences");
                } else {
                    allow_foreground();
                    self.broadcast(&Event::ShowPreferences);
                }
            }
            TrayAction::ToggleScreenReader => self.set_screen_reader(!self.settings.screen_reader_on),
            TrayAction::Quit => self.quit_all(),
        }
    }

    fn quit_all(&mut self) {
        info!("quitting");
        if self.ports.is_some() {
            self.close(false);
        }
        self.broadcast(&Event::Quit);
        let _ = self.ui.send(UiMsg::Quit);
        let _ = self.speech.send(SpeechMsg::Quit);
        self.quit = true;
    }

    // Loop -----------------------------------------------------------------

    fn tick(&mut self) {
        let now = self.now();
        if let Some(s) = self.session.as_mut() {
            s.advance(now);
            let read = self.detector.as_mut().and_then(|d| d.probe(now, s));
            self.flush_session();
            if let Some(packet) = read {
                self.send(&packet);
            }
        }
        self.live.advance(now);
        self.flush_live();
        if let Some(state) = self.detector.as_mut().and_then(|d| d.tick(now)) {
            self.firmware_changed(state);
        }
        let due: Vec<(EditKey, i32)> =
            self.pending.iter().filter(|(_, p)| p.due <= now).map(|(k, p)| (k.clone(), p.value)).collect();
        for (key, value) in due {
            self.pending.remove(&key);
            if self.ports.is_some() {
                self.commit(key, value);
            }
        }
        if let Some(until) = self.foreign_until
            && now >= until
        {
            self.foreign_until = None;
            info!("other program's transfer over; polling resumed");
            self.resume_session();
        }
        if let Some(until) = self.closing_until
            && self.worker.is_none()
            && ((self.pending.is_empty() && !self.live.busy()) || now >= until)
        {
            self.close(false);
        }
        if self.last_scan.is_none_or(|t| now >= t + SCAN_MS) {
            self.last_scan = Some(now);
            match &self.ports {
                Some(p) if !midi::present(&p.input_name) => self.close(true),
                Some(_) => {}
                None => self.connect(),
            }
        }
    }

    fn wait(&self) -> Duration {
        let now = self.now();
        let mut next = now + 250;
        if let Some(d) = self.session.as_ref().and_then(Session::next_deadline) {
            next = next.min(d);
        }
        if let Some(d) = self.live.next_deadline() {
            next = next.min(d);
        }
        if let Some(d) = self.pending.values().map(|p| p.due).min() {
            next = next.min(d);
        }
        Duration::from_millis(next.saturating_sub(now))
    }

    pub fn run(mut self, rx: Receiver<Msg>) {
        self.start();
        self.tick();
        while !self.quit {
            match rx.recv_timeout(self.wait()) {
                Ok(m) => self.handle(m),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            if !self.quit {
                self.tick();
            }
        }
    }

    fn handle(&mut self, m: Msg) {
        match m {
            Msg::Midi(d) => self.midi(d),
            Msg::ClientConnected(id, w) => {
                self.clients.insert(id, w);
            }
            Msg::Request(id, r) => self.request(id, r),
            Msg::ClientClosed(id) => {
                self.clients.remove(&id);
            }
            Msg::Hotkey(a) => self.hotkey(a),
            Msg::Tray(a) => self.tray(a),
            Msg::HotkeyFailed(list) => {
                for (action, combo) in list {
                    self.error(format!(
                        "Hotkey {combo} for {} could not be registered. Another program may be using it.",
                        action.label()
                    ));
                }
            }
            Msg::SpeechBackend { name, screen_reader } => {
                let changed = screen_reader != self.backend_screen_reader;
                self.backend_name = name;
                self.backend_screen_reader = screen_reader;
                if changed {
                    self.push_hotkeys();
                }
                self.broadcast_status();
            }
            Msg::Backends(list) => self.broadcast(&Event::Backends(list)),
            Msg::Worker(w) => self.worker_msg(w),
        }
    }
}
