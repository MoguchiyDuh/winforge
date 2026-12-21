# live-killer

Standalone winforge plugin that disables Windows Defender and Windows AI features on a running Windows 10/11 system without Safe Mode or a forced reboot.

The default build is a single self-elevating x64 executable with an encrypted embedded payload. A run with no mode disables both Defender and AI; `defender` and `ai` limit the scope. Normal runs are journaled and reversible with `reset`. Passing `--rm-rf` permanently removes Defender and AI components from disk.

## What it changes

### Reversible mode (default)

A default run (no mode), `defender`, and `ai` are journaled:

- Removes Defender AMSI provider registrations so new processes stop loading `MpOAV.dll` during the run.
- Applies Defender and AI policy values across `HKLM`, the current user, `.DEFAULT`, and loaded real-user hives. AI coverage includes every `packs/02-ai.toml` target plus AI Core, Recall, Copilot, and AIFabric.
- Disables Defender and WindowsAI scheduled tasks.
- Adds IFEO `Debugger` blocks for Defender/AI executables.
- Extracts Microsoft-signed `BTR.sys` live from `MpEngine.dll` and sets Defender/AI service `Start` values to `4` (disabled); stops `WSAIFabricSvc`.
- Clears process protection and terminates running Defender/AI processes using the bundled WinDefCtl RTCore64 and K7 drivers.
- Leaves Defender/AI files and AppX packages on disk. Disabled kernel services unload on the next normal boot.

### Permanent mode (`--rm-rf`)

`--rm-rf` is irreversible; run it alone for Defender + AI or with `defender` or `ai` to limit the scope. In addition to the reversible changes, it:

- Removes Defender/AI AppX packages and the Recall optional feature payload through TrustedInstaller.
- Removes Defender/AI registry keys and values: AMSI provider, CLSID/Interface, WINEVT publishers and channels, AppID, policies, autologger, Run/Startup, task cache, IFEO, VolumeCaches, Edge native messaging, AppxAllUserStore entries (preserving `Deprovisioned`/`EndOfLife` markers), and per-user/AppRepository package data.
- Releases holders of `MpClient.dll`/`MpOAV.dll`, stops Defender WPP ETW trace sessions, and stops EventLog while event logs are deleted.
- Deletes Defender/AI binaries, drivers, ProgramData trees, data, and event logs using BTR transactions and TrustedInstaller fallback for locked leftovers.
- Marks the journal irreversible before deleting anything and clears entries on success. `reset` refuses to run afterward.

## Requirements

- 64-bit Windows 10 or 11.
- Administrator rights; the packed executable requests UAC elevation automatically.
- The temporary Defender exclusion in the packed launcher uses Windows PowerShell 5.1 (`Add-MpPreference`).
- Killing protected processes requires loading the bundled RTCore64 and K7 drivers; HVCI/VBS or a policy enforcing the Microsoft vulnerable-driver blocklist can prevent the kill while registry/BTR changes still run.

## Quick start

1. Put `live-killer.exe` on the target machine and double-click it.
2. Approve the UAC prompt. With no arguments it disables both Defender and AI and waits for Enter before closing.
3. Review the output. The run writes its rollback journal to `%ProgramData%\winforge\live-killer-journal.json`.
4. To restore, run `live-killer.exe reset` from an elevated terminal.

No Safe Mode boot or forced reboot is required. Disabled kernel services unload on the next normal reboot.

## Usage

```cmd
live-killer.exe
live-killer.exe defender
live-killer.exe ai
live-killer.exe --rm-rf
live-killer.exe defender --rm-rf
live-killer.exe ai --rm-rf
live-killer.exe reset
live-killer.exe status
```

| Command | What it does |
| --- | --- |
| `live-killer.exe` (no mode) | Disable Defender and AI features (default). |
| `defender` | Defender services, drivers, tasks, executables, policies, and Security Center only. |
| `ai` | Windows AI service, tasks, policies, IFEO blocks, and AI executables only. |
| `--rm-rf` | Permanently remove files, packages, registry data, and caches for Defender + AI (default scope), or combine with `defender` / `ai`. |
| `reset` / `--reset` | Restore state captured in the journal. |
| `status` | Show relevant processes, services, and IFEO blocks without changing state. |
| `help`, `-h`, `--help` | Show command help. |

- Only one mode is accepted per invocation; `--rm-rf` works alone (Defender + AI) or with `defender` or `ai`.
- Exit codes: `0` success, `1` runtime failure, `2` invalid arguments or missing privileges.
- `help`/`status` are handled locally by the packed launcher: they run without UAC, Defender exclusion, or payload decryption. `status` only reads state.

### Packed launcher behavior

The default binary is a self-elevating loader with an encrypted embedded plain payload:

- Non-admin commands (`help`, `-h`, `--help`, `status`) and argument validation errors are handled directly by the loader without elevation, Defender exclusion, or decrypting/unpacking the payload. All kill and `reset` commands elevate via UAC before unpacking.
- Double-clicking or running without arguments elevates via UAC, disables both Defender and AI, and pauses with `Press Enter to close...` when finished.
- From an already elevated terminal, arguments are forwarded to the payload, the wrapper waits for completion, and the payload's exit code is returned.
- From a non-elevated terminal, the launcher starts an elevated copy through UAC without opening a second console window, streams its stdout/stderr back to the launching console (including redirected output/pipes), waits for it, and exits with the same code. When invoked with no arguments, the original launcher pauses for Enter before closing.
- If the loader adds a Defender exclusion for `%SystemRoot%\Temp`, it waits 2 seconds for the exclusion to take effect, decrypts the payload to `%SystemRoot%\Temp\winforge-loader-<pid>\live-killer.exe`, runs it, propagates its exit code, removes the staged files and work directory, and removes the exclusion it added. A pre-existing exclusion is left untouched.
- After a default or `defender` run, the payload removes the temporary exclusion through BTR before returning; the wrapper checks the registry and runs `Remove-MpPreference` only if the exclusion is still present (for example for `ai` or `reset`).
- If Defender or its PowerShell module is unavailable, exclusion setup is skipped with a warning when applicable.

