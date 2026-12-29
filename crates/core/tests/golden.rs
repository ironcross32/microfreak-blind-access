//! Replays the scenarios in testdata/golden-v0.6.json, golden-v0.8.json and
//! golden-v0.9.json, which golden/generate.cjs recorded from the v0.6, v0.8
//! and v0.9 JavaScript companions, and requires the Rust session to send and
//! speak exactly the same things at the same times. Each session is given
//! the matching firmware's features, as the agent does once the version
//! reply arrives.

use mfba_core::firmware::feature;
use mfba_core::{Command, Output, Session};
use serde_json::{Value, json};

fn root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn frames(name: &str) -> Vec<Vec<u8>> {
    let text = std::fs::read_to_string(root().join("testdata").join(name)).unwrap();
    text.split_whitespace()
        .map(|h| {
            let mut v = vec![240];
            v.extend(hex::decode(h).unwrap());
            v.push(247);
            v
        })
        .collect()
}

fn record(at: u64, outputs: Vec<Output>, transcript: &mut Vec<Value>) {
    for o in outputs {
        match o {
            Output::Send(p) => transcript.push(json!({"at": at, "send": p})),
            Output::Speak(t) => transcript.push(json!({"at": at, "speak": t})),
            Output::Lesson(t) => transcript.push(json!({"at": at, "lesson": t})),
            Output::Training(b) => transcript.push(json!({"at": at, "training": b})),
            Output::Waiting => transcript.push(json!({"at": at, "waiting": true})),
            Output::Resumed => transcript.push(json!({"at": at, "resumed": true})),
            Output::PollTimeout(_) | Output::FirmwareSeen => {}
        }
    }
}

/// Advances one timer at a time so each output carries its own timestamp.
fn advance_to(s: &mut Session, to: u64, transcript: &mut Vec<Value>) {
    while let Some(at) = s.next_deadline() {
        if at > to {
            break;
        }
        s.advance(at);
        let out = s.drain();
        record(at, out, transcript);
    }
    s.advance(to);
}

fn replay(steps: &[Value], frames: &[Vec<u8>], features: u32) -> Vec<Value> {
    let mut now = 1000u64;
    let mut s = Session::new(now, 0);
    s.use_features(features);
    let mut transcript = Vec::new();
    for step in steps {
        if step.get("start").is_some() {
            s.start(now);
        } else if step.get("stop").is_some() {
            if let Some(p) = s.stop(now) {
                transcript.push(json!({"at": now, "send": p}));
            }
        } else if let Some(ms) = step.get("advance") {
            let to = now + ms.as_u64().unwrap();
            advance_to(&mut s, to, &mut transcript);
            now = to;
        } else if let Some(i) = step.get("frame") {
            s.midi(now, &frames[i.as_u64().unwrap() as usize]);
        } else if let Some(m) = step.get("midi") {
            let bytes: Vec<u8> = m.as_array().unwrap().iter().map(|b| b.as_u64().unwrap() as u8).collect();
            s.midi(now, &bytes);
        } else if let Some(c) = step.get("command") {
            let command = match c.as_str().unwrap() {
                "read94" => Command::ReadRate(94),
                "read92" => Command::ReadRate(92),
                "lfo" => Command::ReadLfoHertz,
                "tempo" => Command::ReadTempo,
                "utility" => Command::ReadUtility,
                "training" => Command::ToggleTraining,
                other => panic!("unknown command {other}"),
            };
            s.command(now, command);
        }
        let out = s.drain();
        record(now, out, &mut transcript);
    }
    transcript
}

fn check(golden: &str, frames_file: &str, count: usize, features: u32) {
    let data: Value =
        serde_json::from_str(&std::fs::read_to_string(root().join("testdata").join(golden)).unwrap()).unwrap();
    let frames = frames(frames_file);
    assert_eq!(frames.len(), count);
    for scenario in data["scenarios"].as_array().unwrap() {
        let name = scenario["name"].as_str().unwrap();
        let expected = scenario["transcript"].as_array().unwrap();
        let actual = replay(scenario["steps"].as_array().unwrap(), &frames, features);
        for (i, (a, e)) in actual.iter().zip(expected).enumerate() {
            assert_eq!(a, e, "scenario {name}, entry {i}");
        }
        assert_eq!(actual.len(), expected.len(), "scenario {name}: transcript length");
    }
}

#[test]
fn matches_javascript_companion() {
    check("golden-v0.6.json", "frames-v0.6.txt", 429, feature::V0_6);
}

#[test]
fn matches_javascript_companion_0_8() {
    check("golden-v0.8.json", "frames-v0.8.txt", 436, feature::V0_8);
}

#[test]
fn matches_javascript_companion_0_9() {
    check("golden-v0.9.json", "frames-v0.9.txt", 331, feature::V0_9);
}
