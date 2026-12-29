//! Sample transfer with the stock SysEx protocol (handler 0804acc8; see
//! `firmware-transfer.md`): the 128-entry sample directory, sample upload,
//! download, delete and reorder, free space, and MCC's `.mfs` sample files.
//!
//! Samples are 16-bit signed little-endian mono PCM. On flash each sample
//! starts with its 24-byte directory entry, and the entry's size counts that
//! header, so a sample holds `size - 24` bytes of audio.

use std::fmt;

use crate::transfer::{Client, Error, Link, OP_CHUNK, OP_LAST, OP_NEXT, OP_READY, pack7, unpack7};

pub const SAMPLE_SLOTS: u8 = 128;
pub const HEADER_LEN: usize = 24;
/// The sample pool, 0x281000–0xF50FFF in the external flash.
pub const POOL: u32 = 0xCD_0000;
/// The largest size the synth accepts, header included.
pub const MAX_SIZE: u32 = 0x17_7000;
pub const MAX_DATA: usize = MAX_SIZE as usize - HEADER_LEN;
/// Characters of a name the synth keeps (13 bytes with the terminating zero).
pub const NAME_LEN: usize = 12;
/// Samples per second. To be confirmed by ear on hardware.
pub const RATE: u32 = 32_000;
const PAGE: usize = 4096;
const CHUNK_DATA: usize = 28;

pub const OP_DATA_WRITE: u8 = 0x58;
pub const OP_PAGE_READ: u8 = 0x59;
pub const OP_HEADER_WRITE: u8 = 0x5a;
pub const OP_SELECT: u8 = 0x5b;
pub const OP_SWAP: u8 = 0x5c;
pub const OP_SPACE: u8 = 0x5d;

const STEP_MS: u64 = 3000;
const WRITE_MS: u64 = 6000;

/// One directory entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SampleEntry {
    pub slot: u8,
    pub used: bool,
    pub address: u32,
    /// Bytes on flash, the 24-byte header included.
    pub size: u32,
    /// Field +8, the sample's ID. A preset stores the ID of its sample
    /// (parameter 0x70B), and loading the preset looks the ID up (08046590).
    /// ID 0 always means the first slot, so every sample needs its own
    /// nonzero ID.
    pub tag: u16,
    pub name: String,
}

impl SampleEntry {
    pub fn from_bytes(slot: u8, b: &[u8]) -> Option<SampleEntry> {
        if b.len() < HEADER_LEN {
            return None;
        }
        let u32_at = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        let used = b[0x17] != 0xff;
        let name = b[0x0a..0x17].iter().take_while(|&&c| c != 0 && c != 0xff).map(|&c| c as char).collect();
        Some(SampleEntry {
            slot,
            used,
            address: if used { u32_at(0) } else { 0 },
            size: if used { u32_at(4) } else { 0 },
            tag: u16::from_le_bytes([b[8], b[9]]),
            name: if used { name } else { String::new() },
        })
    }

    /// The header the host sends: the address is chosen by the synth, and a
    /// size of zero deletes the entry. Presets find their sample by `id`
    /// (preset parameter 0x70B), so it must be nonzero and unique.
    pub fn header(slot: u8, size: u32, id: u16, name: &str) -> [u8; HEADER_LEN] {
        let mut h = [0u8; HEADER_LEN];
        h[4..8].copy_from_slice(&size.to_le_bytes());
        h[8..10].copy_from_slice(&id.to_le_bytes());
        for (i, c) in clean_name(name).bytes().enumerate() {
            h[0x0a + i] = c;
        }
        h[0x17] = slot;
        h
    }

    pub fn data_len(&self) -> usize {
        (self.size as usize).saturating_sub(HEADER_LEN)
    }

    pub fn seconds(&self) -> f64 {
        self.data_len() as f64 / 2.0 / RATE as f64
    }

    /// Flash this entry occupies: whole 4 KB sectors, as the synth counts it.
    pub fn footprint(&self) -> u32 {
        if self.used { (self.size & !0xfff) + 0x1000 } else { 0 }
    }
}

