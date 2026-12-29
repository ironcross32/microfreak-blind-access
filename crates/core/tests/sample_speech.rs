//! Patch 1.0: the current sample (selector 34) is spoken with its name when
//! it changes while a sample engine plays, and after the preset name when a
//! preset loads. App only: the names come from the transfer protocol.

use std::collections::HashMap;

use mfba_core::firmware::feature;
use mfba_core::text::encode_words;
use mfba_core::{Output, Session};

fn root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn matrix_frame() -> Vec<u8> {
    let text = std::fs::read_to_string(root().join("testdata").join("frames-v0.9.txt")).unwrap();
    let mut v = vec![240];
    v.extend(hex::decode(text.split_whitespace().next().unwrap()).unwrap());
    v.push(247);
    v
}

fn spoken(s: &mut Session) -> Vec<String> {
    s.drain()
        .into_iter()
        .filter_map(|o| match o {
            Output::Speak(t) => Some(t),
            _ => None,
        })
        .collect()
}

fn sent_selectors(s: &mut Session, now: u64) -> Vec<u8> {
    // Let the outbox drain at its send spacing.
    s.advance(now + 200);
    s.drain()
        .into_iter()
        .filter_map(|o| match o {
            Output::Send(p) if p.len() == 13 => Some(p[11]),
            _ => None,
        })
        .collect()
}

fn mode(s: &mut Session, now: u64, index: u32, value: u32) {
    s.midi(now, &encode_words(56 | (index << 6), value));
}

fn head(s: &mut Session, now: u64, slot: u32, word: u32) {
    s.midi(now, &encode_words(48 | (slot << 6), word));
}

fn name_rest(s: &mut Session, now: u64, slot: u32) {
    for tag in 49..=54 {
        s.midi(now, &encode_words(tag | (slot << 6), 0));
    }
}

#[test]
fn speaks_sample_changes_and_preset_samples() {
    let mut now = 1000;
    let mut s = Session::new(now, 0);
    s.use_features(feature::V1_0);
    s.set_sample_names(HashMap::from([(52, "gives_a_damn".to_string()), (53, "Piano Pop".to_string())]));
    s.start(now);
    s.midi(now, &matrix_frame());
    let sent = sent_selectors(&mut s, now);
    assert!(sent.contains(&34), "selector 34 polled: {sent:?}");
    now += 200;

    // Preset 1 loads with the Sample engine (index 19) and sample slot 52.
    head(&mut s, now, 0, u32::from(b'A') | u32::from(b'B') << 8);
    let sent = sent_selectors(&mut s, now);
    assert!(sent.contains(&29) && sent.contains(&34), "engine and sample read with the name: {sent:?}");
    mode(&mut s, now, 11, 19);
    mode(&mut s, now, 16, 52);
    name_rest(&mut s, now, 0);
    assert_eq!(spoken(&mut s), ["Preset 1, AB. Sample 53, gives_a_damn."]);

    // Browsing to the next sample, once the preset has settled.
    now += 3500;
    s.advance(now);
    s.drain();
    mode(&mut s, now, 16, 53);
    head(&mut s, now, 0, 0);
    assert_eq!(spoken(&mut s), ["54, Piano Pop."]);

    // An empty slot, and a slot when no names are known.
    mode(&mut s, now, 16, 60);
    head(&mut s, now, 0, 0);
    assert_eq!(spoken(&mut s), ["61, empty."]);

    // Not a sample engine (Basic Waves): silent.
    mode(&mut s, now, 11, 1);
    mode(&mut s, now, 16, 52);
    head(&mut s, now, 0, 0);
    assert!(spoken(&mut s).is_empty());
}

#[test]
fn older_patches_ignore_index_16() {
    let mut now = 1000;
    let mut s = Session::new(now, 0);
    s.use_features(feature::V0_9);
    s.start(now);
    s.midi(now, &matrix_frame());
    assert!(!sent_selectors(&mut s, now).contains(&34));
    now += 200;
    mode(&mut s, now, 11, 19);
    mode(&mut s, now, 16, 5);
    mode(&mut s, now, 16, 6);
    head(&mut s, now, 0, 0);
    name_rest(&mut s, now, 0);
    assert_eq!(spoken(&mut s), ["Preset 1."]);
}
