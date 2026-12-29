//! Live parameter writes with readback, ported from `live-controls.html`.
//!
//! Every committed edit is one transaction: open a device-control session
//! (opcode 28), write (64), read back (65), compare, close the session (29).
//! A mismatch or a missing reply is a rejected write.

use std::collections::VecDeque;

pub const OP_SESSION_START: u8 = 28;
pub const OP_SESSION_END: u8 = 29;
pub const OP_WRITE: u8 = 64;
pub const OP_READ: u8 = 65;
pub const READ_TIMEOUT_MS: u64 = 1500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scale {
    /// 0–127, like the panel's MIDI CC.
    Unipolar,
    /// 0–127 with 64 as zero.
    Bipolar,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Param {
    pub key: &'static str,
    pub name: &'static str,
    /// The CC the panel sends when this knob moves.
    pub cc: u8,
    pub group: u8,
    pub index: u8,
    pub scale: Scale,
}

const fn p(key: &'static str, name: &'static str, cc: u8, id: u16, scale: Scale) -> Param {
    Param { key, name, cc, group: (id >> 8) as u8, index: (id & 255) as u8, scale }
}

/// The 13 knobs `live-controls.html` edits, with the parameter IDs the
/// companion's target table gives them.
pub const PARAMS: [Param; 13] = [
    p("osc_wave", "Oscillator wave", 10, 0x0001, Scale::Unipolar),
    p("osc_timbre", "Oscillator timbre", 12, 0x0003, Scale::Unipolar),
    p("osc_shape", "Oscillator shape", 13, 0x0005, Scale::Unipolar),
    p("cutoff", "Filter cutoff", 23, 0x0101, Scale::Unipolar),
    p("resonance", "Filter resonance", 83, 0x0102, Scale::Unipolar),
    p("filter_amount", "Envelope to filter cutoff", 26, 0x0605, Scale::Bipolar),
    p("attack", "Envelope attack", 105, 0x0601, Scale::Unipolar),
    p("decay", "Envelope decay and release", 106, 0x0602, Scale::Unipolar),
    p("sustain", "Envelope sustain", 29, 0x0603, Scale::Unipolar),
    p("ce_rise", "Cycling envelope rise", 102, 0x0201, Scale::Unipolar),
    p("ce_fall", "Cycling envelope fall", 103, 0x0203, Scale::Unipolar),
    p("ce_hold", "Cycling envelope hold", 28, 0x0204, Scale::Unipolar),
    p("ce_amount", "Cycling envelope amount", 24, 0x0206, Scale::Unipolar),
];

pub fn param_by_key(key: &str) -> Option<&'static Param> {
    PARAMS.iter().find(|p| p.key == key)
}
pub fn param_by_cc(cc: u8) -> Option<&'static Param> {
    PARAMS.iter().find(|p| p.cc == cc)
}

/// A knob position 0–127 as a parameter word. The write frame carries two
/// 7-bit bytes, and the CC scale maps onto the high byte (64 is the zero of
/// bipolar parameters, 0x4000).
pub fn word_from_value(value: u8) -> u16 {
    (value.min(127) as u16) << 8
}
pub fn value_from_word(word: u16) -> u8 {
    ((word as u32 + 128) >> 8).min(127) as u8
}

/// Matrix columns and sources, as the live editor names them.
pub const MATRIX_COLUMNS: [&str; 7] = ["Pitch", "Wave", "Timbre", "Cutoff", "Assign 1", "Assign 2", "Assign 3"];
pub const MATRIX_SOURCES: [&str; 5] = ["Cycling envelope", "Envelope", "LFO", "Pressure", "Key or arpeggiator"];
/// Destinations the live editor offers for the Assign columns.
pub const MATRIX_TARGETS: [(u16, &str); 8] = [
    (258, "Filter resonance"),
    (257, "Filter cutoff"),
    (1, "Oscillator wave"),
    (3, "Oscillator timbre"),
    (5, "Oscillator shape"),
    (1537, "Envelope attack"),
    (1538, "Envelope decay and release"),
    (1539, "Envelope sustain"),
];

pub fn matrix_target_name(id: u16) -> String {
    MATRIX_TARGETS
        .iter()
        .find(|t| t.0 == id)
        .map(|t| t.1.to_string())
        .unwrap_or_else(|| format!("destination ID {id:04x}"))
}

/// Group and index of a route's depth.
pub fn route_address(column: u8, source: u8) -> (u8, u8) {
    (10 + column, source)
}
/// Group and index of an Assign column's destination (columns 4–6).
pub fn assign_address(column: u8) -> (u8, u8) {
    (9, column - 2)
}

/// Largest depth the write frame can carry: 0x7F00, about 99.2 percent.
pub const MAX_DEPTH_PERCENT: u8 = 99;

