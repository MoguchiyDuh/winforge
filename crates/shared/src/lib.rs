#[cfg(not(windows))]
compile_error!("shared targets Windows only");

pub mod capabilities;
pub mod paths;
pub mod proc;
pub mod registry;
pub mod service;
pub mod storage;
pub mod time;
pub mod token;
pub mod wide;
