//! Finding and opening the MicroFreak's MIDI ports. Under Windows MIDI
//! Services every port is multi-client, so opening them does not lock out a
//! DAW.

use crossbeam_channel::Sender;
use midir::{Ignore, MidiInput, MidiInputConnection, MidiOutput, MidiOutputConnection};
use tracing::info;

use crate::engine::Msg;

pub struct Ports {
    _input: MidiInputConnection<()>,
    output: MidiOutputConnection,
    pub input_name: String,
}

/// `micro[\s_-]*freak`, case-insensitive, as the companion matched.
pub fn is_microfreak(name: &str) -> bool {
    let squashed: String =
        name.chars().filter(|c| !c.is_whitespace() && *c != '_' && *c != '-').flat_map(char::to_lowercase).collect();
    squashed.contains("microfreak")
}

pub fn open(events: Sender<Msg>) -> Result<Ports, String> {
    let mut input = MidiInput::new("MFBA").map_err(|e| e.to_string())?;
    input.ignore(Ignore::None);
    let in_port = input
        .ports()
        .into_iter()
        .find(|p| input.port_name(p).is_ok_and(|n| is_microfreak(&n)))
        .ok_or("No MicroFreak MIDI input found.")?;
    let input_name = input.port_name(&in_port).unwrap_or_default();
    let output = MidiOutput::new("MFBA").map_err(|e| e.to_string())?;
    let out_port = output
        .ports()
        .into_iter()
        .find(|p| output.port_name(p).is_ok_and(|n| is_microfreak(&n)))
        .ok_or("No MicroFreak MIDI output found.")?;
    let output_name = output.port_name(&out_port).unwrap_or_default();
    let output = output.connect(&out_port, "MFBA out").map_err(|e| e.to_string())?;
    let input = input
        .connect(
            &in_port,
            "MFBA in",
            move |_, data, _| {
                let _ = events.send(Msg::Midi(data.to_vec()));
            },
            (),
        )
        .map_err(|e| e.to_string())?;
    info!("opened MIDI ports {input_name:?} and {output_name:?}");
    Ok(Ports { _input: input, output, input_name })
}

impl Ports {
    pub fn send(&mut self, data: &[u8]) -> Result<(), String> {
        self.output.send(data).map_err(|e| e.to_string())
    }
}

/// Whether a MicroFreak input with this name is still present.
pub fn present(name: &str) -> bool {
    let Ok(input) = MidiInput::new("MFBA probe") else { return true };
    input.ports().iter().any(|p| input.port_name(p).is_ok_and(|n| n == name))
}

#[cfg(test)]
mod tests {
    #[test]
    fn names() {
        assert!(super::is_microfreak("MicroFreak"));
        assert!(super::is_microfreak("2- Micro_Freak MIDI"));
        assert!(super::is_microfreak("MICRO FREAK"));
        assert!(!super::is_microfreak("MiniFreak"));
    }
}
