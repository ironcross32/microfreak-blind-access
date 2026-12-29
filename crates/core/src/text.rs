//! Speech text and decoding tables, ported word for word from the v0.6
//! companion (`matrix-focus.js` and `panel.js`). The golden test compares
//! this module's output against the JavaScript.

use std::collections::HashMap;
use std::sync::OnceLock;

pub const SOURCES: [&str; 5] = ["Cycling envelope", "Envelope", "LFO", "Pressure", "Key or arpeggiator"];
pub const COLUMNS: [&str; 7] = ["Pitch", "Wave", "Timbre", "Filter cutoff", "Assign 1", "Assign 2", "Assign 3"];

pub fn target_name(id: u32) -> Option<&'static str> {
    Some(match id {
        0x0000 => "Oscillator type",
        0x0001 => "Oscillator wave",
        0x0003 => "Oscillator timbre",
        0x0005 => "Oscillator shape",
        0x0101 => "Filter cutoff",
        0x0102 => "Filter resonance",
        0x0201 => "Cycling envelope rise",
        0x0203 => "Cycling envelope fall",
        0x0204 => "Cycling envelope hold",
        0x0206 => "Cycling envelope amount",
        0x0300 => "Glide",
        0x0402 => "Sequence division",
        0x0403 => "Tempo",
        0x0501 => "LFO division",
        0x0502 => "LFO rate",
        0x0601 => "Envelope attack",
        0x0602 => "Envelope decay and release",
        0x0603 => "Envelope sustain",
        0x0605 => "Filter amount",
        _ => return None,
    })
}

/// The 16-bit address and amount words of a custom `0x4B` reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Words {
    pub address: u32,
    pub amount: u32,
}

const REPLY_HEAD: [u8; 6] = [240, 0, 32, 107, 7, 127];

pub fn decode_words(d: &[u8]) -> Option<Words> {
    if d.len() != 15 || d[..6] != REPLY_HEAD || d[7] != 5 || d[8] != 75 || d[14] != 247 || d[9] & 7 != 0 {
        return None;
    }
    let flags = d[9] as u32;
    let word = |i: usize, high: u32, low: u32| -> u32 {
        (((d[i] as u32) | if flags & high != 0 { 128 } else { 0 }) << 8)
            | (d[i + 1] as u32)
            | if flags & low != 0 { 128 } else { 0 }
    };
    Some(Words { address: word(10, 64, 32), amount: word(12, 16, 8) })
}

