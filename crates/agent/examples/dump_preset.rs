//! Read-only: downloads one preset slot (1-based) with the transfer client,
//! writes it as an .mbp file, and optionally compares it with another .mbp.
//! `cargo run -p mfba-agent --example dump_preset -- <slot> <out.mbp> [compare.mbp]`

use std::sync::mpsc;
use std::time::{Duration, Instant};

use mfba_core::transfer::{self, Client, Link};

fn is_microfreak(name: &str) -> bool {
    let s: String =
        name.chars().filter(|c| !c.is_whitespace() && *c != '_' && *c != '-').flat_map(char::to_lowercase).collect();
    s.contains("microfreak")
}

struct MidirLink {
    out: midir::MidiOutputConnection,
    rx: mpsc::Receiver<Vec<u8>>,
}

impl Link for MidirLink {
    fn exchange(&mut self, frame: &[u8], accept: &mut dyn FnMut(&[u8]) -> bool, timeout: u64) -> Option<Vec<u8>> {
        while self.rx.try_recv().is_ok() {}
        self.out.send(frame).ok()?;
        let deadline = Instant::now() + Duration::from_millis(timeout);
        while let Ok(d) = self.rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            if accept(&d) {
                return Some(d);
            }
        }
        None
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let slot: u16 = args[1].parse::<u16>().unwrap() - 1;
    let mut input = midir::MidiInput::new("MFBA dump").unwrap();
    input.ignore(midir::Ignore::None);
    let ip = input.ports().into_iter().find(|p| input.port_name(p).is_ok_and(|n| is_microfreak(&n))).expect("no input");
    let output = midir::MidiOutput::new("MFBA dump").unwrap();
    let op = output.ports().into_iter().find(|p| output.port_name(p).is_ok_and(|n| is_microfreak(&n))).expect("no output");
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    let _in = input.connect(&ip, "in", move |_, d, _| drop(tx.send(d.to_vec())), ()).unwrap();
    let out = output.connect(&op, "out").unwrap();
    let mut c = Client::new(MidirLink { out, rx }, 0);
    let start = Instant::now();
    let (h, p) = c.read_preset(slot).expect("read failed");
    println!("slot {}: {:?} {} kind {} empty {} in {:?}", slot + 1, h.name, h.category_name(), h.kind, h.empty, start.elapsed());
    let Some(p) = p else { return };
    std::fs::write(&args[2], transfer::write_mbp(&p)).unwrap();
    if let Some(other) = args.get(3) {
        let q = transfer::parse_mbp(&std::fs::read_to_string(other).unwrap()).unwrap();
        let (a, b) = (p.data(), q.data());
        let diff = a.iter().zip(&b).filter(|(x, y)| x != y).count();
        println!("compare {:?}: name {} category {} kind {}, packed equal {}, data bytes differing {diff} of {}",
            q.name, q.name == p.name, q.category == p.category, q.kind == p.kind, q.packed == p.packed, a.len());
        if let Some(i) = a.iter().zip(&b).position(|(x, y)| x != y) {
            println!("first difference at data byte {i}: synth {:02x?} file {:02x?}", &a[i..(i + 8).min(a.len())], &b[i..(i + 8).min(b.len())]);
        }
    }
}
