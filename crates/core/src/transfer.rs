//! Preset transfer with the stock SysEx protocol (see `firmware-transfer.md`
//! at the workspace root): reading and writing preset slots, deleting them,
//! reading Memory Protect, and MIDI Control Center's `.mbp` preset files.
//!
//! The protocol is request and reply, one message in flight. [`Client`] runs
//! it over any [`Link`], so tests can use a simulated synth.

use std::fmt;

/// Preset slots 0–511. The stock code also accepts 512, whose sector is the
/// start of the sample pool, so it must never be used.
pub const SLOTS: u16 = 512;
/// Slots 0–127 hold the factory presets.
pub const FACTORY_SLOTS: u16 = 128;
/// A preset's data is 4064 bytes after its 32-byte header, sent as 146 chunks
/// of 28 bytes, each packed into 32 seven-bit bytes.
pub const CHUNKS: usize = 146;
pub const CHUNK_LEN: usize = 32;
pub const PACKED_LEN: usize = CHUNKS * CHUNK_LEN;
pub const DATA_LEN: usize = 4096 - 32;
pub const NAME_LEN: usize = 14;

pub const CATEGORIES: [&str; 12] =
    ["Bass", "Brass", "Keys", "Lead", "Organ", "Pad", "Percussion", "Sequence", "SFX", "Strings", "Template", "Vocoder"];

pub const OP_READY: u8 = 0x15;
pub const OP_CHUNK: u8 = 0x16;
pub const OP_LAST: u8 = 0x17;
pub const OP_NEXT: u8 = 0x18;
pub const OP_READ: u8 = 0x19;
/// Preset write request from the host, and the header reply from the synth.
pub const OP_HEADER: u8 = 0x52;
pub const OP_GLOBAL_READ: u8 = 0x43;
pub const OP_GLOBAL_REPLY: u8 = 0x42;
/// Global setting number of Memory Protect.
pub const MEMORY_PROTECT: u8 = 0x3f;

/// The replies the synth's transfer handler sends.
pub const TRANSFER_REPLY_OPS: [u8; 5] = [OP_READY, OP_CHUNK, OP_LAST, OP_NEXT, OP_HEADER];

const HEADER_TIMEOUT_MS: u64 = 2000;
const STEP_TIMEOUT_MS: u64 = 2000;
const WRITE_TIMEOUT_MS: u64 = 4000;

pub fn frame(serial: u8, op: u8, payload: &[u8]) -> Vec<u8> {
    let mut f = vec![0xf0, 0, 0x20, 0x6b, 7, 1, serial & 127, payload.len() as u8, op];
    f.extend_from_slice(payload);
    f.push(0xf7);
    f
}

/// A reply from the synth's transfer handler: (echoed serial, op, payload).
pub fn transfer_reply(d: &[u8]) -> Option<(u8, u8, &[u8])> {
    if d.len() < 10 || d[..6] != [0xf0, 0, 0x20, 0x6b, 7, 1] || d[d.len() - 1] != 0xf7 {
        return None;
    }
    Some((d[6], d[8], &d[9..d.len() - 1]))
}

/// Whether `d` is a transfer reply, from whichever program asked for it.
pub fn is_transfer_reply(d: &[u8]) -> bool {
    transfer_reply(d).is_some_and(|(_, op, _)| TRANSFER_REPLY_OPS.contains(&op))
}

/// Global setting reply (op 0x42): (setting, value).
pub fn global_reply(d: &[u8]) -> Option<(u8, u8)> {
    if d.len() < 12 || d[..5] != [0xf0, 0, 0x20, 0x6b, 7] || d[8] != OP_GLOBAL_REPLY {
        return None;
    }
    Some((d[9], d[10]))
}

/// Seven bytes to eight: a byte of high bits (bit n for byte n), then the
/// seven bytes with their high bit cleared.
pub fn pack7(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len().div_ceil(7) * 8);
    for group in data.chunks(7) {
        let high = group.iter().enumerate().fold(0u8, |h, (i, b)| h | ((b >> 7) << i));
        out.push(high);
        out.extend(group.iter().map(|b| b & 0x7f));
    }
    out
}