/// Encodes words the way the firmware does. Used by tests and simulators.
pub fn encode_words(address: u32, amount: u32) -> Vec<u8> {
    let flags = ((address >> 9) & 64) | ((address >> 2) & 32) | ((amount >> 11) & 16) | ((amount >> 4) & 8);
    vec![
        240, 0, 32, 107, 7, 127, 0, 5, 75,
        flags as u8,
        ((address >> 8) & 127) as u8,
        (address & 127) as u8,
        ((amount >> 8) & 127) as u8,
        (amount & 127) as u8,
        247,
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Focus {
    pub cell: u32,
    pub selecting: bool,
    pub target: u32,
    pub amount: i32,
}

pub fn decode_focus(d: &[u8]) -> Option<Focus> {
    let Words { address, amount } = decode_words(d)?;
    let cell = address & 63;
    if cell >= 35 {
        return None;
    }
    Some(Focus {
        cell,
        selecting: address & 64 != 0,
        target: address >> 7,
        amount: if amount >= 32768 { amount as i32 - 65536 } else { amount as i32 },
    })
}

fn assignment(target: u32) -> String {
    if target == 511 {
        return "unrecognized assignment".into();
    }
    let group = target >> 4;
    let index = target & 15;
    if (10..=16).contains(&group) && index < 5 {
        return format!("{} to {} depth", SOURCES[index as usize], COLUMNS[(group - 10) as usize]);
    }
    let id = group * 256 + index;
    match target_name(id) {
        Some(name) => name.into(),
        None => format!("destination ID {id}"),
    }
}

/// JavaScript `String(Number((|amount| * 100 / 32768).toFixed(1)))`, exact
/// because the quotient is a dyadic rational.
fn depth_percent(amount: i32) -> String {
    let a = amount.unsigned_abs() as u64;
    if a * 500 < 8192 {
        return "less than 0.1".into();
    }
    // toFixed picks the larger n on a tie, which is round half up here.
    let tenths = (a * 250 + 4096) / 8192;
    if tenths.is_multiple_of(10) { format!("{}", tenths / 10) } else { format!("{}.{}", tenths / 10, tenths % 10) }
}

pub fn describe(current: &Focus, previous: Option<&Focus>) -> String {
    let column = (current.cell % 7) as usize;
    let mode = if current.selecting { "Selecting route" } else { "Editing depth" };
    let mut route = format!("{} to {}", SOURCES[(current.cell / 7) as usize], COLUMNS[column]);
    if column >= 4 {
        route.push_str(", ");
        route.push_str(&assignment(current.target));
    }
    let depth = if current.amount == 0 {
        "zero".to_string()
    } else {
        format!("{}{} percent", if current.amount < 0 { "minus " } else { "plus " }, depth_percent(current.amount))
    };
    match previous {
        Some(p) if p.cell == current.cell && p.target == current.target => {
            if p.selecting != current.selecting {
                format!("{mode}, {depth}.")
            } else if p.amount != current.amount {
                format!("{depth}.")
            } else {
                String::new()
            }
        }
        Some(p) if p.selecting && current.selecting => format!("{route}, {depth}."),
        _ => format!("{route}, {depth}. {mode}."),
    }
}

/// Panel-transmitted CC 9 values on 5.0.0.2084. Vocoder is last on the panel.
pub fn engine(value: u8) -> Option<&'static str> {
    Some(match value {
        5 => "Basic Waves",
        11 => "Super Wave",
        17 => "Wavetable",
        23 => "Harmo",
        29 => "Karplus Strong",
        34 => "Virtual Analog",
        40 => "Waveshaper",
        46 => "Two Operator FM",
        52 => "Formant",
        58 => "Chords",
        64 => "Speech",
        69 => "Modal",
        75 => "Noise",
        87 => "Bass",
        93 => "Saw X",
        98 => "Harm",
        104 => "Wave User",
        110 => "Sample",
        116 => "Scan Grains",
        122 => "Cloud Grains",
        127 => "Hit Grains",
        81 => "Vocoder",
        _ => return None,
    })
}

const COMMON_DIVISIONS: [&str; 10] = [
    "whole note", "half note", "half note triplet", "quarter note", "quarter note triplet",
    "eighth note", "eighth note triplet", "sixteenth note", "sixteenth note triplet", "thirty-second note",
];

/// Rate controls in the companion's iteration order: LFO (CC 94), then
/// arpeggiator or sequencer (CC 92).
pub const RATE_CCS: [u8; 2] = [94, 92];

pub fn rate_name(cc: u8) -> &'static str {
    if cc == 94 { "LFO" } else { "Arpeggiator or sequencer" }
}

pub fn rate_division(cc: u8, index: usize) -> Option<&'static str> {
    if cc == 94 {
        match index {
            0 => Some("eight whole notes"),
            1 => Some("four whole notes"),
            2 => Some("two whole notes"),
            i => COMMON_DIVISIONS.get(i - 3).copied(),
        }
    } else if index == 10 {
        Some("thirty-second note triplet")
    } else {
        COMMON_DIVISIONS.get(index).copied()
    }
}

/// Ordered like the sixteen Utility item tables in firmware 5.0.0.2084.
pub const MENU_PAGES: [&[&str]; 16] = [
    &["Preset", "Global"],
    &["Voice", "Modulations", "Preset Volume", "Scale", "Seq/Arp", "Vocoder"],
    &["MIDI", "Sync", "CV/Gate", "Controls", "Global Scale", "Master Tuning", "Mic Setting", "Misc"],
    &["Back", "Bend Range", "Glide Mode", "Unison Spread", "Unison Count"],
    &["Back", "Env Legato", "Env Snap", "LFO Retrig", "Press Mode", "Key/Arp Mode", "Velo Amp Mod"],
    &["Back", "Scale", "Root Note"],
    &["Back", "Seq Length", "Default Gate Length", "Seq 1 Smooth", "Seq 2 Smooth", "Seq 3 Smooth", "Seq 4 Smooth"],
    &["Back", "Vocoder Hiss Mode", "Vocoder Hiss Vol."],
    &["Back", "Input Chan", "Output Chan", "Output Dest", "Local", "Arp/Seq Midi Out", "Thru", "Knob Send CCs", "Merge"],
    &["Back", "Source", "Clock", "Global Tempo"],
    &["Back", "Pitch Format", "Gate Format", "Pressure Range", "0V Reference", "1V Reference"],
    &["Back", "Knob Catch", "Click to Load", "Osc Knob Speed", "KBD Sensitivity", "Aftertouch Curve", "Velocity Curve", "Relative Bend"],
    &["Back", "Scale", "Root Note"],
    &["Back", "Cent Offset", "A Reference"],
    &["Back", "Mic Gain", "Noise Gate", "Mic Detection"],
    &["Back", "Mem protect", "Oct LED Blink", "Reset settings"],
];

