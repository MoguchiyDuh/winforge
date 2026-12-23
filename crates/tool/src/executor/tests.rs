use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::*;
use crate::action::{self, Outcome};
use crate::elevation::{ElevationGuard, Elevator};
use crate::executor::plan::{
    guard_keys, hkcu_path_needs_refresh, lane_of, needs_key, needs_refresh, plan_units, prefix_of,
    script_needs_refresh, script_prefixes,
};
use crate::executor::worker::{Source, action_line};
use crate::journal::{self, Entry};
use crate::journal::{RegistryState, State};
use crate::schema::{Action, Needs, Pack, Tweak};
use crate::schema::{
    AppxAction, AppxMode, CommandAction, Elevation, PackMeta, Preset, RegType, RegistryAction,
    RegistryValue, Value,
};

#[derive(Default)]
struct Fake {
    delay: Mutex<Duration>,
    active: AtomicUsize,
    peak: AtomicUsize,
    appx_active: AtomicUsize,
    appx_peak: AtomicUsize,
    log: Mutex<Vec<String>>,
    capture_calls: AtomicUsize,
    capture_absent: AtomicBool,
    captured: Mutex<BTreeMap<String, State>>,
    created: Mutex<Option<Vec<String>>>,
    resets: Mutex<Vec<String>>,
    restores: Mutex<Vec<String>>,
    restore_outcome: Mutex<Option<Outcome>>,
    swept: Mutex<Vec<Vec<String>>>,
    cleanups: AtomicUsize,
    gate: Mutex<bool>,
    gate_open: Condvar,
}

impl Fake {
    fn new(delay: Duration) -> Fake {
        let fake = Fake::default();
        *lock(&fake.delay) = delay;
        *lock(&fake.gate) = true;
        return fake;
    }

    fn gated(delay: Duration) -> Fake {
        let fake = Fake::new(delay);
        *lock(&fake.gate) = false;
        return fake;
    }

    fn open(&self) {
        *lock(&self.gate) = true;
        self.gate_open.notify_all();
    }

    fn enter(&self, action: &Action) -> bool {
        let now = self.active.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(now, Ordering::SeqCst);
        let appx = matches!(action, Action::Appx(_));
        if appx {
            let now = self.appx_active.fetch_add(1, Ordering::SeqCst) + 1;
            self.appx_peak.fetch_max(now, Ordering::SeqCst);
        }
        let mut gate = lock(&self.gate);
        while !*gate {
            gate = self
                .gate_open
                .wait(gate)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        return appx;
    }

    fn leave(&self, appx: bool) {
        if appx {
            self.appx_active.fetch_sub(1, Ordering::SeqCst);
        }
        self.active.fetch_sub(1, Ordering::SeqCst);
    }

    fn record(&self, line: String) {
        lock(&self.log).push(line);
    }

    fn peak(&self) -> usize {
        return self.peak.load(Ordering::SeqCst);
    }

    fn appx_peak(&self) -> usize {
        return self.appx_peak.load(Ordering::SeqCst);
    }
}

impl Backend for Fake {
    fn capture(&self, action: &Action) -> Result<Option<State>, String> {
        let count = self.capture_calls.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some(state) = lock(&self.captured).get(&action::describe(action)) {
            return Ok(Some(state.clone()));
        }
        if self.capture_absent.load(Ordering::SeqCst) {
            return Ok(Some(State::Registry(RegistryState::Absent {
                key_existed: false,
                created: Vec::new(),
            })));
        }
        return Ok(Some(State::Registry(RegistryState::Dword {
            data: count as u32,
        })));
    }

    fn ensure_target(&self, _action: &Action) -> Result<Option<Vec<String>>, String> {
        return Ok(lock(&self.created).clone());
    }

    fn apply(&self, action: &Action) -> Outcome {
        let appx = self.enter(action);
        thread::sleep(*lock(&self.delay));
        self.record(format!("apply {}", action::describe(action)));
        self.leave(appx);
        return Outcome::Done;
    }

    fn reset(&self, action: &Action) -> Outcome {
        lock(&self.resets).push(action::describe(action));
        return Outcome::Done;
    }

    fn restore(&self, action: &Action, _state: &State) -> Option<Outcome> {
        lock(&self.restores).push(action::describe(action));
        let outcome = lock(&self.restore_outcome).clone();
        return Some(outcome.unwrap_or(Outcome::Done));
    }

    fn sweep_created(&self, paths: &[String]) -> Vec<String> {
        lock(&self.swept).push(paths.to_vec());
        return Vec::new();
    }

    fn cleanup_worker_leftovers(&self) -> Vec<String> {
        self.cleanups.fetch_add(1, Ordering::SeqCst);
        return Vec::new();
    }
}

struct Counting {
    calls: Mutex<Vec<Vec<Target>>>,
}

impl Counting {
    fn new() -> Counting {
        return Counting {
            calls: Mutex::new(Vec::new()),
        };
    }

    fn count(&self) -> usize {
        return lock(&self.calls).len();
    }
}

impl Post for Counting {
    fn run(&self, _mode: Mode, targets: &[Target]) -> Vec<PostLine> {
        lock(&self.calls).push(targets.to_vec());
        return vec![PostLine {
            text: String::from("refreshed"),
            warn: false,
        }];
    }
}

fn unique(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |diff| diff.as_nanos());
    return std::env::temp_dir().join(format!(
        "winforge-executor-{tag}-{}-{nanos}.json",
        std::process::id()
    ));
}

fn registry(path: &str, name: &str) -> Action {
    return Action::Registry(RegistryAction {
        os: None,
        build: None,
        path: path.to_owned(),
        name: name.to_owned(),
        regtype: RegType::Dword,
        apply: Value::Val(RegistryValue::U32(1)),
        reset: Some(Value::Val(RegistryValue::U32(0))),
        elevation: None,
    });
}

fn elevated_registry(path: &str, name: &str) -> Action {
    let mut action = registry(path, name);
    if let Action::Registry(act) = &mut action {
        act.elevation = Some(Elevation::TrustedInstaller);
    }
    return action;
}

fn command(script: &str) -> Action {
    return Action::Command(CommandAction {
        apps: Vec::new(),
        os: None,
        build: None,
        apply: script.to_owned(),
        reset: None,
        check: String::from("exit 0"),
    });
}

fn command_with_reset(apply: &str, reset: &str) -> Action {
    return Action::Command(CommandAction {
        apps: Vec::new(),
        os: None,
        build: None,
        apply: apply.to_owned(),
        reset: Some(reset.to_owned()),
        check: String::from("exit 0"),
    });
}

fn appx(pattern: &str) -> Action {
    return Action::Appx(AppxAction {
        os: None,
        build: None,
        pattern: pattern.to_owned(),
        apply: AppxMode::Both,
    });
}

fn tweak(id: &str, actions: Vec<Action>) -> Tweak {
    return Tweak {
        id: id.to_owned(),
        name: id.to_owned(),
        group: String::from("group"),
        desc: String::from("desc"),
        needs: None,
        preset: Preset::Std,
        stage: None,
        os: None,
        build: None,
        oneway: None,
        danger: None,
        conflicts: Vec::new(),
        action: actions,
        offline: Vec::new(),
    };
}

fn oneway(mut item: Tweak) -> Tweak {
    item.oneway = Some(true);
    return item;
}

fn pack(id: &str, tweaks: Vec<Tweak>) -> Pack {
    return Pack {
        meta: PackMeta {
            id: id.to_owned(),
            title: id.to_owned(),
            description: String::from("pack"),
        },
        tweak: tweaks,
    };
}

fn targets_of(packs: &[Pack]) -> Vec<Target> {
    let mut targets = Vec::new();
    for (pack_index, entry) in packs.iter().enumerate() {
        for tweak_index in 0..entry.tweak.len() {
            targets.push(Target {
                pack: pack_index,
                tweak: tweak_index,
            });
        }
    }
    return targets;
}

fn registry_tweaks(count: usize) -> Vec<Tweak> {
    return (0..count)
        .map(|index| {
            tweak(
                &format!("t{index}"),
                vec![registry(
                    r"HKCU\Software\winforge-test\executor",
                    &format!("V{index}"),
                )],
            )
        })
        .collect();
}

