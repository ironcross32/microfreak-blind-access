//! Read-only diagnostic: lists preset headers (slots 0-511, never 512) and the
//! 128-entry sample directory using the stock transfer opcodes, then prints
//! sample-pool usage. Sends only 0x19 (header read, mode 00), 0x5B (select
//! sample entry) and 0x18 (next chunk). See firmware-transfer.md.
//! `cargo run -p mfba-agent --example probe_storage -- <report-file>`

use std::fmt::Write as _;
use std::sync::mpsc;
use std::time::{Duration, Instant};

const POOL: u64 = 0xCD0000;
const MAX_SAMPLE: u64 = 0x177000;

fn is_microfreak(name: &str) -> bool {
    let s: String =
        name.chars().filter(|c| !c.is_whitespace() && *c != '_' && *c != '-').flat_map(char::to_lowercase).collect();
    s.contains("microfreak")
}

fn unpack(p: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for g in p.chunks(8) {
        for (i, b) in g[1..].iter().enumerate() {
            out.push(b | (((g[0] >> i) & 1) << 7));
        }
    }
    out
}

fn cstr(b: &[u8]) -> String {
    b.iter().take_while(|&&c| c != 0 && c != 0xff).map(|&c| c as char).collect()
}

struct Link {
    out: midir::MidiOutputConnection,
    rx: mpsc::Receiver<Vec<u8>>,
    serial: u8,
}

impl Link {
    /// Sends op+payload and waits for a transfer reply (F0 00 20 6B 07 01 serial ..) whose op is in `want`.
    fn ask(&mut self, op: u8, payload: &[u8], want: &[u8]) -> Option<Vec<u8>> {
        for _attempt in 0..3 {
            self.serial = (self.serial + 1) & 127;
            let mut m = vec![240, 0, 32, 107, 7, 1, self.serial, payload.len() as u8, op];
            m.extend_from_slice(payload);
            m.push(247);
            while self.rx.try_recv().is_ok() {}
            self.out.send(&m).ok()?;
            let deadline = Instant::now() + Duration::from_millis(700);
            while let Ok(d) = self.rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                if d.len() > 9 && d[..6] == [240, 0, 32, 107, 7, 1] && d[6] == self.serial && want.contains(&d[8]) {
                    return Some(d);
                }
            }
        }
        None
    }
}

fn main() {
    let path = std::env::args().nth(1).unwrap_or_else(|| "probe-storage.txt".into());
    let mut input = midir::MidiInput::new("MFBA probe").unwrap();
    input.ignore(midir::Ignore::None);
    let in_port = input
        .ports()
        .into_iter()
        .find(|p| input.port_name(p).is_ok_and(|n| is_microfreak(&n)))
        .expect("no MicroFreak input");
    let output = midir::MidiOutput::new("MFBA probe").unwrap();
    let out_port = output
        .ports()
        .into_iter()
        .find(|p| output.port_name(p).is_ok_and(|n| is_microfreak(&n)))
        .expect("no MicroFreak output");
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    let _in = input.connect(&in_port, "probe in", move |_, d, _| drop(tx.send(d.to_vec())), ()).unwrap();
    let out = output.connect(&out_port, "probe out").unwrap();
    let mut link = Link { out, rx, serial: 0 };
    let mut r = String::new();
    let start = Instant::now();

    // Presets.
    let (mut empty, mut used, mut missing) = (0, 0, 0);
    writeln!(r, "== Presets (raw 0x52 payload after the op byte)").unwrap();
    for slot in 0u16..512 {
        match link.ask(0x19, &[(slot >> 7) as u8, (slot & 127) as u8, 0], &[0x52]) {
            None => {
                missing += 1;
                writeln!(r, "slot {:3}: no reply", slot + 1).unwrap();
            }
            Some(d) => {
                let p = &d[9..d.len() - 1];
                let hdr = unpack(&p[3..11]);
                let is_empty = hdr.get(3).is_some_and(|b| b & 0x80 != 0);
                if is_empty { empty += 1 } else { used += 1 }
                let name = cstr(p.get(12..).unwrap_or(&[]));
                writeln!(r, "slot {:3}: {} cat {:?} name {:?} raw {:02x?}", slot + 1,
                    if is_empty { "EMPTY" } else { "used " }, p.get(11), name, p).unwrap();
            }
        }
    }
    let preset_secs = start.elapsed().as_secs_f64();

    // Sample directory.
    writeln!(r, "\n== Sample directory (24-byte entries)").unwrap();
    let mut entries: Vec<(u8, u64, u64, String)> = Vec::new();
    let mut dir_missing = 0;
    for n in 0u8..128 {
        if link.ask(0x5B, &[n, 0], &[0x18, 0x15]).is_none() {
            dir_missing += 1;
            writeln!(r, "entry {n:3}: no reply to select").unwrap();
            continue;
        }
        let Some(d) = link.ask(0x18, &[0], &[0x16, 0x17]) else {
            dir_missing += 1;
            writeln!(r, "entry {n:3}: no chunk").unwrap();
            continue;
        };
        let e = unpack(&d[9..d.len() - 1]);
        if e.len() < 24 {
            writeln!(r, "entry {n:3}: short chunk {:02x?}", e).unwrap();
            continue;
        }
        let addr = u32::from_le_bytes(e[0..4].try_into().unwrap()) as u64;
        let size = u32::from_le_bytes(e[4..8].try_into().unwrap()) as u64;
        let f8 = u16::from_le_bytes(e[8..10].try_into().unwrap());
        let name = cstr(&e[10..23]);
        if e[23] == 0xff {
            writeln!(r, "entry {n:3}: empty raw {:02x?}", &e[..24]).unwrap();
            continue;
        }
        writeln!(r, "entry {n:3}: index {} addr {addr:#08x} size {size} field8 {f8:#06x} name {name:?} raw {:02x?}",
            e[23], &e[..24]).unwrap();
        entries.push((n, addr, size, name));
    }

    // Usage, as the firmware counts it.
    let used_bytes: u64 = entries.iter().map(|e| (e.2 & !0xfff) + 0x1000).sum();
    let mut spans: Vec<(u64, u64)> = entries.iter().map(|e| (e.1, e.1 + (e.2 & !0xfff) + 0x1000)).collect();
    spans.sort();
    let (mut cursor, mut largest) = (0x281000u64, 0u64);
    for (a, b) in &spans {
        largest = largest.max(a.saturating_sub(cursor));
        cursor = cursor.max(*b);
    }
    largest = largest.max((0x281000 + POOL).saturating_sub(cursor));
    writeln!(r, "\n== Summary").unwrap();
    writeln!(r, "presets: {used} used, {empty} empty, {missing} unanswered ({preset_secs:.1} s)").unwrap();
    writeln!(r, "samples: {} entries, {dir_missing} unanswered", entries.len()).unwrap();
    writeln!(r, "sample pool: {used_bytes} of {POOL} bytes used, {} free; largest gap {largest} bytes (one sample max {MAX_SAMPLE})",
        POOL.saturating_sub(used_bytes)).unwrap();
    writeln!(r, "total time {:.1} s", start.elapsed().as_secs_f64()).unwrap();
    std::fs::write(&path, &r).unwrap();
    print!("{}", r.rsplit("== Summary").next().unwrap_or(""));
    println!("report: {path}");
}