/// The sixteen Utility item tables in firmware 5.0.0.2084, by the low half of
/// their address as selector 31 reports it, in the page order of [MENU_PAGES].
pub const MENU_TABLES: [u32; 16] = [
    0x5dfc, 0x5cc0, 0x5c80, 0x5a88, 0x5a28, 0x5a70, 0x594c, 0x5c38,
    0x5e0c, 0x5e94, 0x59ec, 0x5b98, 0x5cf0, 0x5d08, 0x5e54, 0x5e74,
];

/// Display words for Utility values, spoken in full.
const VALUE_WORDS: [(&str, &str); 21] = [
    ("OFF", "Off"), ("ON", "On"), ("BOTH", "Both"), ("USB+KBD", "USB and keyboard"),
    ("MIDI+KBD", "MIDI and keyboard"), ("BOTH+KBD", "Both and keyboard"), ("Int", "Internal"),
    ("HarmoMinor", "Harmonic minor"), ("Penta", "Pentatonic"), ("Lin", "Linear"),
    ("Log", "Logarithmic"), ("Exp", "Exponential"), ("1V/Oct", "1 volt per octave"),
    ("Hz/V", "Hertz per volt"), ("1.2V/Oct", "1.2 volts per octave"), ("S-trig", "S-trigger"),
    ("V-Trig 5V", "V-trigger, 5 volts"), ("V-Trig 12V", "V-trigger, 12 volts"),
    ("2PPQ", "2 pulses per quarter note"), ("24PPQ", "24 pulses per quarter note"),
    ("48PPQ", "48 pulses per quarter note"),
];

fn digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}
/// JavaScript `/^-?\d+$/`.
fn integer(s: &str) -> bool {
    digits(s.strip_prefix('-').unwrap_or(s))
}
/// JavaScript `/^-?[\d.]+$/`.
fn decimal(s: &str) -> bool {
    let s = s.strip_prefix('-').unwrap_or(s);
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit() || b == b'.')
}

/// A Reference at a cent offset, worded like JavaScript's
/// `String(Number((440 * 2 ** (cents / 1200)).toFixed(2)))`.
fn a_reference(cents: i32) -> String {
    let fixed = format!("{:.2}", 440.0 * 2f64.powf(cents as f64 / 1200.0));
    fixed.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// The display text of a Utility value, as words. `page` is 1 to 16 (0 when
/// unrecognized) and `item` the row, as [MENU_PAGES] numbers them.
pub fn spoken_value(text: &str, page: usize, item: usize) -> String {
    let lines: Vec<&str> = text.split('\n').map(str::trim).filter(|s| !s.is_empty()).collect();
    // A Reference shows hertz over the cent offset. The display rounds the whole
    // hertz before appending hundredths, so speak the exact pitch from the cents.
    if page == 14 && item == 2 && lines.len() == 2 && integer(lines[1])
        && let Ok(cents) = lines[1].parse::<i32>()
    {
        return format!("{} hertz", a_reference(cents));
    }
    let t = lines.join(", ");
    if let Some((_, words)) = VALUE_WORDS.iter().find(|(display, _)| *display == t) {
        return words.to_string();
    }
    let b = t.as_bytes();
    if !b.is_empty() && (b'A'..=b'G').contains(&b[0]) {
        let rest = &t[1..];
        let (sharp, octave) = match rest.strip_prefix('#') {
            Some(r) => (true, r),
            None => (false, rest),
        };
        if octave.is_empty() || integer(octave) {
            return format!("{}{}{}", &t[..1], if sharp { " sharp" } else { "" },
                if octave.is_empty() { String::new() } else { format!(" {octave}") });
        }
    }
    if let Some(n) = t.strip_suffix("dB").filter(|n| integer(n)) {
        return format!("{n} decibels");
    }
    if let Some(n) = t.strip_suffix('%').filter(|n| digits(n)) {
        return format!("{n} percent");
    }
    if let Some(n) = t.strip_suffix('V').filter(|n| digits(n)) {
        return format!("{n} {}", if n == "1" { "volt" } else { "volts" });
    }
    if let Some(n) = t.strip_suffix(" st").filter(|n| decimal(n)) {
        return format!("{n} semitones");
    }
    if let Some(n) = t.strip_suffix("Hz").filter(|n| decimal(n)) {
        return format!("{n} hertz");
    }
    if integer(&t) {
        if page == 2 && item == 2 {
            return format!("{t} decibels"); // Preset Volume
        }
        if page == 14 && item == 1 {
            return format!("{t} cents"); // Cent Offset
        }
    }
    t
}

/// Saving a preset: the twelve categories in firmware order.
pub const SAVE_CATEGORIES: [&str; 12] =
    ["Bass", "Brass", "Keys", "Lead", "Organ", "Pad", "Percussion", "Sequence", "SFX", "Strings", "Template", "Vocoder"];

/// One save-screen reading from selector 31 (patch 0.9 on).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveState {
    /// 1 slot, 2 category, 3 name.
    pub step: u32,
    pub slot: u32,
    pub category: u32,
    pub cursor: usize,
    pub name: String,
}

