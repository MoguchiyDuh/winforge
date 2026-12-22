use std::io::{self, BufRead, Write};
use std::process::ExitCode;

use crate::engine;
use crate::sys;

pub fn report_error(message: &str) {
    let text = sys::redact(message);
    eprintln!("winforge: {text}");
    log::error!(target: "main", "{text}");
}

pub fn maybe_wait() {
    if sys::stdin_is_console() {
        wait_enter();
    }
}

pub(super) fn print_report(label: &str, report: &engine::Report) {
    let line = format!(
        "{label}: {} done, {} skipped, {} failed",
        report.done, report.skipped, report.failed
    );
    if report.ok() {
        println!("{}", ok(&line));
    } else {
        println!("{}", err(&line));
    }
    for failure in &report.failures {
        println!("  {}", warn(&format!("Failed: {failure}")));
    }
}

pub(super) fn ok(text: &str) -> String {
    return colored("32", text);
}

pub(super) fn warn(text: &str) -> String {
    return colored("33", text);
}

pub(super) fn err(text: &str) -> String {
    return colored("31", text);
}

pub(super) fn dim(text: &str) -> String {
    return colored("90", text);
}

fn colored(code: &str, text: &str) -> String {
    return format!("\x1b[{code}m{text}\x1b[0m");
}

pub(super) fn aborted() -> ExitCode {
    println!("winforge: Aborted.");
    return ExitCode::FAILURE;
}

fn prompt(text: &str) -> Option<String> {
    return prompt_with(text, &mut io::stdin().lock());
}

pub(super) fn prompt_with<R: BufRead>(text: &str, reader: &mut R) -> Option<String> {
    print!("{text} ");
    let _ = io::stdout().flush();
    let mut line = String::new();
    return match reader.read_line(&mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(line.trim().to_string()),
    };
}

pub(super) fn confirm(text: &str) -> bool {
    let answer = prompt(&format!("{text} [y/N]"));
    return confirm_answer(answer.as_deref());
}

pub(super) fn confirm_answer(answer: Option<&str>) -> bool {
    let Some(answer) = answer else {
        return false;
    };
    return answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes");
}

fn wait_enter() {
    print!("Press Enter to exit… ");
    let _ = io::stdout().flush();
    let mut line = String::new();
    let _ = io::stdin().lock().read_line(&mut line);
}