fn run_job(
    tag: &str,
    packs: &[Pack],
    targets: &[Target],
    mode: Mode,
    jobs: usize,
    backend: Arc<dyn Backend>,
    post: Arc<dyn Post>,
) -> Run {
    let options = Options {
        jobs,
        journal: Some(unique(tag)),
        backend,
        post,
        ..Options::default()
    };
    return run(packs, targets, mode, options).unwrap();
}

fn start(
    tag: &str,
    packs: &[Pack],
    jobs: usize,
    backend: Arc<dyn Backend>,
    post: Arc<dyn Post>,
) -> Executor {
    let options = Options {
        jobs,
        journal: Some(unique(tag)),
        backend,
        post,
        ..Options::default()
    };
    return Executor::start(Arc::new(packs.to_vec()), options).unwrap();
}

fn read_journal(path: &std::path::Path) -> BTreeMap<String, Entry> {
    return journal::Journal::open(path.to_path_buf())
        .unwrap()
        .entries()
        .clone();
}

fn seed_journal(path: &std::path::Path, rows: &[(&str, &str, u32)]) {
    let mut journal = journal::Journal::open(path.to_path_buf()).unwrap();
    for (key, tweak, data) in rows {
        journal.capture_at(
            (*key).to_owned(),
            tweak,
            State::Registry(RegistryState::Dword { data: *data }),
            String::from("2026-12-18T00:00:00Z"),
        );
    }
    journal.save().unwrap();
    return;
}

#[test]
fn non_elevated_journal_merges_shared_and_writes_only_user_file() {
    let shared_path = unique("nonadmin-shared");
    let user_path = unique("nonadmin-user");
    seed_journal(
        &shared_path,
        &[
            ("reg:both", "tweak-shared", 1),
            ("reg:shared", "tweak-shared", 2),
        ],
    );
    seed_journal(
        &user_path,
        &[("reg:both", "tweak-user", 3), ("reg:user", "tweak-user", 4)],
    );
    let (store, writer) = Store::open(shared_path.clone(), Some(user_path.clone()), false).unwrap();
    assert!(store.contains("reg:shared"));
    assert!(store.contains("reg:user"));
    assert_eq!(
        store.state("reg:both"),
        Some(State::Registry(RegistryState::Dword { data: 1 }))
    );
    store.capture(
        String::from("reg:new"),
        "tweak-new",
        State::Registry(RegistryState::Dword { data: 5 }),
    );
    store.restored("reg:shared");
    store.close();
    drop(store);
    writer.finish().unwrap();
    let shared = read_journal(&shared_path);
    assert_eq!(shared.len(), 2);
    assert!(!shared.contains_key("reg:new"));
    assert_eq!(
        shared["reg:shared"].state,
        State::Registry(RegistryState::Dword { data: 2 })
    );
    let user = read_journal(&user_path);
    assert_eq!(
        user["reg:new"].state,
        State::Registry(RegistryState::Dword { data: 5 })
    );
    assert!(user.contains_key("reg:user"));
    assert!(!user.contains_key("reg:shared"));
    let _ = std::fs::remove_file(&shared_path);
    let _ = std::fs::remove_file(&user_path);
    return;
}

#[test]
fn elevated_journal_moves_user_entries_into_shared() {
    let sid = journal::current_user_sid().unwrap().to_lowercase();
    let own_key = format!(r"reg:hku\{sid}\software\user");
    let own = own_key.as_str();
    let conflict_key = format!(r"reg:hku\{sid}\software\conflict");
    let conflict = conflict_key.as_str();
    let solo_key = format!(r"reg:hku\{sid}\software\solo");
    let solo = solo_key.as_str();
    let shared_path = unique("admin-shared");
    let user_path = unique("admin-user");
    seed_journal(
        &shared_path,
        &[
            (conflict, "tweak-shared", 1),
            ("reg:shared", "tweak-shared", 2),
        ],
    );
    seed_journal(
        &user_path,
        &[
            (conflict, "tweak-user", 9),
            (own, "tweak-user", 3),
            (r"reg:hklm\software\x\y", "tweak-user", 4),
        ],
    );
    let (store, writer) = Store::open(shared_path.clone(), Some(user_path.clone()), true).unwrap();
    assert_eq!(
        store.state(conflict),
        Some(State::Registry(RegistryState::Dword { data: 1 }))
    );
    assert_eq!(
        store.state(own),
        Some(State::Registry(RegistryState::Dword { data: 3 }))
    );
    assert_eq!(store.state(r"reg:hklm\software\x\y"), None);
    store.close();
    drop(store);
    writer.finish().unwrap();
    let shared = read_journal(&shared_path);
    assert_eq!(shared[conflict].tweak, "tweak-shared");
    assert_eq!(
        shared[conflict].state,
        State::Registry(RegistryState::Dword { data: 1 })
    );
    assert_eq!(shared[own].tweak, "tweak-user");
    assert_eq!(
        shared[own].state,
        State::Registry(RegistryState::Dword { data: 3 })
    );
    let user = read_journal(&user_path);
    assert!(!user.contains_key(own));
    assert_eq!(user[conflict].tweak, "tweak-user");
    let solo_path = unique("admin-solo");
    seed_journal(&solo_path, &[(solo, "tweak-solo", 4)]);
    let (store, writer) = Store::open(shared_path.clone(), Some(solo_path.clone()), true).unwrap();
    store.close();
    drop(store);
    writer.finish().unwrap();
    assert!(read_journal(&shared_path).contains_key(solo));
    assert!(!solo_path.exists());
    let _ = std::fs::remove_file(&shared_path);
    let _ = std::fs::remove_file(&user_path);
    let _ = std::fs::remove_file(&solo_path);
    return;
}

#[test]
fn parallelism_is_bounded() {
    let backend = Arc::new(Fake::new(Duration::from_millis(20)));
    let packs = vec![pack("p", registry_tweaks(8))];
    let targets = targets_of(&packs);
    let run = run_job(
        "bound",
        &packs,
        &targets,
        Mode::Apply,
        3,
        backend.clone(),
        Arc::new(NoPost),
    );
    assert_eq!(run.summary.report().done, 8);
    assert!(backend.peak() >= 2, "peak {}", backend.peak());
    assert!(backend.peak() <= 3, "peak {}", backend.peak());
}

#[test]
fn serial_mode_runs_one_tweak_at_a_time() {
    let backend = Arc::new(Fake::new(Duration::from_millis(5)));
    let packs = vec![pack("p", registry_tweaks(4))];
    let targets = targets_of(&packs);
    let run = run_job(
        "serial",
        &packs,
        &targets,
        Mode::Apply,
        1,
        backend.clone(),
        Arc::new(NoPost),
    );
    assert_eq!(run.summary.report().done, 4);
    assert_eq!(backend.peak(), 1);
}

#[test]
fn actions_stay_in_catalog_order_within_a_tweak() {
    let backend = Arc::new(Fake::new(Duration::from_millis(5)));
    let first = tweak(
        "a",
        vec![
            registry(r"HKCU\Software\winforge-test\a", "1"),
            registry(r"HKCU\Software\winforge-test\a", "2"),
            registry(r"HKCU\Software\winforge-test\a", "3"),
        ],
    );
    let second = tweak(
        "b",
        vec![
            registry(r"HKCU\Software\winforge-test\b", "1"),
            registry(r"HKCU\Software\winforge-test\b", "2"),
            registry(r"HKCU\Software\winforge-test\b", "3"),
        ],
    );
    let packs = vec![pack("p", vec![first, second])];
    let targets = targets_of(&packs);
    run_job(
        "order",
        &packs,
        &targets,
        Mode::Apply,
        2,
        backend.clone(),
        Arc::new(NoPost),
    );
    let log = lock(&backend.log).clone();
    assert_eq!(log.len(), 6);
    for tree in ["a", "b"] {
        let positions: Vec<usize> = log
            .iter()
            .enumerate()
            .filter(|(_, line)| line.contains(&format!("winforge-test\\{tree}\\")))
            .map(|(index, _)| index)
            .collect();
        assert_eq!(positions.len(), 3);
        for (offset, name) in ["1", "2", "3"].iter().enumerate() {
            assert!(log[positions[offset]].ends_with(&format!("\\{name}")));
        }
    }
}

