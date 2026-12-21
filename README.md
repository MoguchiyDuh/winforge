# winforge

One `winforge.exe` that does two jobs:

1. **On a running Windows 10/11:** debloat and tweak it (privacy, AI/Copilot, Store apps, Explorer, updates, performance, services, Defender), with real undo, plus install apps through winget and activate with MAS.
2. **From a USB stick:** wipe a PC and install Windows already tweaked, with a local admin account, no internet and no setup screens. You boot the stick, pick a few things, and the PC comes up at a ready desktop.

Everything (tweak lists, app lists, scripts, wallpaper, MAS) is built into the exe. Nothing to install, no runtimes. Works on Windows 10 1809 (build 17763) and newer.

## Quick start

Download `winforge.exe` from the releases page and double-click it. It asks for admin rights (UAC), checks your Windows build and opens the tweak screen.

1. Pick a preset in the header (**Minimal**, **Standard** or **Maximum**) or tick tweaks one by one with `Space`.
2. Press `Enter` to apply. The confirmation lists anything risky or one-way.
3. Restart or sign out if the footer says so.

To undo, select the same tweaks and press `U`. Press `?` at any time for every key.

## Tweaks

226 tweaks in 11 categories:

| category | what's in it |
|---|---|
| Privacy & telemetry | diagnostic data, error reporting, telemetry tasks, activity and location, ads and suggestions, search and typing |
| AI & Copilot | Recall, Copilot (including removal), AI features in Office, Edge and inbox apps |
| Edge, OneDrive & Store apps | Edge settings, updates and removal, OneDrive removal, Teams, Outlook, preinstalled Store apps, classic app replacements, Internet Explorer |
| Shell & UX | Explorer, context menu, taskbar, Start, notifications and nags, hotkeys, sign-in |
| Windows Update | deferrals, target release, driver updates, automatic updates off, Delivery Optimization |
| Performance | CPU scheduling, memory, GPU, network, search indexing, background work |
| Power & storage | power plans, sleep and hibernation, disk cleanup, System Restore |
| Background services | services and scheduled tasks you don't need |
| Security | Defender off, Security Center, SmartScreen, UAC, firewall |
| Personal | theme, wallpaper, cursor, taskbar layout, input (never in a preset) |
| Dev & services | WSL2, OpenSSH server, long paths (never in a preset) |

**Presets** build on each other: Minimal (47) ⊂ Standard (111) ⊂ Maximum (151). 75 tweaks are never in a preset; pick them yourself.

- **Minimal** belongs on every PC: telemetry, ads and suggestions, Recall and Copilot policies, and bloat nobody uses.
- **Standard** is for everyday use and gaming. Microsoft's own apps go: Edge, OneDrive, Teams, Outlook, Copilot, Phone Link, Widgets, the Xbox app and the Store extras. Explorer, taskbar and Start are cleaned up. Windows Update stops pushing feature upgrades, drivers and Store updates, and stops restarting while you're signed in.
- **Maximum** takes back every bit of performance, whatever it breaks: Defender, SmartScreen, VBS and Memory Integrity, automatic updates, search indexing, SysMain, memory compression, background maintenance and power saving on mains all go. Windows stops repairing itself: no restore points, no recovery environment, no crash dumps, no troubleshooters, no Update Medic. A broken install means reinstalling. It doesn't care about games whose anti-cheat needs VBS (see Pitfalls).

Each row shows its state: `●` applied, `○` Windows default, `◐` partly applied, `?` unknown, `─` not on this PC. `⚠` marks risky rows and `one-way` marks removals. Tweaks that don't exist on your Windows version (7 are Windows 10 only, 16 Windows 11 only) are dimmed.

**Undo:** before winforge changes anything for the first time, it saves the current value in `C:\ProgramData\winforge\journal.json`. Undo puts exactly that value back, and removes keys winforge created. Without a saved value (another PC, or a command-type tweak), undo writes the Windows default instead. **One-way** tweaks (app removals, Edge/OneDrive/IE removal and similar, 22 in total) can't be undone; winforge asks twice before running them.

## Apps

107 apps in 10 groups, under **Apps** in the sidebar. `Space` selects, `Enter` installs, `U` updates, `D` uninstalls, `R` installs or repairs winget itself.

Apps come from winget, the Microsoft Store or GitHub releases. Some have a fallback source: if winget fails, winforge offers to retry from it, and `F` installs from the fallback directly. Portable GitHub apps go to `%LOCALAPPDATA%\Programs\winforge\<app>` and are added to your PATH. Apps need internet.

