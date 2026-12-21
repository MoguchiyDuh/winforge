#[cfg_attr(not(feature = "plain"), allow(dead_code))]
mod ai;
#[cfg(feature = "plain")]
mod appx;
#[cfg(feature = "plain")]
mod btr;
#[cfg(feature = "plain")]
mod ifeo;
#[cfg(feature = "plain")]
mod journal;
#[cfg(feature = "plain")]
mod kernel;
#[cfg(not(feature = "plain"))]
mod crypto;
#[allow(dead_code)]
#[path = "../../../shared/logger.rs"]
mod logger;
#[cfg(feature = "plain")]
mod policies;
#[cfg(feature = "plain")]
mod reg;
#[cfg(feature = "plain")]
mod rmrf;
mod status;
#[cfg_attr(not(feature = "plain"), allow(dead_code))]
mod sys;
#[cfg(feature = "plain")]
mod tasks;
#[cfg(feature = "plain")]
mod plain_entry;
#[cfg(not(feature = "plain"))]
mod packed_entry;

use std::process::ExitCode;

#[cfg(feature = "plain")]
fn main() -> ExitCode {
    return plain_entry::run();
}

#[cfg(not(feature = "plain"))]
fn main() -> ExitCode {
    packed_entry::entry();
    return ExitCode::SUCCESS;
}