#[test]
fn servicing_actions_are_serial() {
    let backend = Arc::new(Fake::new(Duration::from_millis(20)));
    let tweaks = vec![
        tweak("x0", vec![appx("A")]),
        tweak("x1", vec![appx("B")]),
        tweak("x2", vec![appx("C")]),
        tweak("x3", vec![appx("D")]),
        tweak("r0", vec![registry(r"HKCU\Software\winforge-test\r0", "V")]),
        tweak("r1", vec![registry(r"HKCU\Software\winforge-test\r1", "V")]),
    ];
    let packs = vec![pack("p", tweaks)];
    let targets = targets_of(&packs);
    let run = run_job(
        "servicing",
        &packs,
        &targets,
        Mode::Apply,
        4,
        backend.clone(),
        Arc::new(NoPost),
    );
    assert_eq!(run.summary.report().done, 6);
    assert_eq!(backend.appx_peak(), 1);
    assert!(backend.peak() >= 2, "peak {}", backend.peak());
}

#[test]
fn lane_of_marks_servicing_work() {
    let pool = tweak("pool", vec![registry(r"HKCU\Software\X", "Y")]);
    assert_eq!(lane_of(&pool), Lane::Pool);
    let appx = tweak("appx", vec![appx("Microsoft.Bing*")]);
    assert_eq!(lane_of(&appx), Lane::Servicing);
    let feature = tweak(
        "feature",
        vec![command(
            "dism.exe /Online /Enable-Feature /FeatureName:X /NoRestart",
        )],
    );
    assert_eq!(lane_of(&feature), Lane::Servicing);
    let capability = tweak(
        "capability",
        vec![command("Add-WindowsCapability -Online -Name X")],
    );
    assert_eq!(lane_of(&capability), Lane::Servicing);
    let winget = tweak("winget", vec![command("winget install --id X")]);
    assert_eq!(lane_of(&winget), Lane::Servicing);
    let shell = tweak(
        "shell",
        vec![command(
            "Remove-Item -LiteralPath 'HKCU:\\Software\\X' -Recurse -Force",
        )],
    );
    assert_eq!(lane_of(&shell), Lane::Pool);
    let defender = tweak(
        "defender",
        vec![command(
            "$tp = $null\ntry { $tp = (Get-MpComputerStatus -ErrorAction Stop).IsTamperProtected } catch {}\nexit 0",
        )],
    );
    assert_eq!(lane_of(&defender), Lane::Servicing);
}

#[test]
fn defender_tweaks_are_serialized_on_the_servicing_lane() {
    let backend = Arc::new(Fake::new(Duration::from_millis(20)));
    let script = "$tp = (Get-MpComputerStatus -ErrorAction Stop).IsTamperProtected";
    let packs = vec![pack(
        "p",
        vec![
            tweak("d0", vec![command(script)]),
            tweak("d1", vec![command(script)]),
            tweak("d2", vec![command(script)]),
        ],
    )];
    let targets = targets_of(&packs);
    let run = run_job(
        "defender-serial",
        &packs,
        &targets,
        Mode::Apply,
        4,
        backend.clone(),
        Arc::new(NoPost),
    );
    assert_eq!(run.summary.report().done, 3);
    assert_eq!(backend.peak(), 1);
}

#[test]
fn shared_tree_prefixes_are_guarded() {
    let bags = oneway(tweak(
        "bags",
        vec![command(
            "Remove-Item -LiteralPath 'HKCU:\\Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\Shell\\Bags' -Recurse -Force",
        )],
    ));
    let group = tweak(
        "group",
        vec![command(
            "New-ItemProperty -LiteralPath 'HKCU:\\Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\Shell\\Bags\\AllFolders\\Shell' -Name GroupView -Value 0",
        )],
    );
    let other = tweak("other", vec![registry(r"HKLM\SOFTWARE\Other\Key", "V")]);
    let packs = vec![pack("p", vec![bags, group, other])];
    let targets = targets_of(&packs);
    let keys: BTreeMap<Target, Vec<String>> = guard_keys(&packs, &targets).into_iter().collect();
    assert_eq!(
        keys[&Target { pack: 0, tweak: 0 }],
        vec![String::from("hkcu\\software\\classes")]
    );
    assert_eq!(
        keys[&Target { pack: 0, tweak: 1 }],
        vec![String::from("hkcu\\software\\classes")]
    );
    assert!(keys[&Target { pack: 0, tweak: 2 }].is_empty());
}

#[test]
fn shared_tree_prefixes_serialise() {
    let backend = Arc::new(Fake::new(Duration::from_millis(20)));
    let bags = oneway(tweak(
        "bags",
        vec![command(
            "Remove-Item -LiteralPath 'HKCU:\\Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\Shell\\Bags' -Recurse -Force",
        )],
    ));
    let group = tweak(
        "group",
        vec![command(
            "New-ItemProperty -LiteralPath 'HKCU:\\Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\Shell\\Bags\\AllFolders\\Shell' -Name GroupView -Value 0",
        )],
    );
    let packs = vec![pack("p", vec![bags, group])];
    let targets = targets_of(&packs);
    let run = run_job(
        "guarded",
        &packs,
        &targets,
        Mode::Apply,
        2,
        backend.clone(),
        Arc::new(NoPost),
    );
    assert_eq!(run.summary.report().done, 2);
    assert_eq!(backend.peak(), 1);
}

#[test]
fn unrelated_tweaks_keep_running_in_parallel() {
    let backend = Arc::new(Fake::new(Duration::from_millis(20)));
    let tree = oneway(tweak(
        "tree",
        vec![command(
            "Remove-Item -LiteralPath 'HKLM:\\SOFTWARE\\Winforge\\Tree' -Recurse -Force",
        )],
    ));
    let first = tweak("a", vec![registry(r"HKCU\Software\Alpha\Key", "V")]);
    let second = tweak("b", vec![registry(r"HKCU\Software\Beta\Key", "V")]);
    let packs = vec![pack("p", vec![tree, first, second])];
    let targets = targets_of(&packs);
    run_job(
        "unrelated",
        &packs,
        &targets,
        Mode::Apply,
        3,
        backend.clone(),
        Arc::new(NoPost),
    );
    assert!(backend.peak() >= 2, "peak {}", backend.peak());
}

#[test]
fn cancel_drops_queued_tweaks() {
    let backend = Arc::new(Fake::gated(Duration::from_millis(1)));
    let packs = vec![pack("p", registry_tweaks(4))];
    let targets = targets_of(&packs);
    let executor = start("cancel", &packs, 1, backend.clone(), Arc::new(NoPost));
    let job = executor.submit(Mode::Apply, &targets);
    loop {
        let event = executor.recv().expect("event");
        if matches!(event, Event::TweakStarted { target, .. } if target == targets[0]) {
            break;
        }
    }
    executor.cancel(job);
    backend.open();
    let mut cancelled = Vec::new();
    let mut started = Vec::new();
    let mut finished = false;
    while let Some(event) = executor.recv() {
        match event {
            Event::TweakCancelled { target, .. } => cancelled.push(target),
            Event::TweakStarted { target, .. } => started.push(target),
            Event::JobFinished { job: done, .. } if done == job => {
                finished = true;
                break;
            }
            _ => {}
        }
    }
    assert!(finished);
    assert_eq!(cancelled, targets[1..].to_vec());
    assert_eq!(started, Vec::<Target>::new());
    executor.shutdown().unwrap();
}

#[test]
fn queued_jobs_wait_for_the_running_one() {
    let backend = Arc::new(Fake::gated(Duration::from_millis(1)));
    let packs = vec![pack("p", registry_tweaks(2))];
    let targets = targets_of(&packs);
    let executor = start("queue", &packs, 1, backend.clone(), Arc::new(NoPost));
    let first = executor.submit(Mode::Apply, &targets);
    loop {
        let event = executor.recv().expect("event");
        if matches!(event, Event::TweakStarted { .. }) {
            break;
        }
    }
    let second = executor.submit(Mode::Apply, &targets);
    thread::sleep(Duration::from_millis(50));
    loop {
        match executor.try_recv() {
            Some(Event::TweakStarted { job, .. }) => {
                assert_eq!(job, first, "second job started early");
            }
            Some(_) => {}
            None => break,
        }
    }
    backend.open();
    let mut order = Vec::new();
    while let Some(event) = executor.recv() {
        match event {
            Event::JobStarted { job } => order.push(job),
            Event::JobFinished { job, .. } if job == second => break,
            _ => {}
        }
    }
    assert_eq!(order, vec![second]);
    executor.shutdown().unwrap();
}