pub fn unpack7(packed: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(packed.len() / 8 * 7);
    for group in packed.chunks(8) {
        for (i, b) in group[1..].iter().enumerate() {
            out.push(b | (((group[0] >> i) & 1) << 7));
        }
    }
    out
}

fn ascii_name(name: &str) -> String {
    name.chars().map(|c| if (' '..='~').contains(&c) { c } else { '?' }).take(NAME_LEN).collect()
}

/// What the synth reports for a slot without reading its data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresetHeader {
    pub slot: u16,
    pub empty: bool,
    pub category: u8,
    /// Header byte 8; `.mbp` files keep it too. Its meaning is not known.
    pub kind: u8,
    pub name: String,
}

impl PresetHeader {
    /// Decodes a 0x52 reply payload: slot (two 7-bit bytes), a zero, seven
    /// packed header bytes, header byte 8, then the name.
    pub fn from_reply(p: &[u8]) -> Option<PresetHeader> {
        if p.len() < 12 + NAME_LEN {
            return None;
        }
        let slot = ((p[0] as u16) << 7) | p[1] as u16;
        let header = unpack7(&p[3..11]);
        let name = p[12..12 + NAME_LEN].iter().take_while(|&&c| c != 0).map(|&c| c as char).collect();
        Some(PresetHeader { slot, empty: header[3] & 0x80 != 0, category: header[6], kind: p[11], name })
    }

    /// The 0x52 payload that writes this header into `slot` (mode 0). An empty
    /// header makes the synth erase the slot.
    pub fn write_payload(&self) -> Vec<u8> {
        let word0: u32 = if self.empty { 0x8000_0000 } else { 0 };
        let mut header = word0.to_le_bytes().to_vec();
        header.extend_from_slice(&self.slot.to_le_bytes());
        header.push(self.category);
        let mut p = vec![(self.slot >> 7) as u8, (self.slot & 127) as u8, 0];
        p.extend(pack7(&header));
        p.push(self.kind & 0x7f);
        let mut name: Vec<u8> = ascii_name(&self.name).bytes().collect();
        name.resize(NAME_LEN, 0);
        p.extend(name);
        p
    }

    pub fn category_name(&self) -> &'static str {
        CATEGORIES.get(self.category as usize).copied().unwrap_or("Unknown category")
    }
}

/// A preset as stored in a `.mbp` file: its name, category, header byte 8 and
/// the 146 packed chunks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preset {
    pub name: String,
    pub category: u8,
    pub kind: u8,
    pub packed: Vec<u8>,
}

impl Preset {
    /// The 4064 data bytes the packed chunks carry.
    pub fn data(&self) -> Vec<u8> {
        let mut d = unpack7(&self.packed);
        d.truncate(DATA_LEN);
        d
    }

    pub fn same_content(&self, other: &Preset) -> bool {
        self.name == other.name && self.category == other.category && self.kind == other.kind && self.data() == other.data()
    }

    fn header(&self, slot: u16) -> PresetHeader {
        PresetHeader { slot, empty: false, category: self.category, kind: self.kind, name: self.name.clone() }
    }
}

// .mbp files -----------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MbpError {
    NotMbp,
    Empty,
    Truncated,
    BadValue,
}

impl fmt::Display for MbpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            MbpError::NotMbp => "not a MicroFreak preset file",
            MbpError::Empty => "the file holds an empty slot",
            MbpError::Truncated => "the preset data is incomplete",
            MbpError::BadValue => "the preset data has a value out of range",
        })
    }
}

struct Tokens<'a> {
    text: &'a str,
    pos: usize,
}

impl<'a> Tokens<'a> {
    fn word(&mut self) -> Option<&'a str> {
        let rest = &self.text[self.pos..];
        let start = rest.len() - rest.trim_start().len();
        let rest = &rest[start..];
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        if end == 0 {
            return None;
        }
        self.pos += start + end;
        Some(&rest[..end])
    }
    fn number(&mut self) -> Option<i64> {
        self.word()?.parse().ok()
    }
    /// A Boost string: its length, one space, then that many bytes.
    fn string(&mut self) -> Option<&'a str> {
        let n = self.number()? as usize;
        let start = self.pos + 1;
        let s = self.text.get(start..start + n)?;
        self.pos = start + n;
        Some(s)
    }
}

