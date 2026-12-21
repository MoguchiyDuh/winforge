#[cfg(not(windows))]
compile_error!("live-killer targets Windows only");

mod crypto;
mod elevation;
mod entry;
mod exclusion;
mod staging;

use std::process::ExitCode;

fn main() -> ExitCode {
    entry::run();
    return ExitCode::SUCCESS;
}