#[test]
fn summary_orders_out_of_order_results() {
    let mut summary = Summary::new();
    for (tweak, failed) in [(2usize, true), (0, false), (1, true)] {
        summary.push(TweakResult {
            target: Target { pack: 0, tweak },
            pack: String::from("p"),
            tweak: format!("t{tweak}"),
            outcome: Outcome::Done,
            done: 1,
            skipped: 0,
            failed: usize::from(failed),
            failures: if failed {
                vec![format!("p t{tweak}: desc: boom")]
            } else {
                Vec::new()
            },
        });
    }
    assert_eq!(summary.packs(), vec![0]);
    let report = summary.pack_report(0);
    assert_eq!(report.done, 3);
    assert_eq!(report.failed, 2);
    assert_eq!(
        report.failures,
        vec![
            String::from("p t1: desc: boom"),
            String::from("p t2: desc: boom")
        ]
    );
    assert_eq!(summary.report(), report);
}

#[test]
fn summary_keeps_packs_in_catalog_order() {
    let mut summary = Summary::new();
    for (pack, tweak) in [(2usize, 0usize), (0, 1), (1, 0), (0, 0)] {
        summary.push(TweakResult {
            target: Target { pack, tweak },
            pack: format!("p{pack}"),
            tweak: format!("t{tweak}"),
            outcome: Outcome::Done,
            done: 1,
            skipped: 0,
            failed: 0,
            failures: Vec::new(),
        });
    }
    assert_eq!(summary.packs(), vec![0, 1, 2]);
    assert_eq!(summary.pack_report(0).done, 2);
    assert_eq!(summary.report().done, 4);
}

