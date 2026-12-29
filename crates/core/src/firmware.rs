//! Telling patched, older patched and stock firmware apart.
//!
//! From patch 0.7 on, selector 30 answers with the patch version and a
//! feature bitmap. Patch 0.6 has no version selector but is the first to
//! answer selector 11 (preset name). Older patches answer only the earlier
//! selectors, and stock firmware answers none of them.

use crate::text::Words;

pub const VERSION_SELECTOR: u8 = 30;
/// Address tag of the version reply.
pub const VERSION_TAG: u32 = 46;

pub mod feature {
    pub const MATRIX: u32 = 1 << 0;
    pub const RATES: u32 = 1 << 1;
    pub const TEMPO: u32 = 1 << 2;
    pub const UTILITY: u32 = 1 << 3;
    pub const TOUCH: u32 = 1 << 4;
    pub const TRAINING: u32 = 1 << 5;
    pub const PRESET_NAMES: u32 = 1 << 6;
    pub const MODES: u32 = 1 << 7;
    /// Selector 30 answers with the version (patch 0.7 on).
    pub const VERSION: u32 = 1 << 8;
    /// Everything patch 0.6 provides.
    pub const V0_6: u32 = 0xff;
    /// Everything patch 0.7 provides.
    pub const V0_7: u32 = V0_6 | VERSION;
    /// Selector 31: Utility item, editing state and the value text the
    /// display shows (patch 0.8 on). Patch 0.8 drops selector 4 (bit 3).
    pub const UTILITY_TEXT: u32 = 1 << 9;
    /// Everything patch 0.8 provides.
    pub const V0_8: u32 = (V0_7 & !UTILITY) | UTILITY_TEXT;
    /// Selectors 32 and 33: the synced LFO and arp/sequence division
    /// indexes, one each (patch 0.9 on). Patch 0.9 drops selector 2 (bit 1).
    pub const RATE_SELECTORS: u32 = 1 << 10;
    /// Selector 31 also reports the save screens and pop-up messages
    /// (patch 0.9 on).
    pub const SAVE_TEXT: u32 = 1 << 11;
    /// Everything patch 0.9 provides.
    pub const V0_9: u32 = (V0_8 & !RATES) | RATE_SELECTORS | SAVE_TEXT;
    /// Selector 34: the current sample's directory slot, like a mode
    /// selector with table index 16 (patch 1.0 on).
    pub const SAMPLE_SLOT: u32 = 1 << 12;
    /// Everything patch 1.0 provides.
    pub const V1_0: u32 = V0_9 | SAMPLE_SLOT;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Version {
    pub major: u8,
    pub minor: u8,
}

impl Version {
    pub const V0_6: Version = Version { major: 0, minor: 6 };
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

impl std::str::FromStr for Version {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        let (a, b) = s.split_once('.').ok_or_else(|| format!("bad version {s}"))?;
        Ok(Version { major: a.parse().map_err(|_| s.to_string())?, minor: b.parse().map_err(|_| s.to_string())? })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Version {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.major, self.minor).cmp(&(other.major, other.minor))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Firmware {
    /// Still finding out.
    Unknown,
    /// Answers no custom selector: stock or not a MicroFreak patch.
    Stock,
    /// Answers selector 1 but not selector 11: patches 0.1 to 0.5.
    OldPatch,
    /// Patch 0.6 or newer.
    Patched { version: Version, features: u32 },
}

impl Firmware {
    pub fn speech_supported(&self) -> bool {
        matches!(self, Firmware::Patched { .. })
    }
    pub fn describe(&self) -> String {
        match self {
            Firmware::Unknown => "Checking firmware".into(),
            Firmware::Stock => "Patched firmware not found".into(),
            Firmware::OldPatch => "Patch older than 0.6".into(),
            Firmware::Patched { version, .. } => format!("Patch {version}"),
        }
    }
}

/// Decodes a version reply.
pub fn decode_version(words: Words) -> Option<(Version, u32)> {
    if words.address & 63 != VERSION_TAG {
        return None;
    }
    let major = ((words.address >> 6) & 31) as u8;
    let minor = ((words.address >> 11) & 31) as u8;
    Some((Version { major, minor }, words.amount))
}

pub fn encode_version_address(v: Version) -> u32 {
    VERSION_TAG | ((v.major as u32 & 31) << 6) | ((v.minor as u32 & 31) << 11)
}

/// Evidence-based detector. Feed it every incoming SysEx and the time.
#[derive(Debug)]
pub struct Detector {
    deadline: u64,
    next_probe: u64,
    ready: bool,
    pub state: Firmware,
    focus_seen: bool,
    name_seen: bool,
}

/// How long to wait for a version reply or a preset-name reply.
pub const DETECT_MS: u64 = 4000;
pub const BOOT_TIMEOUT_MS: u64 = 20_000;
const RETRY_MS: u64 = 750;
// Utility > Controls > Osc Knob Speed. Stock 5.0.0.2084 handles this
// read (08047120) in the same dispatcher as the patch hook (08046f98).
const OSC_KNOB_SPEED: u8 = 0x4c;

impl Detector {
    pub fn new(now: u64) -> Self {
        Self {
            deadline: now + BOOT_TIMEOUT_MS,
            next_probe: now + RETRY_MS,
            ready: false,
            state: Firmware::Unknown,
            focus_seen: false,
            name_seen: false,
        }
    }

