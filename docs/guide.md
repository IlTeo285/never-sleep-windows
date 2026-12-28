# Never Sleep for Windows: user guide

Keep your PC awake while it's plugged in. [Project page](https://github.com/IlTeo285/never-sleep-windows) · [Report a problem](https://github.com/IlTeo285/never-sleep-windows/issues)

## Install

Requires Windows 11 x64. Download `never-sleep-<version>-setup.exe` from the [latest release](https://github.com/IlTeo285/never-sleep-windows/releases/latest) and run it. It installs for your account only, in `%LOCALAPPDATA%\Programs\Never Sleep`, without administrator rights, and adds a Start menu shortcut. It doesn't turn on any option, not even **Start with Windows**.

- If you choose another folder, it must be new or empty, so that no file of yours is replaced.
- To update, run a newer installer. It closes the running app first and keeps your settings.
- To remove the app, use **Windows Settings > Apps > Installed apps**. This also removes the app's own startup entry, and asks whether to delete your settings.
- The installer is not signed, so Windows SmartScreen may warn about it.

## Use

- Turn on **Keep awake on power**. It prevents automatic sleep whenever Windows reports external power, including when the battery is fully charged.
- Turn on **Keep display awake** to keep the screen on too while protection is active. This option alone does not enable protection.
- Turn on **Appear active** to help chat apps such as Teams keep showing you as available while protection is active. See [Appear active](#appear-active) first: your PC may not lock automatically.
- Unplugging pauses protection; reconnecting resumes it. Power is checked every two seconds, including while the window is closed.
- Close the window or click **Done** to keep running in the notification area. Click the icon to reopen the window, or right-click it for the status, the options, and **Quit Never Sleep**. A sun means protection is active; an empty ring means it is not.
- Turn off **Show in taskbar** to use only the notification area. If the icon can't be shown there, the taskbar button stays and the window says why.
- **Ctrl+K** toggles keep-awake, **Ctrl+W** closes the window, and **Ctrl+Q** quits. Tab and Space operate the switches.
- Starting the app again opens the window of the copy already running. If that copy is stuck, the new one gives up after ten seconds without a message; if that copy runs as administrator, it may give up at once. End `never-sleep.exe` in Task Manager, then start it again.

Windows may put new icons in the overflow menu, behind the arrow next to the clock. Drag the icon out to keep it visible.

### Appear active

This option is off by default and works only while protection is active. When the PC has had no input for about 50 seconds, the app sends Windows one mouse movement of zero pixels. It presses no keys and doesn't move the pointer. Chat apps that rely on the Windows idle time should then not show you as away.

Windows treats this as real activity, so the screen saver, the automatic lock, and turning off the display may not start, even if **Keep display awake** is off. Lock the PC yourself with **Windows+L** when you leave; chat apps will then show you as away.

- It pauses when it detects that the PC is locked, a screen saver runs, or Windows asks for administrator permission on a dimmed screen. If Windows doesn't report that state, the app may still try, and Windows decides whether to accept the movement.
- Your calendar, a status you set yourself, other devices, and Teams in a browser can still change your status.
- It may not work while an app running as administrator is in front. The window says so after three failed attempts.
- On a work PC, check that your company allows this. Monitoring tools may detect it.

### Start with Windows

This option starts the app in the notification area, without its window, when you sign in. It is off by default and only affects your account: it writes the value `NeverSleepWindows` under `HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Run`, only when you click the switch.

- Use the installed app, or an executable in a folder where it will stay. If you move the executable, the window says that the entry points to another copy; turn the switch on again to update it.
- If you turn the app off in **Windows Settings > Apps > Startup** or in Task Manager, only you can turn it on again, there.
- Uninstalling removes the entry. If you use the executable without the installer, turn the option off before deleting it.

**Keep awake on power** is a separate choice: turn it on too if protection should be active after signing in.

### Settings and language

Preferences are stored in `%APPDATA%\never-sleep-windows\prefs.json`. The interface is in English for now. Every text is in `src/text.rs`; to add a language, add a `Language` variant, list it in `ALL`, and write its `Texts`. The compiler rejects a missing text. The window doesn't have a language selector yet, so a second language also needs one.

If the file can't be read, for example because another program holds it, the app says so, leaves it as it is, and tries again every two seconds. Changes made meanwhile are added to it afterwards; quitting before that discards them. A damaged file is kept as `prefs.json.bad`.

## Limits

- **On battery the app does nothing**, on purpose. This includes a UPS that Windows reports as a battery, an unknown power source, and a failure to read it.
- **Closing the lid is not handled.** To keep a laptop running with its lid closed, use Windows: in Control Panel, open **Power Options**, then **Choose what closing the lid does**, and set **Plugged in** to **Do nothing**.
- With **Appear active** off, the app doesn't simulate activity. It doesn't prevent the lock screen, the screen saver, or an "away" status in chat apps. With it on, an "available" status is still not guaranteed.
- Choosing Sleep yourself, shutting down, and pressing the power button always work.
- An administrator can make Windows ignore the app's requests with `powercfg /requestsoverride`. The app can't detect that.
- The accent color is always blue, because Rune doesn't read the Windows one.
- The executable has a generic icon in File Explorer. The shortcuts, the window and the notification area have their own.

No administrator rights, service, driver, or network access is needed, and no power plan setting is changed. Quitting releases every request, and Windows releases them if the app crashes.

The app sends no telemetry. Rune, the interface library, can send interaction timings to a collector on the same PC, but only if you turn that on with the environment variable `RUNE_PERF=1`. Debug builds also do it if `OTEL_EXPORTER_OTLP_ENDPOINT` names a local collector.

The app sends simulated input only while **Appear active** is on and protection is active: one mouse movement of zero pixels at a time, never keys or clicks. Separately, when a window is brought to the front, the windowing library underneath (winit) briefly simulates the Alt key with `SendInput`, which Windows requires to grant the focus.

## What has not been tested

This version was developed on a desktop PC. The following has **not** been tested on real hardware:

- laptops, running on battery, and unplugging or reconnecting power;
- Modern Standby;
- a UPS;
- Windows 10 and ARM64.

The reaction to these power sources is only covered by tests with simulated power.

These need a manual check on each PC, because no automatic test covers them: staying awake past the real sleep timeout, sleeping and resuming, starting at sign-in, restarting Explorer, display scaling of the notification area icon, and use with a screen reader.

**Appear active** also needs a manual check with Teams, the automatic lock, turning off the display, full-screen video and presentations, apps running as administrator, and Remote Desktop.

## Credits and license

This is an unofficial Windows adaptation of [Never Sleep](https://github.com/nearbycoder/never-sleep), a macOS app by Josh Hamilton, built with [Rune](https://github.com/anomalyco/rune) by Anomaly. It is not affiliated with or endorsed by either. All three are under the MIT license. The app's license is in `LICENSE`, and those of its libraries are in the `licenses` folder.
