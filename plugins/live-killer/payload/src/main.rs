#[cfg(not(windows))]
compile_error!("live-killer targets Windows only");

mod ai;
mod appx;
mod btr;
mod entry;
mod ifeo;
mod journal;
mod kernel;
mod kill;
mod policies;
mod registry;
mod reset;
mod rmrf;
mod tasks;
mod ti;
mod workdir;

use std::process::ExitCode;

fn main() -> ExitCode {
    return entry::run();
}
