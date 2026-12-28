# Development

## Build

Requires Rust 1.99.1 (pinned in `rust-toolchain.toml`), and the Visual Studio Build Tools with the C++ workload.

```powershell
cargo run --locked
```

To build the release version and find the executable:

```powershell
cargo build --locked --release
$target = (cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json).target_directory
"$target\release\never-sleep.exe"
```

To build the installer, in `dist`, and check it, install Inno Setup and run the scripts below in PowerShell 7. The check installs and removes the app silently in a temporary folder, and refuses to run if the app is already installed.

```powershell
scoop install extras/inno-setup
pwsh scripts/build-installer.ps1
pwsh scripts/installer-check.ps1
```

## Verify

```powershell
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
# Briefly uses real power requests, a test registry value, a real icon,
# named Windows objects of their own, and one mouse movement of zero pixels.
# Also downloads the latest release from GitHub, without starting it:
cargo test --locked -- --ignored --test-threads=1 --nocapture
```

Ordinary tests use simulated power, preferences, startup entries, input, and updates. They never prevent sleep, write to the registry, show an icon, send input, or use the network.

To look at the notification area icons, run this. It writes `never-sleep-tray-icons.png` to the temporary folder, with every icon at each size, on a dark and a light background:

```powershell
cargo test --locked tray::tests::export_tray_icons -- --ignored --exact --nocapture
```

To check the release build as real processes (simultaneous starts, quitting, a locked settings file), quit the app and run this in PowerShell 7. It takes about five minutes, uses separate preferences, and opens and closes the app many times:

```powershell
pwsh scripts/process-checks.ps1
```

To check **Appear active** with the release build, quit the app, run this, and don't touch the PC until it ends. It takes up to six minutes and opens no window:

```powershell
pwsh scripts/activity-check.ps1
```

To see the app's requests while it keeps the PC awake, run this in an elevated terminal:

```powershell
powercfg /requests
```

`never-sleep.exe` should appear under `SYSTEM` and, if you chose to keep the display awake or use **Appear active** on battery, under `DISPLAY`. Other programs may have requests of their own.

Debug builds can render the interface without opening a window:

```powershell
cargo run --locked -- --scene active --theme light --snap active.png
```

Scenes: `active`, `display`, `battery`, `off`, `unknown`, `appearing`, `appearing-battery`, `low`, `update`. They are simulated and have no effect on the system.

## Implementation

- `src/main.rs`: app state, startup, refresh, keyboard, and window lifecycle.
- `src/ui.rs`: the settings window.
- `src/text.rs`: languages and every text.
- `src/settings.rs`: saved preferences.
- `src/controller.rs`: when to prevent sleep, without native calls.
- `src/activity.rs`: Appear active: idle time, session state, and the simulated movement.
- `src/power.rs`: power source, Windows power requests, and resuming from sleep.
- `src/update.rs`: when to look for updates, what counts as one, and how far an update got, without native calls.
- `src/fetch.rs`: HTTPS through WinHTTP, the only network code.
- `src/setup.rs`: saves, checks, locks and starts a downloaded installer.
- `src/startup.rs`: Start with Windows.
- `src/tray.rs`: notification area icons, menu, notification, and changes of the power source.
- `src/taskbar.rs`: the window's taskbar button.
- `src/instance.rs`: one running copy at a time.

Rune is pre-release; its Git revision and the dependency lockfile are pinned for reproducible builds. Cargo doesn't inherit a dependency's `[patch.crates-io]`, so `Cargo.toml` mirrors Rune's patch table at the same revision. When bumping Rune, move every `rev` together and check Rune's root `Cargo.toml` for added or removed patches.

## Images

The screenshots in `docs/images` come from the scenes above, in a debug build, with `--scale 2`. `hero.png` combines two of them.

## Website

`docs/index.html` is the project's website, published by GitHub Pages from the `docs` folder of `main`. See [DESIGN.md](../DESIGN.md) for its design rules.

## Licenses

`licenses/dependencies.txt` lists every dependency with its license. `scripts/build-installer.ps1` writes `licenses/third-party.txt` with their license texts. A few packages are published without one: their texts are in `licenses/upstream`, taken from each project's repository, and the script stops if a new one is missing.