/// Reads MCC's preset archive: `22 serialization::archive 10 0 4 <tag> <name>
/// <category> 0 0 <18-character tag set> <empty> 0 <kind> 4672 <values>`.
pub fn parse_mbp(text: &str) -> Result<Preset, MbpError> {
    let mut t = Tokens { text, pos: 0 };
    if t.word() != Some("22") || t.word() != Some("serialization::archive") {
        return Err(MbpError::NotMbp);
    }
    for _ in 0..3 {
        t.number().ok_or(MbpError::NotMbp)?;
    }
    t.string().ok_or(MbpError::NotMbp)?;
    let name = t.string().ok_or(MbpError::NotMbp)?.to_string();
    let category = t.number().ok_or(MbpError::NotMbp)?;
    t.number().ok_or(MbpError::NotMbp)?;
    t.number().ok_or(MbpError::NotMbp)?;
    t.string().ok_or(MbpError::NotMbp)?;
    let empty = t.number().ok_or(MbpError::NotMbp)?;
    t.number().ok_or(MbpError::NotMbp)?;
    let kind = t.number().ok_or(MbpError::NotMbp)?;
    let count = t.number().ok_or(MbpError::NotMbp)?;
    if empty != 0 || count == 0 {
        return Err(MbpError::Empty);
    }
    if count as usize != PACKED_LEN {
        return Err(MbpError::Truncated);
    }
    let mut packed = Vec::with_capacity(PACKED_LEN);
    for _ in 0..PACKED_LEN {
        let v = t.number().ok_or(MbpError::Truncated)?;
        packed.push(u8::try_from(v).ok().filter(|v| *v < 128).ok_or(MbpError::BadValue)?);
    }
    if !(0..CATEGORIES.len() as i64).contains(&category) || !(0..128).contains(&kind) {
        return Err(MbpError::BadValue);
    }
    Ok(Preset { name: ascii_name(&name), category: category as u8, kind: kind as u8, packed })
}

pub fn write_mbp(p: &Preset) -> String {
    let name = ascii_name(&p.name);
    let mut s = format!(
        "22 serialization::archive 10 0 4 8 DEVBUILD {} {} {} 0 0 18 000000000000000000 0 0 {} {}",
        name.len(),
        name,
        p.category,
        p.kind,
        p.packed.len()
    );
    for v in &p.packed {
        s.push(' ');
        s += &v.to_string();
    }
    s.push_str("\r\n");
    s
}

// Memory Protect -------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protect {
    Off,
    FactoryOnly,
    All,
}

impl Protect {
    pub fn from_value(v: u8) -> Protect {
        match v {
            0 => Protect::Off,
            1 => Protect::FactoryOnly,
            _ => Protect::All,
        }
    }
    pub fn protects(self, slot: u16) -> bool {
        match self {
            Protect::Off => false,
            Protect::FactoryOnly => slot < FACTORY_SLOTS,
            Protect::All => true,
        }
    }
    pub fn describe(self) -> &'static str {
        match self {
            Protect::Off => "Off",
            Protect::FactoryOnly => "Factory only",
            Protect::All => "All",
        }
    }
}

// Client -----------------------------------------------------------------------

/// Carries frames to the synth and its replies back.
pub trait Link {
    /// Sends `frame`, then returns the first incoming message `accept` takes,
    /// or `None` once `timeout_ms` passes without one.
    fn exchange(&mut self, frame: &[u8], accept: &mut dyn FnMut(&[u8]) -> bool, timeout_ms: u64) -> Option<Vec<u8>>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// No reply while doing this step.
    NoReply(&'static str),
    /// The reply had an unexpected form.
    BadReply(&'static str),
    /// Reading back after a write gave something else.
    Mismatch,
    /// Slot 512 or above.
    BadSlot,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NoReply(step) => write!(f, "no reply from the synth while {step}"),
            Error::BadReply(step) => write!(f, "unexpected reply from the synth while {step}"),
            Error::Mismatch => f.write_str("the synth did not keep what was sent"),
            Error::BadSlot => f.write_str("no such slot"),
        }
    }
}

pub struct Client<L: Link> {
    pub link: L,
    serial: u8,
}

impl<L: Link> Client<L> {
    pub fn new(link: L, serial: u8) -> Self {
        Client { link, serial: serial & 127 }
    }

