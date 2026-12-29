//! The error sound: Windows' Critical Stop. macOS and Linux play nothing yet.

#[cfg(windows)]
pub fn error() {
    use windows_sys::Win32::System::Diagnostics::Debug::MessageBeep;
    use windows_sys::Win32::UI::WindowsAndMessaging::MB_ICONHAND;
    // SAFETY: MessageBeep takes a plain flag and only queues a system sound.
    unsafe {
        MessageBeep(MB_ICONHAND);
    }
}

#[cfg(not(windows))]
pub fn error() {}