## Activation

**Activate** in the sidebar opens the bundled [MAS](https://github.com/massgravel/Microsoft-Activation-Scripts) script in its own window, unmodified.

## Install Windows from a USB stick

You need a [Ventoy](https://www.ventoy.net) stick with a Windows 10 or 11 ISO on it.

1. On any Windows PC, run `winforge --prepare-usb <drive>` (your stick's letter, for example `D:` or `E:`). It copies winforge to `<drive>\ventoy\winforge\` and adds an entry to `<drive>\ventoy\ventoy.json` so Ventoy starts winforge when you boot the ISO. Add `--capture` to save this PC's name, region, keyboards, timezone and Wi-Fi to a config file on the stick.
2. Boot the target PC from the stick and pick the Windows ISO. Windows Setup's environment (WinPE) starts winforge instead of the normal installer.
3. If the stick has `ventoy\winforge\deploy-config.toml`, the install runs without questions. Otherwise winforge walks you through it: disk, how to wipe it, layout, Windows edition, tweaks (the same list as above), account, region and keyboards. Press `?` for keys.
4. winforge wipes and partitions the disk, writes Windows to it, applies the tweaks it can and restarts. Windows finishes setup on its own, with no setup screens, and stops at the sign-in screen.
5. Sign in. A console window applies every selected tweak again inside the running Windows (a minute or two), then the PC restarts once if a tweak needs it. After that you're done.

Notes:

- **Wipe choices:** *Quick* removes the partition table (old data is still recoverable). *Overwrite* writes zeros over the whole disk. *Secure erase* asks the drive's firmware to erase itself (NVMe Sanitize/Format or ATA SANITIZE) and refuses drives that can't. *Preserve* skips the wipe and keeps your selected old files in `C:\Windows.old`. The default is secure erase for SSDs, overwrite for hard disks, quick when unknown.
- **Edition and activation:** you pick the edition from the ISO and no product key is written. Activate afterwards with your digital license or MAS.
- **Language:** Windows keeps the ISO's language; your region and keyboards are set for the account.
- **BitLocker** (optional): the disk is prepared in WinPE, and at first sign-in winforge adds the TPM (or TPM+PIN) protector, saves the recovery password to a file on the stick and turns protection on. The export path is relative to the stick root (a leading drive letter is ignored), and winforge finds the stick by volume ID and label at first sign-in, so it works whatever drive letter the stick gets.

Example `deploy-config.toml`:

```toml
pc_name = "WINFORGE-PC"
locale = "English (United States)"  # name or tag such as en-US
keyboard = "US;German"              # names separated by ;, or ids like 0409:00000409
timezone = "UTC"
wipe = "quick"                      # quick | overwrite | secure-erase
encryption = "none"                 # none | bitlocker

[bitlocker]                         # only with encryption = "bitlocker"
pin = "123456"                      # optional, 6-20 digits; omit for TPM only
export = 'winforge-bitlocker-recovery.txt'  # path on the USB stick; no drive letter needed
show_on_screen = false

[disk]
number = 0                          # or model = "..." / serial = "..."

[layout]
mode = "whole"                      # whole | split | keep-other-disks | advanced

[credentials]
username = "user"
password = "secret"

[edition]                           # optional, defaults to Pro
name = "Windows 11 Pro"             # or index = 6

[tweaks]                            # optional
packs = ["privacy"]
ids = ["context-menu-new", "wallpaper-black"]
```

## Command line

```
winforge                                   open the tweak screen
winforge --list                            every tweak and whether it's applied
winforge --select <names>... --apply --yes apply tweaks
winforge --select <names>... --reset --yes undo tweaks
winforge --preset std --apply --yes        apply a preset
winforge --winget-repair                   install or repair winget
winforge --prepare-usb <drive>             set up a Ventoy stick for installs
winforge --help                            everything else, including install options
```

Names are tweak ids (see `--list`), `<category>:all`, or `all`. `--jobs <n>` sets parallel workers (default 4). Without administrator rights, `--list` and `--prepare-usb` work, and `--apply` or `--reset` run only tweaks for your own user and skip the rest with a warning. Undo information for them stays in `%LOCALAPPDATA%\winforge\journal.json` until the next elevated run moves it to the shared journal. Exit codes: `0` ok, `1` something failed, `2` bad arguments.

## Logs

winforge and live-killer share one logger: timestamped records in `logs\winforge.log`. On a USB stick the log sits next to the exe (`ventoy\winforge\logs\winforge.log` on the prepared stick); on an installed system it is always `C:\ProgramData\winforge\logs\winforge.log`, wherever the exe runs. This covers tweak runs, app installs, the USB install, WinPE, the first sign-in run (with the status of every tweak at the end) and BitLocker setup. Over 2 MB the log moves to `winforge.log.old` at the next start. Only one winforge runs at a time; a second one exits with "winforge is already running". `--verbose` adds the output of every tool. If something goes wrong, this file is what to send.

## Pitfalls

- **Maximum and Defender:** turn **Tamper Protection** off in Windows Security first, or the Defender tweaks refuse to run. Defender is switched off during one automatic Safe Mode restart; that's on purpose.
- **Maximum and anti-cheat:** Maximum turns off VBS and the hypervisor. Games whose anti-cheat requires them won't start, and neither will WSL2, Hyper-V or Windows Sandbox. Untick `vbs-hvci-off` if you need any of them.
- **Tweaks apply to the admin account that runs winforge.** If you elevate with a different admin's password, per-user tweaks land in that profile; winforge warns you.
- Some Windows 11 taskbar settings are protected and can't be written; the row then shows as failed. Change them in Settings.
- Windows doesn't let programs change default apps: pick "Open with → Windows Photo Viewer" yourself once.
- winforge takes no restore point. One-way tweaks are permanent.
- GitHub apps use GitHub's anonymous API (60 requests per hour); after that their status shows as unknown.
- winget 1.30+ won't update or remove per-user packages from an elevated window; do that from a normal window.
- **USB install:** UEFI/GPT only, and the chosen disk is wiped. `deploy-config.toml` keeps the account password in plain text, so delete it after the install. Windows 11 Home still needs internet to finish setup. Tweaks that download Windows components (WSL, classic Notepad/Media Player, OpenSSH server) need internet at first sign-in. BitLocker in WinPE needs `WinPE-WMI` and `WinPE-SecureStartup` in `boot.wim`; winforge checks before wiping anything.

## Building

Cross-compiles from Linux with mingw-w64 and the `x86_64-pc-windows-gnu` Rust target (`.cargo/config.toml` sets the target and static CRT):

```
git clone --recursive https://github.com/MoguchiyDuh/winforge.git
cd winforge
cargo build --release -p winforge  # target/x86_64-pc-windows-gnu/release/winforge.exe
cargo test --workspace             # runs under Wine; touches only Wine's registry
```

Existing clone: `git submodule update --init --recursive` (MAS is a submodule).

## How it works

- **Tweaks are data.** Each category is a TOML file in `crates/tool/packs/`. A tweak is a list of actions (registry value, service start type, scheduled task, AppX package, file, PowerShell command), each with an `apply` and a `reset` value; commands also have a `check` script that reports the state. `crates/tool/build.rs` validates every pack and app file and embeds them, so a broken TOML fails the build, not the run.
- **Running tweaks:** `crates/tool/src/executor.rs` runs tweaks on parallel workers. Tweaks that touch the same registry keys wait for each other, and Windows component changes (AppX, DISM) run one at a time. `crates/tool/src/journal.rs` saves each original value before the first change. `crates/tool/src/status.rs` reads the current state for the list.
- **UI:** `crates/tool/src/tui/` is a ratatui terminal UI. The normal screen and the USB install screens share the same tweak list (`crates/tool/src/tui/tweaklist.rs`).
- **USB install:** `crates/tool/src/deploy/` runs in WinPE: `preflight.rs` checks everything before touching the disk, then `steps.rs` runs the steps in order: wipe (`wipe.rs`), partition, `DISM /Apply-Image`, drivers, offline tweaks into the image's registry hives (`offline_tweaks.rs`, `crates/tool/src/offline/`), boot files, WinRE and the answer file (`crates/tool/src/unattend/`). The answer file only has the `specialize` and `oobeSystem` passes; it creates the local account, skips every setup screen and runs `winforge-firstboot.cmd` at the first sign-in to re-apply the tweaks.
- **Undo across the install:** values saved in WinPE are taken over by the first account the first time winforge runs there, so undo after an install restores Windows' stock values.

Repository: `crates/tool/` holds the program (`src/`), tweak categories (`packs/`), app groups (`apps/`), embedded PowerShell helpers (`scripts/`), embedded files (`assets/`), and the MAS submodule (`mas/`); `crates/shared/` holds shared Windows helpers used by winforge and plugins.

## Credits

Activation is the unmodified [MAS](https://github.com/massgravel/Microsoft-Activation-Scripts) script by massgravel (GPL-3.0), embedded and launched as-is.