/// A sample name the synth can show: printable ASCII, at most 12 characters.
pub fn clean_name(name: &str) -> String {
    let s: String = name.chars().map(|c| if (' '..='~').contains(&c) { c } else { '_' }).take(NAME_LEN).collect();
    let s = s.trim().to_string();
    if s.is_empty() { "Sample".into() } else { s }
}

/// An ID for a new sample in `slot`: derived from its sound, so the same sound
/// gets the same ID again, then moved on until no other sample uses it.
pub fn new_id(data: &[u8], slot: u8, entries: &[SampleEntry]) -> u16 {
    let mut h: u32 = 0x811c_9dc5;
    for &b in data {
        h = (h ^ b as u32).wrapping_mul(0x0100_0193);
    }
    let mut id = ((h >> 16) ^ (h & 0xffff)) as u16;
    loop {
        let taken = entries.iter().any(|e| e.used && e.slot != slot && e.tag == id);
        if id != 0 && !taken {
            return id;
        }
        id = id.wrapping_add(1);
    }
}

/// Bytes free in the sample pool, counted the way the synth's space check does.
pub fn free_bytes(entries: &[SampleEntry]) -> u32 {
    POOL.saturating_sub(entries.iter().map(SampleEntry::footprint).sum())
}

/// The largest sample (header included) that fits in one gap, since the synth
/// places a sample in the first gap big enough for it.
pub fn largest_gap(entries: &[SampleEntry]) -> u32 {
    let start = 0x28_1000u32;
    let mut used: Vec<(u32, u32)> =
        entries.iter().filter(|e| e.used).map(|e| (e.address, e.address + e.footprint())).collect();
    used.sort();
    let mut best = 0;
    let mut at = start;
    for (a, b) in used {
        best = best.max(a.saturating_sub(at));
        at = at.max(b);
    }
    best.max((start + POOL).saturating_sub(at)).min(MAX_SIZE)
}

/// The space check's answer for a sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Space {
    Fits,
    /// Enough flash in total, but no single gap is large enough.
    Fragmented,
    Full,
}

// .mfs files ------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum FileError {
    NotSample,
    Truncated,
    BadValue,
    Empty,
    TooLong { seconds: f64 },
    Wav(String),
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FileError::NotSample => f.write_str("not a MicroFreak sample file"),
            FileError::Truncated => f.write_str("the sample data is incomplete"),
            FileError::BadValue => f.write_str("the sample data has a value out of range"),
            FileError::Empty => f.write_str("the file holds no sound"),
            FileError::TooLong { seconds } => write!(
                f,
                "the sound is {seconds:.1} seconds long, and the synth takes at most {:.1}",
                MAX_DATA as f64 / 2.0 / RATE as f64
            ),
            FileError::Wav(e) => f.write_str(e),
        }
    }
}

/// A sample: its name and its 16-bit little-endian PCM bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sample {
    pub name: String,
    pub data: Vec<u8>,
}

impl Sample {
    pub fn check(self) -> Result<Sample, FileError> {
        if self.data.len() < 2 {
            return Err(FileError::Empty);
        }
        if self.data.len() > MAX_DATA {
            return Err(FileError::TooLong { seconds: self.data.len() as f64 / 2.0 / RATE as f64 });
        }
        Ok(self)
    }
}

