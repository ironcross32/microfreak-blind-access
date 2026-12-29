use mfba_core::firmware::feature;
use mfba_core::text::encode_words;
use mfba_core::{Output, Session};

// Simulate immediate replies to focus and preset reads. Turn just after
// a poll so the measurement includes a complete polling interval.
fn turn(mut session: Session, switch_preset: bool) -> Vec<u64> {
    session.use_features(feature::V1_0);
    session.start(0);
    let mut turned = None;
    let mut speech = Vec::new();
    for now in 0..4500 {
        session.advance(now);
        for output in session.drain() {
            match output {
                Output::Send(p) if p.len() == 13 => match p[11] {
                    1 => {
                        let cell = u32::from(turned.is_some());
                        session.midi(now, &encode_words(64 | cell, 0));
                        if now >= 3600 && turned.is_none() {
                            turned = Some(now);
                        }
                    }
                    selector @ 11..=17 => {
                        let slot = u32::from(switch_preset && turned.is_some());
                        session.midi(now, &encode_words(48 + u32::from(selector - 11) + slot * 64, 0));
                    }
                    _ => {}
                },
                Output::Speak(text) if text.contains("Cycling envelope to Wave") => {
                    assert_eq!(text, "Cycling envelope to Wave, zero.");
                    speech.push(now - turned.unwrap());
                }
                _ => {}
            }
        }
    }
    speech
}

#[test]
fn matrix_turn_reaches_speech_in_one_short_poll_and_one_check() {
    let live = turn(Session::live(0, 0), false);
    let companion = turn(Session::new(0, 0), false);
    println!("Simulated milliseconds to speech: live {live:?}, companion {companion:?}");
    assert_eq!(live.len(), 1);
    assert!(live[0] <= 55);
    assert!(live[0] < companion[0]);
}

#[test]
fn simultaneous_preset_change_suppresses_route() {
    assert!(turn(Session::live(0, 0), true).is_empty());
}
