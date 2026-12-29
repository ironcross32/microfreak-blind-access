//! MicroFreak Blind Access agent. Runs from logon: owns MIDI and speech,
//! shows the tray icon and registers the global hotkeys.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod autostart;
mod engine;
mod midi;
mod sound;
mod sample_jobs;
mod speech;
mod transfer;

use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, unbounded};
use engine::{Engine, Msg, TrayAction, UiMsg};
use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use interprocess::local_socket::traits::ListenerExt as _;
use mfba_ipc::{HotkeyAction, Hotkeys, Request};
use tracing::{info, warn};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

fn init_logging() -> Option<tracing_appender::non_blocking::WorkerGuard> {
    let dir = mfba_ipc::log_dir();
    std::fs::create_dir_all(&dir).ok()?;
    let appender = tracing_appender::rolling::Builder::new()
        .rotation(tracing_appender::rolling::Rotation::DAILY)
        .filename_prefix("agent")
        .filename_suffix("log")
        .max_log_files(14)
        .build(dir)
        .ok()?;
    let (writer, guard) = tracing_appender::non_blocking(appender);
    tracing_subscriber::fmt().with_writer(writer).with_ansi(false).with_max_level(tracing::Level::INFO).init();
    Some(guard)
}

/// `Ctrl+Alt+Shift+K` style text to a registrable hotkey.
pub fn parse_hotkey(text: &str) -> Option<HotKey> {
    let normalized: Vec<String> = text
        .split('+')
        .map(|t| t.trim())
        .filter(|t| !t.is_empty())
        .map(|t| match t.to_ascii_lowercase().as_str() {
            "win" | "windows" => "super".to_string(),
            "comma" => ",".to_string(),
            _ => t.to_string(),
        })
        .collect();
    if normalized.is_empty() {
        return None;
    }
    HotKey::from_str(&normalized.join("+")).ok()
}

struct HotkeyRegistry {
    manager: Option<GlobalHotKeyManager>,
    registered: Vec<(HotKey, HotkeyAction)>,
}

impl HotkeyRegistry {
    fn apply(&mut self, keys: &Hotkeys, stop_speech: bool) -> Vec<(HotkeyAction, String)> {
        let mut failed = Vec::new();
        let Some(manager) = &self.manager else { return failed };
        for (hk, _) in self.registered.drain(..) {
            let _ = manager.unregister(hk);
        }
        for action in HotkeyAction::ALL {
            if action == HotkeyAction::StopSpeech && !stop_speech {
                continue;
            }
            let text = keys.get(action);
            if text.is_empty() {
                continue;
            }
            match parse_hotkey(text) {
                Some(hk) if manager.register(hk).is_ok() => self.registered.push((hk, action)),
                _ => failed.push((action, text.to_string())),
            }
        }
        info!("hotkeys registered: {}", self.registered.len());
        failed
    }

    fn action(&self, id: u32) -> Option<HotkeyAction> {
        self.registered.iter().find(|(hk, _)| hk.id() == id).map(|(_, a)| *a)
    }
}

fn tray_icon() -> Option<Icon> {
    // A plain filled circle; the tooltip and menu carry the meaning.
    let size = 32u32;
    let mut rgba = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 - 15.5;
            let dy = y as f32 - 15.5;
            let inside = dx * dx + dy * dy <= 15.0 * 15.0;
            rgba.extend_from_slice(if inside { &[0xe8, 0x6a, 0x1a, 0xff] } else { &[0, 0, 0, 0] });
        }
    }
    Icon::from_rgba(rgba, size, size).ok()
}

fn ipc_server(events: Sender<Msg>) {
    let listener = match mfba_ipc::listen() {
        Ok(l) => l,
        Err(e) => {
            warn!("control socket failed: {e}");
            return;
        }
    };
    static NEXT: AtomicU64 = AtomicU64::new(1);
    for conn in listener.incoming() {
        let Ok(conn) = conn else { continue };
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let shared = mfba_ipc::Shared::new(conn);
        if events.send(Msg::ClientConnected(id, Box::new(shared.clone()))).is_err() {
            return;
        }
        let events = events.clone();
        std::thread::spawn(move || {
            let mut reader = mfba_ipc::reader(shared);
            while let Ok(Some(r)) = mfba_ipc::receive::<Request>(&mut reader) {
                if events.send(Msg::Request(id, r)).is_err() {
                    return;
                }
            }
            let _ = events.send(Msg::ClientClosed(id));
        });
    }
}