/// Reads MCC's sample archive: `22 serialization::archive 10 0 4 <tag> <name>
/// 1 0 0 18 <tags> 0 0 1 <count> <count signed bytes>`.
pub fn parse_mfs(text: &str) -> Result<Sample, FileError> {
    let mut words = WordReader { text, pos: 0 };
    if words.word() != Some("22") || words.word() != Some("serialization::archive") {
        return Err(FileError::NotSample);
    }
    for _ in 0..3 {
        words.number().ok_or(FileError::NotSample)?;
    }
    words.string().ok_or(FileError::NotSample)?;
    let name = words.string().ok_or(FileError::NotSample)?.to_string();
    for _ in 0..3 {
        words.number().ok_or(FileError::NotSample)?;
    }
    words.string().ok_or(FileError::NotSample)?;
    for _ in 0..3 {
        words.number().ok_or(FileError::NotSample)?;
    }
    let count = words.number().ok_or(FileError::NotSample)?;
    if count < 0 {
        return Err(FileError::NotSample);
    }
    let mut data = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let v = words.number().ok_or(FileError::Truncated)?;
        data.push(i8::try_from(v).map_err(|_| FileError::BadValue)? as u8);
    }
    if data.len() % 2 == 1 {
        data.pop();
    }
    Sample { name: clean_name(&name), data }.check()
}

pub fn write_mfs(s: &Sample) -> String {
    let name = clean_name(&s.name);
    let mut out = String::with_capacity(s.data.len() * 4 + 100);
    out += &format!(
        "22 serialization::archive 10 0 4 8 DEVBUILD {} {} 1 0 0 18 000000000000000000 0 0 1 {}",
        name.len(),
        name,
        s.data.len()
    );
    for &b in &s.data {
        out.push(' ');
        out += &(b as i8).to_string();
    }
    out.push_str("\r\n");
    out
}

struct WordReader<'a> {
    text: &'a str,
    pos: usize,
}

impl<'a> WordReader<'a> {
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
    fn string(&mut self) -> Option<&'a str> {
        let n = self.number()? as usize;
        let start = self.pos + 1;
        let s = self.text.get(start..start + n)?;
        self.pos = start + n;
        Some(s)
    }
}

// Protocol ----------------------------------------------------------------------

/// Called with bytes done so far; returning false stops the transfer.
pub type Progress<'a> = &'a mut dyn FnMut(usize) -> bool;

/// Sending stopped because the progress callback asked.
pub const CANCELLED: Error = Error::BadReply("cancelled");

fn header_chunk(h: &[u8; HEADER_LEN]) -> Vec<u8> {
    let mut bytes = h.to_vec();
    bytes.resize(CHUNK_DATA, 0xff);
    pack7(&bytes)
}

