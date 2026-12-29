//! What the MFBA agent and control window say to each other, the settings
//! file they share, and the per-user local socket that carries it.
//!
//! Each message is one line of JSON. The window connects, sends
//! [`Request::Hello`], and then receives [`Event`]s pushed by the agent for as
//! long as it stays connected.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::path::PathBuf;

use interprocess::local_socket::{GenericNamespaced, ListenerOptions, Name, prelude::*};
use serde::{Deserialize, Serialize};

pub use interprocess::local_socket::{Listener, Stream};

pub const APP_NAME: &str = "MicroFreak Blind Access";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

// Paths ----------------------------------------------------------------------

/// `%APPDATA%\MicroFreak Blind Access` on Windows.
pub fn config_dir() -> PathBuf {
    dirs::config_dir().unwrap_or_else(std::env::temp_dir).join(APP_NAME)
}
pub fn config_file() -> PathBuf {
    config_dir().join("config.toml")
}
/// `%LOCALAPPDATA%\MicroFreak Blind Access` on Windows.
pub fn local_dir() -> PathBuf {
    dirs::data_local_dir().unwrap_or_else(std::env::temp_dir).join(APP_NAME)
}
pub fn log_dir() -> PathBuf {
    local_dir().join("logs")
}

// Settings -------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub speech: SpeechSettings,
    pub hotkeys: Hotkeys,
    /// The MicroFreak screen reader toggle. Off closes the ports.
    pub screen_reader_on: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { speech: SpeechSettings::default(), hotkeys: Hotkeys::default(), screen_reader_on: true }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[derive(Default)]
pub struct SpeechSettings {
    /// Prism backend name. Empty means Automatic.
    pub backend: String,
    /// 0.0–1.0, or unset to leave the backend's own value.
    pub rate: Option<f32>,
    pub pitch: Option<f32>,
    pub volume: Option<f32>,
    /// Voice name, or empty for the backend default.
    pub voice: String,
    /// Trailing debounce, 0–500 in steps of 25.
    pub debounce_ms: u32,
}


pub const DEBOUNCE_MAX_MS: u32 = 500;
pub const DEBOUNCE_STEP_MS: u32 = 25;

pub fn clamp_debounce(ms: u32) -> u32 {
    (ms.min(DEBOUNCE_MAX_MS) / DEBOUNCE_STEP_MS) * DEBOUNCE_STEP_MS
}

/// Hotkeys as text such as `Ctrl+Alt+Shift+K`. Empty means unassigned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Hotkeys {
    pub screen_reader: String,
    pub window: String,
    pub stop_speech: String,
    pub training: String,
    pub read_tempo: String,
    pub read_rates: String,
}

