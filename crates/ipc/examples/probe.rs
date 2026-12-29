//! Connects to a running agent, prints what it reports for a few seconds,
//! and optionally asks it to quit: `cargo run -p mfba-ipc --example probe -- [--quit]`.

use std::time::Duration;

use mfba_ipc::{Event, Request, Shared};

fn main() {
    let quit = std::env::args().any(|a| a == "--quit");
    let stream = mfba_ipc::connect().expect("agent not reachable");
    let mut conn = Shared::new(stream);
    let reader_conn = conn.clone();
    std::thread::spawn(move || {
        let mut r = mfba_ipc::reader(reader_conn);
        while let Ok(Some(e)) = mfba_ipc::receive::<Event>(&mut r) {
            println!("{e:?}");
        }
        println!("connection closed");
    });
    mfba_ipc::send(&mut conn, &Request::Hello { show: false }).unwrap();
    mfba_ipc::send(&mut conn, &Request::ListBackends).unwrap();
    std::thread::sleep(Duration::from_secs(5));
    if quit {
        mfba_ipc::send(&mut conn, &Request::QuitAgent).unwrap();
        std::thread::sleep(Duration::from_millis(800));
    }
}
