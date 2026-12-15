# winforge

Single-binary Windows 10/11 tweak and debloat tool: one static Rust exe with a terminal UI and a scriptable CLI. Tweak packs, app catalogs, PowerShell helpers, the wallpaper asset and the activation payload are embedded at compile time, so the exe runs on its own. Floor: Windows 10 1809 (build 17763).

## What it does

- 11 categories, 231 tweaks, 628 actions: registry values and keys, services, scheduled tasks, AppX packages, file operations and PowerShell commands.
- Catalog: 231 tweaks, of which 7 are Windows-10-only; on Windows 11 those 7 are hidden from `--list` and dimmed (`n/a: Win10 only`) in the TUI.
- Undo is real: the original value of every target is captured before the first change, and reset puts it back.
- OS- and build-aware: tweaks and actions can be gated with `os = "10"` / `"11"` and a minimum `build`; gated-out rows stay visible but dimmed (`n/a: Win10 only`, `n/a: needs 26100`, `n/a: not installed`).
- Per-tweak state: `●` applied, `○` Windows default, `◐` partly, `?` unknown, `·` checking, `─` not on this PC. Risky rows carry `⚠`, removals carry a `one-way` badge.
- Classic Notepad, Windows Photo Viewer and Windows Media Player fallbacks ship for the apps max removes.

## Categories

| id | category | scope |
|---|---|---|
| `privacy` | Privacy & telemetry | diagnostic data, CEIP/WER, telemetry tasks, activity and location, ads and suggestions, search and typing, cross-device, background telemetry |
| `ai` | AI & Copilot | Recall, Copilot (incl. removal), AI policies in Office/Edge/inbox apps, Windows AI service |
| `apps` | Edge, OneDrive & Store apps | Edge settings, updates and removal, OneDrive sync/navpane/KFM/removal, Teams and Outlook, consumer AppX removal, legacy fallbacks, Internet Explorer |
| `shell` | Shell & UX | Explorer, context menu, taskbar, Start, notifications and nags, hotkeys, snap/Alt+Tab, sign-in, BSOD details |
| `updates` | Windows Update | feature/quality deferrals, target release, driver exclusion, auto-update off, Delivery Optimization |
| `performance` | Performance | CPU and scheduling, memory, GPU and display, network, search indexing, background work, mitigations |
| `power` | Power & storage | power plans and boost, sleep/hibernation, disk and cleanup, System Restore |
| `services` | Background services | bloat and running-by-default services, legacy/network services, vendor scheduled tasks |
| `security` | Security | Defender off, Windows Security Center, SmartScreen, UAC, firewall (max only) |
| `personal` | Personal | theme, wallpaper, cursor, taskbar layout, input, clipboard, Explorer, toasts (all manual) |
| `dev` | Dev & services | WSL2, OpenSSH server, long paths (all manual) |

## Presets

Cumulative: min ⊂ std ⊂ max. One-way rows live inside their category and are part of the tiers; `manual` rows (58) are never in a preset and are picked one by one.

| preset | tweaks | what it is |
|---|---|---|
| `min` | 42 | must-have debloat: privacy and telemetry (27 of 29 rows), AI and Copilot off, Edge/IE/widget settings, update control and Delivery Optimization |
| `std` | 120 | min + nearly all of Shell & UX (35 of 37), background-service cleanup, Edge/OneDrive/Teams/Store app removal, performance and power basics (HAGS, game DVR, fast startup), update deferrals, BitLocker auto-encryption off |
| `max` | 173 | std + Defender never runs, SmartScreen/UAC/firewall/Windows Update off, aggressive performance and the high-performance power plan, the remaining app removals and the legacy fallbacks |

`max` needs **Tamper Protection off** in Windows Security first: the Defender rows detect it and fail with that instruction instead of half-applying. Defender itself is stopped over a one-time **Safe Mode boot** — a temporary auto-start service rewrites the service start types before the drivers load, clears the Safe Mode flag, logs and deletes itself. Reboot after applying.

Security stays at stock in `min` and `std`; only `max` de-hardens.

## Undo