impl Default for Hotkeys {
    fn default() -> Self {
        Self {
            screen_reader: "Ctrl+Alt+Shift+K".into(),
            window: "Ctrl+Alt+K".into(),
            stop_speech: "Ctrl+Shift+S".into(),
            training: String::new(),
            read_tempo: String::new(),
            read_rates: String::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HotkeyAction {
    ScreenReader,
    Window,
    StopSpeech,
    Training,
    ReadTempo,
    ReadRates,
}

impl HotkeyAction {
    pub const ALL: [HotkeyAction; 6] = [
        HotkeyAction::ScreenReader,
        HotkeyAction::Window,
        HotkeyAction::StopSpeech,
        HotkeyAction::Training,
        HotkeyAction::ReadTempo,
        HotkeyAction::ReadRates,
    ];
    pub fn label(self) -> &'static str {
        match self {
            HotkeyAction::ScreenReader => "MicroFreak screen reader on or off",
            HotkeyAction::Window => "Show or hide the control window",
            HotkeyAction::StopSpeech => "Stop speech",
            HotkeyAction::Training => "Training mode on or off",
            HotkeyAction::ReadTempo => "Read tempo",
            HotkeyAction::ReadRates => "Read both rates",
        }
    }
}

impl Hotkeys {
    pub fn get(&self, a: HotkeyAction) -> &str {
        match a {
            HotkeyAction::ScreenReader => &self.screen_reader,
            HotkeyAction::Window => &self.window,
            HotkeyAction::StopSpeech => &self.stop_speech,
            HotkeyAction::Training => &self.training,
            HotkeyAction::ReadTempo => &self.read_tempo,
            HotkeyAction::ReadRates => &self.read_rates,
        }
    }
    pub fn set(&mut self, a: HotkeyAction, value: String) {
        match a {
            HotkeyAction::ScreenReader => self.screen_reader = value,
            HotkeyAction::Window => self.window = value,
            HotkeyAction::StopSpeech => self.stop_speech = value,
            HotkeyAction::Training => self.training = value,
            HotkeyAction::ReadTempo => self.read_tempo = value,
            HotkeyAction::ReadRates => self.read_rates = value,
        }
    }
}

/// Keys the hotkey editor offers. Every one parses with modifiers in the agent.
pub const HOTKEY_KEYS: &[&str] = &[
    "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "Q", "R", "S", "T", "U", "V",
    "W", "X", "Y", "Z", "0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "F1", "F2", "F3", "F4", "F5", "F6", "F7",
    "F8", "F9", "F10", "F11", "F12", "Comma", "Period", "Space", "Insert", "Delete", "Home", "End", "PageUp",
    "PageDown", "Pause",
];

/// A hotkey split into its parts, for editing with checkboxes and a key list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HotkeyParts {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    /// One of [`HOTKEY_KEYS`], or empty for no hotkey.
    pub key: String,
}

impl HotkeyParts {
    pub fn parse(text: &str) -> HotkeyParts {
        let mut p = HotkeyParts::default();
        for token in text.split('+').map(str::trim).filter(|t| !t.is_empty()) {
            match token.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => p.ctrl = true,
                "alt" => p.alt = true,
                "shift" => p.shift = true,
                "win" | "windows" | "super" => p.win = true,
                "," => p.key = "Comma".into(),
                "." => p.key = "Period".into(),
                _ => {
                    if let Some(k) = HOTKEY_KEYS.iter().find(|k| k.eq_ignore_ascii_case(token)) {
                        p.key = k.to_string();
                    }
                }
            }
        }
        p
    }

    /// `Ctrl+Alt+Shift+K`, or empty without a key.
    pub fn text(&self) -> String {
        if self.key.is_empty() {
            return String::new();
        }
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push("Ctrl");
        }
        if self.alt {
            parts.push("Alt");
        }
        if self.shift {
            parts.push("Shift");
        }
        if self.win {
            parts.push("Win");
        }
        parts.push(&self.key);
        parts.join("+")
    }
}

#[derive(Debug)]
pub enum SettingsError {
    Read(io::Error),
    Parse(String),
}

impl std::fmt::Display for SettingsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SettingsError::Read(e) => write!(f, "Settings file could not be read: {e}"),
            SettingsError::Parse(e) => write!(f, "Settings file could not be read: {e}"),
        }
    }
}

impl Settings {
    /// Loads the settings file. A missing file gives the defaults.
    pub fn load() -> Result<Settings, SettingsError> {
        match std::fs::read_to_string(config_file()) {
            Ok(text) => Self::parse(&text),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(e) => Err(SettingsError::Read(e)),
        }
    }
    pub fn parse(text: &str) -> Result<Settings, SettingsError> {
        let mut s: Settings = toml::from_str(text).map_err(|e| SettingsError::Parse(e.message().to_string()))?;
        s.speech.debounce_ms = clamp_debounce(s.speech.debounce_ms);
        Ok(s)
    }
    pub fn save(&self) -> io::Result<()> {
        std::fs::create_dir_all(config_dir())?;
        let text = toml::to_string_pretty(self).map_err(io::Error::other)?;
        let tmp = config_file().with_extension("toml.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(tmp, config_file())
    }
}

// Messages -------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackendInfo {
    pub name: String,
    pub screen_reader: bool,
    pub rate: bool,
    pub pitch: bool,
    pub volume: bool,
    pub voices: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub screen_reader_on: bool,
    pub connected: bool,
    /// For example "Patch 0.6" or "Patched firmware not found".
    pub firmware: String,
    pub features: u32,
    /// The patch version the app can build, for example "0.6".
    pub bundled_patch: String,
    pub backend: String,
    pub app_version: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MatrixField {
    /// Depth of a source in a column, 0–99 percent.
    Depth { column: u8, source: u8 },
    /// Destination of an Assign column (4–6).
    Assign { column: u8 },
}

/// What a pending edit changes.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EditKey {
    Param(String),
    Matrix(MatrixField),
}