    /// The initial version request can be lost before the main loop starts.
    /// Retry it even after the first response, until the patch is identified.
    pub fn probe(&mut self, now: u64, session: &mut crate::session::Session) -> Option<Vec<u8>> {
        if self.state != Firmware::Unknown || now < self.next_probe || now >= self.deadline {
            return None;
        }
        self.next_probe = now + RETRY_MS;
        session.send_selector(VERSION_SELECTOR);
        (!self.ready).then(|| session.packet(crate::transfer::OP_GLOBAL_READ, &[OSC_KNOB_SPEED]))
    }

    fn mark_ready(&mut self, now: u64) {
        if !self.ready {
            self.ready = true;
            self.deadline = self.deadline.min(now + DETECT_MS);
            self.next_probe = now;
        }
    }

    /// Returns the new state when it changes.
    pub fn midi(&mut self, now: u64, data: &[u8]) -> Option<Firmware> {
        if data.len() == 12 && data[5] == 127 && data[7] == 2 && data[11] == 247
            && matches!(crate::transfer::global_reply(data), Some((OSC_KNOB_SPEED, 0 | 1)))
        {
            self.mark_ready(now);
            return None;
        }
        let words = crate::text::decode_words(data)?;
        if let Some((version, features)) = decode_version(words) {
            return self.set(Firmware::Patched { version, features });
        }
        if crate::text::decode_focus(data).is_some() {
            self.mark_ready(now);
            self.focus_seen = true;
        }
        if words.address & 63 == 48 {
            // Patch 0.7 also answers preset names, so this means 0.6 only
            // once the wait passes without a version reply (see tick).
            self.mark_ready(now);
            self.name_seen = true;
            if self.state == Firmware::OldPatch || self.state == Firmware::Stock {
                return self.set(Firmware::Patched { version: Version::V0_6, features: feature::V0_6 });
            }
        }
        None
    }

    /// Call periodically. Settles the state once the wait is over.
    pub fn tick(&mut self, now: u64) -> Option<Firmware> {
        if self.state != Firmware::Unknown || now < self.deadline {
            return None;
        }
        self.set(if self.name_seen {
            Firmware::Patched { version: Version::V0_6, features: feature::V0_6 }
        } else if self.focus_seen {
            Firmware::OldPatch
        } else {
            Firmware::Stock
        })
    }