- Before the first change to a target, winforge records the current state in `%ProgramData%\winforge\journal.json` (registry value with its type, service start type, task enabled/disabled, plus which keys winforge itself created). Re-applying never overwrites a capture.
- `u` (TUI) or `--reset` restores the captured state exactly and drops the journal entry — a value that did not exist is deleted again, and keys winforge created are removed if empty. With no capture (reset on another machine, or a command/AppX/file action) the measured Windows default from the catalog is written instead. The per-action log line says which: `restored (captured)` or `reset (catalog default)`.
- One-way rows (Edge/IE removal, OneDrive removal, AppX removal, Shell Bags wipe, and friends — 20 in total) cannot be undone; the TUI warns in red and asks twice, the CLI prints the warning and needs `--yes`.
- A capture is keyed by the target, with HKCU resolved to the current user's SID. Two winforge instances at once are last-writer-wins on the journal.

## TUI

Run the exe with no arguments: it checks the build, elevates via UAC and opens the UI.

- `j`/`k` or arrows move, `h`/`l` or Tab switch panes, `gg`/`G` top/bottom, `Ctrl-d`/`Ctrl-u` half page, `{`/`}` group, `[`/`]` category.
- `space` toggle the row, `a` toggle the whole category, `A` everywhere, `c` clear; `1`/`2`/`3` select the Minimal/Standard/Maximum preset (same as the header buttons).
- `Enter` applies the selection, or the hovered row when nothing is selected; `u` undoes the same way. The confirm modal lists dangerous and one-way rows by name, and one-way rows need a second confirmation.
- `/` jump search over name, id and description (jumps across categories), `n`/`N` next/previous, `i` about pane, `L` full log, `R` rescan, `?` all keys, `q`/`Esc` quit, `Ctrl-c` immediate. `Esc` during a job offers to cancel everything not yet started.
- Mouse works throughout: click a row or checkbox, click a category, click a preset button, wheel to scroll.
- The bottom log streams every action as it runs; the footer keeps the status legend and the pending-reboot/sign-out/Explorer hints.
- Sidebar: the 11 categories, then **Apps**, then **Activate** (runs the bundled MAS in its own window).

## Apps

10 groups, 106 apps, checked/installed from the TUI.

- Sources: `winget` (default), `msstore` (Store packages) and `github` (latest release of a repo for apps not on winget — RustDesk, Kotlin, ktlint, ouch).
- Portable GitHub apps unpack into `%LOCALAPPDATA%\Programs\winforge\<app>` and their bin directory is added to the user PATH.
- Some apps run post-install steps (Rust: rust-analyzer, Node: TypeScript, Go: delve); a failing step marks the app installed with a warning.
- `space` selects, `Enter` installs, `U` updates, `D` uninstalls (with confirm), `e` selects Essentials, `r` installs or repairs winget (App Installer package, NuGet provider, WinGet Client module, source reset) and touches no app.
- The pane title shows the winget state (`winget ✓ 1.11.430` / `✗ r = repair`); each row shows `installed` or `update` and the about pane shows the app description and last result.

## CLI

```
winforge                                        interactive UI
winforge --list                                 packs, tweaks and their status
winforge --dump                                 embedded catalog as JSON
winforge --select <spec>... --apply --yes
winforge --select <spec>... --reset --yes
winforge --preset std --apply --yes
winforge --winget-repair
```

| flag | meaning |
|---|---|
| `--select <spec>...` | one or more tweak ids, `pack-id:all`, or `all`; repeatable, must come before the mode |
| `--preset <min\|std\|max>` | add every tweak of that tier (one-way included) |
| `--apply` / `--reset` | direction; exactly one is required |
| `--yes` | skip the confirmation prompt |
| `--jobs <n>` | parallel workers, default 4, `1` = serial |
| `--list` | needs to be the only argument; prints one line per tweak with status letter, preset, id, name |
| `--dump` | needs to be the only argument; JSON, needs no elevation |
| `--winget-repair` | needs to be the only argument |
| `--help` | usage |

Conflicting tweaks in one selection are refused with exit 2. Tweaks run in parallel but output is printed per category in catalog order, so the log is stable. Exit codes: `0` ok, `1` failure (or build too old), `2` bad arguments. The exe re-launches itself elevated and keeps the original user's SID, so a warning is printed when HKCU tweaks would land in a different profile than the one that launched it — for those, run winforge inside the target user's session (scheduled task with `-LogonType Interactive -RunLevel Highest`).

## Deploy (Ventoy + WinPE)

Clean, pre-tweaked install from a Ventoy stick: boot the Windows ISO, winforge runs in WinPE, wipes and partitions the target disk (UEFI/GPT: EFI, MSR, Windows, Recovery), applies the image, applies offline tweaks to the image, registers WinRE, writes `bcdboot` and reboots into an unattended OOBE.

