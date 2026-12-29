//! Diagnostic: polls selector 31 (display text) every 40 ms and prints each
//! change with a timestamp, for the given number of seconds (default 60).
//! Turn the app's MicroFreak screen reader off first so the agent is not
//! polling too. `cargo run -p mfba-agent --example watch31 -- 60`

use std::sync::mpsc;
use std::time::{Duration, Instant};

fn is_microfreak(name: &str) -> bool {
    let s: String =
        name.chars().filter(|c| !c.is_whitespace() && *c != '_' && *c != '-').flat_map(char::to_lowercase).collect();
    s.contains("microfreak")
}

fn main() {
    let seconds: u64 = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(60);
    let mut input = midir::MidiInput::new("MFBA watch31").unwrap();
    input.ignore(midir::Ignore::None);
    let in_port = input
        .ports()
        .into_iter()
        .find(|p| input.port_name(p).is_ok_and(|n| is_microfreak(&n)))
        .expect("no MicroFreak input");
    let output = midir::MidiOutput::new("MFBA watch31").unwrap();
    let out_port = output
        .ports()
        .into_iter()
        .find(|p| output.port_name(p).is_ok_and(|n| is_microfreak(&n)))
        .expect("no MicroFreak output");
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    let _in = input.connect(&in_port, "watch31 in", move |_, d, _| drop(tx.send(d.to_vec())), ()).unwrap();
    let mut out = output.connect(&out_port, "watch31 out").unwrap();
    let start = Instant::now();
    let mut serial = 0u8;
    let mut last: Option<String> = None;
    let mut sent = 0u32;
    let mut got = 0u32;
    println!("watching for {seconds} s");
    while start.elapsed() < Duration::from_secs(seconds) {
        out.send(&[240, 0, 32, 107, 7, 1, serial, 3, 0x4b, 77, 70, 31, 247]).unwrap();
        serial = (serial + 1) & 127;
        sent += 1;
        let deadline = Instant::now() + Duration::from_millis(40);
        while let Ok(d) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            if let Some(m) = mfba_core::text::decode_menu_text(&d) {
                got += 1;
                let line = format!(
                    "address {:#06x} (step {}, popup {}) amount {} text {:?}",
                    m.address,
                    (m.address >> 8) & 3,
                    m.address & 0xc0 == 0x40,
                    m.amount,
                    m.text
                );
                if last.as_deref() != Some(line.as_str()) {
                    println!("{:8.3}s  {line}", start.elapsed().as_secs_f64());
                    last = Some(line);
                }
            } else if d.len() == 3 || d.len() == 2 {
                println!("{:8.3}s  short message {:02x?}", start.elapsed().as_secs_f64(), d);
            }
        }
    }
    println!("sent {sent}, decoded {got}");
}
