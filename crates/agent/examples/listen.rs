//! Passive diagnostic: sends nothing. Logs every SysEx message the MicroFreak
//! sends (timestamp, length, bytes) for the given number of seconds, so an
//! MCC transfer can be followed from the synth's side. Quit the MFBA agent
//! first so its own replies are not mixed in.
//! `cargo run -p mfba-agent --example listen -- <seconds> <log-file>`

use std::io::Write;
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn is_microfreak(name: &str) -> bool {
    let s: String =
        name.chars().filter(|c| !c.is_whitespace() && *c != '_' && *c != '-').flat_map(char::to_lowercase).collect();
    s.contains("microfreak")
}

fn main() {
    let seconds: u64 = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(600);
    let path = std::env::args().nth(2).unwrap_or_else(|| "listen.txt".into());
    let mut input = midir::MidiInput::new("MFBA listen").unwrap();
    input.ignore(midir::Ignore::None);
    let port = input
        .ports()
        .into_iter()
        .find(|p| input.port_name(p).is_ok_and(|n| is_microfreak(&n)))
        .expect("no MicroFreak input");
    let (tx, rx) = mpsc::channel::<(Instant, Vec<u8>)>();
    let _in = input.connect(&port, "listen in", move |_, d, _| drop(tx.send((Instant::now(), d.to_vec()))), ()).unwrap();
    let mut log = std::fs::File::create(&path).unwrap();
    let start = Instant::now();
    let (mut sysex, mut other) = (0u64, 0u64);
    println!("listening for {seconds} s, log {path}");
    while start.elapsed() < Duration::from_secs(seconds) {
        if let Ok((t, d)) = rx.recv_timeout(Duration::from_millis(200)) {
            if d.first() == Some(&0xF0) {
                sysex += 1;
                writeln!(log, "{:10.3} {:3} {:02x?}", (t - start).as_secs_f64(), d.len(), d).unwrap();
            } else if d.first() != Some(&0xF8) && d.first() != Some(&0xFE) {
                other += 1;
                writeln!(log, "{:10.3} MIDI {:02x?}", (t - start).as_secs_f64(), d).unwrap();
            }
        }
    }
    writeln!(log, "sysex {sysex}, other non-clock messages {other}").unwrap();
    println!("sysex {sysex}, other {other}");
}
