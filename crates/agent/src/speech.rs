//! The speech thread. Owns the Prism context and backend.
//!
//! - Ordinary messages use a trailing debounce (0 by default) and always
//!   interrupt whatever is being said.
//! - Errors play the error sound, skip the debounce and are never
//!   interrupted. While one is speaking, later errors queue in order and only
//!   the newest ordinary message is kept, to be spoken afterwards.
//! - Automatic is not decided once. The agent starts at logon, often before
//!   the screen reader, so while a better backend may still appear the thread
//!   keeps checking for one and switches to it quietly. If speaking fails it
//!   picks again, so quitting and restarting the screen reader recovers too.
//!   A named backend that failed at startup is waited for the same way.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use mfba_ipc::{BackendInfo, SpeechSettings};
use prismer::{Backend, BackendId, Error as PrismError, Features, Prism};
use tracing::{info, warn};

use crate::engine::Msg;

pub enum SpeechMsg {
    Say(String),
    Error(String),
    Stop,
    /// Apply settings (from the file or the Preferences dialog).
    Configure(SpeechSettings),
    /// Apply settings and speak a sample phrase.
    Preview(SpeechSettings),
    ListBackends,
    Quit,
}

pub const SAMPLE: &str = "This is how MicroFreak messages will sound.";

/// Error speech is considered finished after this long whatever the backend says.
const ERROR_MAX: Duration = Duration::from_secs(15);
const ESTIMATE_CAP: Duration = Duration::from_secs(5);

/// How often to look for a better backend: often while a screen reader may
/// still be loading after a (re)selection, then rarely.
const PROBE_FAST: Duration = Duration::from_secs(2);
const PROBE_SLOW: Duration = Duration::from_secs(15);
const PROBE_FAST_FOR: Duration = Duration::from_secs(180);
/// After a failed speak, the backend is chosen again at most this often.
const RESELECT_MIN: Duration = Duration::from_secs(2);

fn probe_interval(since_selection: Duration) -> Duration {
    if since_selection < PROBE_FAST_FOR { PROBE_FAST } else { PROBE_SLOW }
}

/// The backends Automatic would prefer over the current one, best first.
/// `candidates` pairs each id with its priority; `current` is the active
/// backend's priority, or `None` when nothing is active.
fn probe_order(candidates: &[(BackendId, i32)], current: Option<i32>) -> Vec<BackendId> {
    let mut better: Vec<(BackendId, i32)> =
        candidates.iter().copied().filter(|&(_, p)| current.is_none_or(|c| p > c)).collect();
    better.sort_by_key(|&(_, p)| std::cmp::Reverse(p));
    better.into_iter().map(|(id, _)| id).collect()
}

/// How the active backend was chosen, which decides whether to keep looking.
#[derive(Debug, Clone, PartialEq)]
enum Mode {
    /// The named backend is active; never switch on our own.
    Fixed,
    /// Automatic: switch up whenever a higher-priority backend can start.
    Automatic,
    /// The named backend failed and Automatic stands in until it can start.
    Waiting(String),
}

struct ActiveError {
    started: Instant,
    estimate_end: Instant,
}

struct Speaker<'p> {
    prism: &'p Prism,
    backend: Option<Backend<'p>>,
    backend_name: String,
    backend_id: Option<BackendId>,
    priority: Option<i32>,
    features: Features,
    settings: SpeechSettings,
    mode: Mode,
    selected_at: Instant,
    next_probe: Instant,
    reselect_after: Instant,
    debounce: Option<(String, Instant)>,
    held: Option<String>,
    errors: VecDeque<String>,
    active_error: Option<ActiveError>,
    events: Sender<Msg>,
}

fn init(backend: &Backend<'_>) -> Result<(), PrismError> {
    match backend.initialize() {
        Ok(()) | Err(PrismError::AlreadyInitialized) => Ok(()),
        Err(e) => Err(e),
    }
}

/// Speech engines only. Clipboard and the silent test backend are not speech.
fn is_speech(id: BackendId) -> bool {
    id != BackendId::NO_SPEECH && id != BackendId::CLIPBOARD && id != BackendId::INVALID
}

impl<'p> Speaker<'p> {
    fn supports(&self, f: Features) -> bool {
        self.features.contains(f)
    }