    /// The last serial number used.
    pub fn serial(&self) -> u8 {
        self.serial
    }

    pub(crate) fn ask(&mut self, op: u8, payload: &[u8], want: &[u8], timeout: u64, step: &'static str) -> Result<(u8, Vec<u8>), Error> {
        self.serial = (self.serial + 1) & 127;
        let serial = self.serial;
        let f = frame(serial, op, payload);
        let mut accept = |d: &[u8]| transfer_reply(d).is_some_and(|(s, o, _)| s == serial && want.contains(&o));
        let d = self.link.exchange(&f, &mut accept, timeout).ok_or(Error::NoReply(step))?;
        let (_, op, payload) = transfer_reply(&d).ok_or(Error::BadReply(step))?;
        Ok((op, payload.to_vec()))
    }

    pub fn read_protect(&mut self) -> Result<Protect, Error> {
        self.serial = (self.serial + 1) & 127;
        let f = frame(self.serial, OP_GLOBAL_READ, &[MEMORY_PROTECT]);
        let mut accept = |d: &[u8]| global_reply(d).is_some_and(|(id, _)| id == MEMORY_PROTECT);
        let d = self.link.exchange(&f, &mut accept, STEP_TIMEOUT_MS).ok_or(Error::NoReply("reading Memory Protect"))?;
        Ok(Protect::from_value(global_reply(&d).map_or(2, |(_, v)| v)))
    }