/// The name character under the cursor, as words.
pub fn spoken_character(c: Option<char>) -> String {
    match c {
        None => "blank".into(),
        Some(' ') => "space".into(),
        Some(c) if c.is_ascii_uppercase() => format!("capital {c}"),
        Some(c) => c.to_string(),
    }
}

/// Speech for one save-screen reading: the whole screen on a new step or an
/// explicit read, otherwise only what changed.
pub fn describe_save(state: &SaveState, previous: Option<&SaveState>, explicit: bool) -> String {
    let category = SAVE_CATEGORIES
        .get(state.category as usize)
        .map_or_else(|| format!("category {}", state.category), |c| c.to_string());
    let character = spoken_character(state.name.chars().nth(state.cursor));
    let name = state.name.trim();
    match previous {
        Some(p) if !explicit && p.step == state.step => {
            if state.step == 1 && p.slot != state.slot {
                format!("Slot {}.", state.slot + 1)
            } else if state.step == 2 && p.category != state.category {
                format!("{category}.")
            } else if state.step == 3 && p.cursor != state.cursor {
                format!("Position {}, {character}.", state.cursor + 1)
            } else if state.step == 3 && p.name != state.name {
                format!("{character}.")
            } else {
                String::new()
            }
        }
        _ => match state.step {
            1 if name.is_empty() => format!("Save preset, slot {}.", state.slot + 1),
            1 => format!("Save preset, slot {}, {name}.", state.slot + 1),
            2 => format!("Save category, {category}."),
            _ => format!(
                "Save name, {}, position {}, {character}.",
                if name.is_empty() { "blank" } else { name },
                state.cursor + 1
            ),
        },
    }
}

/// A pop-up message's lines, as one sentence.
pub fn spoken_message(text: &str) -> String {
    let lines: Vec<&str> = text.split('\n').map(str::trim).filter(|l| !l.is_empty()).collect();
    lines.join(", ") + "."
}

/// A selector 31 reply: the usual words (tag 57) and the value text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuText {
    pub address: u32,
    pub amount: u32,
    pub text: String,
}

pub fn decode_menu_text(d: &[u8]) -> Option<MenuText> {
    if d.len() < 15 || d.len() != d[7] as usize + 10 || d[7] < 5 || d[8] != 75 || d[d.len() - 1] != 247 {
        return None;
    }
    let mut head = d[..7].to_vec();
    head.push(5);
    head.extend_from_slice(&d[8..14]);
    head.push(247);
    let words = decode_words(&head)?;
    if words.address & 63 != 57 {
        return None;
    }
    let text = d[14..d.len() - 1]
        .iter()
        .map(|&c| if (32..127).contains(&c) || c == 10 { c as char } else { ' ' })
        .collect();
    Some(MenuText { address: words.address, amount: words.amount, text })
}

pub const ICON_NAMES: [&str; 22] = [
    "Hold icon", "Up or A icon", "Order or B icon", "Random or Record icon",
    "Pattern or Play icon", "Spice icon", "Dice icon", "Bend icon", "Keyboard hold off",
    "Keyboard hold on", "Arpeggiator up", "Arpeggiator order", "Arpeggiator random",
    "Arpeggiator pattern", "Sequence hold or tie", "Sequence A control", "Sequence B control",
    "Sequence record control", "Sequence play or stop control", "Spice selected",
    "Dice selected", "Pitch bend selected",
];

/// Firmware 5.0.0.2084. Control IDs pack the stock group and index into one byte.
pub const MODE_CONTROLS: [u32; 12] = [8, 16, 25, 32, 33, 37, 40, 43, 48, 56, 57, 0];