```
winforge --prepare-usb E: [--iso <path-or-dir>] [--drivers <dir>] [--capture] [--scrub]
```

- `--prepare-usb` writes `ventoy\winforge\` (exe, launcher, answer file) and `ventoy\ventoy.json` onto the stick; `--iso` limits it to one ISO or folder, `--drivers` packs `.inf` drivers that WinPE loads before setup, `--capture` writes a `deploy-config.toml` from this PC (name, locale, keyboard, timezone, Wi-Fi), `--scrub` removes the answer file from the stick again.
- With `ventoy\winforge\deploy-config.toml` present the launcher runs `winforge --from-config <toml> --image <install.wim>` with no prompts; without it, `winforge --winpe` opens the guided deploy UI.
- Tweaks are routed by stage: offline ones go into the image before first boot, firstboot ones run as SYSTEM from `SetupComplete.cmd`, per-user ones run at the first logon. Log: `C:\ProgramData\winforge\deploy.log`.

```toml
pc_name = "WINFORGE-PC"
locale = "en-US"
keyboard = "0409:00000409"
timezone = "UTC"
wipe = "quick"            # quick | zero-fill | crypto-erase
encryption = "none"       # none | bitlocker

[disk]
number = 0                # or model = "..." / serial = "..."

[layout]
mode = "whole"            # whole | split | keep-other-disks | advanced

[credentials]
username = "user"
password = "secret"

[edition]                 # optional; defaults to Pro
name = "Windows 11 Pro"   # image name, display name or edition id; or index = 6

[tweaks]                  # optional
packs = ["privacy"]
ids = ["context-menu-new", "wallpaper-black"]
```

## Build

Cross-compiles on Linux (mingw-w64 + the `x86_64-pc-windows-gnu` target; `.cargo/config.toml` sets the target and the static CRT):

```
git clone --recursive https://github.com/MoguchiyDuh/winforge.git
cargo build --release          # target/x86_64-pc-windows-gnu/release/winforge.exe
```

Existing clone: `git submodule update --init --recursive`. `cargo test` uses wine as the runner; the tests touch only the wine registry and no real services. `build.rs` validates every pack and app file and embeds them, so bad TOML breaks the build instead of the run.

## Pitfalls

- **Tamper Protection** makes every Defender row fail with the instruction and write nothing. Turn it off in Windows Security, then apply `max`. Even with TP off the Defender service start types cannot be rewritten live — that is why the one-time Safe Mode boot exists.
- The Defender kill needs its Safe Mode reboot; while the flag is set the machine boots into Safe Mode on purpose. A `--reset` of the security category clears the flag and the worker artifacts if a run was interrupted.
- **UCPD-protected taskbar values on Windows 11** can refuse the write; the row then reports failure instead of pretending. Flip it in Settings.
- **Photo Viewer** is registered, but Windows does not allow programmatic default-app changes — pick "Open with → Windows Photo Viewer" once.
- Some rows need a **reboot, sign-out or Explorer restart**; the UI lists what is still pending.
- **HKCU applies to the elevated user.** With over-the-shoulder UAC the tweaks land in the admin profile, not yours; the TUI warns when it detects the mismatch.
- **GitHub apps** use the unauthenticated API (60 requests/hour per IP); after that, or offline, they show as unknown and installs fail. Offline winget and Store installs fail too.
- Removals are one-way; winforge does not take a restore point or a snapshot first.
- **Deploy wipes the selected disk** and supports UEFI/GPT only. `deploy-config.toml` holds the account password in plain text on the stick; delete it after the install.
- Tweak ids that do not exist on the installed Windows version (e.g. Win10-only rows on Windows 11) are skipped with a warning; unknown ids stop the run.

## Repository layout

- `packs/` — one TOML per category, 11 files, validated at build time
- `apps/` — app catalog TOML, 10 groups
- `scripts/` — PowerShell helpers (refresh, winget bootstrap) embedded into the exe
- `assets/` — wallpapers and other embedded files
- `src/` — engine, executor, journal, status service, TUI, CLI, winget, activation
- `mas/` — pinned submodule of [massgravel/Microsoft-Activation-Scripts](https://github.com/massgravel/Microsoft-Activation-Scripts); `MAS/All-In-One-Version-KL/MAS_AIO.cmd` is embedded verbatim

## Credits

Activation is the unmodified [MAS](https://github.com/massgravel/Microsoft-Activation-Scripts) script by massgravel, embedded and launched as-is.
