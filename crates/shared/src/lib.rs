#[cfg(not(windows))]
compile_error!("shared targets Windows only");

pub mod wide;
pub mod proc;
pub mod token;
pub mod capabilities;
pub mod service;
pub mod registry;
pub mod storage;
pub mod paths;
pub mod time;