pub fn mode_labels(id: u32) -> Option<&'static [&'static str]> {
    Some(match id {
        8 => &["Filter", "low pass", "band pass", "high pass"],
        16 => &["Cycling envelope", "envelope", "run", "loop"],
        25 => &["Keyboard octave", "minus three", "minus two", "minus one", "zero", "plus one", "plus two", "plus three"],
        32 => &["Arp Seq", "off", "arpeggiator", "sequencer", "step recording", "sequencer"],
        33 => &["Arpeggiator range", "one octave", "two octaves", "three octaves", "four octaves"],
        37 => &["Arp or sequencer rate", "free", "synced"],
        40 => &["LFO waveform", "sine", "triangle", "sawtooth", "square", "sample and hold", "smoothed sample and hold"],
        43 => &["LFO rate", "free", "synced"],
        48 => &["Envelope amp modulation", "off", "on"],
        56 => &["Paraphony", "off", "on"],
        57 => &["Panel", "off", "on"],
        _ => return None,
    })
}

/// Engine display rows at 080624f4, in stock enumeration order.
const OSCILLATOR_CONTROLS: [Option<[&str; 4]>; 23] = [
    None,
    Some(["Basic Waves", "morph", "symmetry", "sub oscillator"]),
    Some(["Super Wave", "wave", "detune", "volume"]),
    Some(["Wavetable", "table", "position", "chorus"]),
    Some(["Harmo", "content", "sculpting", "chorus"]),
    Some(["Karplus Strong", "bow", "position", "decay"]),
    Some(["Virtual Analog", "detune", "shape", "wave"]),
    Some(["Waveshaper", "wave", "amount", "asymmetry"]),
    Some(["Two Operator FM", "ratio", "amount", "feedback"]),
    Some(["Formant", "interval", "formant", "shape"]),
    Some(["Chords", "chord type", "inversion or transposition", "waveform"]),
    Some(["Speech", "type", "timbre", "word"]),
    Some(["Modal", "inharmonicity", "timbre", "decay"]),
    Some(["Noise", "type", "rate", "balance"]),
    Some(["Vocoder", "wave", "shift", "bandwidth"]),
    Some(["Bass", "saturation", "fold", "noise"]),
    Some(["Saw X", "saw modulation", "shape", "noise"]),
    Some(["Harm", "spread", "rectification", "noise"]),
    Some(["User Wavetable", "table", "position", "bit depth"]),
    Some(["Sample", "start", "length", "loop"]),
    Some(["Scan Grains", "scan", "density", "chaos"]),
    Some(["Cloud Grains", "start", "density", "chaos"]),
    Some(["Hit Grains", "start", "density", "shape"]),
];

type Lesson = (&'static str, &'static str, Option<&'static str>);

fn lessons() -> &'static HashMap<u32, Lesson> {
    static LESSONS: OnceLock<HashMap<u32, Lesson>> = OnceLock::new();
    LESSONS.get_or_init(|| {
        HashMap::from([
            (0, ("Oscillator type", "Selects the synthesis engine.", Some("Browses samples with the Sample and granular engines."))),
            (8, ("Filter type", "Cycles between low pass, band pass and high pass.", None)),
            (9, ("Filter cutoff", "Sets the filter cutoff frequency.", None)),
            (10, ("Filter resonance", "Emphasizes frequencies near cutoff.", None)),
            (16, ("Cycling envelope mode", "Selects envelope, run or loop.", None)),
            (17, ("Rise", "Sets the cycling envelope rise time.", Some("Changes the rise curve."))),
            (19, ("Fall", "Sets the cycling envelope fall time.", Some("Changes the fall curve."))),
            (20, ("Hold and Sustain", "Sets hold time in looping modes or sustain level in envelope mode.", None)),
            (22, ("Cycling envelope amount", "Sets the strength of cycling-envelope modulation.", None)),
            (24, ("Glide", "Sets how pitch travels between notes.", None)),
            (32, ("Arp Seq", "Enables or disables the current arpeggiator or sequencer.", Some("Switches between arpeggiator and sequencer."))),
            (37, ("Arp rate press", "Switches between free tempo and synced subdivisions.", Some("Activates swing according to the panel manual."))),
            (40, ("LFO shape", "Selects one of six modulation waveforms.", None)),
            (42, ("LFO rate turn", "Sets frequency in hertz when free or a musical subdivision when synced.", None)),
            (43, ("LFO rate press", "Switches between hertz and synced subdivisions.", None)),
            (48, ("Amp Mod", "Switches amplitude control between the envelope and keyboard gate.", None)),
            (49, ("Attack", "Sets how long the envelope takes to rise.", None)),
            (50, ("Decay and Release", "Sets the decay time and the release time after you lift a key.", None)),
            (51, ("Sustain", "Sets the envelope level while a key is held.", None)),
            (53, ("Filter amount", "Sets the depth and direction of envelope modulation of filter cutoff.", None)),
            (56, ("Paraphony", "Switches between single-note and paraphonic playing. Hold it and play a chord to memorize that chord.", Some("Engages unison. Release Shift, keep Paraphony held and turn Preset to adjust spread."))),
            (57, ("Panel", "Loads the physical knob positions into the current sound.", None)),
            (60, ("Master volume", "Adjusts the instrument output level.", None)),
            (64, ("Preset turn", "Browses sounds. In Utility it moves through items or edits the selected value.", Some("While naming a preset, jumps between character groups."))),
            (65, ("Preset press", "Confirms a selection. In Utility it opens or edits the selected item. Three presses initialize the current sound.", None)),
            (66, ("Save", "Opens preset saving. Holding it quick-saves.", None)),
            (67, ("Utility", "Opens or leaves the settings menu. Turn and press Preset to navigate.", None)),
            (68, ("Shift", "Hold for alternate controls. Tap twice on its own to toggle training.", None)),
            (72, ("Matrix turn", "Selects a source and destination, or edits depth after a click.", None)),
            (73, ("Matrix press", "Switches between selecting a route and editing depth. Hold to clear its depth.", Some("Hold the encoder down to clear all modulation routes."))),
            (141, ("Spice", "Assigns the right strip to vary the pattern.", None)),
            (142, ("Dice", "Assigns the right strip to roll variations of the pattern.", None)),
            (143, ("Bend", "Returns the right strip to pitch bend.", None)),
            (150, ("Right touch strip", "Bends pitch or controls Spice or Dice, depending on the selected icon.", None)),
            (151, ("Keyboard", "Plays notes and responds to finger pressure.", Some("Transposes the arpeggio or sequence when active."))),
        ])
    })
}

