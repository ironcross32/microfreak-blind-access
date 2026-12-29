//! Platform-neutral core of MicroFreak Blind Access: the custom firmware
//! protocol, the speech text, live-parameter writes and the firmware patcher.

pub mod firmware;
pub mod live;
pub mod patcher;
pub mod samples;
pub mod session;
pub mod text;
pub mod transfer;
pub mod wav;

pub use session::{Command, Output, Session};
