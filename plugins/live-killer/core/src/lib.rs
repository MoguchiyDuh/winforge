#[cfg(not(windows))]
compile_error!("live-killer targets Windows only");

pub mod cli;
pub mod logger;
pub mod platform;
pub mod powershell;
pub mod process;
pub mod registry;
pub mod status;
pub mod storage;
pub mod targets;