#[test]
fn capture_happens_once_and_wins() {
    let backend = Arc::new(Fake::new(Duration::from_millis(1)));
    let packs = vec![pack(
        "p",
        vec![tweak(
            "t",
            vec![registry(r"HKCU\Software\winforge-test\capture", "V")],
        )],
    )];
    let targets = targets_of(&packs);
    let path = unique("capture");
    let options = || Options {
        jobs: 1,
        journal: Some(path.clone()),
        backend: backend.clone(),
        post: Arc::new(NoPost),
        ..Options::default()
    };
    run(&packs, &targets, Mode::Apply, options()).unwrap();
    run(&packs, &targets, Mode::Apply, options()).unwrap();
    let entries = read_journal(&path);
    assert_eq!(entries.len(), 1);
    assert_eq!(backend.capture_calls.load(Ordering::SeqCst), 1);
    let entry = entries.values().next().unwrap();
    assert_eq!(entry.tweak, "t");
    assert_eq!(
        entry.state,
        State::Registry(RegistryState::Dword { data: 1 })
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn created_key_segments_are_recorded() {
    let backend = Arc::new(Fake::new(Duration::from_millis(1)));
    backend.capture_absent.store(true, Ordering::SeqCst);
    *lock(&backend.created) = Some(vec![String::from("winforge-test"), String::from("deep")]);
    let packs = vec![pack(
        "p",
        vec![tweak(
            "t",
            vec![registry(r"HKCU\Software\winforge-test\deep", "V")],
        )],
    )];
    let targets = targets_of(&packs);
    let path = unique("created");
    let options = Options {
        jobs: 1,
        journal: Some(path.clone()),
        backend,
        post: Arc::new(NoPost),
        ..Options::default()
    };
    run(&packs, &targets, Mode::Apply, options).unwrap();
    let entries = read_journal(&path);
    assert_eq!(
        entries.values().next().unwrap().state,
        State::Registry(RegistryState::Absent {
            key_existed: false,
            created: vec![String::from("winforge-test"), String::from("deep")],
        })
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn reset_prefers_the_captured_state() {
    let backend = Arc::new(Fake::new(Duration::from_millis(1)));
    let packs = vec![pack(
        "p",
        vec![tweak(
            "t",
            vec![registry(r"HKCU\Software\winforge-test\reset", "V")],
        )],
    )];
    let targets = targets_of(&packs);
    let path = unique("reset");
    let options = || Options {
        jobs: 1,
        journal: Some(path.clone()),
        backend: backend.clone(),
        post: Arc::new(NoPost),
        ..Options::default()
    };
    run(&packs, &targets, Mode::Apply, options()).unwrap();
    let mut lines = Vec::new();
    let mut executor_lines = |event: Event| {
        if let Event::ActionDone { line, .. } = event {
            lines.push(line);
        }
    };
    let executor = Executor::start(Arc::new(packs.clone()), options()).unwrap();
    let job = executor.submit(Mode::Reset, &targets);
    while let Some(event) = executor.recv() {
        let finished = matches!(event, Event::JobFinished { job: done, .. } if done == job);
        executor_lines(event);
        if finished {
            break;
        }
    }
    assert_eq!(lines.len(), 1);
    assert!(
        lines[0].starts_with("restored (captured) p t :: registry"),
        "{}",
        lines[0]
    );
    assert_eq!(lock(&backend.restores).len(), 1);
    assert!(lock(&backend.resets).is_empty());
    let mut lines = Vec::new();
    let job = executor.submit(Mode::Reset, &targets);
    while let Some(event) = executor.recv() {
        let finished = matches!(event, Event::JobFinished { job: done, .. } if done == job);
        if let Event::ActionDone { line, .. } = event {
            lines.push(line);
        }
        if finished {
            break;
        }
    }
    assert_eq!(lines.len(), 1);
    assert!(
        lines[0].starts_with("reset (catalog default) p t :: registry"),
        "{}",
        lines[0]
    );
    assert_eq!(lock(&backend.resets).len(), 1);
    executor.shutdown().unwrap();
    assert!(read_journal(&path).is_empty());
    let _ = std::fs::remove_file(&path);
}

#[test]
fn reset_drops_captured_entries_whose_target_vanished() {
    let backend = Arc::new(Fake::new(Duration::from_millis(1)));
    *lock(&backend.restore_outcome) = Some(Outcome::Skipped);
    let packs = vec![pack(
        "p",
        vec![tweak(
            "t",
            vec![registry(r"HKCU\Software\winforge-test\gone", "V")],
        )],
    )];
    let targets = targets_of(&packs);
    let path = unique("vanished");
    let options = || Options {
        jobs: 1,
        journal: Some(path.clone()),
        backend: backend.clone(),
        post: Arc::new(NoPost),
        ..Options::default()
    };
    run(&packs, &targets, Mode::Apply, options()).unwrap();
    assert_eq!(read_journal(&path).len(), 1);
    let mut lines = Vec::new();
    let executor = Executor::start(Arc::new(packs.clone()), options()).unwrap();
    let job = executor.submit(Mode::Reset, &targets);
    while let Some(event) = executor.recv() {
        let finished = matches!(event, Event::JobFinished { job: done, .. } if done == job);
        if let Event::ActionDone { line, .. } = event {
            lines.push(line);
        }
        if finished {
            break;
        }
    }
    executor.shutdown().unwrap();
    assert_eq!(lines.len(), 1);
    assert!(
        lines[0].starts_with("skipped p t :: registry"),
        "{}",
        lines[0]
    );
    assert!(read_journal(&path).is_empty());
    let _ = std::fs::remove_file(&path);
}

#[test]
fn reset_sweeps_created_keys_across_restored_entries() {
    let backend = Arc::new(Fake::new(Duration::from_millis(1)));
    backend.capture_absent.store(true, Ordering::SeqCst);
    *lock(&backend.created) = Some(vec![String::from("winforge-test"), String::from("deep")]);
    let packs = vec![pack(
        "p",
        vec![tweak(
            "t",
            vec![
                registry(r"HKCU\Software\winforge-test\deep", "A"),
                registry(r"HKCU\Software\winforge-test\deep", "B"),
            ],
        )],
    )];
    let targets = targets_of(&packs);
    let path = unique("sweep");
    let options = || Options {
        jobs: 1,
        journal: Some(path.clone()),
        backend: backend.clone(),
        post: Arc::new(NoPost),
        ..Options::default()
    };
    run(&packs, &targets, Mode::Apply, options()).unwrap();
    assert_eq!(read_journal(&path).len(), 2);
    run(&packs, &targets, Mode::Reset, options()).unwrap();
    assert!(read_journal(&path).is_empty());
    let swept = lock(&backend.swept);
    assert_eq!(swept.len(), 1);
    assert!(
        swept[0].contains(&String::from(r"HKCU\Software\winforge-test")),
        "{:?}",
        swept[0]
    );
    assert!(
        swept[0].contains(&String::from(r"HKCU\Software\winforge-test\deep")),
        "{:?}",
        swept[0]
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn oneway_tweaks_are_never_reset() {
    let backend = Arc::new(Fake::new(Duration::from_millis(1)));
    let packs = vec![pack(
        "p",
        vec![oneway(tweak(
            "t",
            vec![command(
                "Remove-Item -LiteralPath 'HKCU:\\Software\\X' -Recurse",
            )],
        ))],
    )];
    let targets = targets_of(&packs);
    let path = unique("oneway");
    let options = Options {
        jobs: 1,
        journal: Some(path.clone()),
        backend: backend.clone(),
        post: Arc::new(NoPost),
        ..Options::default()
    };
    let executor = Executor::start(Arc::new(packs), options).unwrap();
    let job = executor.submit(Mode::Reset, &targets);
    let mut result = None;
    while let Some(event) = executor.recv() {
        match event {
            Event::TweakFinished { result: done, .. } => result = Some(done),
            Event::JobFinished { job: done, .. } if done == job => break,
            _ => {}
        }
    }
    let result = result.expect("result");
    assert_eq!(result.skipped, 1);
    assert_eq!(result.outcome, Outcome::Skipped);
    assert_eq!(backend.cleanups.load(Ordering::SeqCst), 0);
    assert!(read_journal(&path).is_empty());
    executor.shutdown().unwrap();
    let _ = std::fs::remove_file(&path);
}

#[test]
fn reset_of_appx_worker_tweak_cleans_leftovers() {
    let backend = Arc::new(Fake::new(Duration::from_millis(1)));
    let packs = vec![pack(
        "p",
        vec![oneway(tweak(
            "t",
            vec![command(
                "$task = \"winforge-appx-coreai\"\nUnregister-ScheduledTask -TaskName $task",
            )],
        ))],
    )];
    let targets = targets_of(&packs);
    let path = unique("worker-cleanup");
    let options = Options {
        jobs: 1,
        journal: Some(path.clone()),
        backend: backend.clone(),
        post: Arc::new(NoPost),
        ..Options::default()
    };
    let executor = Executor::start(Arc::new(packs), options).unwrap();
    let job = executor.submit(Mode::Reset, &targets);
    while let Some(event) = executor.recv() {
        if matches!(event, Event::JobFinished { job: done, .. } if done == job) {
            break;
        }
    }
    assert_eq!(backend.cleanups.load(Ordering::SeqCst), 1);
    executor.shutdown().unwrap();
    let _ = std::fs::remove_file(&path);
}

#[test]
fn refresh_rule_matches_needs_and_shell_keys() {
    let mut explorer = tweak("explorer", vec![registry(r"HKCU\Software\X", "V")]);
    explorer.needs = Some(Needs::Explorer);
    let hidden = tweak("hidden", vec![registry(r"HKLM\SOFTWARE\X", "V")]);
    let adv = tweak(
        "adv",
        vec![registry(
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced",
            "V",
        )],
    );
    let theme = tweak(
        "theme",
        vec![registry(
            r"HKCU:\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
            "V",
        )],
    );
    let command = tweak(
        "cmd",
        vec![command(
            "New-ItemProperty -Path 'HKCU:\\Control Panel\\Desktop' -Name X -Value 1",
        )],
    );
    let packs = vec![pack("p", vec![explorer, hidden, adv, theme, command])];
    assert!(needs_refresh(&packs, &[Target { pack: 0, tweak: 0 }]));
    assert!(!needs_refresh(&packs, &[Target { pack: 0, tweak: 1 }]));
    assert!(needs_refresh(&packs, &[Target { pack: 0, tweak: 2 }]));
    assert!(needs_refresh(&packs, &[Target { pack: 0, tweak: 3 }]));
    assert!(needs_refresh(&packs, &[Target { pack: 0, tweak: 4 }]));
    assert!(!needs_refresh(&packs, &[]));
    assert!(!hkcu_path_needs_refresh(
        r"HKLM\Software\Microsoft\Windows\CurrentVersion\Explorer"
    ));
    assert!(!script_needs_refresh("Get-Process explorer"));
    assert!(script_needs_refresh(
        "Write-Output 'HKCU:\\Software\\Classes\\Foo'"
    ));
}

#[test]
fn post_step_skips_jobs_without_refresh_targets() {
    let backend = Arc::new(Fake::new(Duration::from_millis(1)));
    let post = Arc::new(Counting::new());
    let packs = vec![pack("p", registry_tweaks(2))];
    let targets = targets_of(&packs);
    let run = run_job(
        "post-none",
        &packs,
        &targets,
        Mode::Apply,
        2,
        backend,
        post.clone(),
    );
    assert_eq!(run.summary.report().done, 2);
    assert!(run.post.is_empty());
    assert_eq!(post.count(), 0);
}

#[test]
fn post_step_runs_once_per_job() {
    let backend = Arc::new(Fake::new(Duration::from_millis(1)));
    let post = Arc::new(Counting::new());
    let mut items = registry_tweaks(6);
    for item in &mut items {
        item.needs = Some(Needs::Explorer);
    }
    let packs = vec![pack("p", items)];
    let targets = targets_of(&packs);
    let path = unique("post");
    let options = || Options {
        jobs: 4,
        journal: Some(path.clone()),
        backend: backend.clone(),
        post: post.clone(),
        ..Options::default()
    };
    let executor = Executor::start(Arc::new(packs.clone()), options()).unwrap();
    for _ in 0..2 {
        let job = executor.submit(Mode::Apply, &targets);
        let mut post_lines = Vec::new();
        while let Some(event) = executor.recv() {
            match event {
                Event::JobFinished {
                    job: done,
                    post: lines,
                } if done == job => {
                    post_lines = lines;
                    break;
                }
                _ => {}
            }
        }
        assert_eq!(post_lines.len(), 1);
        assert_eq!(post_lines[0].text, "refreshed");
    }
    assert_eq!(post.count(), 2);
    assert_eq!(lock(&post.calls)[0].len(), 6);
    executor.shutdown().unwrap();
    let _ = std::fs::remove_file(&path);
}

#[test]
fn post_step_is_skipped_when_the_job_changed_nothing() {
    let backend = Arc::new(Fake::new(Duration::from_millis(1)));
    let post = Arc::new(Counting::new());
    let packs = vec![pack(
        "p",
        vec![oneway(tweak(
            "t",
            vec![registry(r"HKCU\Software\winforge-test\oneway", "V")],
        ))],
    )];
    let targets = targets_of(&packs);
    let path = unique("post-skip");
    let options = Options {
        jobs: 1,
        journal: Some(path.clone()),
        backend,
        post: post.clone(),
        ..Options::default()
    };
    let executor = Executor::start(Arc::new(packs), options).unwrap();
    let job = executor.submit(Mode::Reset, &targets);
    let mut lines = None;
    while let Some(event) = executor.recv() {
        if let Event::JobFinished { job: done, post } = event
            && done == job
        {
            lines = Some(post);
            break;
        }
    }
    assert_eq!(lines.expect("finished"), Vec::new());
    assert_eq!(post.count(), 0);
    executor.shutdown().unwrap();
    let _ = std::fs::remove_file(&path);
}

#[test]
fn corrupt_journal_blocks_the_job() {
    let backend = Arc::new(Fake::new(Duration::from_millis(1)));
    let packs = vec![pack("p", registry_tweaks(1))];
    let targets = targets_of(&packs);
    let path = unique("corrupt");
    std::fs::write(&path, b"not a journal").unwrap();
    let options = Options {
        jobs: 1,
        journal: Some(path.clone()),
        backend,
        post: Arc::new(NoPost),
        ..Options::default()
    };
    let error = run(&packs, &targets, Mode::Apply, options).unwrap_err();
    assert!(error.contains("corrupt"), "{error}");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn action_lines_carry_the_source_word() {
    let desc = String::from("registry HKCU\\Software\\X\\V");
    assert_eq!(
        action_line(
            Mode::Apply,
            Source::Catalog,
            "p",
            "t",
            &desc,
            &Outcome::Done
        ),
        "applied p t :: registry HKCU\\Software\\X\\V"
    );
    assert_eq!(
        action_line(
            Mode::Reset,
            Source::Captured,
            "p",
            "t",
            &desc,
            &Outcome::Done
        ),
        "restored (captured) p t :: registry HKCU\\Software\\X\\V"
    );
    assert_eq!(
        action_line(
            Mode::Reset,
            Source::Catalog,
            "p",
            "t",
            &desc,
            &Outcome::Done
        ),
        "reset (catalog default) p t :: registry HKCU\\Software\\X\\V"
    );
    assert_eq!(
        action_line(
            Mode::Apply,
            Source::Catalog,
            "p",
            "t",
            &desc,
            &Outcome::Skipped
        ),
        "skipped p t :: registry HKCU\\Software\\X\\V (target absent)"
    );
    assert_eq!(
        action_line(
            Mode::Apply,
            Source::Catalog,
            "p",
            "t",
            &desc,
            &Outcome::Failed(String::from("boom"))
        ),
        "failed p t :: registry HKCU\\Software\\X\\V: boom"
    );
}

#[test]
fn delete_payloads_skip_key_creation() {
    let mut action = registry(r"HKCU\Software\X", "V");
    assert!(needs_key(&action));
    if let Action::Registry(record) = &mut action {
        record.apply = Value::Delete(crate::schema::DeleteWord { delete: true });
    }
    assert!(!needs_key(&action));
}

#[test]
fn prefix_of_normalises_paths() {
    assert_eq!(
        prefix_of(r"HKCU\Software\Classes\Local Settings\X"),
        Some(String::from("hkcu\\software\\classes"))
    );
    assert_eq!(
        prefix_of(r"HKLM:\SOFTWARE\Winforge"),
        Some(String::from("hklm\\software\\winforge"))
    );
    assert_eq!(prefix_of(r"HKLM"), Some(String::from("hklm")));
    assert_eq!(prefix_of(""), None);
}

#[test]
fn script_paths_are_extracted() {
    assert_eq!(
        script_prefixes("New-Item -Path 'HKCU:\\Software\\Classes\\Foo' -Force"),
        vec![String::from("hkcu\\software\\classes")]
    );
    assert_eq!(
        script_prefixes("foreach ($p in @('HKCU:\\Software\\A\\B', 'HKLM:\\SOFTWARE\\C')) {}"),
        vec![
            String::from("hkcu\\software\\a"),
            String::from("hklm\\software\\c")
        ]
    );
    assert!(script_prefixes("Get-Process explorer").is_empty());
}

#[derive(Default)]
struct ElevationCounts {
    acquired: AtomicUsize,
    released: AtomicUsize,
    active: AtomicUsize,
    fail: AtomicBool,
}

struct FakeElevator {
    counts: Arc<ElevationCounts>,
}

struct FakeElevationGuard {
    counts: Arc<ElevationCounts>,
}

impl ElevationGuard for FakeElevationGuard {}

impl Drop for FakeElevationGuard {
    fn drop(&mut self) {
        self.counts.released.fetch_add(1, Ordering::SeqCst);
        self.counts.active.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Elevator for FakeElevator {
    fn acquire(&self, _kind: Elevation) -> Result<Box<dyn ElevationGuard>, String> {
        self.counts.acquired.fetch_add(1, Ordering::SeqCst);
        if self.counts.fail.load(Ordering::SeqCst) {
            return Err(String::from("no TrustedInstaller"));
        }
        self.counts.active.fetch_add(1, Ordering::SeqCst);
        return Ok(Box::new(FakeElevationGuard {
            counts: Arc::clone(&self.counts),
        }));
    }
}

struct ProbeBackend {
    counts: Arc<ElevationCounts>,
    capture_active: Mutex<usize>,
    apply_active: Mutex<usize>,
    reset_active: Mutex<usize>,
    captures: AtomicUsize,
    applies: AtomicUsize,
    resets: AtomicUsize,
    fail_capture: bool,
    fail_apply: bool,
    fail_reset: bool,
}

impl ProbeBackend {
    fn new(
        counts: Arc<ElevationCounts>,
        fail_capture: bool,
        fail_apply: bool,
        fail_reset: bool,
    ) -> ProbeBackend {
        return ProbeBackend {
            counts,
            capture_active: Mutex::new(0),
            apply_active: Mutex::new(0),
            reset_active: Mutex::new(0),
            captures: AtomicUsize::new(0),
            applies: AtomicUsize::new(0),
            resets: AtomicUsize::new(0),
            fail_capture,
            fail_apply,
            fail_reset,
        };
    }

    fn active(&self) -> usize {
        return self.counts.active.load(Ordering::SeqCst);
    }
}

impl Backend for ProbeBackend {
    fn capture(&self, _action: &Action) -> Result<Option<State>, String> {
        self.captures.fetch_add(1, Ordering::SeqCst);
        *lock(&self.capture_active) = self.active();
        if self.fail_capture {
            return Err(String::from("capture denied"));
        }
        return Ok(Some(State::Registry(RegistryState::Absent {
            key_existed: true,
            created: Vec::new(),
        })));
    }

    fn ensure_target(&self, _action: &Action) -> Result<Option<Vec<String>>, String> {
        return Ok(None);
    }

    fn apply(&self, _action: &Action) -> Outcome {
        self.applies.fetch_add(1, Ordering::SeqCst);
        *lock(&self.apply_active) = self.active();
        if self.fail_apply {
            return Outcome::Failed(String::from("boom"));
        }
        return Outcome::Done;
    }

    fn reset(&self, _action: &Action) -> Outcome {
        self.resets.fetch_add(1, Ordering::SeqCst);
        *lock(&self.reset_active) = self.active();
        if self.fail_reset {
            return Outcome::Failed(String::from("reset boom"));
        }
        return Outcome::Done;
    }

    fn restore(&self, _action: &Action, _state: &State) -> Option<Outcome> {
        return Some(Outcome::Done);
    }

    fn sweep_created(&self, _paths: &[String]) -> Vec<String> {
        return Vec::new();
    }
}

fn probe_options(
    tag: &str,
    counts: Arc<ElevationCounts>,
    backend: Arc<dyn Backend>,
) -> (Options, PathBuf) {
    let path = unique(tag);
    let options = Options {
        jobs: 1,
        journal: Some(path.clone()),
        user_journal: None,
        elevated: None,
        backend,
        post: Arc::new(NoPost),
        elevation: Arc::new(FakeElevator {
            counts: Arc::clone(&counts),
        }),
    };
    return (options, path);
}

#[test]
fn elevation_guard_wraps_capture_and_reverts_after_failure() {
    let counts = Arc::new(ElevationCounts::default());
    let backend = Arc::new(ProbeBackend::new(Arc::clone(&counts), false, true, false));
    let packs = vec![pack(
        "p",
        vec![tweak(
            "t",
            vec![elevated_registry(
                r"HKCU\Software\winforge-test\elevated",
                "V",
            )],
        )],
    )];
    let targets = targets_of(&packs);
    let (options, path) = probe_options(
        "elev-guard",
        Arc::clone(&counts),
        backend.clone() as Arc<dyn Backend>,
    );
    let run = run(&packs, &targets, Mode::Apply, options).unwrap();
    let report = run.summary.report();
    assert_eq!(report.failed, 1);
    assert!(report.failures[0].contains("boom"), "{:?}", report.failures);
    assert_eq!(counts.acquired.load(Ordering::SeqCst), 1);
    assert_eq!(counts.released.load(Ordering::SeqCst), 1);
    assert_eq!(counts.active.load(Ordering::SeqCst), 0);
    assert_eq!(backend.captures.load(Ordering::SeqCst), 1);
    assert_eq!(backend.applies.load(Ordering::SeqCst), 1);
    assert_eq!(*lock(&backend.capture_active), 1);
    assert_eq!(*lock(&backend.apply_active), 1);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn elevation_guard_reverts_after_capture_error_and_apply_failure() {
    let counts = Arc::new(ElevationCounts::default());
    let backend = Arc::new(ProbeBackend::new(Arc::clone(&counts), true, true, false));
    let packs = vec![pack(
        "p",
        vec![tweak(
            "t",
            vec![elevated_registry(
                r"HKCU\Software\winforge-test\elevated",
                "V",
            )],
        )],
    )];
    let targets = targets_of(&packs);
    let (options, path) = probe_options(
        "elev-capture-err",
        Arc::clone(&counts),
        backend.clone() as Arc<dyn Backend>,
    );
    let run = run(&packs, &targets, Mode::Apply, options).unwrap();
    assert_eq!(run.summary.report().failed, 1);
    assert_eq!(counts.acquired.load(Ordering::SeqCst), 1);
    assert_eq!(counts.released.load(Ordering::SeqCst), 1);
    assert_eq!(counts.active.load(Ordering::SeqCst), 0);
    assert_eq!(backend.captures.load(Ordering::SeqCst), 1);
    assert_eq!(backend.applies.load(Ordering::SeqCst), 1);
    assert_eq!(*lock(&backend.capture_active), 1);
    assert_eq!(*lock(&backend.apply_active), 1);
    assert!(read_journal(&path).is_empty());
    let _ = std::fs::remove_file(&path);
}

#[test]
fn elevation_failure_fails_the_action_without_running_it() {
    let counts = Arc::new(ElevationCounts {
        fail: AtomicBool::new(true),
        ..ElevationCounts::default()
    });
    let backend = Arc::new(ProbeBackend::new(Arc::clone(&counts), false, false, false));
    let packs = vec![pack(
        "p",
        vec![tweak(
            "t",
            vec![elevated_registry(
                r"HKCU\Software\winforge-test\elevated",
                "V",
            )],
        )],
    )];
    let targets = targets_of(&packs);
    let (options, path) = probe_options(
        "elev-fail",
        Arc::clone(&counts),
        backend.clone() as Arc<dyn Backend>,
    );
    let run = run(&packs, &targets, Mode::Apply, options).unwrap();
    let report = run.summary.report();
    assert_eq!(report.failed, 1);
    assert!(
        report.failures[0].contains("no TrustedInstaller"),
        "{:?}",
        report.failures
    );
    assert_eq!(counts.acquired.load(Ordering::SeqCst), 1);
    assert_eq!(counts.released.load(Ordering::SeqCst), 0);
    assert_eq!(counts.active.load(Ordering::SeqCst), 0);
    assert_eq!(backend.captures.load(Ordering::SeqCst), 0);
    assert_eq!(backend.applies.load(Ordering::SeqCst), 0);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn elevation_guard_reverts_after_reset_failure() {
    let counts = Arc::new(ElevationCounts::default());
    let backend = Arc::new(ProbeBackend::new(Arc::clone(&counts), false, false, true));
    let packs = vec![pack(
        "p",
        vec![tweak(
            "t",
            vec![elevated_registry(
                r"HKCU\Software\winforge-test\elevated",
                "V",
            )],
        )],
    )];
    let targets = targets_of(&packs);
    let (options, path) = probe_options(
        "elev-reset",
        Arc::clone(&counts),
        backend.clone() as Arc<dyn Backend>,
    );
    let run = run(&packs, &targets, Mode::Reset, options).unwrap();
    let report = run.summary.report();
    assert_eq!(report.failed, 1);
    assert!(
        report.failures[0].contains("reset boom"),
        "{:?}",
        report.failures
    );
    assert_eq!(counts.acquired.load(Ordering::SeqCst), 1);
    assert_eq!(counts.released.load(Ordering::SeqCst), 1);
    assert_eq!(counts.active.load(Ordering::SeqCst), 0);
    assert_eq!(backend.resets.load(Ordering::SeqCst), 1);
    assert_eq!(*lock(&backend.reset_active), 1);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn plain_actions_do_not_acquire_elevation() {
    let counts = Arc::new(ElevationCounts::default());
    let backend = Arc::new(ProbeBackend::new(Arc::clone(&counts), false, false, false));
    let packs = vec![pack(
        "p",
        vec![tweak(
            "t",
            vec![registry(r"HKCU\Software\winforge-test\plain", "V")],
        )],
    )];
    let targets = targets_of(&packs);
    let (options, path) = probe_options(
        "elev-none",
        Arc::clone(&counts),
        backend.clone() as Arc<dyn Backend>,
    );
    let run = run(&packs, &targets, Mode::Apply, options).unwrap();
    assert_eq!(run.summary.report().done, 1);
    assert_eq!(counts.acquired.load(Ordering::SeqCst), 0);
    assert_eq!(counts.released.load(Ordering::SeqCst), 0);
    assert_eq!(backend.applies.load(Ordering::SeqCst), 1);
    let _ = std::fs::remove_file(&path);
}

struct BlockingBackend {
    log: Mutex<Vec<String>>,
    release: Mutex<bool>,
    cv: Condvar,
    block: String,
}

impl BlockingBackend {
    fn new(block: &str) -> BlockingBackend {
        return BlockingBackend {
            log: Mutex::new(Vec::new()),
            release: Mutex::new(false),
            cv: Condvar::new(),
            block: block.to_owned(),
        };
    }

    fn release(&self) {
        *lock(&self.release) = true;
        self.cv.notify_all();
    }

    fn lines(&self) -> Vec<String> {
        return lock(&self.log).clone();
    }

    fn label(action: &Action) -> &'static str {
        return match action {
            Action::Command(_) => "owner",
            _ => "guarded",
        };
    }

    fn run(&self, verb: &str, action: &Action) -> Outcome {
        let label = Self::label(action);
        lock(&self.log).push(format!("{verb} start {label}"));
        if label == self.block {
            let mut release = lock(&self.release);
            while !*release {
                release = self
                    .cv
                    .wait(release)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
        }
        lock(&self.log).push(format!("{verb} end {label}"));
        return Outcome::Done;
    }
}

impl Backend for BlockingBackend {
    fn capture(&self, _action: &Action) -> Result<Option<State>, String> {
        return Ok(None);
    }

    fn ensure_target(&self, _action: &Action) -> Result<Option<Vec<String>>, String> {
        return Ok(None);
    }

    fn apply(&self, action: &Action) -> Outcome {
        return self.run("apply", action);
    }

    fn reset(&self, action: &Action) -> Outcome {
        return self.run("reset", action);
    }

    fn restore(&self, _action: &Action, _state: &State) -> Option<Outcome> {
        return Some(Outcome::Done);
    }

    fn sweep_created(&self, _paths: &[String]) -> Vec<String> {
        return Vec::new();
    }
}

fn bags_tweaks(reset: bool) -> Vec<Tweak> {
    let wipe = r"Remove-Item -LiteralPath 'HKCU:\Software\Classes\Local Settings\Software\Microsoft\Windows\Shell\Bags' -Recurse -Force";
    let group = tweak(
        "group",
        vec![registry(
            r"HKCU\Software\Classes\Local Settings\Software\Microsoft\Windows\Shell\Bags\AllFolders\Shell",
            "GroupView",
        )],
    );
    let owner = tweak(
        "bags",
        vec![if reset {
            command_with_reset(wipe, wipe)
        } else {
            command(wipe)
        }],
    );
    return vec![group, owner];
}

#[test]
fn plan_units_orders_exclusive_owners_first_and_reverses_on_reset() {
    let packs = vec![pack(
        "p",
        vec![
            bags_tweaks(false)[0].clone(),
            oneway(bags_tweaks(false)[1].clone()),
            tweak("other", vec![registry(r"HKLM\SOFTWARE\Other\Key", "V")]),
        ],
    )];
    let targets = targets_of(&packs);
    let (ordered, wait_for) = plan_units(&packs, &targets, Mode::Apply);
    assert_eq!(
        ordered,
        vec![targets[1], targets[0], targets[2]],
        "{ordered:?}"
    );
    assert_eq!(wait_for.get(&targets[0]), Some(&vec![targets[1]]));
    assert!(
        wait_for
            .get(&targets[1])
            .is_none_or(std::vec::Vec::is_empty)
    );
    assert!(
        wait_for
            .get(&targets[2])
            .is_none_or(std::vec::Vec::is_empty)
    );
    let (ordered, wait_for) = plan_units(&packs, &targets, Mode::Reset);
    assert_eq!(
        ordered,
        vec![targets[0], targets[2], targets[1]],
        "{ordered:?}"
    );
    assert_eq!(wait_for.get(&targets[1]), Some(&vec![targets[0]]));
    assert!(
        wait_for
            .get(&targets[0])
            .is_none_or(std::vec::Vec::is_empty)
    );
    assert!(
        wait_for
            .get(&targets[2])
            .is_none_or(std::vec::Vec::is_empty)
    );
}

#[test]
fn plan_units_makes_safeboot_wait_for_servicing_targets() {
    let packs = vec![pack(
        "p",
        vec![
            tweak(
                "safeboot",
                vec![command("bcdedit.exe /set {current} safeboot minimal")],
            ),
            tweak(
                "feature",
                vec![command("Remove-WindowsCapability -Online -Name X")],
            ),
            tweak("other", vec![registry(r"HKCU\Software\Other\Key", "V")]),
        ],
    )];
    let targets = targets_of(&packs);
    let (_, wait_for) = plan_units(&packs, &targets, Mode::Apply);
    assert_eq!(wait_for.get(&targets[0]), Some(&vec![targets[1]]));
    assert!(
        wait_for
            .get(&targets[1])
            .is_none_or(std::vec::Vec::is_empty)
    );
    assert!(
        wait_for
            .get(&targets[2])
            .is_none_or(std::vec::Vec::is_empty)
    );
    let (_, wait_for) = plan_units(&packs, &targets, Mode::Reset);
    assert!(
        wait_for
            .get(&targets[0])
            .is_none_or(std::vec::Vec::is_empty)
    );
}

#[test]
fn plan_units_breaks_safeboot_servicing_wait_cycles() {
    let safeboot = tweak(
        "safeboot",
        vec![command(
            "Remove-Item -LiteralPath 'HKLM:\\SOFTWARE\\Microsoft\\X' -Recurse -Force\nbcdedit.exe /set {current} safeboot minimal",
        )],
    );
    let servicing = tweak(
        "servicing",
        vec![
            command("Remove-WindowsCapability -Online -Name X"),
            registry(r"HKLM\SOFTWARE\Microsoft\Windows\X", "V"),
        ],
    );
    let packs = vec![pack("p", vec![safeboot, servicing])];
    let targets = targets_of(&packs);
    let (_, wait_for) = plan_units(&packs, &targets, Mode::Apply);
    assert_eq!(wait_for.get(&targets[0]), Some(&vec![targets[1]]));
    assert!(
        wait_for
            .get(&targets[1])
            .is_none_or(std::vec::Vec::is_empty)
    );
}

#[test]
fn safeboot_tweak_waits_for_servicing_tweak_in_same_job() {
    let backend = Arc::new(Fake::new(Duration::from_millis(20)));
    let packs = vec![pack(
        "p",
        vec![
            tweak(
                "safeboot",
                vec![command("bcdedit.exe /set {current} safeboot minimal")],
            ),
            tweak(
                "feature",
                vec![command("Remove-WindowsCapability -Online -Name X")],
            ),
        ],
    )];
    let targets = targets_of(&packs);
    let path = unique("safeboot-order");
    let options = Options {
        jobs: 4,
        journal: Some(path.clone()),
        backend: backend.clone() as Arc<dyn Backend>,
        post: Arc::new(NoPost),
        ..Options::default()
    };
    let run = run(&packs, &targets, Mode::Apply, options).unwrap();
    assert_eq!(run.summary.report().done, 2);
    let log = lock(&backend.log).clone();
    let servicing_at = log
        .iter()
        .position(|line| line.contains("Remove-WindowsCapability"))
        .unwrap();
    let safeboot_at = log
        .iter()
        .position(|line| line.contains("bcdedit.exe"))
        .unwrap();
    assert!(servicing_at < safeboot_at, "{log:?}");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn exclusive_owner_finishes_before_guarded_tweak_starts() {
    let backend = Arc::new(BlockingBackend::new("owner"));
    let packs = vec![pack("p", bags_tweaks(false))];
    let targets = targets_of(&packs);
    let path = unique("owner-first");
    let options = Options {
        jobs: 2,
        journal: Some(path.clone()),
        backend: backend.clone() as Arc<dyn Backend>,
        post: Arc::new(NoPost),
        ..Options::default()
    };
    let executor = Executor::start(Arc::new(packs), options).unwrap();
    let job = executor.submit(Mode::Apply, &targets);
    loop {
        if backend
            .lines()
            .iter()
            .any(|line| line == "apply start owner")
        {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    thread::sleep(Duration::from_millis(50));
    assert_eq!(backend.lines(), vec![String::from("apply start owner")]);
    backend.release();
    while let Some(event) = executor.recv() {
        if matches!(event, Event::JobFinished { job: done, .. } if done == job) {
            break;
        }
    }
    assert_eq!(
        backend.lines(),
        vec![
            String::from("apply start owner"),
            String::from("apply end owner"),
            String::from("apply start guarded"),
            String::from("apply end guarded"),
        ]
    );
    executor.shutdown().unwrap();
    let _ = std::fs::remove_file(&path);
}

#[test]
fn guarded_tweak_finishes_before_exclusive_owner_reset() {
    let backend = Arc::new(BlockingBackend::new("guarded"));
    let packs = vec![pack("p", bags_tweaks(true))];
    let targets = targets_of(&packs);
    let path = unique("guard-first-reset");
    let options = Options {
        jobs: 2,
        journal: Some(path.clone()),
        backend: backend.clone() as Arc<dyn Backend>,
        post: Arc::new(NoPost),
        ..Options::default()
    };
    let executor = Executor::start(Arc::new(packs), options).unwrap();
    let job = executor.submit(Mode::Reset, &targets);
    loop {
        if backend
            .lines()
            .iter()
            .any(|line| line == "reset start guarded")
        {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    thread::sleep(Duration::from_millis(50));
    assert_eq!(backend.lines(), vec![String::from("reset start guarded")]);
    backend.release();
    while let Some(event) = executor.recv() {
        if matches!(event, Event::JobFinished { job: done, .. } if done == job) {
            break;
        }
    }
    assert_eq!(
        backend.lines(),
        vec![
            String::from("reset start guarded"),
            String::from("reset end guarded"),
            String::from("reset start owner"),
            String::from("reset end owner"),
        ]
    );
    executor.shutdown().unwrap();
    let _ = std::fs::remove_file(&path);
}

#[test]
fn app_jobs_run_on_the_servicing_lane() {
    let backend = Arc::new(Fake::new(Duration::from_millis(1)));
    let packs = vec![pack("p", registry_tweaks(1))];
    let path = unique("apps");
    let options = Options {
        jobs: 1,
        journal: Some(path.clone()),
        backend,
        post: Arc::new(NoPost),
        ..Options::default()
    };
    let executor = Executor::start(Arc::new(packs), options).unwrap();
    let job = executor.submit_apps(&[]);
    let mut finished = false;
    while let Some(event) = executor.recv() {
        if let Event::JobFinished { job: done, .. } = event
            && done == job
        {
            finished = true;
            break;
        }
    }
    assert!(finished);
    executor.shutdown().unwrap();
    let _ = std::fs::remove_file(&path);
}

#[test]
fn plan_units_runs_component_cleanup_before_other_servicing() {
    let packs = vec![pack(
        "p",
        vec![
            tweak(
                "removal",
                vec![command("Disable-WindowsOptionalFeature -Online")],
            ),
            oneway(tweak(
                "cleanup",
                vec![command(
                    "Dism.exe /Online /Cleanup-Image /StartComponentCleanup",
                )],
            )),
        ],
    )];
    let targets = targets_of(&packs);
    let (ordered, wait_for) = plan_units(&packs, &targets, Mode::Apply);
    assert_eq!(ordered, vec![targets[1], targets[0]]);
    assert_eq!(wait_for.get(&targets[0]), Some(&vec![targets[1]]));
}

struct RestartNote;

impl Backend for RestartNote {
    fn capture(&self, _action: &Action) -> Result<Option<State>, String> {
        return Ok(None);
    }

    fn ensure_target(&self, _action: &Action) -> Result<Option<Vec<String>>, String> {
        return Ok(None);
    }

    fn apply(&self, _action: &Action) -> Outcome {
        return Outcome::Done;
    }

    fn reset(&self, _action: &Action) -> Outcome {
        return Outcome::Done;
    }

    fn restore(&self, _action: &Action, _state: &State) -> Option<Outcome> {
        return None;
    }

    fn sweep_created(&self, _paths: &[String]) -> Vec<String> {
        return Vec::new();
    }

    fn restart_notes(&self, _mode: Mode, tweaks: &[&str]) -> Vec<PostLine> {
        return vec![PostLine {
            text: tweaks.join(","),
            warn: true,
        }];
    }
}

#[test]
fn restart_notes_reach_the_job_post_lines() {
    let packs = vec![pack("p", registry_tweaks(1))];
    let targets = targets_of(&packs);
    let run = run_job(
        "restart-note",
        &packs,
        &targets,
        Mode::Reset,
        1,
        Arc::new(RestartNote),
        Arc::new(NoPost),
    );
    assert_eq!(
        run.post,
        vec![PostLine {
            text: String::from("t0"),
            warn: true,
        }]
    );
}