    fn report(&self) {
        let screen_reader = self.supports(Features::IS_SCREEN_READER);
        let _ = self.events.send(Msg::SpeechBackend { name: self.backend_name.clone(), screen_reader });
    }

    fn create(&self, name: &str) -> Result<Backend<'p>, PrismError> {
        let id = self.prism.backend_id_by_name(name)?;
        let backend = self.prism.create(id)?;
        init(&backend)?;
        Ok(backend)
    }

    /// Makes `backend` the active one and tells the engine.
    fn adopt(&mut self, backend: Option<Backend<'p>>) {
        self.backend = backend;
        match &self.backend {
            Some(b) => {
                self.backend_name = b.name();
                self.features = b.features();
                self.backend_id = self.prism.backend_id_by_name(&self.backend_name).ok();
                self.priority = self.backend_id.map(|id| self.prism.backend_priority(id));
                info!("speech backend {}", self.backend_name);
            }
            None => {
                self.backend_name = "none".into();
                self.features = Features(0);
                self.backend_id = None;
                self.priority = None;
            }
        }
        let now = Instant::now();
        self.selected_at = now;
        self.next_probe = now + probe_interval(Duration::ZERO);
        self.apply_parameters();
        self.report();
    }

    fn create_best(&self) -> Option<Backend<'p>> {
        match self.prism.create_best() {
            Ok(b) => Some(b),
            Err(e) => {
                warn!("no speech backend available: {e}");
                None
            }
        }
    }

    /// Creates the chosen backend, falling back to Automatic for this session.
    fn configure(&mut self, settings: SpeechSettings) {
        let changed = self.backend.is_none() || settings.backend != self.settings.backend;
        self.settings = settings;
        if !changed {
            self.apply_parameters();
            return;
        }
        self.backend = None;
        let wanted = self.settings.backend.clone();
        if wanted.is_empty() {
            self.mode = Mode::Automatic;
            let best = self.create_best();
            self.adopt(best);
            return;
        }
        match self.create(&wanted) {
            Ok(b) => {
                self.mode = Mode::Fixed;
                self.adopt(Some(b));
            }
            Err(e) => {
                warn!("speech backend {wanted} failed: {e}");
                self.mode = Mode::Waiting(wanted.clone());
                let best = self.create_best();
                self.adopt(best);
                let msg = format!("Speech backend {wanted} is not available. Using {}.", self.backend_name);
                self.error(msg);
            }
        }
    }

    /// Switches to a better backend if one can start now. Cheap when there is
    /// none: only backends ranked above the active one are tried, and a screen
    /// reader that is not running fails to start straight away.
    fn probe(&mut self) {
        let now = Instant::now();
        if self.mode == Mode::Fixed || now < self.next_probe {
            return;
        }
        self.next_probe = now + probe_interval(now - self.selected_at);
        match self.mode.clone() {
            Mode::Fixed => {}
            Mode::Waiting(name) => {
                if let Ok(b) = self.create(&name) {
                    info!("speech backend {name} is available now");
                    self.mode = Mode::Fixed;
                    self.adopt(Some(b));
                }
            }
            Mode::Automatic => {
                let candidates: Vec<(BackendId, i32)> = self
                    .prism
                    .backend_ids()
                    .into_iter()
                    .filter(|&id| is_speech(id) && Some(id) != self.backend_id)
                    .map(|id| (id, self.prism.backend_priority(id)))
                    .collect();
                for id in probe_order(&candidates, self.priority) {
                    let Ok(b) = self.prism.create(id) else { continue };
                    if b.features().contains(Features::REQUIRES_EXPLICIT_SELECTION) || init(&b).is_err() {
                        continue;
                    }
                    info!("better speech backend {} is available now", b.name());
                    // Drop the old backend before adopting, so its engine is
                    // released first.
                    self.backend = None;
                    self.adopt(Some(b));
                    break;
                }
            }
        }
    }

    /// After a failed speak, picks again unless the backend was named.
    /// Returns true when a different backend is now active.
    fn reselect(&mut self) -> bool {
        let now = Instant::now();
        if self.mode == Mode::Fixed || now < self.reselect_after {
            return false;
        }
        self.reselect_after = now + RESELECT_MIN;
        let before = self.backend_id;
        self.backend = None;
        let best = self.create_best();
        self.adopt(best);
        self.backend.is_some() && self.backend_id != before
    }

    fn apply_parameters(&self) {
        let Some(b) = &self.backend else { return };
        let s = &self.settings;
        if let Some(r) = s.rate
            && self.supports(Features::SET_RATE)
        {
            let _ = b.set_rate(r.clamp(0.0, 1.0));
        }
        if let Some(p) = s.pitch
            && self.supports(Features::SET_PITCH)
        {
            let _ = b.set_pitch(p.clamp(0.0, 1.0));
        }
        if let Some(v) = s.volume
            && self.supports(Features::SET_VOLUME)
        {
            let _ = b.set_volume(v.clamp(0.0, 1.0));
        }
        if !s.voice.is_empty()
            && self.supports(Features::SET_VOICE)
            && let Ok(voices) = b.voices()
            && let Some(v) = voices.iter().find(|v| v.name == s.voice)
        {
            let _ = b.set_voice(v.id);
        }
    }

    fn speak(&mut self, text: &str) {
        let Some(b) = &self.backend else { return };
        let Err(e) = b.speak(text, true) else { return };
        warn!("speak failed on {}: {e}", self.backend_name);
        if self.reselect()
            && let Some(b) = &self.backend
            && let Err(e) = b.speak(text, true)
        {
            warn!("speak failed on {}: {e}", self.backend_name);
        }
    }

    fn say(&mut self, text: String) {
        if self.active_error.is_some() {
            self.debounce = None;
            self.held = Some(text);
        } else if self.settings.debounce_ms == 0 {
            self.speak(&text);
        } else {
            self.debounce = Some((text, Instant::now() + Duration::from_millis(self.settings.debounce_ms as u64)));
        }
    }

    fn error(&mut self, text: String) {
        warn!("spoken error: {text}");
        if self.active_error.is_some() {
            self.errors.push_back(text);
            return;
        }
        if let Some((pending, _)) = self.debounce.take() {
            self.held = Some(pending);
        }
        self.start_error(text);
    }

    fn start_error(&mut self, text: String) {
        crate::sound::error();
        self.speak(&text);
        let rate = self.settings.rate.unwrap_or(0.5).clamp(0.0, 1.0);
        let chars_per_second = 10.0 + 20.0 * rate;
        let estimate = Duration::from_secs_f32((text.chars().count() as f32 / chars_per_second).max(0.8)).min(ESTIMATE_CAP);
        let now = Instant::now();
        self.active_error = Some(ActiveError { started: now, estimate_end: now + estimate });
    }

    fn stop(&mut self) {
        if let Some(b) = &self.backend {
            let _ = b.stop();
        }
        self.debounce = None;
        self.held = None;
        self.errors.clear();
        self.active_error = None;
    }

    fn error_finished(&self, e: &ActiveError) -> bool {
        let elapsed = e.started.elapsed();
        if elapsed >= ERROR_MAX {
            return true;
        }
        if self.supports(Features::IS_SPEAKING)
            && let Some(b) = &self.backend
        {
            // Give the backend a moment to start before trusting "not speaking".
            return elapsed > Duration::from_millis(250) && !b.is_speaking().unwrap_or(false);
        }
        Instant::now() >= e.estimate_end
    }

    fn service(&mut self) {
        self.probe();
        if let Some(e) = &self.active_error {
            if !self.error_finished(e) {
                return;
            }
            self.active_error = None;
            if let Some(next) = self.errors.pop_front() {
                self.start_error(next);
                return;
            }
            if let Some(held) = self.held.take() {
                self.speak(&held);
            }
        }
        if let Some((_, due)) = &self.debounce
            && Instant::now() >= *due
            && let Some((text, _)) = self.debounce.take()
        {
            self.speak(&text);
        }
    }

    fn wait(&self) -> Duration {
        if self.active_error.is_some() {
            return Duration::from_millis(20);
        }
        match &self.debounce {
            Some((_, due)) => due.saturating_duration_since(Instant::now()),
            None => Duration::from_millis(500),
        }
    }

    fn list(&self) -> Vec<BackendInfo> {
        let mut out = Vec::new();
        for id in self.prism.backend_ids() {
            if !is_speech(id) {
                continue;
            }
            let Ok(b) = self.prism.create(id) else { continue };
            if init(&b).is_err() {
                continue;
            }
            let f = b.features();
            if !f.contains(Features::SPEAK) {
                continue;
            }
            let voices = if f.contains(Features::GET_VOICE_NAME) && f.contains(Features::SET_VOICE) {
                b.voices().map(|v| v.into_iter().map(|v| v.name).collect()).unwrap_or_default()
            } else {
                Vec::new()
            };
            out.push(BackendInfo {
                name: b.name(),
                screen_reader: f.contains(Features::IS_SCREEN_READER),
                rate: f.contains(Features::SET_RATE),
                pitch: f.contains(Features::SET_PITCH),
                volume: f.contains(Features::SET_VOLUME),
                voices,
            });
        }
        out
    }
}

