//! The polling and speech state machine of the companion (`matrix-focus.js`
//! plus `panel.js`, v0.6 to v0.9), driven by an explicit clock. Which
//! companion it follows depends on the firmware's features: see
//! [`Session::use_features`].
//!
//! The host feeds it incoming MIDI, commands and the current time, calls
//! [`Session::advance`] when [`Session::next_deadline`] passes, and drains
//! [`Output`]s. Timer order matches JavaScript: earliest deadline first, ties
//! in the order the timers were set.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::firmware::feature;
use crate::text::{self, Focus, SaveState, Words};
use crate::transfer::{self, PresetHeader};

pub const SETTLING_MS: u64 = 3000;
pub const REPLY_TIMEOUT_MS: u64 = 1800;
pub const TRAINING_TIMEOUT_MS: u64 = 1500;
/// A training control at rest this long is spoken again (`lessonRepeatMs`).
pub const LESSON_REPEAT_MS: u64 = 2000;
pub const POLL_INTERVAL_MS: u64 = 180;
const LIVE_POLLS_PER_SCAN: u32 = 4;
pub const SEND_SPACING_MS: u64 = 8;

/// The custom request opcode and its `MF` prefix.
pub const CUSTOM_OPCODE: u8 = 75;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Output {
    /// A complete SysEx message to send to the synth.
    Send(Vec<u8>),
    /// Text the companion put in its status live region.
    Speak(String),
    /// Text the companion put in its training lesson live region.
    Lesson(String),
    /// The synth's training state, from a training reply.
    Training(bool),
    /// The first missed matrix reply since the synth last answered.
    Waiting,
    /// Every missed matrix reply, with the number missed in a row.
    PollTimeout(u32),
    /// Matrix replies resumed after at least one miss.
    Resumed,
    /// A reply to selector 1 arrived: patched firmware is present.
    FirmwareSeen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    /// Read the stored synced division for CC 94 (LFO) or 92 (arp/seq).
    ReadRate(u8),
    /// Read both synced divisions.
    ReadRates,
    ReadTempo,
    ReadLfoHertz,
    ReadUtility,
    ToggleTraining,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Timer {
    SendNext,
    Rate,
    Panel(u8),
    Destination(u8),
    Poll,
    PollAgain,
    Head,
    Training,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MenuState {
    page: usize,
    item: usize,
    editing: bool,
    value: String,
}

struct PanelRequest {
    explicit: bool,
    refresh: bool,
    timer: u64,
}

/// Sends and receives on behalf of one connection. Create it when the ports
/// open and call [`Session::start`].
pub struct Session {
    now: u64,
    next_id: u64,
    timers: BTreeMap<(u64, u64), Timer>,
    timer_at: HashMap<u64, u64>,
    out: Vec<Output>,
    serial: u8,
    active: bool,

    outbox: Vec<u8>,
    polls_per_scan: u32,
    next_mode: usize,
    send_timer: Option<u64>,
    modes: HashMap<u32, u32>,
    parameter_messages: Vec<String>,
    fenced_messages: Vec<String>,
    quiet_until: u64,
    training: bool,
    training_request: u8,
    training_timer: Option<u64>,
    /// The last training lesson received, spoken or not, and when.
    last_lesson: Option<String>,
    last_lesson_at: u64,
    pub replies: u32,
    pub changes: u32,
    pending_panel: HashMap<u8, PanelRequest>,
    last_values: HashMap<u8, u32>,
    read_rates: HashSet<u8>,
    last_rates: HashMap<u8, usize>,
    rate_timer: Option<u64>,
    /// Patch 0.9 on: selectors 32 and 33 instead of selector 2.
    rate_selectors: bool,
    rate_replies: HashMap<u8, usize>,
    /// Patch 0.9 on: selector 31 also reports saving and pop-ups.
    save_text: bool,
    popup: Option<String>,
    save_state: Option<SaveState>,
    // Only the latest selection may speak. Keep older reads identifiable
    // until they return so the agent doesn't mistake them for MCC traffic.
    destination: Option<u16>,
    destination_reads: HashMap<u8, (u16, u64)>,
    speak_destination: Option<u8>,
    introduce_save: bool,
    /// A pop-up was read since the last save-screen reading.
    save_popup: bool,
    poll_timer: Option<u64>,
    head_timer: Option<u64>,
    head_pending: bool,
    preview_pending: bool,
    slot: Option<u32>,
    name_words: Option<[Option<u32>; 7]>,
    /// Patch 1.0 on: selector 34 reports the current sample slot.
    sample_selector: bool,
    sample_slot: Option<u32>,
    /// A changed sample slot not yet spoken.
    sample_announce: Option<u32>,
    /// Names by slot from the agent's sample directory read; `None` until
    /// read, and a missing slot is empty.
    sample_names: Option<HashMap<u32, String>>,
    menu_open: bool,
    menu_message: Option<String>,
    /// 4 before patch 0.8, 31 (item, editing state and value text) from 0.8.
    utility_selector: u8,
    menu_state: Option<MenuState>,
    icon_serial: Option<u32>,
    awaiting: bool,
    waiting_for_focus: bool,
    misses: u32,
    previous: Option<Focus>,
}

impl Session {
    /// Poll focus between panel scans in the native agent.
    pub fn live(now: u64, serial: u8) -> Self {
        Self { polls_per_scan: LIVE_POLLS_PER_SCAN, ..Self::new(now, serial) }
    }

    /// `serial` continues the packet counter of an earlier session.
    pub fn new(now: u64, serial: u8) -> Self {
        Self {
            now,
            next_id: 0,
            timers: BTreeMap::new(),
            timer_at: HashMap::new(),
            out: Vec::new(),
            serial,
            active: false,
            outbox: Vec::new(),
            polls_per_scan: 1,
            next_mode: 0,
            send_timer: None,
            modes: HashMap::new(),
            parameter_messages: Vec::new(),
            fenced_messages: Vec::new(),
            quiet_until: 0,
            training: false,
            training_request: 0,
            training_timer: None,
            last_lesson: None,
            last_lesson_at: 0,
            replies: 0,
            changes: 0,
            pending_panel: HashMap::new(),
            last_values: HashMap::new(),
            read_rates: HashSet::new(),
            last_rates: HashMap::new(),
            rate_timer: None,
            rate_selectors: false,
            rate_replies: HashMap::new(),
            save_text: false,
            popup: None,
            save_state: None,
            destination: None,
            destination_reads: HashMap::new(),
            speak_destination: None,
            introduce_save: false,
            save_popup: false,
            poll_timer: None,
            head_timer: None,
            head_pending: false,
            preview_pending: false,
            slot: None,
            name_words: None,
            sample_selector: false,
            sample_slot: None,
            sample_announce: None,
            sample_names: None,
            menu_open: false,
            menu_message: None,
            utility_selector: 4,
            menu_state: None,
            icon_serial: None,
            awaiting: false,
            waiting_for_focus: false,
            misses: 0,
            previous: None,
        }
    }

    pub fn serial(&self) -> u8 {
        self.serial
    }
    pub fn training(&self) -> bool {
        self.training
    }
    pub fn is_active(&self) -> bool {
        self.active
    }
    pub fn previous_focus(&self) -> Option<Focus> {
        self.previous
    }

    /// Reads Utility through selector 31 (patch 0.8 on, feature bit 9) or the
    /// older selector 4. Call when the firmware version is known.
    pub fn use_utility_text(&mut self, on: bool) {
        let selector = if on { 31 } else { 4 };
        if selector == self.utility_selector {
            return;
        }
        let old = std::mem::replace(&mut self.utility_selector, selector);
        if let Some(request) = self.pending_panel.remove(&old) {
            self.clear(Some(request.timer));
        }
        self.outbox.retain(|&s| s != old);
    }

    /// Follows the companion that matches the firmware's feature bitmap:
    /// Utility through selector 31, the synced rates through selectors 32
    /// and 33, and save screens and pop-ups. Call when the version is known.
    pub fn use_features(&mut self, features: u32) {
        self.use_utility_text(features & feature::UTILITY_TEXT != 0);
        self.use_rate_selectors(features & feature::RATE_SELECTORS != 0);
        self.save_text = features & feature::SAVE_TEXT != 0;
        self.sample_selector = features & feature::SAMPLE_SLOT != 0;
        if !self.sample_selector {
            self.sample_slot = None;
            self.sample_announce = None;
            self.outbox.retain(|&s| s != 34);
        }
        if !self.save_text {
            self.cancel_destination();
            self.popup = None;
            self.save_state = None;
            self.save_popup = false;
        }
    }

    /// Reads the synced rates through selectors 32 and 33 (patch 0.9 on) or
    /// the older selector 2.
    pub fn use_rate_selectors(&mut self, on: bool) {
        if on == self.rate_selectors {
            return;
        }
        self.rate_selectors = on;
        let old = self.rate_timer.take();
        self.clear(old);
        self.rate_replies.clear();
        self.outbox.retain(|&s| s != 2 && s != 32 && s != 33);
    }

    /// Sample names by directory slot (from 0), for speaking the current
    /// sample. Slots left out are empty.
    pub fn set_sample_names(&mut self, names: HashMap<u32, String>) {
        self.sample_names = Some(names);
    }

    /// The oscillator plays samples: Sample or one of the three Grains
    /// engines (stock enumeration indexes 19 to 22).
    fn sample_engine(&self) -> bool {
        self.modes.get(&0).is_some_and(|e| (19..=22).contains(e))
    }

    fn sample_name(&self, slot: u32) -> String {
        match self.sample_names.as_ref().map(|n| n.get(&slot)) {
            None => format!("{}", slot + 1),
            Some(None) => format!("{}, empty", slot + 1),
            Some(Some(name)) => format!("{}, {}", slot + 1, name),
        }
    }

    /// The changed sample, when it should be spoken.
    fn take_sample_message(&mut self) -> Option<String> {
        let slot = self.sample_announce.take()?;
        (self.sample_engine() && !self.training).then(|| format!("{}.", self.sample_name(slot)))
    }

    /// Selector 34. A change is spoken after the next preset head reply, or
    /// with the preset name when a preset is loading.
    fn receive_sample(&mut self, slot: u32) {
        if !self.sample_selector {
            return;
        }
        let previous = self.sample_slot.replace(slot);
        if previous.is_some_and(|p| p != slot) {
            self.sample_announce = Some(slot);
            self.preset_head();
        }
    }

    pub fn drain(&mut self) -> Vec<Output> {
        std::mem::take(&mut self.out)
    }

    /// Builds a SysEx request with the shared serial counter.
    pub fn packet(&mut self, op: u8, payload: &[u8]) -> Vec<u8> {
        let mut p = vec![240, 0, 32, 107, 7, 1, self.serial & 127, payload.len() as u8, op];
        self.serial = self.serial.wrapping_add(1) & 127;
        p.extend_from_slice(payload);
        p.push(247);
        p
    }

    // Timers ---------------------------------------------------------------

    fn set_timer(&mut self, delay: u64, timer: Timer) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        let at = self.now + delay;
        self.timers.insert((at, id), timer);
        self.timer_at.insert(id, at);
        id
    }

    fn clear(&mut self, id: Option<u64>) {
        if let Some(id) = id
            && let Some(at) = self.timer_at.remove(&id)
        {
            self.timers.remove(&(at, id));
        }
    }

    pub fn next_deadline(&self) -> Option<u64> {
        self.timers.keys().next().map(|(at, _)| *at)
    }

    /// Runs every timer due by `now`, then sets the clock to `now`.
    pub fn advance(&mut self, now: u64) {
        while let Some((&(at, id), &timer)) = self.timers.iter().next() {
            if at > now {
                break;
            }
            self.timers.remove(&(at, id));
            self.timer_at.remove(&id);
            self.now = at;
            self.fire(timer);
        }
        self.now = self.now.max(now);
    }

    fn fire(&mut self, timer: Timer) {
        match timer {
            Timer::SendNext => self.send_next(),
            Timer::Destination(serial) => {
                if let Some((slot, _)) = self.destination_reads.remove(&serial)
                    && self.speak_destination == Some(serial)
                {
                    self.speak_destination = None;
                    self.announce_destination(slot, "contents unavailable");
                }
            }
            Timer::Rate => {
                self.rate_timer = None;
                self.request_rates(None);
            }
            Timer::Panel(selector) => {
                if let Some(request) = self.pending_panel.remove(&selector) {
                    self.request_panel(selector, request.explicit);
                }
            }
            Timer::Poll => {
                self.misses += 1;
                if !self.waiting_for_focus {
                    self.out.push(Output::Waiting);
                }
                self.out.push(Output::PollTimeout(self.misses));
                self.waiting_for_focus = true;
                self.poll();
            }
            Timer::PollAgain => self.poll(),
            Timer::Head => {
                self.head_pending = false;
                self.fenced_messages.clear();
                self.parameter_messages.clear();
                self.preset_head();
            }
            Timer::Training => {
                if self.active {
                    self.training_command(7);
                }
            }
        }
    }

    // Lifecycle --------------------------------------------------------------

    pub fn start(&mut self, now: u64) {
        self.now = self.now.max(now);
        self.active = true;
        self.poll();
    }

    /// Stops polling. Returns the packet that releases training, which must be
    /// sent directly if present.
    pub fn stop(&mut self, now: u64) -> Option<Vec<u8>> {
        self.now = self.now.max(now);
        if !self.active {
            return None;
        }
        self.active = false;
        let release = (self.training || self.training_request == 8).then(|| self.packet(CUSTOM_OPCODE, &[77, 70, 9]));
        self.timers.clear();
        self.timer_at.clear();
        self.outbox.clear();
        self.cancel_destination();
        self.destination_reads.clear();
        self.send_timer = None;
        self.pending_panel.clear();
        release
    }

    fn poll(&mut self) {
        if !self.active {
            return;
        }
        self.awaiting = true;
        self.poll_timer = Some(self.set_timer(REPLY_TIMEOUT_MS, Timer::Poll));
        self.send_selector(1);
    }

    pub fn send_selector(&mut self, selector: u8) {
        if !self.active {
            return;
        }
        if !self.outbox.contains(&selector) {
            // Keep the normal send spacing, but don't make cursor reads,
            // training toggles or explicit panel reads wait for a scan.
            let urgent = matches!(selector, 1 | 8 | 9 | 11 | 31)
                || self.pending_panel.get(&selector).is_some_and(|p| p.explicit);
            if self.polls_per_scan > 1 && urgent {
                self.outbox.insert(0, selector);
            } else {
                self.outbox.push(selector);
            }
        }
        if self.send_timer.is_some() {
            return;
        }
        self.send_next();
    }

    fn send_next(&mut self) {
        self.send_timer = None;
        if !self.active {
            return;
        }
        let packet = if let Some(slot) = self.destination.take() {
            let serial = self.serial;
            let timer = self.set_timer(500, Timer::Destination(serial));
            self.destination_reads.insert(serial, (slot, timer));
            self.speak_destination = Some(serial);
            self.packet(transfer::OP_READ, &[(slot >> 7) as u8, (slot & 127) as u8, 0])
        } else if !self.outbox.is_empty() {
            let next = self.outbox.remove(0);
            self.packet(CUSTOM_OPCODE, &[77, 70, next])
        } else {
            return;
        };
        self.out.push(Output::Send(packet));
        self.send_timer = Some(self.set_timer(SEND_SPACING_MS, Timer::SendNext));
    }

    // Commands -------------------------------------------------------------

    pub fn command(&mut self, now: u64, command: Command) {
        self.advance(now);
        if !self.active {
            return;
        }
        match command {
            Command::ReadRate(cc) => self.request_rates(Some(cc)),
            Command::ReadRates => {
                self.read_rates.insert(94);
                self.request_rates(Some(92));
            }
            Command::ReadTempo => self.request_panel(3, true),
            Command::ReadLfoHertz => self.request_panel(5, true),
            Command::ReadUtility => self.request_panel(self.utility_selector, true),
            Command::ToggleTraining => {
                if self.training_request == 8 || self.training_request == 9 {
                    return;
                }
                self.training_command(if self.training { 9 } else { 8 });
            }
        }
    }

    pub fn training_command(&mut self, selector: u8) {
        let old = self.training_timer.take();
        self.clear(old);
        self.training_request = selector;
        self.training_timer = Some(self.set_timer(TRAINING_TIMEOUT_MS, Timer::Training));
        self.send_selector(selector);
    }

    fn request_rates(&mut self, cc: Option<u8>) {
        if let Some(cc) = cc {
            self.read_rates.insert(cc);
        }
        if self.rate_timer.is_some() {
            return;
        }
        self.rate_timer = Some(self.set_timer(REPLY_TIMEOUT_MS, Timer::Rate));
        if self.rate_selectors {
            self.rate_replies.clear();
            self.send_selector(32);
            self.send_selector(33);
        } else {
            self.send_selector(2);
        }
    }

    /// Selectors 32 (LFO) and 33 (arp or sequencer) reply like the mode
    /// selectors, tag 56 with table index 14 and 15, carrying the raw index.
    fn receive_rate(&mut self, index: u32, amount: u32) {
        if self.rate_timer.is_none() {
            return;
        }
        let cc = if index == 14 { 94 } else { 92 };
        let signed = if amount >= 32768 { amount as i64 - 65536 } else { amount as i64 };
        let last = if cc == 94 { 12 } else { 10 };
        self.rate_replies.insert(cc, signed.clamp(0, last) as usize);
        if self.rate_replies.len() < 2 {
            return;
        }
        let old = self.rate_timer.take();
        self.clear(old);
        let mut messages = Vec::new();
        for cc in text::RATE_CCS {
            let division = self.rate_replies[&cc];
            let changed = self.last_rates.get(&cc).is_some_and(|&last| last != division);
            if self.read_rates.contains(&cc) || changed {
                messages.push(format!("{}, {}.", text::rate_name(cc), text::rate_division(cc, division).unwrap_or("")));
            }
            self.last_rates.insert(cc, division);
        }
        self.read_rates.clear();
        if !messages.is_empty() {
            self.parameter_speech(messages.join(" "));
        }
    }

    fn request_panel(&mut self, selector: u8, explicit: bool) {
        if let Some(pending) = self.pending_panel.get_mut(&selector) {
            pending.explicit |= explicit;
            if explicit && (selector == 3 || selector == 5) {
                pending.refresh = true;
            }
            return;
        }
        let timer = self.set_timer(REPLY_TIMEOUT_MS, Timer::Panel(selector));
        self.pending_panel.insert(selector, PanelRequest { explicit, refresh: false, timer });
        self.send_selector(selector);
    }

    // Speech ---------------------------------------------------------------

    fn status(&mut self, message: String) {
        self.out.push(Output::Speak(message));
    }

    fn parameter_speech(&mut self, message: String) {
        if self.now < self.quiet_until || self.training {
            return;
        }
        self.parameter_messages.push(message);
        self.preset_head();
    }

    pub fn preset_head(&mut self) {
        if self.head_pending {
            return;
        }
        self.head_pending = true;
        self.fenced_messages = std::mem::take(&mut self.parameter_messages);
        self.head_timer = Some(self.set_timer(REPLY_TIMEOUT_MS, Timer::Head));
        self.send_selector(11);
    }

    fn check_preset_and_training(&mut self) {
        self.preset_head();
        if self.training_request == 0 {
            self.training_command(10);
        }
    }

    // Incoming -------------------------------------------------------------

    pub fn midi(&mut self, now: u64, data: &[u8]) {
        self.advance(now);
        if !self.active {
            return;
        }
        if data.len() == 2 && data[0] & 0xf0 == 0xc0 {
            self.quiet_until = self.now + SETTLING_MS;
            self.parameter_messages.clear();
            self.fenced_messages.clear();
            self.preview_pending = true;
            self.preset_head();
            return;
        }
        if data.len() == 3 && data[0] & 0xf0 == 0xb0 {
            if let Some(message) = self.panel_change(data[1], data[2]) {
                self.parameter_speech(message);
            }
            return;
        }
        let words = text::decode_words(data);
        if self.receive_state(words)
            || self.receive_training(words)
            || (self.utility_selector == 31 && self.receive_menu(data))
            || self.receive_panel(words)
            || (!self.rate_selectors && self.receive_rates(data))
            || !self.awaiting
        {
            return;
        }
        let Some(current) = text::decode_focus(data) else { return };
        let old = self.poll_timer.take();
        self.clear(old);
        self.awaiting = false;
        self.misses = 0;
        if self.waiting_for_focus {
            self.out.push(Output::Resumed);
        }
        self.waiting_for_focus = false;
        let previous = self.previous.replace(current);
        self.replies += 1;
        if self.replies == 1 {
            self.out.push(Output::FirmwareSeen);
        }
        let scan = (self.replies - 1).is_multiple_of(self.polls_per_scan);
        if self.polls_per_scan == 1 {
            // Preserve the original companion's request order for replay.
            self.check_preset_and_training();
        }
        let message = text::describe(&current, previous.as_ref());
        if !message.is_empty() {
            if previous.is_some() {
                self.changes += 1;
            }
            self.parameter_speech(message);
        }
        let interval = POLL_INTERVAL_MS / u64::from(self.polls_per_scan);
        self.poll_timer = Some(self.set_timer(interval, Timer::PollAgain));
        // While editing, spend three of the four background mode reads
        // on menu feedback. Slot browsing uses alternate ticks to leave
        // room for a header read per changed destination (two per scan).
        let editing = self.polls_per_scan > 1 && self.utility_selector == 31
            && (self.save_state.is_some() || self.menu_open);
        let browsing = self.save_state.as_ref().is_some_and(|s| s.step == 1);
        if editing && (!browsing || self.replies % 2 == 1) {
            self.request_panel(31, false);
        }
        if !scan {
            return;
        }
        // In live sessions parameter_speech has already requested a check
        // covering this change. An unchanged matrix still needs preset scans.
        if self.polls_per_scan > 1 {
            self.check_preset_and_training();
        }
        self.request_rates(None);
        let count = text::MODE_CONTROLS.len();
        if self.replies == 1 {
            for i in 0..count {
                self.send_selector(18 + i as u8);
            }
        } else {
            for _ in 0..if editing { 1 } else { 4 } {
                self.send_selector(18 + self.next_mode as u8);
                self.next_mode = (self.next_mode + 1) % count;
            }
        }
        if self.sample_selector {
            self.send_selector(34);
        }
        for selector in [self.utility_selector, 6, 3, 5] {
            if self.active {
                self.request_panel(selector, false);
            }
        }
    }

    fn panel_change(&mut self, cc: u8, value: u8) -> Option<String> {
        if cc == 9 {
            return Some(match text::engine(value) {
                Some(name) => format!("Oscillator, {name}."),
                None => format!("Oscillator, unrecognized type, MIDI value {value}."),
            });
        }
        if cc == 91 {
            self.request_panel(3, true);
        }
        if cc == 93 {
            self.request_panel(5, true);
        }
        if text::RATE_CCS.contains(&cc) {
            self.request_rates(Some(cc));
        }
        None
    }

    fn receive_rates(&mut self, d: &[u8]) -> bool {
        if self.rate_timer.is_none()
            || d.len() != 15
            || d[..6] != [240, 0, 32, 107, 7, 127]
            || d[7] != 5
            || d[8] != 75
            || d[9] != 0
            || d[10] != 0
            || d[11] != 63
            || d[12] > 10
            || d[13] > 12
            || d[14] != 247
        {
            return false;
        }
        let old = self.rate_timer.take();
        self.clear(old);
        let mut messages = Vec::new();
        for cc in text::RATE_CCS {
            let index = if cc == 94 { d[13] } else { d[12] } as usize;
            let changed = self.last_rates.get(&cc).is_some_and(|&last| last != index);
            if self.read_rates.contains(&cc) || changed {
                messages.push(format!("{}, {}.", text::rate_name(cc), text::rate_division(cc, index).unwrap_or("")));
            }
            self.last_rates.insert(cc, index);
        }
        self.read_rates.clear();
        if !messages.is_empty() {
            self.parameter_speech(messages.join(" "));
        }
        true
    }

    fn touched_icons(&mut self, address: u32, amount: u32) -> String {
        let history = ((address >> 6) << 16) | amount;
        let serial = history >> 20;
        let previous = self.icon_serial.replace(serial);
        let Some(previous) = previous else { return String::new() };
        let count = serial.wrapping_sub(previous) & 63;
        let mut labels = Vec::new();
        if count > 4 {
            labels.push("Earlier touches missed");
        }
        for i in (0..count.min(4)).rev() {
            let code = (history >> (5 * i)) & 31;
            labels.push(text::ICON_NAMES.get(code as usize).copied().unwrap_or("Unrecognized icon"));
        }
        if labels.is_empty() { String::new() } else { labels.join(". ") + "." }
    }

    fn receive_panel(&mut self, words: Option<Words>) -> bool {
        let Some(Words { address, amount }) = words else { return false };
        let selector = match address & 63 {
            62 => 3,
            61 => 4,
            60 => 5,
            59 => 6,
            _ => return false,
        };
        let Some(request) = self.pending_panel.remove(&selector) else { return false };
        self.clear(Some(request.timer));
        let mut message = String::new();
        if selector == 3 || selector == 5 {
            let previous = self.last_values.insert(selector, amount);
            if request.explicit || (previous.is_some_and(|p| p != amount) && address != 126) {
                message = if selector == 3 {
                    format!("Tempo, {} BPM.", text::js_decimal(amount, 10))
                } else {
                    format!("LFO, {} hertz.", text::js_decimal(amount, 100))
                };
            }
            if request.refresh {
                self.request_panel(selector, false);
            }
        } else if selector == 6 {
            message = self.touched_icons(address, amount);
        } else {
            let page = (address >> 6) & 31;
            let item = address >> 12;
            if address == 61 {
                if request.explicit || self.menu_open {
                    message = "Utility menu closed.".into();
                }
            } else {
                let label = (page as usize)
                    .checked_sub(1)
                    .and_then(|p| text::MENU_PAGES.get(p))
                    .and_then(|items| items.get(item as usize))
                    .copied()
                    .unwrap_or("Unrecognized item");
                message = label.to_owned();
                if page == 2 && item == 2 {
                    let volume = if amount >= 32768 { amount as i32 - 65536 } else { amount as i32 };
                    message += &format!(", {volume} decibels");
                }
                message += if address & 2048 != 0 { ", editing." } else { "." };
                if !request.explicit && self.menu_message.as_deref() == Some(message.as_str()) {
                    return true;
                }
            }
            self.menu_open = address != 61;
            self.menu_message = Some(message.clone());
        }
        if !message.is_empty() {
            if (selector == 4 && request.explicit) || selector == 6 {
                self.status(message);
            } else {
                self.parameter_speech(message);
            }
        }
        true
    }

    fn cancel_destination(&mut self) {
        self.destination = None;
        self.speak_destination = None;
    }

    fn announce_destination(&mut self, slot: u16, contents: &str) {
        let prefix = if self.introduce_save { "Save preset, slot" } else { "Slot" };
        self.status(format!("{prefix} {}, {contents}.", slot + 1));
    }

    /// Claim only our own header replies before the agent checks for
    /// other programs' transfers. A blank name alone never means empty.
    pub fn receive_destination(&mut self, now: u64, data: &[u8]) -> bool {
        let Some((serial, transfer::OP_HEADER, payload)) = transfer::transfer_reply(data) else { return false };
        let Some(&(slot, timer)) = self.destination_reads.get(&serial) else { return false };
        let Some(header) = PresetHeader::from_reply(payload) else { return false };
        if header.slot != slot {
            return false;
        }
        self.advance(now);
        self.destination_reads.remove(&serial);
        self.clear(Some(timer));
        if self.speak_destination == Some(serial) {
            self.speak_destination = None;
            let contents = if header.empty {
                "empty"
            } else if header.name.trim().is_empty() {
                "unnamed preset"
            } else {
                header.name.trim()
            };
            self.announce_destination(slot, contents);
        }
        true
    }

    fn receive_menu(&mut self, data: &[u8]) -> bool {
        let Some(reply) = text::decode_menu_text(data) else { return false };
        let Some(request) = self.pending_panel.remove(&31) else { return true };
        self.clear(Some(request.timer));
        let address = reply.address;
        let open = address & 128 != 0;
        let editing = address & 64 != 0;
        if self.save_text {
            if !open && editing {
                self.cancel_destination();
                // A pop-up message. Utility and save state stay as they were underneath.
                let repeat = self.popup.as_deref() == Some(reply.text.as_str());
                self.popup = Some(reply.text.clone());
                if self.save_state.is_some() {
                    self.save_popup = true;
                }
                if request.explicit || !repeat {
                    self.status(text::spoken_message(&reply.text));
                }
                return true;
            }
            self.popup = None;
            let step = if open { 0 } else { (address >> 8) & 3 };
            if step != 0 {
                // Saving: spoken directly, since the preset head is busy while
                // the destination slot differs from the loaded preset.
                let state = SaveState {
                    step,
                    slot: reply.amount & 511,
                    category: reply.amount >> 9,
                    cursor: (address >> 10) as usize,
                    name: reply.text,
                };
                let previous = self.save_state.as_ref();
                self.save_popup = false;
                self.menu_open = false;
                self.menu_state = None;
                if step == 1 && self.polls_per_scan > 1 {
                    let introduce = request.explicit || previous.is_none_or(|p| p.step != 1);
                    let slot = state.slot as u16;
                    if !introduce && previous.is_some_and(|p| p.slot == state.slot) {
                        return true;
                    }
                    self.cancel_destination();
                    self.introduce_save = introduce;
                    self.destination = Some(slot);
                    if self.send_timer.is_none() {
                        self.send_next();
                    }
                } else {
                    let message = text::describe_save(&state, previous, request.explicit);
                    self.cancel_destination();
                    if !message.is_empty() {
                        self.status(message);
                    }
                }
                self.save_state = Some(state);
                return true;
            }
            self.cancel_destination();
            if let Some(state) = self.save_state.take()
                && !self.save_popup
            {
                // The stock firmware's save messages expire within one UI
                // tick (the message setter does not restart the page timer),
                // so polling rarely sees them. The name step is left only by
                // Save, which saves; the slot and category steps are left
                // only by cancelling. The text stands in for the message, so
                // catching it next is not spoken again.
                let outcome = if state.step == 3 { "Preset saved" } else { "Save cancelled" };
                self.popup = Some(outcome.into());
                self.status(text::spoken_message(outcome));
            }
            self.save_popup = false;
        }
        let mut message = String::new();
        if !open {
            if request.explicit || self.menu_open {
                message = "Utility menu closed.".into();
            }
            self.menu_open = false;
            self.menu_state = None;
        } else {
            let page = text::MENU_TABLES.iter().position(|&t| t == reply.amount).map_or(0, |p| p + 1);
            let item = (address >> 8) as usize;
            let label = page
                .checked_sub(1)
                .and_then(|p| text::MENU_PAGES[p].get(item))
                .copied()
                .unwrap_or("Unrecognized item");
            let value = if reply.text.trim().is_empty() { String::new() } else { text::spoken_value(&reply.text, page, item) };
            let state = MenuState { page, item, editing, value: value.clone() };
            let previous = self.menu_state.replace(state);
            self.menu_open = true;
            let same = previous.as_ref().is_some_and(|p| p.page == page && p.item == item);
            if !request.explicit && same && previous.as_ref().is_some_and(|p| p.editing == editing) {
                // Turning through values speaks only the new value.
                if previous.is_some_and(|p| p.value != value) && !value.is_empty() {
                    message = format!("{value}.");
                }
            } else {
                message = format!(
                    "{label}{}{}",
                    if value.is_empty() { String::new() } else { format!(", {value}") },
                    if editing { ", editing." } else { "." }
                );
            }
        }
        if !message.is_empty() {
            if request.explicit {
                self.status(message);
            } else {
                self.parameter_speech(message);
            }
        }
        true
    }

    fn receive_training(&mut self, words: Option<Words>) -> bool {
        let Some(Words { address, amount }) = words else { return false };
        if address & 63 != 58 {
            return false;
        }
        let selector = 7 + (address >> 6);
        if selector != self.training_request as u32 {
            return true;
        }
        let old = self.training_timer.take();
        self.clear(old);
        self.training_request = 0;
        let previous = self.training;
        self.training = amount & 0x8000 != 0;
        self.out.push(Output::Training(self.training));
        if selector == 8 || selector == 9 || previous != self.training {
            self.last_lesson = None;
            self.out.push(Output::Lesson(
                if self.training {
                    "Training on. Tap Shift twice to leave."
                } else if selector == 8 {
                    "Release the held controls and try Training mode again."
                } else {
                    "Training off."
                }
                .into(),
            ));
        }
        if amount & 0x4000 != 0 {
            let code = amount & 0x3fff;
            if code == 0x3fff {
                // The synth's event queue overflowed, normally during a long
                // sweep of one control. Silent at the user's request.
            } else if code & 0x2000 != 0 {
                self.mode_result(code & 255, (code >> 8) & 15, true);
            } else if self.training {
                // Speak a control once while it keeps moving: the same lesson
                // again is dropped until another lesson comes or the control
                // rests for a moment.
                let engine = self.modes.get(&0).copied();
                let lesson = text::lesson_text(code, engine);
                let moving = self.last_lesson.as_deref() == Some(lesson.as_str())
                    && self.now - self.last_lesson_at < LESSON_REPEAT_MS;
                self.last_lesson = Some(lesson.clone());
                self.last_lesson_at = self.now;
                if !moving {
                    self.out.push(Output::Lesson(lesson));
                }
            }
            self.training_command(10);
        } else if selector == 8 && self.training {
            self.training_command(10);
        }
        true
    }

    fn mode_result(&mut self, id: u32, value: u32, pressed: bool) {
        let previous = self.modes.insert(id, value);
        let Some(labels) = text::mode_labels(id) else { return };
        if !pressed && (previous == Some(value) || previous.is_none()) {
            return;
        }
        if id == 33 && self.modes.get(&32).is_some_and(|&m| m >= 2) {
            if pressed {
                self.parameter_speech("Sequencer modulation track selection.".into());
            }
            return;
        }
        let label = labels.get(value as usize + 1).map(|s| s.to_string()).unwrap_or_else(|| format!("state {value}"));
        self.parameter_speech(format!("{}, {}.", labels[0], label));
    }

    fn receive_state(&mut self, words: Option<Words>) -> bool {
        let Some(Words { address, amount }) = words else { return false };
        let tag = address & 63;
        if tag == 56 {
            let index = address >> 6;
            if self.rate_selectors && (index == 14 || index == 15) {
                self.receive_rate(index, amount);
            } else if index == 16 {
                self.receive_sample(amount);
            } else if let Some(&id) = text::MODE_CONTROLS.get(index as usize) {
                self.mode_result(id, amount, false);
            }
            return true;
        }
        if !(48..=54).contains(&tag) {
            return false;
        }
        let slot = (address >> 6) & 511;
        let busy = address & 0x8000 != 0;
        if tag == 48 {
            if !self.head_pending {
                return true;
            }
            self.head_pending = false;
            let old = self.head_timer.take();
            self.clear(old);
            let changed = self.slot != Some(slot);
            if changed || busy || self.preview_pending {
                self.quiet_until = self.now + SETTLING_MS;
                self.parameter_messages.clear();
                self.fenced_messages.clear();
            }
            self.preview_pending = busy;
            if !busy && changed {
                self.slot = Some(slot);
                self.name_words = Some([None; 7]);
                if self.sample_selector {
                    // Engine and sample, read before the rest of the name
                    // arrives, so the name can carry the sample.
                    self.send_selector(29);
                    self.send_selector(34);
                }
            }
            if !busy && let Some(words) = self.name_words.as_mut() {
                words[0] = Some(amount);
                let missing: Vec<u8> = (1..7).filter(|&i| words[i].is_none()).map(|i| 11 + i as u8).collect();
                for selector in missing {
                    self.send_selector(selector);
                }
            }
            if !busy
                && !self.preview_pending
                && self.name_words.is_none()
                && let Some(message) = self.take_sample_message()
            {
                if self.now >= self.quiet_until {
                    self.fenced_messages.push(message);
                } else {
                    // Settling after a preset whose name is already spoken.
                    self.status(message);
                }
            }
            if !busy && self.now >= self.quiet_until && !self.training && !self.fenced_messages.is_empty() {
                let joined = self.fenced_messages.join(" ");
                self.status(joined);
            }
            if !self.parameter_messages.is_empty() {
                self.preset_head();
            }
        } else if !busy && !self.preview_pending && self.slot == Some(slot) {
            let Some(words) = self.name_words.as_mut() else { return true };
            words[(tag - 48) as usize] = Some(amount);
            if words.iter().all(Option::is_some) {
                let bytes: Vec<u8> = words.iter().flat_map(|w| {
                    let w = w.unwrap_or(0);
                    [(w & 255) as u8, (w >> 8) as u8]
                }).collect();
                let raw: String = bytes.iter().map(|&b| b as char).collect();
                let first = raw.split('\0').next().unwrap_or("");
                let cleaned: String = first.chars().map(|c| if (' '..='~').contains(&c) { c } else { ' ' }).collect();
                let name = cleaned.trim();
                let mut text = if name.is_empty() {
                    format!("Preset {}.", slot + 1)
                } else {
                    format!("Preset {}, {}.", slot + 1, name)
                };
                if self.sample_selector {
                    self.sample_announce = None;
                    if let Some(sample) = self.sample_slot
                        && self.sample_engine()
                        && !self.training
                    {
                        text += &format!(" Sample {}.", self.sample_name(sample));
                    }
                }
                self.status(text);
                self.name_words = None;
            }
        }
        true
    }
}
