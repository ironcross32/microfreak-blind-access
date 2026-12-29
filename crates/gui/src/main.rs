//! MicroFreak Blind Access control window. Talks to the agent, which owns
//! MIDI and speech; closing this window leaves the agent running.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod prefs;
mod slots;
mod window;

use std::sync::mpsc;
use std::time::{Duration, Instant};

use mfba_ipc::{Event, Request, Shared};

/// Connects to the agent, starting it if it is not running.
fn connect_agent() -> Option<Shared> {
    if let Ok(s) = mfba_ipc::connect() {
        return Some(Shared::new(s));
    }
    let name = if cfg!(windows) { "mfba-agent.exe" } else { "mfba-agent" };
    let agent = std::env::current_exe().ok()?.parent()?.join(name);
    std::process::Command::new(agent).spawn().ok()?;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(6) {
        std::thread::sleep(Duration::from_millis(150));
        if let Ok(s) = mfba_ipc::connect() {
            return Some(Shared::new(s));
        }
    }
    None
}

/// Reads agent events on a thread; `None` marks the end of the connection.
fn spawn_reader(conn: Shared) -> mpsc::Receiver<Option<Event>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut reader = mfba_ipc::reader(conn);
        while let Ok(Some(e)) = mfba_ipc::receive::<Event>(&mut reader) {
            if tx.send(Some(e)).is_err() {
                return;
            }
        }
        let _ = tx.send(None);
    });
    rx
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let preferences = args.iter().any(|a| a == "--preferences");
    let lock = match mfba_ipc::single_instance("window") {
        Ok(Some(lock)) => lock,
        _ => {
            // A window is already running: ask the agent to bring it forward.
            if let Ok(s) = mfba_ipc::connect() {
                let mut s = Shared::new(s);
                let _ = mfba_ipc::send(&mut s, &Request::ShowWindow);
            }
            return;
        }
    };
    let conn = connect_agent();
    let events = conn.clone().map(spawn_reader);
    let _ = wxdragon::main(move |app| {
        window::build(app, conn, events, preferences);
    });
    drop(lock);
}