/// `lessonText` from `panel.js`. `engine_mode` is the stored mode value for
/// control 0 (the oscillator engine), if known.
pub fn lesson_text(code: u32, engine_mode: Option<u32>) -> String {
    let id = code & 255;
    let shifted = code & 256 != 0;
    let mode = (code >> 9) & 3;
    let seq = mode >= 2;
    
    let lesson: Option<(String, String, Option<String>)> = if [1, 3, 5].contains(&id) {
        let index = id.div_ceil(2) as usize;
        let row = engine_mode.and_then(|m| OSCILLATOR_CONTROLS.get(m as usize).copied().flatten());
        Some((
            ["Wave", "Timbre", "Shape"][index - 1].into(),
            match row {
                Some(r) => format!("Controls {} on {}.", r[index], r[0]),
                None => "Its function depends on the synthesis engine.".into(),
            },
            Some(format!(
                "Adjusts {}. Shift makes Fast four times finer, or Slow four times faster. See Utility, Controls, Osc Knob Speed.",
                match row {
                    Some(r) => format!("{} on {}", r[index], r[0]),
                    None => "the same parameter".into(),
                }
            )),
        ))
    } else if id == 25 {
        let direction = match (code >> 11) & 3 {
            2 => "down",
            3 => "up",
            _ => "select",
        };
        Some((format!("Octave {direction}"), "Shifts the keyboard playing range by an octave.".into(), None))
    } else if id == 33 {
        Some((
            "Oct Mod".into(),
            if seq {
                "Selects a sequencer modulation track. In arp mode it sets the octave range.".into()
            } else {
                "Selects the arpeggiator octave range. In sequencer mode it selects a modulation track.".into()
            },
            Some("No separate Shift binding here.".into()),
        ))
    } else if id == 35 {
        Some((
            "Arp rate turn".into(),
            if mode == 3 { "Selects the step in step recording.".into() } else { "Sets tempo when free or the subdivision when synced.".into() },
            Some(if mode == 3 { "Changes the sequence length in step recording.".into() } else { "Adjusts swing.".into() }),
        ))
    } else if (74..=76).contains(&id) {
        Some((format!("Assign {}", id - 73), "Hold and move a control to assign it as a matrix destination.".into(), None))
    } else if id == 150 {
        let selected = match (code >> 11) & 3 {
            0 => "Spice. Adjusts pattern variation.",
            1 => "Dice. Rolls a pattern variation.",
            2 => "Pitch bend. Slides the pitch.",
            _ => "Controls the selected strip function.",
        };
        Some(("Right touch strip".into(), format!("{selected} Use the last three icons to change its function."), None))
    } else if (136..=140).contains(&id) {
        let n = (id - 136) as usize;
        let names = if seq {
            ["Hold or Tie", "Sequence A", "Sequence B", "Record", "Play or Stop"]
        } else {
            ["Hold", "Arp Up", "Arp Order", "Arp Random", "Arp Pattern"]
        };
        let descriptions = if seq {
            ["Holds notes or enters a tie while step recording.", "Selects sequence A.", "Selects sequence B.", "Enters recording.", "Starts or stops playback."]
        } else {
            ["Latches the keys you play.", "Plays the notes in ascending order.", "Plays notes in the order entered.", "Chooses notes randomly.", "Creates a repeating arpeggio pattern."]
        };
        let extra = if n == 1 || n == 2 {
            Some(if seq {
                "Reloads this sequence from its saved pattern.".to_string()
            } else {
                format!("Copies the arpeggio into sequence {}", if n == 1 { "A." } else { "B." })
            })
        } else {
            None
        };
        Some((names[n].into(), descriptions[n].into(), extra))
    } else {
        lessons().get(&id).map(|(a, b, c)| (a.to_string(), b.to_string(), c.map(str::to_string)))
    };
    let Some(l) = lesson else {
        return format!("Panel control {id}. Function unverified.");
    };
    let owned: (String, String, Option<String>) = l;
    if id == 68 {
        return format!("{}. {}", owned.0, owned.1);
    }
    let body = if shifted {
        owned.2.clone().unwrap_or_else(|| "No Shift binding verified for this gesture.".into())
    } else {
        owned.1.clone()
    };
    format!("{}{}. {}", if shifted { "Shift, " } else { "" }, owned.0, body)
}

