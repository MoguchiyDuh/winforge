use std::process::ExitCode;
use std::sync::Arc;

use crate::cli::console::{aborted, confirm, dim, err, print_report, warn};
use crate::cli::gate::{journal_gate, journal_path_for_run};
use crate::executor;
use crate::schema::Pack;
use crate::select;
use crate::select::{Selection, Tier};
use crate::sys;

pub(super) enum Mode {
    Apply,
    Reset,
}

pub(super) struct Cli {
    specs: Vec<String>,
    preset: Option<Tier>,
    pub(super) mode: Mode,
    yes: bool,
    pub(super) jobs: usize,
}

pub(super) fn parse_args(args: &[String]) -> Result<Cli, String> {
    let mut specs: Vec<String> = Vec::new();
    let mut preset: Option<Tier> = None;
    let mut mode: Option<Mode> = None;
    let mut yes = false;
    let mut jobs = executor::DEFAULT_JOBS;
    let mut index = 0usize;
    while index < args.len() {
        let arg = args[index].as_str();
        match arg {
            "--select" => {
                if mode.is_some() {
                    return Err(String::from(
                        "--select must come before --apply or --reset.",
                    ));
                }
                index += 1;
                let mut taken = 0usize;
                while index < args.len() && !args[index].starts_with("--") {
                    specs.push(args[index].clone());
                    taken += 1;
                    index += 1;
                }
                if taken == 0 {
                    return Err(String::from(
                        "--select needs at least one tweak or category name.",
                    ));
                }
            }
            "--preset" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    return Err(String::from("--preset needs min, std or max."));
                };
                preset = Some(match value.as_str() {
                    "min" => Tier::Min,
                    "std" => Tier::Std,
                    "max" => Tier::Max,
                    other => {
                        return Err(format!("Unknown preset '{other}'. Use min, std or max."));
                    }
                });
                index += 1;
            }
            "--jobs" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    return Err(String::from("--jobs needs a worker count of 1 or more."));
                };
                jobs = match value.parse::<usize>() {
                    Ok(count) if count >= 1 => count,
                    _ => {
                        return Err(format!("Invalid --jobs value '{value}'. Use 1 or more."));
                    }
                };
                index += 1;
            }
            "--apply" | "--reset" => {
                if mode.is_some() {
                    return Err(String::from("Use either --apply or --reset, not both."));
                }
                mode = Some(if arg == "--apply" {
                    Mode::Apply
                } else {
                    Mode::Reset
                });
                index += 1;
            }
            "--yes" => {
                yes = true;
                index += 1;
            }
            other => return Err(format!("Unknown argument '{other}'.")),
        }
    }
    let Some(mode) = mode else {
        return Err(String::from("Nothing to do. Pass --apply or --reset."));
    };
    return Ok(Cli {
        specs,
        preset,
        mode,
        yes,
        jobs,
    });
}

fn skip_unavailable(spec: &str) {
    let message = format!("Skipping '{spec}': it isn't available on this Windows version.");
    log::warn!(target: "main", "{message}");
    eprintln!("winforge: {message}");
    return;
}

pub(super) fn resolve_selection(
    packs: &[Pack],
    all: &[Pack],
    cli: &Cli,
) -> Result<Selection, String> {
    let mut selection = Selection::new();
    let mut bulk = Selection::new();
    for spec in &cli.specs {
        if spec == "all" {
            selection.select_all(packs, true);
            bulk.select_all(packs, true);
            continue;
        }
        if let Some(category) = spec.strip_suffix(":all") {
            if packs.iter().any(|pack| pack.meta.id == category) {
                selection.select_category(packs, category, true);
                bulk.select_category(packs, category, true);
                continue;
            }
            if all.iter().any(|pack| pack.meta.id == category) {
                skip_unavailable(spec);
                continue;
            }
            return Err(format!("Unknown tweak or category '{spec}'."));
        }
        if packs
            .iter()
            .any(|pack| pack.tweak.iter().any(|tweak| &tweak.id == spec))
        {
            selection.select_tweak(spec, true);
            continue;
        }
        if all
            .iter()
            .any(|pack| pack.tweak.iter().any(|tweak| &tweak.id == spec))
        {
            skip_unavailable(spec);
            continue;
        }
        return Err(format!("Unknown tweak or category '{spec}'."));
    }
    if let Some(tier) = cli.preset {
        selection.apply_preset(packs, tier, false);
    }
    if !matches!(cli.mode, Mode::Apply) {
        return Ok(selection);
    }
    for (first, second) in select::selected_conflicts(packs, &selection) {
        if bulk.contains(&first) && bulk.contains(&second) {
            selection.select_tweak(&first, false);
        }
    }
    if let Some((first, second)) = select::selected_conflicts(packs, &selection).first() {
        return Err(format!(
            "'{first}' and '{second}' conflict. Select only one of them."
        ));
    }
    return Ok(selection);
}