## Rollback

- Before first changing a target, the plugin records the current registry value (raw type and data, key existence, and created key segments), service `Start` value and running state, per-executable IFEO `Debugger` value, scheduled-task enabled state, and AMSI provider key existence in `%ProgramData%\winforge\live-killer-journal.json`.
- Re-running a kill command never overwrites an existing capture.
- `reset` restores captured registry values exactly, deletes values that did not exist, sweeps empty keys the plugin created, restores AMSI provider keys, IFEO entries, scheduled-task states, and service `Start` values via BTR, and restarts services captured as running. Restored entries are removed from the journal as they succeed.
- If `reset` runs after a reboot cached disabled services in the Service Control Manager, BTR restores the `Start` values, SCM may still return error 1058 for those services until the next normal boot. `reset` reports the number of deferred services and exits `0`; the next boot starts them.
- `--rm-rf` marks the journal irreversible before deleting anything and clears entries only after removal succeeds. `reset` exits with an error for an irreversible journal.
- A corrupt journal stops the plugin before it changes anything.

## Logs

live-killer uses the same logger as winforge: timestamped records in the winforge log format to `logs\winforge.log` next to `live-killer.exe` on a USB stick, or `%ProgramData%\winforge\logs\winforge.log` on an installed system. Console output still goes to stdout/stderr and every status and error line is also written to the file. The packed launcher passes its log directory to the unpacked payload, so cleanup of `%SystemRoot%\Temp` does not remove the log and a stick run keeps logging to the stick. When the file reaches 2 MiB it moves to `winforge.log.old` and a new log starts at the next launch.

Set `WINFORGE_LOG_DIR` to override the log directory. `WINFORGE_LOG_LEVEL=debug` enables debug records.

## Build

Cross-compiling from Linux uses the winforge repo's `.cargo/config.toml` (target `x86_64-pc-windows-gnu` with static CRT) and requires the Rust toolchain plus mingw-w64. On Windows, build with the native Rust toolchain.

Packed default build (self-elevating single exe with encrypted payload):

```sh
cd plugins/live-killer
cargo build --release
```

Output: `target/x86_64-pc-windows-gnu/release/live-killer.exe`. During the build, `build.rs` runs a nested `cargo build --release --features plain` into `target/plain-bundle`, encrypts the resulting plain executable with ChaCha20 (`src/crypto.rs`) into `OUT_DIR/payload.enc`, and the outer binary embeds it.

Plain non-encrypted build:

```sh
cargo build --release --features plain
```

This emits the plain `live-killer.exe` directly at the same output path and skips the nested payload build. Note that both modes write `target/x86_64-pc-windows-gnu/release/live-killer.exe`, so rerun the default build after a plain build when you need the packed executable.

The encryption key and nonce are embedded in the binary; the encryption is obfuscation, not a secret.

### Layout

- `src/main.rs`: selects the `plain` or packed entry point by feature.
- `src/packed_entry.rs`: UAC relaunch, temporary Defender exclusion, payload decryption/staging, cleanup, argument forwarding, pause.
- `src/plain_entry.rs`: CLI parsing, kill/reset flow and journaled changes.
- `src/status.rs`: shared usage text, target lists, and read-only status output used by both entry points.
- `src/crypto.rs`: ChaCha20 implementation and embedded key/nonce.
- `src/journal.rs`, `src/reg.rs`, `src/policies.rs`, `src/ifeo.rs`, `src/tasks.rs`, `src/ai.rs`: rollback journal and reversible changes.
- `src/btr.rs`, `src/kernel.rs`, `src/rmrf.rs`, `src/appx.rs`, `src/sys.rs`: BTR extraction/transactions, process protection/kill drivers, permanent removal, TrustedInstaller helpers, and Win32 wrappers. `src/sys.rs` also holds the winforge-compatible `log` file logger, PowerShell path/admin helpers, and bounded process runner.
- `drivers/`: bundled signed drivers.

## Quirks and limitations

- If `MpEngine.dll` is gone (for example `defender --rm-rf` ran first), BTR cannot be extracted; service `Start` changes fall back to direct registry writes and removals use the TrustedInstaller fallback.
- After a completed `defender --rm-rf`, a later `ai --rm-rf` still works, but BTR is no longer available.
- `reset` can print a non-fatal warning when an empty policy key created under a SYSTEM-aliased hive (such as `HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced`) cannot be deleted; values are restored regardless.
- The packed launcher relies on Windows PowerShell for `Add-MpPreference`/`Remove-MpPreference`; keep it available when running against an active Defender installation.
- Reset requires elevation because IFEO restore uses backup/restore privileges and service restore uses BTR.
- A full `--rm-rf` removes Windows Security UI and Defender/AI components irreversibly; do not run it on a machine that needs to keep them.

## Embedded drivers

Bundled drivers come from WinDefCtl v2.1:

- RTCore64 (`IcoBuilder/1`), SHA-256 `01aa278b07b58dc46c84bd0b1b5c8e9ee4e62ea0bf7a695862444af32e87f1fd`
- K7 `DosK7RKScnDrv` (`IcoBuilder/2`), SHA-256 `4d50a0d6f1ffa7815b8d3ec92245be727a27eedd7975c63c08b2e9e24275fc92`