/// Formats `value / divisor` like JavaScript's `Number.prototype.toString`
/// for a divisor of 10 or 100.
pub fn js_decimal(value: u32, divisor: u32) -> String {
    let whole = value / divisor;
    let frac = value % divisor;
    if frac == 0 {
        return whole.to_string();
    }
    let digits = if divisor == 10 { format!("{frac}") } else { format!("{frac:02}") };
    format!("{whole}.{}", digits.trim_end_matches('0'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selecting_route_is_announced_on_entry_only() {
        let first = Focus { cell: 0, selecting: true, target: 0, amount: 0 };
        let next = Focus { cell: 1, ..first };
        let editing = Focus { selecting: false, ..next };
        assert_eq!(describe(&next, Some(&first)), "Cycling envelope to Wave, zero.");
        assert_eq!(describe(&first, Some(&next)), "Cycling envelope to Pitch, zero.");
        assert_eq!(describe(&editing, Some(&next)), "Editing depth, zero.");
        assert_eq!(describe(&next, Some(&editing)), "Selecting route, zero.");
    }

    #[test]
    fn shifted_oscillator_lessons_follow_the_engine() {
        for (id, knob, parameter) in [(1, "Wave", "start"), (3, "Timbre", "length"), (5, "Shape", "loop")] {
            let lesson = lesson_text(256 | id, Some(19));
            assert!(lesson.starts_with(&format!("Shift, {knob}. Adjusts {parameter} on Sample")));
            assert!(lesson.contains("Osc Knob Speed"));
        }
        assert!(lesson_text(257, Some(1)).contains("morph on Basic Waves"));
        assert!(lesson_text(257, None).contains("same parameter"));
        assert_eq!(lesson_text(1, Some(19)), "Wave. Controls start on Sample.");
    }

    #[test]
    fn a_reference_matches_js() {
        // node: String(Number((440 * 2 ** (c / 1200)).toFixed(2))) for c = -50..=50
        let expected = ["427.47", "427.72", "427.97", "428.22", "428.46", "428.71", "428.96", "429.21", "429.45", "429.7", "429.95", "430.2", "430.45", "430.7", "430.94", "431.19", "431.44", "431.69", "431.94", "432.19", "432.44", "432.69", "432.94", "433.19", "433.44", "433.69", "433.94", "434.19", "434.44", "434.7", "434.95", "435.2", "435.45", "435.7", "435.95", "436.2", "436.46", "436.71", "436.96", "437.21", "437.47", "437.72", "437.97", "438.22", "438.48", "438.73", "438.98", "439.24", "439.49", "439.75", "440", "440.25", "440.51", "440.76", "441.02", "441.27", "441.53", "441.78", "442.04", "442.29", "442.55", "442.8", "443.06", "443.32", "443.57", "443.83", "444.09", "444.34", "444.6", "444.86", "445.11", "445.37", "445.63", "445.88", "446.14", "446.4", "446.66", "446.92", "447.17", "447.43", "447.69", "447.95", "448.21", "448.47", "448.73", "448.99", "449.25", "449.5", "449.76", "450.02", "450.28", "450.54", "450.81", "451.07", "451.33", "451.59", "451.85", "452.11", "452.37", "452.63", "452.89"];
        for (i, e) in expected.iter().enumerate() {
            assert_eq!(a_reference(i as i32 - 50), *e, "cents {}", i as i32 - 50);
        }
    }

    #[test]
    fn utility_values() {
        for (text, page, item, words) in [
            ("USB+KBD", 9, 8, "USB and keyboard"), ("C#-2", 11, 5, "C sharp -2"), ("C3", 11, 4, "C 3"),
            ("C#", 6, 2, "C sharp"), ("444.57Hz\n14", 14, 2, "443.57 hertz"), ("440.0Hz\n0", 14, 2, "440 hertz"),
            ("-3", 2, 2, "-3 decibels"), ("14", 14, 1, "14 cents"), ("0.001 st", 4, 3, "0.001 semitones"),
            ("-34dB", 15, 2, "-34 decibels"), ("5V", 11, 3, "5 volts"), ("1V", 11, 3, "1 volt"),
            ("50%", 12, 4, "50 percent"), ("Velocity", 5, 4, "Velocity"), ("4", 7, 1, "4"),
            ("Yes", 16, 3, "Yes"), ("1.2V/Oct", 11, 1, "1.2 volts per octave"), ("A", 6, 2, "A"),
            ("Auto Gain", 15, 1, "Auto Gain"), ("Edit text", 5, 3, "Edit text"),
        ] {
            assert_eq!(spoken_value(text, page, item), words, "{text}");
        }
    }

    #[test]
    fn menu_text_frames() {
        let mut f = encode_words(57 | 128 | 64 | (4 << 8), 0x5a28);
        f.pop();
        f.extend_from_slice(b"Velocity");
        f.push(247);
        f[7] = 5 + 8;
        assert_eq!(decode_menu_text(&f), Some(MenuText { address: 57 | 128 | 64 | (4 << 8), amount: 0x5a28, text: "Velocity".into() }));
        assert_eq!(decode_menu_text(&encode_words(57, 0)).map(|m| m.text), Some(String::new()));
        assert_eq!(decode_menu_text(&encode_words(61, 0)), None);
        f[7] += 1;
        assert_eq!(decode_menu_text(&f), None);
    }

    #[test]
    fn depth_rounding_matches_js() {
        // Values checked with node: String(Number((a*100/32768).toFixed(1)))
        assert_eq!(depth_percent(32768), "100");
        assert_eq!(depth_percent(-16384), "50");
        assert_eq!(depth_percent(1), "less than 0.1");
        assert_eq!(depth_percent(17), "0.1");
        assert_eq!(depth_percent(3277), "10");
    }

    #[test]
    fn decimals() {
        assert_eq!(js_decimal(1205, 10), "120.5");
        assert_eq!(js_decimal(1200, 10), "120");
        assert_eq!(js_decimal(430, 100), "4.3");
        assert_eq!(js_decimal(7, 100), "0.07");
        assert_eq!(js_decimal(520, 100), "5.2");
    }

    #[test]
    fn words_round_trip() {
        for (a, m) in [(0u32, 0u32), (0xffff, 0xffff), (0x8000, 0x4321), (250, 32768)] {
            assert_eq!(decode_words(&encode_words(a, m)), Some(Words { address: a, amount: m }));
        }
    }

    /// The same cases as check-companion.cjs in firmware-v0.9.
    #[test]
    fn save_wording() {
        let name = SaveState { step: 3, slot: 0, category: 0, cursor: 2, name: "TeSt".into() };
        let with = |f: &dyn Fn(&mut SaveState)| {
            let mut s = name.clone();
            f(&mut s);
            s
        };
        assert_eq!(describe_save(&with(&|s| s.name = "Text".into()), Some(&name), false), "x.");
        assert_eq!(describe_save(&with(&|s| s.cursor = 5), Some(&name), false), "Position 6, blank.");
        assert_eq!(describe_save(&with(&|s| s.name = "Te t".into()), Some(&name), false), "space.");
        assert_eq!(describe_save(&with(&|s| s.step = 2), None, false), "Save category, Bass.");
        assert_eq!(describe_save(&with(&|s| { s.step = 2; s.category = 12 }), None, false), "Save category, category 12.");
        assert_eq!(describe_save(&name, Some(&name), true), "Save name, TeSt, position 3, capital S.");
        let slot = SaveState { step: 1, slot: 305, category: 4, cursor: 0, name: "Test preset 42".into() };
        assert_eq!(describe_save(&slot, None, false), "Save preset, slot 306, Test preset 42.");
        assert_eq!(spoken_message("Memory Protect\nON"), "Memory Protect, ON.");
    }
}