pub(super) fn execute(packs: &[Pack], selection: &Selection, cli: &Cli) -> ExitCode {
    sys::enable_vt();
    if selection.is_empty() {
        println!("winforge: Nothing selected.");
        return ExitCode::SUCCESS;
    }
    let admin = sys::is_admin();
    let os = sys::current_os();
    let build = sys::current_build();
    let mut runnable = Selection::new();
    let mut skipped: Vec<String> = Vec::new();
    for id in selection.ids() {
        if !admin
            && select::find_tweak(packs, &id).is_some_and(|tweak| tweak.needs_admin(os, build))
        {
            skipped.push(id);
            continue;
        }
        runnable.select_tweak(&id, true);
    }
    for id in &skipped {
        let message = format!("Skipping '{id}': it needs administrator rights.");
        log::warn!(target: "main", "{message}");
        eprintln!("winforge: {message}");
    }
    if runnable.is_empty() {
        print_skipped_summary(skipped.len());
        return ExitCode::FAILURE;
    }
    if journal_gate(&journal_path_for_run()).is_some() {
        return ExitCode::FAILURE;
    }
    let ids = runnable.ids();
    let apply = match cli.mode {
        Mode::Apply => true,
        Mode::Reset => false,
    };
    let oneway = selection_hits_oneway(packs, &runnable);
    if cli.yes {
        if apply && oneway {
            println!(
                "{}",
                err("Warning: the selection includes one-way tweaks. They can't be undone.")
            );
        }
    } else {
        let noun = if ids.len() == 1 { "tweak" } else { "tweaks" };
        let question = match (apply, oneway) {
            (true, true) => format!("Apply {} {noun}? This can't be undone.", ids.len()),
            (true, false) => format!("Apply {} {noun}?", ids.len()),
            (false, _) => format!("Reset {} {noun} to default?", ids.len()),
        };
        if !confirm(&question) {
            return aborted();
        }
    }
    let targets = collect_targets(packs, &ids);
    if targets.is_empty() {
        if !skipped.is_empty() {
            print_skipped_summary(skipped.len());
        }
        return ExitCode::SUCCESS;
    }
    let mode = match cli.mode {
        Mode::Apply => executor::Mode::Apply,
        Mode::Reset => executor::Mode::Reset,
    };
    let options = executor::Options {
        jobs: cli.jobs,
        post: Arc::new(executor::Refresh),
        ..executor::Options::default()
    };
    let run = match executor::run(packs, &targets, mode, options) {
        Ok(run) => run,
        Err(message) => {
            let message = sys::redact(&message);
            log::error!(target: "main", "Executor failed: {message}");
            println!("{}", err(&format!("winforge: {message}")));
            if !skipped.is_empty() {
                print_skipped_summary(skipped.len());
            }
            return ExitCode::FAILURE;
        }
    };
    let report = run.summary.report();
    for pack in run.summary.packs() {
        print_report(
            &format!("winforge: {}", packs[pack].meta.id),
            &run.summary.pack_report(pack),
        );
    }
    for line in &run.post {
        if line.warn {
            println!("{}", warn(&line.text));
        } else {
            println!("{}", dim(&line.text));
        }
    }
    if !skipped.is_empty() {
        print_skipped_summary(skipped.len());
    }
    return if report.ok() && skipped.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    };
}

fn print_skipped_summary(count: usize) {
    let text = if count == 1 {
        String::from(
            "Skipped 1 tweak that needs administrator rights. Run winforge from an elevated console to apply it.",
        )
    } else {
        format!(
            "Skipped {count} tweaks that need administrator rights. Run winforge from an elevated console to apply them."
        )
    };
    log::warn!(target: "main", "{text}");
    eprintln!("winforge: {text}");
}

pub(super) fn collect_targets(packs: &[Pack], ids: &[String]) -> Vec<executor::Target> {
    let mut targets = Vec::new();
    for (pack_index, pack) in packs.iter().enumerate() {
        for (tweak_index, tweak) in pack.tweak.iter().enumerate() {
            if ids.iter().any(|id| id == &tweak.id) {
                targets.push(executor::Target {
                    pack: pack_index,
                    tweak: tweak_index,
                });
            }
        }
    }
    return targets;
}

fn selection_hits_oneway(packs: &[Pack], selection: &Selection) -> bool {
    for pack in packs {
        for tweak in &pack.tweak {
            if tweak.oneway() && selection.contains(&tweak.id) {
                return true;
            }
        }
    }
    return false;
}