pub fn run(rx: Receiver<SpeechMsg>, events: Sender<Msg>) {
    let prism = match Prism::new() {
        Ok(p) => p,
        Err(e) => {
            warn!("prism failed to start: {e}");
            // Keep draining so senders never block; nothing can be spoken.
            let _ = events.send(Msg::SpeechBackend { name: "none".into(), screen_reader: false });
            while let Ok(m) = rx.recv() {
                if matches!(m, SpeechMsg::Quit) {
                    return;
                }
                if matches!(m, SpeechMsg::Error(_)) {
                    crate::sound::error();
                }
            }
            return;
        }
    };
    let mut s = Speaker {
        prism: &prism,
        backend: None,
        backend_name: String::new(),
        backend_id: None,
        priority: None,
        features: Features(0),
        settings: SpeechSettings::default(),
        mode: Mode::Automatic,
        selected_at: Instant::now(),
        next_probe: Instant::now(),
        reselect_after: Instant::now(),
        debounce: None,
        held: None,
        errors: VecDeque::new(),
        active_error: None,
        events,
    };
    loop {
        match rx.recv_timeout(s.wait()) {
            Ok(SpeechMsg::Say(t)) => s.say(t),
            Ok(SpeechMsg::Error(t)) => s.error(t),
            Ok(SpeechMsg::Stop) => s.stop(),
            Ok(SpeechMsg::Configure(c)) => s.configure(c),
            Ok(SpeechMsg::Preview(c)) => {
                s.configure(c);
                s.stop();
                s.speak(SAMPLE);
            }
            Ok(SpeechMsg::ListBackends) => {
                let list = s.list();
                let _ = s.events.send(Msg::Backends(list));
            }
            Ok(SpeechMsg::Quit) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
        s.service();
    }
    // Backends must drop before the context.
    s.backend = None;
}

#[cfg(test)]
mod tests {
    use super::*;

    const NVDA: (BackendId, i32) = (BackendId(1), 103);
    const JAWS: (BackendId, i32) = (BackendId(2), 100);
    const ONECORE: (BackendId, i32) = (BackendId(3), 98);
    const SAPI: (BackendId, i32) = (BackendId(4), 97);

    #[test]
    fn only_higher_priorities_are_tried_best_first() {
        let all = [SAPI, JAWS, NVDA];
        assert_eq!(probe_order(&all, Some(ONECORE.1)), vec![NVDA.0, JAWS.0]);
    }

    #[test]
    fn nothing_to_try_once_on_the_best() {
        assert!(probe_order(&[JAWS, ONECORE, SAPI], Some(NVDA.1)).is_empty());
    }

    #[test]
    fn equal_priority_is_not_an_upgrade() {
        let zoomtext = (BackendId(5), 100);
        assert_eq!(probe_order(&[zoomtext, NVDA], Some(JAWS.1)), vec![NVDA.0]);
    }

    #[test]
    fn with_no_backend_everything_is_tried() {
        assert_eq!(probe_order(&[SAPI, ONECORE, NVDA, JAWS], None), vec![NVDA.0, JAWS.0, ONECORE.0, SAPI.0]);
    }

    #[test]
    fn probing_is_fast_after_selection_then_slows() {
        assert_eq!(probe_interval(Duration::ZERO), PROBE_FAST);
        assert_eq!(probe_interval(PROBE_FAST_FOR - Duration::from_millis(1)), PROBE_FAST);
        assert_eq!(probe_interval(PROBE_FAST_FOR), PROBE_SLOW);
    }
}