    fn set(&mut self, state: Firmware) -> Option<Firmware> {
        if self.state == state {
            return None;
        }
        // A later reply can upgrade Stock or OldPatch, never downgrade a patch.
        if matches!(self.state, Firmware::Patched { .. }) && !matches!(state, Firmware::Patched { .. }) {
            return None;
        }
        self.state = state;
        Some(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::encode_words;

    const READY: [u8; 12] = [240, 0, 32, 107, 7, 127, 3, 2, 0x42, 0x4c, 1, 247];

    #[test]
    fn boot_retries_version_and_stops_on_success() {
        use crate::session::{Output, Session};
        let mut s = Session::new(0, 0);
        s.start(0);
        s.send_selector(VERSION_SELECTOR);
        let mut d = Detector::new(0);
        for now in (RETRY_MS..=9000).step_by(RETRY_MS as usize) {
            s.advance(now);
            assert_eq!(d.tick(now), None);
            let read = d.probe(now, &mut s).unwrap();
            assert_eq!(&read[7..], &[1, 0x43, 0x4c, 247]);
            s.drain();
        }
        d.midi(9010, &READY);
        s.advance(9010);
        assert_eq!(d.probe(9010, &mut s), None);
        s.advance(9100);
        assert!(s.drain().iter().any(|o| matches!(o, Output::Send(p) if p[8..] == [75, 77, 70, 30, 247])));
        let version = Version { major: 1, minor: 1 };
        let reply = encode_words(encode_version_address(version), feature::V1_0);
        assert_eq!(d.midi(9100, &reply), Some(Firmware::Patched { version, features: feature::V1_0 }));
        assert_eq!(d.probe(10000, &mut s), None);
        assert_eq!(d.tick(BOOT_TIMEOUT_MS), None);
    }

    #[test]
    fn only_a_matching_reply_starts_the_short_wait_and_never_extends_it() {
        let mut d = Detector::new(100);
        let mut other = READY;
        other[9] = 63;
        d.midi(200, &other);
        d.midi(300, &READY[..11]);
        assert_eq!(d.tick(6000), None);
        d.midi(6000, &READY);
        d.midi(8000, &READY);
        assert_eq!(d.tick(9999), None);
        assert_eq!(d.tick(10000), Some(Firmware::Stock));
        assert_eq!(d.tick(20100), None);

        let mut late = Detector::new(100);
        late.midi(19500, &READY);
        assert_eq!(late.tick(20099), None);
        assert_eq!(late.tick(20100), Some(Firmware::Stock));
    }

    #[test]
    fn version_reply() {
        let v = Version { major: 0, minor: 7 };
        let mut d = Detector::new(0);
        assert_eq!(
            d.midi(0, &encode_words(encode_version_address(v), 0x1ff)),
            Some(Firmware::Patched { version: v, features: 0x1ff })
        );
    }

    #[test]
    fn name_reply_means_0_6_and_silence_means_stock() {
        let mut d = Detector::new(0);
        assert_eq!(d.midi(0, &encode_words(48 | (3 << 6), 0x6554)), None);
        assert_eq!(d.tick(DETECT_MS - 1), None);
        assert_eq!(d.tick(DETECT_MS), Some(Firmware::Patched { version: Version::V0_6, features: feature::V0_6 }));
        // A name reply before the version reply must not settle on 0.6.
        let mut n = Detector::new(0);
        let v = Version { major: 0, minor: 7 };
        n.midi(0, &encode_words(48, 0x6554));
        assert_eq!(n.midi(0, &encode_words(encode_version_address(v), feature::V0_7)), Some(Firmware::Patched { version: v, features: feature::V0_7 }));
        assert_eq!(n.tick(DETECT_MS), None);
        let mut s = Detector::new(0);
        assert_eq!(s.tick(BOOT_TIMEOUT_MS - 1), None);
        assert_eq!(s.tick(BOOT_TIMEOUT_MS), Some(Firmware::Stock));
        let mut o = Detector::new(0);
        o.midi(0, &encode_words(3, 0));
        assert_eq!(o.tick(DETECT_MS), Some(Firmware::OldPatch));
    }

    /// The last frame VerifyFocus records is the emulated patch 0.7 version reply.
    #[test]
    fn emulated_0_7_reply() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/frames-v0.7.txt");
        let text = std::fs::read_to_string(path).unwrap();
        let last = text.split_whitespace().last().unwrap();
        let mut frame = vec![0xf0];
        frame.extend(hex::decode(last).unwrap());
        frame.push(0xf7);
        let mut d = Detector::new(0);
        assert_eq!(
            d.midi(0, &frame),
            Some(Firmware::Patched { version: Version { major: 0, minor: 7 }, features: feature::V0_7 })
        );
    }

    /// Patch 0.8's version reply is the last frame VerifyFocus records.
    #[test]
    fn emulated_0_8_reply() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/frames-v0.8.txt");
        let text = std::fs::read_to_string(path).unwrap();
        let mut frame = vec![0xf0];
        frame.extend(hex::decode(text.split_whitespace().last().unwrap()).unwrap());
        frame.push(0xf7);
        assert_eq!(
            Detector::new(0).midi(0, &frame),
            Some(Firmware::Patched { version: Version { major: 0, minor: 8 }, features: feature::V0_8 })
        );
        assert_eq!(feature::V0_8, 0x3f7);
    }

    /// Patch 0.9's version reply is the last frame VerifyFocus records.
    #[test]
    fn emulated_0_9_reply() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/frames-v0.9.txt");
        let text = std::fs::read_to_string(path).unwrap();
        let mut frame = vec![0xf0];
        frame.extend(hex::decode(text.split_whitespace().last().unwrap()).unwrap());
        frame.push(0xf7);
        assert_eq!(
            Detector::new(0).midi(0, &frame),
            Some(Firmware::Patched { version: Version { major: 0, minor: 9 }, features: feature::V0_9 })
        );
        assert_eq!(feature::V0_9, 0xff5);
    }

    #[test]
    fn emulated_1_0_reply() {
        check_sample_frames(0);
    }

    #[test]
    fn emulated_1_1_reply() {
        check_sample_frames(1);
    }

    // Both versions report the same features and three sample slots after frame 330.
    fn check_sample_frames(minor: u8) {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../../testdata/frames-v1.{minor}.txt"));
        let text = std::fs::read_to_string(path).unwrap();
        let frames: Vec<Vec<u8>> = text
            .split_whitespace()
            .map(|h| {
                let mut f = vec![0xf0];
                f.extend(hex::decode(h).unwrap());
                f.push(0xf7);
                f
            })
            .collect();
        assert_eq!(frames.len(), 334);
        assert_eq!(
            Detector::new(0).midi(0, &frames[330]),
            Some(Firmware::Patched { version: Version { major: 1, minor }, features: feature::V1_0 })
        );
        assert_eq!(feature::V1_0, 0x1ff5);
        let slots: Vec<u32> = frames[331..]
            .iter()
            .map(|f| crate::text::decode_words(f).unwrap())
            .map(|w| {
                assert_eq!(w.address, 56 | (16 << 6));
                w.amount
            })
            .collect();
        assert_eq!(slots, [0, 52, 127]);
    }

    #[test]
    fn ordering() {
        assert!("0.7".parse::<Version>().unwrap() > Version::V0_6);
    }
}
