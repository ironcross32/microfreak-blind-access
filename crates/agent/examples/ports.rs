//! Lists MIDI ports without opening any: `cargo run -p mfba-agent --example ports`.

fn main() {
    let input = midir::MidiInput::new("MFBA list").unwrap();
    for p in input.ports() {
        println!("in:  {}", input.port_name(&p).unwrap_or_default());
    }
    let output = midir::MidiOutput::new("MFBA list").unwrap();
    for p in output.ports() {
        println!("out: {}", output.port_name(&p).unwrap_or_default());
    }
}
