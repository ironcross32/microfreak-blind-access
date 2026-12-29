//! Read-only: lists the sample directory, downloads one sample (1-based slot)
//! and compares it with an `.mfs` file.
//! `cargo run -p mfba-agent --example dump_sample -- <slot> [compare.mfs]`

use std::sync::mpsc;
use std::time::{Duration, Instant};

use mfba_core::samples;
use mfba_core::transfer::{Client, Link};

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
    let slot: u8 = args[1].parse::<u8>().unwrap() - 1;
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
    let list = c.read_sample_list().expect("list failed");
    println!("directory read in {:?}", start.elapsed());
    for e in list.iter().filter(|e| e.used) {
        println!(
            "{:3} {:12} addr {:#08x} size {:8} tag {:#06x} {:.2} s",
            e.slot + 1,
            e.name,
            e.address,
            e.size,
            e.tag,
            e.seconds()
        );
    }
    println!(
        "{} used, free {} bytes, largest gap {} bytes",
        list.iter().filter(|e| e.used).count(),
        samples::free_bytes(&list),
        samples::largest_gap(&list)
    );

    let entry = list[slot as usize].clone();
    if !entry.used {
        println!("slot {} is empty", slot + 1);
        return;
    }
    let start = Instant::now();
    let data = c.read_sample(&entry, &mut |_| true).expect("read failed");
    let took = start.elapsed();
    println!("{}: {} bytes in {:?} ({:.0} bytes/s)", entry.name, data.len(), took, data.len() as f64 / took.as_secs_f64());
    if let Some(path) = args.get(2) {
        let file = std::fs::read_to_string(path).unwrap();
        let file = samples::parse_mfs(&file).unwrap();
        let n = data.len().min(file.data.len());
        let differ = (0..n).filter(|&i| data[i] != file.data[i]).count();
        println!(
            "file {:?}: {} bytes; synth {} bytes; first {n} bytes differ at {differ} places",
            file.name,
            file.data.len(),
            data.len()
        );
        if let Some(i) = (0..n).find(|&i| data[i] != file.data[i]) {
            println!("first difference at {i}: synth {:02x?} file {:02x?}", &data[i..(i + 8).min(n)], &file.data[i..(i + 8).min(n)]);
        }
        println!("file tail beyond synth data: {:02x?}", &file.data[n..file.data.len().min(n + 24)]);
    }
}