/// One preset slot as the synth reports it. `slot` counts from 0.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresetEntry {
    pub slot: u16,
    pub empty: bool,
    pub name: String,
    pub category: String,
}

impl PresetEntry {
    /// The list text: "NervousKeys, slot 1" or "Empty, slot 321".
    pub fn label(&self) -> String {
        let name = if self.empty { "Empty" } else if self.name.trim().is_empty() { "Unnamed" } else { &self.name };
        format!("{name}, slot {}", self.slot + 1)
    }
}

/// One sample slot. `slot` counts from 0.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SampleInfo {
    pub slot: u16,
    pub empty: bool,
    pub name: String,
    pub seconds: f32,
}

impl SampleInfo {
    /// The list text: "Piano Pop, slot 1, 2.3 seconds" or "Empty, slot 53".
    pub fn label(&self) -> String {
        if self.empty {
            return format!("Empty, slot {}", self.slot + 1);
        }
        let name = if self.name.trim().is_empty() { "Unnamed" } else { &self.name };
        format!("{name}, slot {}, {:.1} seconds", self.slot + 1, self.seconds)
    }
}

/// Where imported presets or samples go. Slots count from 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImportTarget {
    /// Each file goes into the next empty, unprotected slot from `from` on.
    NextEmpty { from: u16 },
    /// The files overwrite `from`, `from + 1` and so on.
    Overwrite { from: u16 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExportDest {
    /// One preset, saved under this path.
    File(String),
    /// Each preset saved in this folder under its own name.
    Folder(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Request {
    /// First message from the window. `show` asks the agent to show it.
    Hello { show: bool },
    SetScreenReader(bool),
    ToggleTraining,
    ReadTempo,
    ReadRates,
    GetSettings,
    /// Apply and save.
    SetSettings(Settings),
    ListBackends,
    /// Speak a sample phrase with these speech settings, without saving.
    PreviewSpeech(SpeechSettings),
    /// Read every live parameter from the synth.
    ReadParams,
    ReadMatrixColumn(u8),
    /// A control changed. Starts or restarts its 2-second timer.
    Stage { key: EditKey, value: i32 },
    /// Enter: send now.
    CommitNow(EditKey),
    /// Escape: drop the pending value.
    Cancel(EditKey),
    /// The window is hiding or closing.
    WindowHidden,
    /// Ask the running window to show itself (sent by a second launch).
    ShowWindow,
    /// Speak text from the window through Prism, as an error or not.
    Announce { text: String, error: bool },
    QuitAgent,
    /// Read every preset slot's name; answered with [`Event::Presets`].
    ListPresets,
    ImportPresets { files: Vec<String>, target: ImportTarget },
    ExportPresets { slots: Vec<u16>, dest: ExportDest },
    DeletePresets { slots: Vec<u16> },
    /// Swap a preset with the slot above (`up`) or below it.
    MovePreset { slot: u16, up: bool },
    /// Read the sample directory; answered with [`Event::Samples`].
    ListSamples,
    /// `.wav` and `.mfs` files.
    ImportSamples { files: Vec<String>, target: ImportTarget },
    /// A `File` ending in `.wav` is saved as WAV, anything else as `.mfs`.
    ExportSamples { slots: Vec<u16>, dest: ExportDest },
    DeleteSamples { slots: Vec<u16> },
    MoveSample { slot: u16, up: bool },
    /// Stop the running transfer: presets after the current one, samples at once.
    CancelTransfer,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Event {
    Status(Status),
    Settings(Settings),
    Backends(Vec<BackendInfo>),
    /// A value read from the synth or set by its knob.
    Value { key: EditKey, value: i32 },
    /// The pending edit for this key is gone (sent, cancelled or dropped).
    NotPending(EditKey),
    /// The current destination of an Assign column, with all five depths.
    MatrixColumn { column: u8, target: Option<u16>, depths: [i32; 5] },
    ShowWindow,
    ToggleWindow,
    ShowPreferences,
    /// The window should close, the agent is quitting.
    Quit,
    /// All 512 preset slots, or an empty list with the reason they could not be read.
    Presets { entries: Vec<PresetEntry>, error: Option<String> },
    /// One slot changed by a transfer.
    PresetChanged(PresetEntry),
    /// All 128 sample slots with the free space in bytes, or an empty list
    /// with the reason it could not be read.
    Samples { entries: Vec<SampleInfo>, free: u32, largest: u32, error: Option<String> },
    TransferProgress { done: u32, total: u32, item: String },
    /// The transfer ended. `select` is the slot to select afterwards.
    TransferFinished { summary: String, errors: Vec<String>, select: Option<u16> },
}

// Transport ------------------------------------------------------------------

fn user_tag() -> String {
    let user = std::env::var("USERNAME").or_else(|_| std::env::var("USER")).unwrap_or_default();
    user.chars().filter(|c| c.is_ascii_alphanumeric()).collect()
}

/// The agent's socket name, separate for each user.
pub fn socket_name() -> io::Result<Name<'static>> {
    format!("mfba-agent-{}.sock", user_tag()).to_ns_name::<GenericNamespaced>()
}

pub fn listen() -> io::Result<Listener> {
    ListenerOptions::new().name(socket_name()?).try_overwrite(true).create_sync()
}

pub fn connect() -> io::Result<Stream> {
    Stream::connect(socket_name()?)
}

pub fn send<T: Serialize>(w: &mut impl Write, message: &T) -> io::Result<()> {
    let mut line = serde_json::to_string(message).map_err(io::Error::other)?;
    line.push('\n');
    w.write_all(line.as_bytes())?;
    w.flush()
}

/// Reads one message. `Ok(None)` at end of stream.
pub fn receive<T: for<'de> Deserialize<'de>>(r: &mut impl BufRead) -> io::Result<Option<T>> {
    let mut line = String::new();
    loop {
        line.clear();
        if r.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        if line.trim().is_empty() {
            continue;
        }
        return serde_json::from_str(&line).map(Some).map_err(io::Error::other);
    }
}

pub fn reader<R: io::Read>(r: R) -> BufReader<R> {
    BufReader::new(r)
}

/// One end of a connection, shared by a reading thread and a writer.
#[derive(Clone)]
pub struct Shared(pub std::sync::Arc<Stream>);

impl io::Read for Shared {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        (&*self.0).read(buf)
    }
}
impl Write for Shared {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        (&*self.0).write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        (&*self.0).flush()
    }
}

impl Shared {
    pub fn new(stream: Stream) -> Self {
        Shared(std::sync::Arc::new(stream))
    }
}

// Single instance ------------------------------------------------------------

/// Holds an exclusive lock file for as long as it lives.
pub struct InstanceLock {
    _file: File,
}

/// Takes the lock named `name`, or returns `None` if another process holds it.
pub fn single_instance(name: &str) -> io::Result<Option<InstanceLock>> {
    std::fs::create_dir_all(local_dir())?;
    let file = File::options().create(true).truncate(false).write(true).open(local_dir().join(format!("{name}.lock")))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(InstanceLock { _file: file })),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_and_defaults() {
        let s = Settings::default();
        let text = toml::to_string_pretty(&s).unwrap();
        assert_eq!(Settings::parse(&text).unwrap(), s);
        let partial = Settings::parse("[speech]\ndebounce_ms = 130\n").unwrap();
        assert_eq!(partial.speech.debounce_ms, 125);
        assert_eq!(partial.hotkeys.screen_reader, "Ctrl+Alt+Shift+K");
        assert!(Settings::parse("speech = 3").is_err());
    }

    #[test]
    fn messages_are_single_lines() {
        let mut buf = Vec::new();
        send(&mut buf, &Request::Stage { key: EditKey::Param("cutoff".into()), value: 64 }).unwrap();
        assert_eq!(buf.iter().filter(|&&b| b == b'\n').count(), 1);
        let back: Request = receive(&mut reader(&buf[..])).unwrap().unwrap();
        assert_eq!(back, Request::Stage { key: EditKey::Param("cutoff".into()), value: 64 });
    }
}
