# winforge

A single `winforge.exe` with two jobs:

- **Tune a running Windows 10/11 PC:** debloat it, change privacy, update, performance and shell settings, install apps, and undo what can be undone.
- **Install Windows from a USB stick:** wipe a PC and set it up already tweaked, with a local admin account and no setup screens.

Everything is built into the exe, with no installer or runtime. Needs Windows 10 1809 (build 17763) or newer.

## Features

- 245 tweaks in 11 categories, with three presets and live status for each tweak
- Undo that restores the values your PC had before
- 108 apps from winget, the Microsoft Store and GitHub releases
- Windows installs from a [Ventoy](https://www.ventoy.net) stick, guided or fully unattended
- Reinstall without losing files: the old ones move to `C:\Windows.old`, even from a BitLocker disk
- Fast or secure wipe
- Optional BitLocker setup during the install, with the recovery key saved to the stick
- Windows 11 on PCs without a TPM
- Activation through the bundled [MAS](https://github.com/massgravel/Microsoft-Activation-Scripts) script

## Quick start

1. Download `winforge.exe` from the releases page, run it and accept the admin prompt.
2. Press `1`, `2` or `3` for a preset, or tick tweaks with `Space`.
3. Press `Enter`, check the confirmation and apply.
4. Restart or sign out if the footer asks for it.

| key | action |
|---|---|
| `Space` | select |
| `Enter` | apply, or install in Apps |
| `u` | undo the selection |
| `U` | roll back everything, or update in Apps |
| `d` | uninstall (Apps) |
| `f` | install from the fallback source (Apps) |
| `r` | check statuses again, or install/repair winget in Apps |
| `/` | search |
| `i` / `I` | About pane / full-screen About |
| `L` | full log |
| `p` | prepare a USB stick |
| `?` | all keys |

## Tweaks

| category | covers |
|---|---|
| Privacy & telemetry | diagnostics, error reporting, activity, location, ads |
| AI & Copilot | Recall, Copilot, AI features in Office, Edge and inbox apps |
| Edge, OneDrive & Store apps | Edge, OneDrive, Teams, Outlook, preinstalled apps |
| Shell & UX | Explorer, taskbar, Start, context menu, notifications |
| Windows Update | deferrals, drivers, automatic updates, Delivery Optimization |
| Performance | CPU, memory, GPU, network, indexing |
| Power & storage | power plans, sleep, hibernation, cleanup, System Restore |
| Background services | unneeded services and scheduled tasks |
| Security | Defender, SmartScreen, UAC, firewall |
| Personal | theme, wallpaper, cursor, taskbar layout, input |
| Dev & services | WSL2, Hyper-V, Windows Sandbox, OpenSSH server, long paths, UTC clock |

Each preset includes the one before it. The other 88 tweaks are only ever picked by hand.

| preset | tweaks | for |
|---|---|---|
| Minimal | 52 | any PC: telemetry, ads, Recall and Copilot policies, obvious bloat |
| Standard | 117 | everyday use and gaming; also removes Edge, OneDrive, Teams, Outlook and the Xbox app |
| Maximum | 157 | performance above all; also turns off Defender, VBS, automatic updates, restore points and recovery |

**Status:** `●` applied, `○` Windows default, `◐` partly applied, `?` unknown, `─` not available on this PC, `⚠` risky.

**Undo:** the original value is saved before the first change. If there is no saved value, undo sets the Windows default. The 23 one-way tweaks, mostly app removals, can't be undone.

**Roll back everything:** `U` returns the PC to how it was before winforge changed it. Each apply adds newly touched values to the saved state and never overwrites older ones. Tweaks that were already on before winforge stay on, and one-way tweaks stay applied. Script-based tweaks applied with 0.3.4 or older weren't recorded; undo those with `u`.

## Command line

```
winforge                                     open the tweak screen
winforge --list                              list tweaks and their status
winforge --select <name>... --apply --yes    apply tweaks
winforge --select <name>... --reset --yes    undo tweaks
winforge --preset min|std|max --apply --yes  apply a preset
winforge --winget-repair                     install or repair winget
winforge --prepare-usb <drive>               prepare a Ventoy stick
winforge --help                              all options
```

A name is a tweak id, `<category>:all` or `all`. Some tweaks exclude each other, so `all` stops with a message naming them. `--jobs <n>` sets the number of parallel workers (default 4), and `--verbose` logs the output of every tool.

Exit codes: `0` success, `1` something failed, `2` bad arguments.

## Install Windows from USB

You need a Ventoy stick with a Windows 10 or 11 ISO on it.

1. Plug the stick into any Windows PC, run winforge and press `p`. Or use the command line:

   ```
   winforge --prepare-usb E:
   ```

   | option | effect |
   |---|---|
   | `--iso <path>` | ISO file, or folder of ISOs, to use |
   | `--drivers <dir>` | folder of `.inf` drivers to load while installing |
   | `--capture` | save this PC's name, region, keyboards, timezone and Wi-Fi to a config |
   | `--scrub` | only erase the setup answer file from the stick; run without it to create it again |

2. Boot the target PC from the stick and pick the ISO. winforge starts instead of Windows Setup.
3. Pick the disk, what to do with the old data, the edition, tweaks and a username and password. Check the summary and press `Enter`.
4. Leave the PC alone. It restarts, signs in once by itself to finish the tweaks, restarts again and stops at the normal sign-in screen.

| old data | effect |
|---|---|
| Preserve | keeps your files and moves them to `C:\Windows.old`; preselected when the disk has Windows |
| Fast | erases the disk in seconds; files may be recoverable with special tools |
| Secure | erases everything for good; can take hours on a big hard drive |

**Preserve** keeps user folders, app data, installed programs' files and other folders on the drive. Windows itself, caches and temporary files are removed, and programs have to be installed again. PC name, region, keyboard, timezone, Wi-Fi and username carry over unless you change them. The new account owns everything in `Windows.old`; a second reinstall creates `Windows.old.000`. If copying Windows fails, the old Windows is put back.

**Disk encryption** has three settings:

| setting | effect |
|---|---|
| Automatic | clean install: off. Preserve: stays as it was |
| On | turns on BitLocker and saves the recovery key to `winforge-bitlocker-recovery.txt` on the stick; needs a TPM and an edition other than Home |
| Off | no encryption; an encrypted disk gets decrypted |

To preserve files from a BitLocker disk, winforge needs its recovery key. It looks for a saved key on the stick and otherwise asks you to type it.

`s` on the summary saves your choices to the stick, without the password, and fills them in next time. `t` on the first screen switches to a command prompt.

Windows keeps the language of the ISO. No product key is written, so activate afterwards.

### Unattended install

Put a config at `ventoy\winforge\deploy-config.toml` on the stick. **The install then starts and wipes the disk without asking.**

```toml
pc_name = "WINFORGE-PC"
locale = "en-US"
keyboard = "US;German"              # names or ids such as 0409:00000409
timezone = "UTC"
wipe = "fast"                       # fast | secure
encryption = "auto"                 # auto | none | bitlocker

[disk]
number = 0                          # or model = "..."

[layout]
mode = "whole"                      # whole | split | keep-other-disks | advanced
# c_size_gb = 200                   # required for split and advanced

[credentials]
username = "user"
password = "secret"

[edition]                           # optional, default is Pro
name = "Windows 11 Pro"             # or index = 6

[wifi]                              # optional
ssid = "MyNetwork"
password = "wifi-password"

[tweaks]                            # optional
packs = ["privacy"]
ids = ["context-menu-new", "wallpaper-black"]

# With encryption = "bitlocker":
# [bitlocker]
# pin = "123456"                    # 6-20 digits; leave out for TPM only
# export = 'winforge-bitlocker-recovery.txt'   # path on the stick
# show_on_screen = false
```

A config made with `--capture` has an empty password and no disk or tweaks. Fill those in before using it.

## Build

Cross-compile from Linux with Rust, the `x86_64-pc-windows-gnu` target and mingw-w64. Tests also need Wine.

```
rustup target add x86_64-pc-windows-gnu
git clone --recursive https://github.com/MoguchiyDuh/winforge.git
cd winforge
cargo build --release -p winforge
cargo test --workspace
```

The result is `target/x86_64-pc-windows-gnu/release/winforge.exe`. In an existing clone, run `git submodule update --init --recursive` first.

## Pitfalls

**Tweaks**

- Turn off Tamper Protection in Windows Security before applying the Defender tweaks. They restart the PC once in Safe Mode.
- Maximum turns off VBS and the hypervisor. WSL2, Hyper-V, Windows Sandbox and some anti-cheats stop working; untick `vbs-hvci-off` to keep them.
- winforge makes no restore point.
- Per-user tweaks go to the account that runs winforge, which may not be yours if you elevate with another admin's password.
- Without admin rights, only per-user tweaks run.
- Windows blocks changes to some Windows 11 taskbar settings and to default apps. Set those in Settings.

**Apps**

- Apps need internet. GitHub allows 60 anonymous requests an hour; after that, status shows as unknown.
- winget 1.30+ can't update or remove per-user packages from an elevated window. Use a normal one.
- Portable GitHub apps are installed in `%LOCALAPPDATA%\Programs\winforge` and added to your PATH.

**USB install**

- UEFI/GPT only.
- If the BIOS always starts USB first, unplug the stick once you reach the sign-in screen. Later restarts would open it again.
- Windows can delete `Windows.old` by itself (Disk Cleanup, Storage Sense). Move what you need out of it.
- Preserve removes the old Windows before copying the new one when less than 32 GB is free. It can't be put back then, but your files stay.
- Keep the recovery key file somewhere safe. The stick may hold the only copy.
- `deploy-config.toml` stores passwords in plain text. Delete it after the install.
- Windows 11 Home still needs internet to finish setup, as do WSL, OpenSSH server and other tweaks that download Windows components or install apps, such as Everything and 7-Zip.
- BitLocker can't be turned on while a bootable DVD is in the PC. If setting it up fails, the drive is decrypted again and a note appears on the desktop.
- BitLocker needs `WinPE-WMI` and `WinPE-SecureStartup` in `boot.wim`. This is checked before the wipe.

## Logs and saved data

| path | contents |
|---|---|
| `C:\ProgramData\winforge\logs\winforge.log` | log on an installed system |
| `ventoy\winforge\logs\winforge.log` | log on the USB stick |
| `%LOCALAPPDATA%\winforge\logs\winforge.log` | log when the usual one can't be written, e.g. without admin rights |
| `C:\ProgramData\winforge\journal.json` | original values used by undo |
| `%LOCALAPPDATA%\winforge\journal.json` | the same, from runs without admin rights |

Each log line has a UTC time, level, component and message. A log over 2 MB is renamed to `winforge.log.old` at the next start. Set `WINFORGE_LOG_DIR` to log to another folder, or `WINFORGE_LOG_LEVEL=debug` to log the output of every tool, like `--verbose`.

## Credits

Activation uses the unmodified [MAS](https://github.com/massgravel/Microsoft-Activation-Scripts) script by massgravel (GPL-3.0).