/// A depth of 0–99 percent as a writable word (high byte only).
pub fn depth_word(percent: u8) -> u16 {
    let high = ((percent.min(MAX_DEPTH_PERCENT) as u32 * 128 + 50) / 100).min(127);
    (high as u16) << 8
}
/// A depth word as a whole signed percentage.
pub fn depth_percent(word: u16) -> i32 {
    let signed = word as i16 as i32;
    (signed * 100 + if signed >= 0 { 16384 } else { -16384 }) / 32768
}

/// Whether a word fits the write frame's two 7-bit bytes.
pub fn writable(word: u16) -> bool {
    word & 0x8080 == 0
}

/// `parameterWord` from the live editor: a readback reply for this address.
pub fn parameter_word(d: &[u8], group: u8, index: u8) -> Option<u16> {
    if d.len() != 15
        || d[..5] != [240, 0, 32, 107, 7]
        || !(d[5] == 1 || d[5] == 127)
        || d[7] != 5
        || d[8] != 64
        || d[14] != 247
        || d[9] & 96 != 0
        || d[10] != group
        || d[11] != index
    {
        return None;
    }
    let high = (if d[9] & 16 != 0 { 128 } else { 0 }) | d[12] as u16;
    let low = (if d[9] & 8 != 0 { 128 } else { 0 }) | d[13] as u16;
    Some((high << 8) | low)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Read { group: u8, index: u8 },
    Write { group: u8, index: u8, word: u16 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// No matching reply within the timeout.
    NoReply,
    /// The readback differs from the written word.
    Different(u16),
    /// The word cannot be sent with the stock write frame.
    Unsupported,
    /// The synth went away before the transaction finished.
    Disconnected,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveEvent {
    Read { tx: u64, op: Op, word: u16 },
    Verified { tx: u64, op: Op },
    Failed { tx: u64, op: Op, failure: Failure, written: bool },
    Done { tx: u64 },
}

struct Tx {
    id: u64,
    ops: VecDeque<Op>,
}

struct Waiting {
    op: Op,
    deadline: u64,
}

/// Runs transactions one at a time over a shared output.
pub struct LiveWriter {
    now: u64,
    serial: u8,
    next_id: u64,
    queue: VecDeque<Tx>,
    current: Option<Tx>,
    waiting: Option<Waiting>,
    sends: Vec<Vec<u8>>,
    events: Vec<LiveEvent>,
}

impl Default for LiveWriter {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveWriter {
    pub fn new() -> Self {
        Self {
            now: 0,
            serial: 0,
            next_id: 0,
            queue: VecDeque::new(),
            current: None,
            waiting: None,
            sends: Vec::new(),
            events: Vec::new(),
        }
    }

    fn frame(&mut self, op: u8, data: &[u8]) -> Vec<u8> {
        let mut f = vec![240, 0, 32, 107, 7, 1, self.serial & 127, data.len() as u8, op];
        self.serial = (self.serial + 1) & 127;
        f.extend_from_slice(data);
        f.push(247);
        f
    }

    pub fn submit(&mut self, now: u64, ops: Vec<Op>) -> u64 {
        self.now = self.now.max(now);
        self.next_id += 1;
        let id = self.next_id;
        self.queue.push_back(Tx { id, ops: ops.into() });
        if self.current.is_none() {
            self.begin_next();
        }
        id
    }

    pub fn busy(&self) -> bool {
        self.current.is_some() || !self.queue.is_empty()
    }

    pub fn drain(&mut self) -> (Vec<Vec<u8>>, Vec<LiveEvent>) {
        (std::mem::take(&mut self.sends), std::mem::take(&mut self.events))
    }

    pub fn next_deadline(&self) -> Option<u64> {
        self.waiting.as_ref().map(|w| w.deadline)
    }

    fn begin_next(&mut self) {
        let Some(tx) = self.queue.pop_front() else { return };
        let start = self.frame(OP_SESSION_START, &[]);
        self.sends.push(start);
        self.current = Some(tx);
        self.step();
    }

    fn step(&mut self) {
        let Some(tx) = self.current.as_mut() else { return };
        let Some(op) = tx.ops.pop_front() else {
            self.finish();
            return;
        };
        match op {
            Op::Read { group, index } => {
                let f = self.frame(OP_READ, &[0, group, index]);
                self.sends.push(f);
            }
            Op::Write { group, index, word } => {
                if !writable(word) {
                    let tx = self.current.as_ref().map_or(0, |t| t.id);
                    self.events.push(LiveEvent::Failed { tx, op, failure: Failure::Unsupported, written: false });
                    self.finish();
                    return;
                }
                let w = self.frame(OP_WRITE, &[0, group, index, (word >> 8) as u8, (word & 255) as u8]);
                let r = self.frame(OP_READ, &[0, group, index]);
                self.sends.push(w);
                self.sends.push(r);
            }
        }
        self.waiting = Some(Waiting { op, deadline: self.now + READ_TIMEOUT_MS });
    }

    fn finish(&mut self) {
        self.waiting = None;
        if let Some(tx) = self.current.take() {
            let end = self.frame(OP_SESSION_END, &[]);
            self.sends.push(end);
            self.events.push(LiveEvent::Done { tx: tx.id });
        }
        self.begin_next();
    }

    fn fail(&mut self, failure: Failure) {
        let Some(w) = self.waiting.take() else { return };
        let tx = self.current.as_ref().map_or(0, |t| t.id);
        let written = matches!(w.op, Op::Write { .. });
        self.events.push(LiveEvent::Failed { tx, op: w.op, failure, written });
        self.finish();
    }

    pub fn advance(&mut self, now: u64) {
        self.now = self.now.max(now);
        if self.waiting.as_ref().is_some_and(|w| w.deadline <= self.now) {
            self.fail(Failure::NoReply);
        }
    }

    /// Returns true when the message was a reply this writer consumed.
    pub fn midi(&mut self, now: u64, data: &[u8]) -> bool {
        self.advance(now);
        let Some(w) = self.waiting.as_ref() else { return false };
        let (group, index) = match w.op {
            Op::Read { group, index } | Op::Write { group, index, .. } => (group, index),
        };
        let Some(word) = parameter_word(data, group, index) else { return false };
        let op = w.op;
        let tx = self.current.as_ref().map_or(0, |t| t.id);
        match op {
            Op::Read { .. } => {
                self.waiting = None;
                self.events.push(LiveEvent::Read { tx, op, word });
                self.step();
            }
            Op::Write { word: expected, .. } => {
                if word == expected {
                    self.waiting = None;
                    self.events.push(LiveEvent::Verified { tx, op });
                    self.step();
                } else {
                    self.fail(Failure::Different(word));
                }
            }
        }
        true
    }

    /// Fails everything outstanding, for example on disconnect. Returns the
    /// transaction IDs that were dropped.
    pub fn abandon(&mut self) -> Vec<u64> {
        let mut dropped: Vec<u64> = self.queue.drain(..).map(|t| t.id).collect();
        if let Some(tx) = self.current.take() {
            dropped.insert(0, tx.id);
        }
        self.waiting = None;
        dropped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(group: u8, index: u8, word: u16) -> Vec<u8> {
        let flags = (((word >> 15) & 1) << 4 | ((word >> 7) & 1) << 3) as u8;
        vec![240, 0, 32, 107, 7, 127, 3, 5, 64, flags, group, index, ((word >> 8) & 127) as u8, (word & 127) as u8, 247]
    }

    #[test]
    fn write_verifies() {
        let mut w = LiveWriter::new();
        let tx = w.submit(0, vec![Op::Write { group: 1, index: 1, word: word_from_value(64) }]);
        let (sends, _) = w.drain();
        assert_eq!(sends[0][8], OP_SESSION_START);
        assert_eq!(&sends[1][8..14], &[OP_WRITE, 0, 1, 1, 64, 0]);
        assert_eq!(sends[2][8], OP_READ);
        assert!(w.midi(10, &reply(1, 1, 0x4000)));
        let (sends, events) = w.drain();
        assert_eq!(sends[0][8], OP_SESSION_END);
        assert!(matches!(events[0], LiveEvent::Verified { .. }));
        assert_eq!(events[1], LiveEvent::Done { tx });
    }

    #[test]
    fn mismatch_and_timeout_fail() {
        let mut w = LiveWriter::new();
        w.submit(0, vec![Op::Write { group: 1, index: 1, word: 0x4000 }]);
        w.submit(0, vec![Op::Write { group: 1, index: 2, word: 0x1000 }]);
        w.drain();
        w.midi(5, &reply(1, 1, 0x3c00));
        let (_, events) = w.drain();
        assert!(matches!(events[0], LiveEvent::Failed { failure: Failure::Different(0x3c00), written: true, .. }));
        w.advance(5 + READ_TIMEOUT_MS);
        let (_, events) = w.drain();
        assert!(matches!(events[0], LiveEvent::Failed { failure: Failure::NoReply, .. }));
        assert!(!w.busy());
    }

    #[test]
    fn scales() {
        assert_eq!(word_from_value(64), 0x4000);
        assert_eq!(value_from_word(0x4000), 64);
        assert_eq!(value_from_word(0x7fff), 127);
        assert_eq!(depth_word(50), 0x4000);
        assert_eq!(depth_percent(0x4000), 50);
        assert_eq!(depth_percent(0xc000), -50);
        assert!(writable(depth_word(99)));
        assert!(!writable(0xc000));
    }
}
