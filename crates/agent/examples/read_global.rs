//! Read-only: asks for one global setting with stock op 0x43 and prints the
//! 0x42 reply. Default id 0x3F = Memory Protect (0 Off, 1 Factory only, 2 All).
//! `cargo run -p mfba-agent --example read_global -- 63`

use std::sync::mpsc;
use std::time::{Duration, Instant};

fn is_microfreak(name: &str) -> bool {
    let s: String =
        name.chars().filter(|c| !c.is_whitespace() && *c != '_' && *c != '-').flat_map(char::to_lowercase).collect();
    s.contains("microfreak")
}

fn main() {
    let id: u8 = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(0x3f);
    let mut input = midir::MidiInput::new("MFBA global").unwrap();
    input.ignore(midir::Ignore::None);
    let ip = input.ports().into_iter().find(|p| input.port_name(p).is_ok_and(|n| is_microfreak(&n))).expect("no input");
    let output = midir::MidiOutput::new("MFBA global").unwrap();
    let op = output.ports().into_iter().find(|p| output.port_name(p).is_ok_and(|n| is_microfreak(&n))).expect("no output");
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    let _in = input.connect(&ip, "in", move |_, d, _| drop(tx.send(d.to_vec())), ()).unwrap();
    let mut out = output.connect(&op, "out").unwrap();
    out.send(&[240, 0, 32, 107, 7, 1, 5, 1, 0x43, id, 247]).unwrap();
    let deadline = Instant::now() + Duration::from_secs(1);
    while let Ok(d) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        if d.len() > 10 && d[0] == 0xF0 && d[8] == 0x42 {
            println!("reply {:02x?}: setting {} = {}", d, d[9], d[10]);
            return;
        }
    }
    println!("no 0x42 reply");
}
