use mfba_core::firmware::feature;
use mfba_core::session::SEND_SPACING_MS;
use mfba_core::text::encode_words;
use mfba_core::transfer::{OP_HEADER, OP_READ, PresetHeader, frame};
use mfba_core::{Output, Session};

fn menu(step: u32, slot: u32, name: &str) -> Vec<u8> {
    let mut data = encode_words(57 | (step << 8), slot);
    data.pop();
    data.extend_from_slice(name.as_bytes());
    data.push(247);
    data[7] += name.len() as u8;
    data
}

fn header(serial: u8, slot: u16, empty: bool, name: &str) -> Vec<u8> {
    let h = PresetHeader {
        slot,
        empty,
        name: name.into(),
        category: 0,
        kind: 0,
    };
    frame(serial, OP_HEADER, &h.write_payload())
}

// Reply immediately to focus and menu reads. Count every outgoing packet,
// including the background scan, and check minimum spacing.
fn run(mut respond: impl FnMut(&mut Session, u64, &[u8])) -> (Vec<(u64, String)>, usize) {
    let mut s = Session::live(0, 0);
    s.use_features(feature::V1_0);
    s.start(0);
    let mut speech = vec![];
    let mut last = None;
    let mut count = 0;
    for now in 0..2000 {
        s.advance(now);
        for out in s.drain() {
            match out {
                Output::Send(p) => {
                    if let Some(t) = last.replace(now) {
                        assert!(now - t >= SEND_SPACING_MS);
                    }
                    // Compare nine complete scans after the startup burst.
                    if (5..41).contains(&s.replies) {
                        count += 1;
                    }
                    if p[8] == OP_READ || p[11] == 31 {
                        respond(&mut s, now, &p);
                    } else if p[11] == 1 {
                        s.midi(now, &encode_words(64, 0));
                    }
                }
                Output::Speak(t) => speech.push((now, t)),
                _ => {}
            }
        }
    }
    assert!(s.replies >= 41);
    (speech, count)
}

#[test]
fn name_changes_use_short_polls_without_more_traffic() {
    let (_, normal) = run(|s, now, _| s.midi(now, &menu(0, 0, "")));
    let mut changed = None;
    let (speech, count) = run(|s, now, p| {
        assert_ne!(p[8], OP_READ);
        let name = if changed.is_some() { "B" } else { "A" };
        s.midi(now, &menu(3, 0, name));
        if now >= 500 {
            changed.get_or_insert(now);
        }
    });
    let times: Vec<_> = speech.iter().filter(|(_, t)| t == "capital B.").collect();
    assert_eq!(times.len(), 1);
    let delay = times[0].0 - changed.unwrap();
    println!("Simulated character delay {delay} ms, packets {count} vs {normal}");
    assert!(delay <= 60);
    assert!(count <= normal);
}

#[test]
fn destinations_use_stored_names_and_the_empty_flag() {
    let mut slot = 304;
    let mut reads = 0;
    let (speech, _) = run(|s, now, p| {
        if p[8] != OP_READ {
            s.midi(now, &menu(1, slot, "Source"));
            slot = (slot + 1).min(306);
            return;
        }
        let dest = 304 + reads;
        assert_eq!(&p[9..12], &[2, (dest - 256) as u8, 0]);
        let name = if reads == 0 { "Keys" } else { " " };
        assert!(s.receive_destination(now, &header(p[6], dest, reads == 1, name)));
        reads += 1;
    });
    assert_eq!(reads, 3);
    assert_eq!(
        speech.into_iter().map(|(_, t)| t).collect::<Vec<_>>(),
        [
            "Save preset, slot 305, Keys.",
            "Slot 306, empty.",
            "Slot 307, unnamed preset."
        ]
    );
}

#[test]
fn stale_replies_are_silent_and_missing_contents_are_not_empty() {
    let mut first = None;
    let (speech, _) = run(|s, now, p| {
        if p[8] != OP_READ {
            s.midi(now, &menu(1, u32::from(first.is_some()), "Source"));
        } else if let Some(serial) = first {
            assert!(!s.receive_destination(now, &header(p[6], 7, false, "Foreign")));
            assert!(s.receive_destination(now, &header(serial, 0, true, "")));
        } else {
            first = Some(p[6]);
        }
    });
    assert_eq!(speech.len(), 1);
    assert_eq!(speech[0].1, "Slot 2, contents unavailable.");
}

#[test]
fn rapid_browsing_stays_within_the_scan_budget() {
    let (_, normal) = run(|s, now, _| s.midi(now, &menu(0, 0, "")));
    let mut slot = 0;
    let (_, count) = run(|s, now, p| {
        if p[8] == OP_READ {
            assert!(s.receive_destination(now, &header(p[6], slot, true, "")));
        } else {
            slot += 1;
            s.midi(now, &menu(1, slot.into(), "Source"));
        }
    });
    assert!(slot >= 20);
    assert!(count <= normal);
}

#[test]
fn leaving_the_slot_screen_silences_in_flight_reads() {
    let mut pending = None;
    let mut step = 1;
    let (speech, _) = run(|s, now, p| {
        if p[8] == OP_READ {
            pending = Some(p[6]);
            step = 2;
        } else {
            s.midi(now, &menu(step, 511, "Source"));
            if let Some(serial) = pending.take() {
                assert!(s.receive_destination(now, &header(serial, 511, false, "Late")));
            }
        }
    });
    assert_eq!(speech.len(), 1);
    assert!(speech[0].1.starts_with("Save category,"));
}