    pub fn read_header(&mut self, slot: u16) -> Result<PresetHeader, Error> {
        if slot >= SLOTS {
            return Err(Error::BadSlot);
        }
        let step = "reading a preset name";
        let mut last = Error::NoReply(step);
        for _ in 0..3 {
            match self.ask(OP_READ, &[(slot >> 7) as u8, (slot & 127) as u8, 0], &[OP_HEADER], HEADER_TIMEOUT_MS, step) {
                Ok((_, p)) => {
                    let h = PresetHeader::from_reply(&p).ok_or(Error::BadReply(step))?;
                    return if h.slot == slot { Ok(h) } else { Err(Error::BadReply(step)) };
                }
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    /// Reads a slot's header and, unless it is empty, its data.
    pub fn read_preset(&mut self, slot: u16) -> Result<(PresetHeader, Option<Preset>), Error> {
        let header = self.read_header(slot)?;
        if header.empty {
            return Ok((header, None));
        }
        // A lost chunk reply cannot be asked for again, so the whole read is retried.
        let mut last = Error::NoReply("reading preset data");
        for _ in 0..2 {
            match self.read_data(slot) {
                Ok(packed) => {
                    let p = Preset { name: header.name.clone(), category: header.category, kind: header.kind, packed };
                    return Ok((header, Some(p)));
                }
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    fn read_data(&mut self, slot: u16) -> Result<Vec<u8>, Error> {
        let step = "reading preset data";
        self.ask(OP_READ, &[(slot >> 7) as u8, (slot & 127) as u8, 1], &[OP_READY], HEADER_TIMEOUT_MS, step)?;
        let mut packed = Vec::with_capacity(PACKED_LEN);
        for i in 0..CHUNKS {
            let (op, p) = self.ask(OP_NEXT, &[0], &[OP_CHUNK, OP_LAST], STEP_TIMEOUT_MS, step)?;
            if p.len() != CHUNK_LEN || (op == OP_LAST) != (i == CHUNKS - 1) {
                return Err(Error::BadReply(step));
            }
            packed.extend(p);
        }
        Ok(packed)
    }

    /// Writes header and data, then reads the slot back and compares.
    pub fn write_preset(&mut self, slot: u16, preset: &Preset) -> Result<(), Error> {
        if slot >= SLOTS {
            return Err(Error::BadSlot);
        }
        if preset.packed.len() != PACKED_LEN {
            return Err(Error::Mismatch);
        }
        let step = "writing a preset";
        let header = preset.header(slot).write_payload();
        self.ask(OP_HEADER, &header, &[OP_NEXT], WRITE_TIMEOUT_MS, step)?;
        self.ask(OP_HEADER, &[(slot >> 7) as u8, (slot & 127) as u8, 1], &[OP_NEXT], WRITE_TIMEOUT_MS, step)?;
        self.ask(OP_READY, &[], &[OP_NEXT], STEP_TIMEOUT_MS, step)?;
        for (i, chunk) in preset.packed.chunks(CHUNK_LEN).enumerate() {
            let last = i == CHUNKS - 1;
            let timeout = if last { WRITE_TIMEOUT_MS } else { STEP_TIMEOUT_MS };
            self.ask(if last { OP_LAST } else { OP_CHUNK }, chunk, &[OP_NEXT], timeout, step)?;
        }
        match self.read_preset(slot)? {
            (_, Some(back)) if back.same_content(preset) => Ok(()),
            _ => Err(Error::Mismatch),
        }
    }

    /// Erases a slot, then checks that it reads as empty.
    pub fn delete_preset(&mut self, slot: u16) -> Result<(), Error> {
        if slot >= SLOTS {
            return Err(Error::BadSlot);
        }
        let empty = PresetHeader { slot, empty: true, category: 0, kind: 0, name: String::new() };
        self.ask(OP_HEADER, &empty.write_payload(), &[OP_NEXT], WRITE_TIMEOUT_MS, "deleting a preset")?;
        if self.read_header(slot)?.empty { Ok(()) } else { Err(Error::Mismatch) }
    }

    /// Puts `preset` in `slot`, or empties the slot for `None`.
    pub fn put(&mut self, slot: u16, preset: Option<&Preset>) -> Result<(), Error> {
        match preset {
            Some(p) => self.write_preset(slot, p),
            None => self.delete_preset(slot),
        }
    }
}

// Simulated synth ----------------------------------------------------------------

/// The stock transfer handler as read from the firmware, for tests: 512 flash
/// sectors, one 4 KB buffer, and the state machine of 0804acc8.
pub mod sim {
    use super::*;

    pub struct Synth {
        pub flash: Vec<Option<Vec<u8>>>,
        pub protect: u8,
        buffer: Vec<u8>,
        state: u8,
        offset: usize,
        slot: usize,
        /// Replies to drop, by count of replies sent so far.
        pub drop_reply: Option<usize>,
        sent: usize,
    }

    impl Default for Synth {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Synth {
        pub fn new() -> Self {
            Synth {
                flash: vec![None; SLOTS as usize + 1],
                protect: 1,
                buffer: vec![0xff; 4096],
                state: 0,
                offset: 0,
                slot: 0,
                drop_reply: None,
                sent: 0,
            }
        }

        /// Stores a preset the way the synth would after a save.
        pub fn store(&mut self, slot: u16, p: &Preset) {
            let mut sector = vec![0xffu8; 4096];
            sector[..32].fill(0);
            sector[4..6].copy_from_slice(&slot.to_le_bytes());
            sector[6] = p.category;
            sector[8] = p.kind;
            sector[9..9 + p.name.len()].copy_from_slice(p.name.as_bytes());
            sector[32..].copy_from_slice(&p.data());
            self.flash[slot as usize] = Some(sector);
        }

        fn load(&mut self, slot: usize) {
            self.buffer = self.flash[slot].clone().unwrap_or_else(|| vec![0xff; 4096]);
        }

        fn reply(&mut self, serial: u8, op: u8, payload: &[u8]) -> Option<Vec<u8>> {
            self.sent += 1;
            if self.drop_reply == Some(self.sent) {
                return None;
            }
            let mut f = vec![0xf0, 0, 0x20, 0x6b, 7, 1, serial, payload.len() as u8, op];
            f.extend_from_slice(payload);
            f.push(0xf7);
            Some(f)
        }

        fn decode_chunk(&mut self, payload: &[u8]) {
            let n = (4096 - self.offset).min(28);
            let bytes = unpack7(payload);
            self.buffer[self.offset..self.offset + n].copy_from_slice(&bytes[..n]);
            self.offset += n;
        }

        pub fn handle(&mut self, f: &[u8]) -> Option<Vec<u8>> {
            let (serial, op, p) = (f[6], f[8], &f[9..f.len() - 1]);
            let ack = |s: &mut Self| s.reply(serial, OP_NEXT, &[]);
            match op {
                OP_GLOBAL_READ => {
                    let v = if p[0] == MEMORY_PROTECT { self.protect } else { 0 };
                    Some(vec![0xf0, 0, 0x20, 0x6b, 7, 0x7f, 1, 2, OP_GLOBAL_REPLY, p[0], v, 0xf7])
                }
                OP_READ => {
                    let slot = ((p[0] as usize) << 7) | p[1] as usize;
                    if slot > SLOTS as usize {
                        return None;
                    }
                    self.load(slot);
                    if p[2] == 0 {
                        let empty = self.buffer[..64].iter().all(|&b| b == 0xff);
                        let mut h = self.buffer[..9].to_vec();
                        if empty {
                            h = vec![0, 0, 0, 0x80, 0, 0, 0, 0, 0x33];
                            h[4..6].copy_from_slice(&(slot as u16).to_le_bytes());
                        } else {
                            h[4..6].copy_from_slice(&(slot as u16).to_le_bytes());
                            h[3] &= 0x7f;
                        }
                        let mut r = vec![(slot >> 7) as u8, (slot & 127) as u8, 0];
                        r.extend(pack7(&h[..7]));
                        r.push(h[8] & 0x7f);
                        let name: Vec<u8> = if empty { b"Init".to_vec() } else { self.buffer[9..23].to_vec() };
                        r.extend(name.iter().map(|b| b & 0x7f));
                        r.resize(35, 0);
                        self.reply(serial, OP_HEADER, &r)
                    } else {
                        self.state = 1;
                        self.offset = 32;
                        self.reply(serial, OP_READY, &[])
                    }
                }
                OP_NEXT => {
                    if self.state != 1 {
                        self.state = 0;
                        return None;
                    }
                    let n = (4096 - self.offset).min(28);
                    let mut chunk = self.buffer[self.offset..self.offset + n].to_vec();
                    chunk.resize(28, 0);
                    self.offset += n;
                    let last = self.offset >= 4096;
                    if last {
                        self.state = 0;
                    }
                    let mut packed = pack7(&chunk);
                    if n < 28 {
                        // The stock packer leaves bytes past the data as zero.
                        let used = n + n.div_ceil(7);
                        packed[used..].fill(0);
                    }
                    self.reply(serial, if last { OP_LAST } else { OP_CHUNK }, &packed)
                }
                OP_HEADER => {
                    let slot = ((p[0] as usize) << 7) | p[1] as usize;
                    if slot > SLOTS as usize {
                        return None;
                    }
                    self.slot = slot;
                    if p[2] == 1 {
                        self.state = 2;
                        return ack(self);
                    }
                    self.load(slot);
                    let header = unpack7(&p[3..11]);
                    if header[3] & 0x80 != 0 {
                        self.flash[slot] = None;
                    } else {
                        self.buffer[..32].fill(0);
                        self.buffer[..7].copy_from_slice(&header);
                        self.buffer[8] = p[11];
                        self.buffer[9..23].copy_from_slice(&p[12..26]);
                        self.flash[slot] = Some(self.buffer.clone());
                    }
                    ack(self)
                }
                OP_READY => {
                    if self.state != 2 {
                        self.state = 0;
                        return None;
                    }
                    self.state = 3;
                    self.offset = 32;
                    ack(self)
                }
                OP_CHUNK | OP_LAST => {
                    if self.state != 3 || f[7] & 7 != 0 || self.offset >= 4096 {
                        self.state = 0;
                        return None;
                    }
                    self.decode_chunk(p);
                    if op == OP_LAST {
                        self.flash[self.slot] = Some(self.buffer.clone());
                    }
                    ack(self)
                }
                _ => None,
            }
        }
    }

    impl Link for &mut Synth {
        fn exchange(&mut self, frame: &[u8], accept: &mut dyn FnMut(&[u8]) -> bool, _timeout: u64) -> Option<Vec<u8>> {
            self.handle(frame).filter(|r| accept(r))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::sim::Synth;
    use super::*;

    fn preset(name: &str, seed: u8) -> Preset {
        let data: Vec<u8> = (0..DATA_LEN).map(|i| (i as u8).wrapping_mul(seed).wrapping_add(seed)).collect();
        let mut padded = data.clone();
        padded.resize(CHUNKS * 28, 0);
        let mut packed = pack7(&padded);
        packed.truncate(PACKED_LEN);
        Preset { name: name.into(), category: 3, kind: 0x33, packed }
    }

    #[test]
    fn packing_round_trips() {
        let data: Vec<u8> = (0..=255).collect();
        assert_eq!(&unpack7(&pack7(&data))[..256], &data[..]);
        assert_eq!(pack7(&[0x80, 1]), vec![1, 0, 1]);
    }

    #[test]
    fn header_payload_decodes() {
        let h = PresetHeader { slot: 300, empty: false, category: 5, kind: 0x10, name: "Warm Pad".into() };
        let mut p = h.write_payload();
        p.resize(35, 0);
        assert_eq!(PresetHeader::from_reply(&p), Some(h));
    }

    #[test]
    fn reads_real_reply() {
        // Slot 1 on the user's synth (December 14).
        let p = [
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0x10, 0x4e, 0x65, 0x72, 0x76, 0x6f, 0x75, 0x73, 0x4b, 0x65, 0x79, 0x73, 0, 0, 0,
            0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        let h = PresetHeader::from_reply(&p).unwrap();
        assert_eq!((h.slot, h.empty, h.category_name(), h.kind, h.name.as_str()), (0, false, "Keys", 0x10, "NervousKeys"));
        let empty = [2, 0x40, 0, 8, 0, 0, 0, 0, 0x40, 1, 0, 0x33, b'I', b'n', b'i', b't', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let h = PresetHeader::from_reply(&empty).unwrap();
        assert!(h.empty);
        assert_eq!(h.slot, 320);
    }

    #[test]
    fn write_read_delete_round_trip() {
        let mut synth = Synth::new();
        let p = preset("Glass Bell", 7);
        let mut c = Client::new(&mut synth, 0);
        assert!(c.read_header(400).unwrap().empty);
        c.write_preset(400, &p).unwrap();
        let (h, back) = c.read_preset(400).unwrap();
        assert_eq!((h.name.as_str(), h.category, h.empty), ("Glass Bell", 3, false));
        assert!(back.unwrap().same_content(&p));
        c.delete_preset(400).unwrap();
        assert!(c.read_header(400).unwrap().empty);
        assert_eq!(c.read_protect().unwrap(), Protect::FactoryOnly);
        assert_eq!(c.read_header(512), Err(Error::BadSlot));
    }

    #[test]
    fn overwrite_replaces_name_and_data() {
        let mut synth = Synth::new();
        synth.store(10, &preset("Old One", 3));
        let p = preset("New One", 9);
        let mut c = Client::new(&mut synth, 0);
        c.write_preset(10, &p).unwrap();
        assert!(c.read_preset(10).unwrap().1.unwrap().same_content(&p));
    }

    #[test]
    fn lost_reply_is_reported() {
        let mut synth = Synth::new();
        synth.drop_reply = Some(5);
        let mut c = Client::new(&mut synth, 0);
        assert_eq!(c.write_preset(20, &preset("X", 1)), Err(Error::NoReply("writing a preset")));
    }

    #[test]
    fn lost_chunk_on_read_retries() {
        let mut synth = Synth::new();
        synth.store(30, &preset("Read Me", 5));
        synth.drop_reply = Some(10);
        let mut c = Client::new(&mut synth, 0);
        assert!(c.read_preset(30).unwrap().1.unwrap().same_content(&preset("Read Me", 5)));
    }

    #[test]
    fn mbp_round_trips() {
        let p = preset("Revert to Iron", 4);
        let text = write_mbp(&p);
        assert!(text.starts_with("22 serialization::archive 10 0 4 8 DEVBUILD 14 Revert to Iron 3 0 0 18 "));
        assert_eq!(parse_mbp(&text), Ok(p));
        let empty = "22 serialization::archive 10 0 4 8 DEVBUILD 5 HW-A1 1 0 0 18 000000000000000000 1 0 1 0\r\n";
        assert_eq!(parse_mbp(empty), Err(MbpError::Empty));
        assert_eq!(parse_mbp("hello"), Err(MbpError::NotMbp));
        assert_eq!(parse_mbp(&text[..text.len() / 2]), Err(MbpError::Truncated));
    }

    #[test]
    fn protection() {
        assert!(Protect::FactoryOnly.protects(127));
        assert!(!Protect::FactoryOnly.protects(128));
        assert!(Protect::All.protects(400));
        assert!(!Protect::Off.protects(0));
    }
}