impl<L: Link> Client<L> {
    pub fn read_sample_entry(&mut self, slot: u8) -> Result<SampleEntry, Error> {
        let step = "reading the sample list";
        let mut last = Error::NoReply(step);
        for _ in 0..3 {
            let r = self
                .ask(OP_SELECT, &[slot], &[OP_READY], STEP_MS, step)
                .and_then(|_| self.ask(OP_NEXT, &[0], &[OP_CHUNK, OP_LAST], STEP_MS, step));
            match r {
                Ok((_, p)) => return SampleEntry::from_bytes(slot, &unpack7(&p)).ok_or(Error::BadReply(step)),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    pub fn read_sample_list(&mut self) -> Result<Vec<SampleEntry>, Error> {
        (0..SAMPLE_SLOTS).map(|n| self.read_sample_entry(n)).collect()
    }

    /// Downloads a sample's audio. A failed page is read again once.
    pub fn read_sample(&mut self, entry: &SampleEntry, progress: Progress) -> Result<Vec<u8>, Error> {
        let step = "reading a sample";
        let len = entry.data_len();
        let pages = len.div_ceil(PAGE);
        let mut data = Vec::with_capacity(len);
        let mut page = 0;
        let mut retried = false;
        while page < pages {
            match self.read_page(entry.slot, page, (len - page * PAGE).min(PAGE)) {
                Ok(bytes) => {
                    data.extend(bytes);
                    page += 1;
                    if !progress(data.len()) {
                        return Err(CANCELLED);
                    }
                }
                Err(e) if retried => return Err(e),
                Err(_) => {
                    // The page pointer only moves forward: select again and skip.
                    retried = true;
                    self.ask(OP_SELECT, &[entry.slot], &[OP_READY], STEP_MS, step)?;
                    for p in 0..page {
                        self.ask(OP_PAGE_READ, &[entry.slot, (p & 127) as u8], &[OP_READY], STEP_MS, step)?;
                    }
                    continue;
                }
            }
            retried = false;
        }
        Ok(data)
    }

    /// Reads the next page, after a select (0x5B) or the previous page.
    fn read_page(&mut self, slot: u8, page: usize, want: usize) -> Result<Vec<u8>, Error> {
        let step = "reading a sample";
        if page == 0 {
            self.ask(OP_SELECT, &[slot], &[OP_READY], STEP_MS, step)?;
        }
        self.ask(OP_PAGE_READ, &[slot, (page & 127) as u8], &[OP_READY], STEP_MS, step)?;
        let mut out = Vec::with_capacity(PAGE);
        while out.len() < want {
            let (op, p) = self.ask(OP_NEXT, &[0], &[OP_CHUNK, OP_LAST], STEP_MS, step)?;
            let bytes = unpack7(&p);
            let n = (PAGE - out.len()).min(CHUNK_DATA);
            out.extend_from_slice(&bytes[..n.min(bytes.len())]);
            if op == OP_LAST {
                break;
            }
        }
        if out.len() < want {
            return Err(Error::BadReply(step));
        }
        out.truncate(want);
        Ok(out)
    }

    /// Asks whether a sample of `size` bytes (header included) fits in `slot`,
    /// counting the space of the sample it would replace.
    pub fn sample_space(&mut self, slot: u8, size: u32) -> Result<Space, Error> {
        let step = "checking free space";
        self.ask(OP_SPACE, &[slot], &[OP_NEXT], STEP_MS, step)?;
        self.ask(OP_READY, &[], &[OP_NEXT], STEP_MS, step)?;
        let h = SampleEntry::header(slot, size, 1, "");
        let (_, p) = self.ask(OP_LAST, &header_chunk(&h), &[OP_CHUNK], WRITE_MS, step)?;
        Ok(match p.first() {
            Some(1) => Space::Fits,
            Some(2) => Space::Fragmented,
            _ => Space::Full,
        })
    }

    fn write_sample_header(&mut self, h: &[u8; HEADER_LEN], step: &'static str) -> Result<(), Error> {
        self.ask(OP_HEADER_WRITE, &[h[0x17]], &[OP_NEXT], STEP_MS, step)?;
        self.ask(OP_READY, &[], &[OP_NEXT], STEP_MS, step)?;
        self.ask(OP_LAST, &header_chunk(h), &[OP_NEXT], WRITE_MS, step)?;
        Ok(())
    }

    /// Erases a sample, then checks that its entry reads as empty.
    pub fn delete_sample(&mut self, slot: u8) -> Result<(), Error> {
        self.write_sample_header(&SampleEntry::header(slot, 0, 0, ""), "deleting a sample")?;
        if self.read_sample_entry(slot)?.used { Err(Error::Mismatch) } else { Ok(()) }
    }

    /// Swaps two directory entries (the samples stay where they are in flash).
    pub fn swap_samples(&mut self, a: u8, b: u8) -> Result<(), Error> {
        let before = (self.read_sample_entry(a)?, self.read_sample_entry(b)?);
        self.ask(OP_SWAP, &[a, b], &[OP_NEXT], WRITE_MS, "moving a sample")?;
        let after = (self.read_sample_entry(a)?, self.read_sample_entry(b)?);
        let same = |x: &SampleEntry, y: &SampleEntry| x.used == y.used && x.address == y.address && x.name == y.name;
        if same(&after.0, &before.1) && same(&after.1, &before.0) { Ok(()) } else { Err(Error::Mismatch) }
    }

    /// Writes a sample into `slot`, replacing what is there. The caller checks
    /// the space first. If sending fails or is cancelled, the slot is erased
    /// so no half-written sample is left.
    pub fn write_sample(&mut self, slot: u8, sample: &Sample, id: u16, progress: Progress) -> Result<(), Error> {
        let step = "writing a sample";
        let size = (sample.data.len() + HEADER_LEN) as u32;
        if size > MAX_SIZE || sample.data.is_empty() || id == 0 {
            return Err(Error::Mismatch);
        }
        self.write_sample_header(&SampleEntry::header(slot, size, id, &sample.name), step)?;
        let entry = self.read_sample_entry(slot)?;
        if !entry.used || entry.size != size || entry.tag != id {
            return Err(Error::Mismatch);
        }
        let sent = self.send_sample_data(slot, &sample.data, progress);
        let verified = sent.and_then(|_| self.check_sample(&entry, &sample.data));
        if let Err(e) = verified {
            let _ = self.delete_sample(slot);
            return Err(e);
        }
        Ok(())
    }

    fn send_sample_data(&mut self, slot: u8, data: &[u8], progress: Progress) -> Result<(), Error> {
        let step = "writing a sample";
        self.ask(OP_DATA_WRITE, &[slot, 0], &[OP_NEXT], STEP_MS, step)?;
        self.ask(OP_READY, &[], &[OP_NEXT], STEP_MS, step)?;
        let pages: Vec<&[u8]> = data.chunks(PAGE).collect();
        for (pi, page) in pages.iter().enumerate() {
            let chunks: Vec<&[u8]> = page.chunks(CHUNK_DATA).collect();
            for (ci, chunk) in chunks.iter().enumerate() {
                let last = pi == pages.len() - 1 && ci == chunks.len() - 1;
                let mut bytes = chunk.to_vec();
                bytes.resize(CHUNK_DATA, 0);
                let timeout = if ci == chunks.len() - 1 { WRITE_MS } else { STEP_MS };
                self.ask(if last { OP_LAST } else { OP_CHUNK }, &pack7(&bytes), &[OP_NEXT], timeout, step)?;
            }
            if !progress(pi * PAGE + page.len()) {
                return Err(CANCELLED);
            }
        }
        Ok(())
    }

    /// Reads back the first and last pages and compares them.
    fn check_sample(&mut self, entry: &SampleEntry, data: &[u8]) -> Result<(), Error> {
        let pages = data.len().div_ceil(PAGE);
        let first = self.read_page(entry.slot, 0, data.len().min(PAGE))?;
        if first != data[..first.len()] {
            return Err(Error::Mismatch);
        }
        if pages > 1 {
            for p in 1..pages - 1 {
                self.ask(OP_PAGE_READ, &[entry.slot, (p & 127) as u8], &[OP_READY], STEP_MS, "checking a sample")?;
            }
            let start = (pages - 1) * PAGE;
            let last = self.read_page(entry.slot, pages - 1, data.len() - start)?;
            if last != data[start..] {
                return Err(Error::Mismatch);
            }
        }
        Ok(())
    }
}

// Simulated synth -------------------------------------------------------------------

/// The sample half of handler 0804acc8, for tests.
pub mod sim {
    use super::*;

    /// A stored sample: address, size with header, name, audio, ID.
    pub type Stored = (u32, u32, String, Vec<u8>, u16);

    #[derive(Default)]
    pub struct Synth {
        pub entries: Vec<Option<Stored>>,
        buffer: Vec<u8>,
        state: u8,
        offset: usize,
        /// Page reading position (bytes after the header) and slot.
        read: (usize, usize),
        /// Slot being written, and the bytes written so far.
        writing: Option<(usize, Vec<u8>)>,
        pub drop_reply: Option<usize>,
        sent: usize,
    }

    impl Synth {
        pub fn new() -> Self {
            Synth { entries: vec![None; 128], buffer: vec![0xff; PAGE], ..Default::default() }
        }

        pub fn store(&mut self, slot: usize, name: &str, data: Vec<u8>) {
            let address = self.allocate(data.len() as u32 + 24, slot).unwrap();
            self.entries[slot] = Some((address, data.len() as u32 + 24, name.into(), data, slot as u16 + 1));
        }

        fn footprint(size: u32) -> u32 {
            (size & !0xfff) + 0x1000
        }

        fn allocate(&self, size: u32, skip: usize) -> Option<u32> {
            let mut used: Vec<(u32, u32)> = self
                .entries
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != skip)
                .filter_map(|(_, e)| e.as_ref().map(|e| (e.0, e.0 + Self::footprint(e.1))))
                .collect();
            used.sort();
            let mut at = 0x28_1000;
            for (a, b) in used {
                if a >= at && a - at >= Self::footprint(size) {
                    return Some(at);
                }
                at = at.max(b);
            }
            (0x28_1000 + POOL - at >= Self::footprint(size)).then_some(at)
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

        fn decode(&mut self, p: &[u8]) {
            let n = (PAGE - self.offset).min(CHUNK_DATA);
            let bytes = unpack7(p);
            self.buffer[self.offset..self.offset + n].copy_from_slice(&bytes[..n]);
            self.offset += n;
        }

        fn flush(&mut self) {
            if let Some((slot, written)) = &mut self.writing {
                let slot = *slot;
                if let Some(e) = self.entries[slot].as_mut() {
                    let room = e.1 as usize - 24 - written.len();
                    written.extend_from_slice(&self.buffer[..room.min(PAGE)]);
                    e.3 = written.clone();
                }
            }
            self.offset = 0;
        }

        fn header(&self) -> (u32, String, usize, u16) {
            let b = &self.buffer;
            let size = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
            let name = b[0x0a..0x17].iter().take_while(|&&c| c != 0).map(|&c| c as char).collect();
            (size, name, b[0x17] as usize, u16::from_le_bytes([b[8], b[9]]))
        }

        fn entry_bytes(&self, slot: usize) -> Vec<u8> {
            match &self.entries[slot] {
                None => {
                    let mut b = vec![0u8; 24];
                    b[0x17] = 0xff;
                    b
                }
                Some((addr, size, name, _, id)) => {
                    let mut b = SampleEntry::header(slot as u8, *size, *id, name).to_vec();
                    b[0..4].copy_from_slice(&addr.to_le_bytes());
                    b
                }
            }
        }

        pub fn handle(&mut self, f: &[u8]) -> Option<Vec<u8>> {
            let (serial, op, p) = (f[6], f[8], &f[9..f.len() - 1]);
            match op {
                OP_SPACE | OP_HEADER_WRITE => {
                    self.buffer = vec![0xff; PAGE];
                    self.state = if op == OP_SPACE { 0x10 } else { 0x0e };
                    self.reply(serial, OP_NEXT, &[])
                }
                OP_DATA_WRITE => {
                    self.state = 0x0b;
                    self.reply(serial, OP_NEXT, &[])
                }
                OP_READY => {
                    self.state = match self.state {
                        0x0b => 0x0c,
                        0x0e => 0x0f,
                        0x10 => 0x11,
                        _ => return None,
                    };
                    self.offset = 0;
                    self.reply(serial, OP_NEXT, &[])
                }
                OP_CHUNK | OP_LAST => {
                    if f[7] & 7 != 0 {
                        return None;
                    }
                    self.decode(p);
                    match (self.state, op) {
                        (0x0c, OP_CHUNK) => {
                            if self.offset >= PAGE {
                                self.flush();
                            }
                        }
                        (0x0c, OP_LAST) => {
                            self.flush();
                            self.writing = None;
                        }
                        (0x0f, OP_LAST) => {
                            let (size, name, slot, id) = self.header();
                            if size == 0 {
                                self.entries[slot] = None;
                            } else if size <= MAX_SIZE
                                && let Some(addr) = self.allocate(size, slot)
                            {
                                self.entries[slot] = Some((addr, size, name, Vec::new(), id));
                                self.writing = Some((slot, Vec::new()));
                            } else {
                                self.entries[slot] = None;
                            }
                        }
                        (0x11, OP_LAST) => {
                            let (size, _, slot, _) = self.header();
                            let fits = size > MAX_SIZE || self.allocate(size, slot).is_some();
                            return self.reply(serial, OP_CHUNK, &[if fits { 1 } else { 0 }]);
                        }
                        (0x0f | 0x11, OP_CHUNK) => {}
                        _ => return None,
                    }
                    self.reply(serial, OP_NEXT, &[])
                }
                OP_SELECT => {
                    let slot = p[0] as usize;
                    self.buffer = self.entry_bytes(slot);
                    self.buffer.resize(PAGE, 0);
                    self.read = (0, slot);
                    self.state = 0x0d;
                    self.offset = 0;
                    self.reply(serial, OP_READY, &[])
                }
                OP_PAGE_READ => {
                    let (at, slot) = self.read;
                    self.buffer = vec![0; PAGE];
                    if let Some(e) = &self.entries[slot] {
                        let data = &e.3;
                        if at < data.len() {
                            let end = (at + PAGE).min(data.len());
                            self.buffer[..end - at].copy_from_slice(&data[at..end]);
                        }
                    }
                    self.read.0 += PAGE;
                    self.state = 0x0a;
                    self.offset = 0;
                    self.reply(serial, OP_READY, &[])
                }
                OP_NEXT => {
                    if self.state != 0x0a && self.state != 0x0d {
                        return None;
                    }
                    let n = (PAGE - self.offset).min(CHUNK_DATA);
                    let mut chunk = self.buffer[self.offset..self.offset + n].to_vec();
                    chunk.resize(CHUNK_DATA, 0);
                    self.offset += n;
                    let last = self.offset >= PAGE;
                    let packed = pack7(&chunk);
                    self.reply(serial, if last { OP_LAST } else { OP_CHUNK }, &packed)
                }
                OP_SWAP => {
                    self.entries.swap(p[0] as usize, p[1] as usize);
                    self.reply(serial, OP_NEXT, &[])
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

    fn audio(len: usize, seed: u8) -> Vec<u8> {
        (0..len).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed)).collect()
    }

    #[test]
    fn entry_round_trip() {
        let mut b = SampleEntry::header(5, 144_836, 0x66a2, "Piano Pop").to_vec();
        b[0..4].copy_from_slice(&0x28_1000u32.to_le_bytes());
        let e = SampleEntry::from_bytes(5, &b).unwrap();
        assert_eq!((e.used, e.size, e.address, e.tag, e.name.as_str(), e.data_len()), (true, 144_836, 0x28_1000, 0x66a2, "Piano Pop", 144_812));
        assert_eq!(e.footprint(), 0x24000);
        let mut empty = vec![0u8; 24];
        empty[0x17] = 0xff;
        assert!(!SampleEntry::from_bytes(0, &empty).unwrap().used);
        assert_eq!(clean_name("A very long sample name"), "A very long");
    }

    #[test]
    fn write_read_delete_swap() {
        let mut synth = Synth::new();
        synth.store(0, "Kick", audio(5000, 1));
        let mut c = Client::new(&mut synth, 0);
        let s = Sample { name: "Long Pad".into(), data: audio(3 * 4096 + 1234, 7) };
        assert_eq!(c.sample_space(3, s.data.len() as u32 + 24), Ok(Space::Fits));
        let mut seen = 0;
        c.write_sample(3, &s, 77, &mut |n| {
            seen = n;
            true
        })
        .unwrap();
        assert_eq!(seen, s.data.len());
        let e = c.read_sample_entry(3).unwrap();
        assert_eq!((e.name.as_str(), e.data_len(), e.tag), ("Long Pad", s.data.len(), 77));
        assert_eq!(c.read_sample(&e, &mut |_| true).unwrap(), s.data);
        let list = c.read_sample_list().unwrap();
        assert_eq!(list.iter().filter(|e| e.used).count(), 2);
        assert_eq!(free_bytes(&list), POOL - 0x2000 - 0x4000);
        c.swap_samples(3, 4).unwrap();
        assert!(!c.read_sample_entry(3).unwrap().used);
        assert_eq!(c.read_sample_entry(4).unwrap().name, "Long Pad");
        c.delete_sample(4).unwrap();
        assert!(!c.read_sample_entry(4).unwrap().used);
    }

    #[test]
    fn exact_page_and_tiny_samples() {
        for len in [4096usize, 8192, 2, 28, 30] {
            let mut synth = Synth::new();
            let mut c = Client::new(&mut synth, 0);
            let s = Sample { name: "X".into(), data: audio(len, 3) };
            c.write_sample(9, &s, 5, &mut |_| true).unwrap();
            let e = c.read_sample_entry(9).unwrap();
            assert_eq!(c.read_sample(&e, &mut |_| true).unwrap(), s.data, "length {len}");
        }
    }

    #[test]
    fn cancel_or_failure_leaves_slot_empty() {
        let mut synth = Synth::new();
        let mut c = Client::new(&mut synth, 0);
        let s = Sample { name: "Big".into(), data: audio(20_000, 2) };
        assert_eq!(c.write_sample(1, &s, 5, &mut |n| n < 8192), Err(CANCELLED));
        assert!(!c.read_sample_entry(1).unwrap().used);
        let mut synth = Synth::new();
        synth.drop_reply = Some(60);
        let mut c = Client::new(&mut synth, 0);
        assert!(c.write_sample(1, &s, 5, &mut |_| true).is_err());
        assert!(!c.read_sample_entry(1).unwrap().used);
    }

    #[test]
    fn lost_page_reply_is_read_again() {
        let mut synth = Synth::new();
        synth.store(2, "Loop", audio(10_000, 9));
        synth.drop_reply = Some(200);
        let mut c = Client::new(&mut synth, 0);
        let e = c.read_sample_entry(2).unwrap();
        assert_eq!(c.read_sample(&e, &mut |_| true).unwrap(), audio(10_000, 9));
    }

    #[test]
    fn space_and_gaps() {
        let mut synth = Synth::new();
        synth.store(0, "A", audio(100, 0));
        synth.store(1, "B", audio(100, 0));
        let mut c = Client::new(&mut synth, 0);
        c.delete_sample(0).unwrap();
        let list = c.read_sample_list().unwrap();
        assert_eq!(largest_gap(&list), MAX_SIZE);
        assert_eq!(c.sample_space(5, MAX_SIZE).unwrap(), Space::Fits);
    }

    #[test]
    fn ids_are_nonzero_and_unique() {
        let data = audio(1000, 4);
        let mut list: Vec<SampleEntry> = (0..3u8)
            .map(|slot| SampleEntry { slot, used: false, address: 0, size: 0, tag: 0, name: String::new() })
            .collect();
        let id = new_id(&data, 2, &list);
        assert_ne!(id, 0);
        assert_eq!(new_id(&data, 2, &list), id);
        list[0] = SampleEntry { slot: 0, used: true, address: 0, size: 100, tag: id, name: "A".into() };
        assert_eq!(new_id(&data, 2, &list), id.wrapping_add(1).max(1));
        // The sample being replaced does not block its own ID.
        assert_eq!(new_id(&data, 0, &list), id);
    }

    #[test]
    fn mfs_round_trip() {
        let s = Sample { name: "Piano Pop".into(), data: vec![1, 0, 0xff, 0xff, 0x80, 0x7f] };
        let text = write_mfs(&s);
        assert!(text.starts_with("22 serialization::archive 10 0 4 8 DEVBUILD 9 Piano Pop 1 0 0 18 000000000000000000 0 0 1 6 1 0 -1 -1 -128 127"));
        assert_eq!(parse_mfs(&text), Ok(s));
        assert_eq!(parse_mfs("22 serialization::archive 10 0 4 8 DEVBUILD 1 X 1 0 0 18 000000000000000000 0 0 1 4 1 2"), Err(FileError::Truncated));
        assert_eq!(parse_mfs("RIFF"), Err(FileError::NotSample));
    }
}