#[cfg(windows)]
fn pump_messages(wait: Duration) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, QS_ALLINPUT, TranslateMessage,
    };
    // SAFETY: standard Win32 message pump on the thread that owns the tray
    // and hotkey windows; MSG is plain data written by PeekMessageW.
    unsafe {
        MsgWaitForMultipleObjects(0, std::ptr::null(), 0, wait.as_millis() as u32, QS_ALLINPUT);
        let mut msg: MSG = std::mem::zeroed();
        while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

#[cfg(not(windows))]
fn pump_messages(wait: Duration) {
    std::thread::sleep(wait);
}

fn ui_loop(events: Sender<Msg>, ui: Receiver<UiMsg>) {
    let mut hotkeys = HotkeyRegistry { manager: GlobalHotKeyManager::new().ok(), registered: Vec::new() };
    let open = MenuItem::new("Open MicroFreak Blind Access", true, None);
    let prefs = MenuItem::new("Preferences...", true, None);
    let toggle = CheckMenuItem::new("MicroFreak screen reader", true, true, None);
    let quit = MenuItem::new("Quit MicroFreak Blind Access", true, None);
    let menu = Menu::new();
    let _ = menu.append_items(&[&open, &prefs, &toggle, &PredefinedMenuItem::separator(), &quit]);
    let mut builder = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip(mfba_ipc::APP_NAME)
        .with_menu_on_left_click(true)
        .with_menu_on_right_click(true);
    if let Some(icon) = tray_icon() {
        builder = builder.with_icon(icon);
    }
    let _tray = builder.build().map_err(|e| warn!("tray icon failed: {e}")).ok();

    loop {
        pump_messages(Duration::from_millis(30));
        while let Ok(e) = GlobalHotKeyEvent::receiver().try_recv() {
            if e.state() == HotKeyState::Pressed
                && let Some(a) = hotkeys.action(e.id())
            {
                let _ = events.send(Msg::Hotkey(a));
            }
        }
        while let Ok(e) = MenuEvent::receiver().try_recv() {
            let action = if e.id() == open.id() {
                Some(TrayAction::Open)
            } else if e.id() == prefs.id() {
                Some(TrayAction::Preferences)
            } else if e.id() == toggle.id() {
                Some(TrayAction::ToggleScreenReader)
            } else if e.id() == quit.id() {
                Some(TrayAction::Quit)
            } else {
                None
            };
            if let Some(a) = action {
                let _ = events.send(Msg::Tray(a));
            }
        }
        while let Ok(e) = TrayIconEvent::receiver().try_recv() {
            if let TrayIconEvent::DoubleClick { button: MouseButton::Left, .. } = e {
                let _ = events.send(Msg::Tray(TrayAction::Open));
            }
            let _ = MouseButtonState::Up;
        }
        while let Ok(m) = ui.try_recv() {
            match m {
                UiMsg::Hotkeys { keys, stop_speech } => {
                    let failed = hotkeys.apply(&keys, stop_speech);
                    if !failed.is_empty() {
                        let _ = events.send(Msg::HotkeyFailed(failed));
                    }
                }
                UiMsg::ScreenReader(on) => toggle.set_checked(on),
                UiMsg::Quit => return,
            }
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--install-autostart") {
        #[cfg(windows)]
        match autostart::install() {
            Ok(how) => println!("Registered to start at logon ({how})."),
            Err(e) => {
                eprintln!("Could not register at logon: {e}");
                std::process::exit(1);
            }
        }
        return;
    }
    if args.iter().any(|a| a == "--remove-autostart") {
        #[cfg(windows)]
        autostart::remove();
        return;
    }
    if args.iter().any(|a| a == "--quit") {
        // Used by the installer: ask a running agent to quit and wait for it.
        if let Ok(s) = mfba_ipc::connect() {
            let mut s = mfba_ipc::Shared::new(s);
            let _ = mfba_ipc::send(&mut s, &Request::QuitAgent);
        }
        for _ in 0..40 {
            if matches!(mfba_ipc::single_instance("agent"), Ok(Some(_))) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        return;
    }
    let Ok(Some(_lock)) = mfba_ipc::single_instance("agent") else {
        // Another agent is already running for this user.
        return;
    };
    let _guard = init_logging();
    info!("agent {} starting", mfba_ipc::APP_VERSION);

    let (events_tx, events_rx) = unbounded();
    let (speech_tx, speech_rx) = unbounded();
    let (ui_tx, ui_rx) = unbounded();

    let speech_events = events_tx.clone();
    let speech_thread = std::thread::Builder::new()
        .name("speech".into())
        .spawn(move || speech::run(speech_rx, speech_events))
        .expect("speech thread");
    let server_events = events_tx.clone();
    std::thread::Builder::new().name("ipc".into()).spawn(move || ipc_server(server_events)).expect("ipc thread");
    let engine = Engine::new(events_tx.clone(), speech_tx, ui_tx);
    let engine_thread =
        std::thread::Builder::new().name("engine".into()).spawn(move || engine.run(events_rx)).expect("engine thread");

    ui_loop(events_tx, ui_rx);
    let _ = engine_thread.join();
    let _ = speech_thread.join();
    info!("agent stopped");
}

#[cfg(test)]
mod tests {
    #[test]
    fn hotkey_text() {
        assert!(super::parse_hotkey("Ctrl+Alt+Shift+K").is_some());
        assert!(super::parse_hotkey("Ctrl+Shift+S").is_some());
        assert!(super::parse_hotkey("Win+F5").is_some());
        assert!(super::parse_hotkey("").is_none());
        assert!(super::parse_hotkey("Ctrl+Nonsense").is_none());
    }

    #[test]
    fn every_offered_key_registers() {
        for key in mfba_ipc::HOTKEY_KEYS {
            let parts = mfba_ipc::HotkeyParts { ctrl: true, alt: true, key: key.to_string(), ..Default::default() };
            assert!(super::parse_hotkey(&parts.text()).is_some(), "{key}");
            assert_eq!(mfba_ipc::HotkeyParts::parse(&parts.text()), parts);
        }
        let defaults = mfba_ipc::Hotkeys::default();
        for a in mfba_ipc::HotkeyAction::ALL {
            let text = defaults.get(a);
            assert!(text.is_empty() || super::parse_hotkey(text).is_some(), "{text}");
        }
    }
}
