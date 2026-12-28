<p align="center">
  <img src="docs/images/hero.png" alt="Never Sleep for Windows: a small settings window, in dark and light, with a switch for each option">
</p>

<p align="center">
  <a href="https://github.com/IlTeo285/never-sleep-windows/releases/latest"><img src="https://img.shields.io/github/v/release/IlTeo285/never-sleep-windows?color=ff9900&label=download" alt="Latest release"></a>
  <img src="https://img.shields.io/badge/Windows%2011-x64-0a84ff" alt="Windows 11 x64">
  <img src="https://img.shields.io/badge/Rust-1.99.1-b7410e?logo=rust" alt="Rust 1.99.1">
  <a href="https://github.com/anomalyco/rune"><img src="https://img.shields.io/badge/built%20with-Rune-8a5cf6" alt="Built with Rune"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-3fb950" alt="MIT license"></a>
</p>

<h3 align="center">A long build. A big download. A render that takes all night.<br>Your PC stays up for it.</h3>

<p align="center">
  <a href="https://github.com/IlTeo285/never-sleep-windows/releases/latest"><b>Download for Windows 11</b></a> ·
  <a href="https://ilteo285.github.io/never-sleep-windows/">Website</a> ·
  <a href="docs/guide.md">User guide</a> ·
  <a href="docs/development.md">Development</a> ·
  <a href="https://github.com/nearbycoder/never-sleep">The Mac original</a>
</p>

---

Never Sleep is a tiny app with one job: while your PC is plugged in, it doesn't go to sleep on its own. Unplug, and it steps aside to save your battery. Plug back in, and it picks up where it left off. Only **Appear active**, if you turn it on, also works on battery, down to 20%.

## What it does

- ⚡ **Keep awake on power.** Prevents automatic sleep while you're plugged in, and pauses on battery.
- 🖥️ **Keep display awake.** Keeps the screen on too, if you want it.
- 🟢 **Appear active.** Helps chat apps keep showing you as available, without pressing keys or moving your pointer. Keeps your PC awake too, also on battery down to 20%. Off by default; [read this first](#about-appear-active).
- 🚀 **Start with Windows.** Waits quietly in the notification area when you sign in.
- 🌗 **Light and dark.** A small, clean window that you can also use from the keyboard.
- 🔄 **Check for updates.** Asks GitHub once a day, tells you about a new version, and downloads it only if you confirm. You can turn it off.
- 🔒 **Minds its own business.** No administrator rights, no service, no changes to your power plan, no telemetry. Updates are the only reason it goes online.

<table>
  <tr>
    <td align="center"><img src="docs/images/display-dark.png" width="270" alt="Dark window: keeping the PC and display awake"></td>
    <td align="center"><img src="docs/images/battery-light.png" width="270" alt="Light window: running on battery, ready when you plug in"></td>
    <td align="center"><img src="docs/images/off-dark.png" width="270" alt="Dark window: protection turned off"></td>
  </tr>
  <tr>
    <td align="center"><b>Plugged in</b><br>PC and display stay awake</td>
    <td align="center"><b>On battery</b><br>Paused, ready when you plug in</td>
    <td align="center"><b>Off</b><br>Windows sleeps as usual</td>
  </tr>
</table>

## Get started

1. Download `never-sleep-<version>-setup.exe` from the [latest release](https://github.com/IlTeo285/never-sleep-windows/releases/latest) and run it. It installs for your account only.
2. Open **Never Sleep** and turn on **Keep awake on power**.
3. Close the window. The app keeps running in the notification area. A green check means Appear active is working, a sun means your PC is being kept awake, and an empty ring means it isn't.

> [!NOTE]
> The installer isn't code-signed yet, so Windows SmartScreen may warn you. Each release lists the installer's SHA-256, and you can always [build it yourself](docs/development.md).
>
> Version 0.1.0 doesn't look for updates: to leave it, download the new installer once by hand.

## How it works

Windows lets an app ask for the PC to stay awake, through *power requests*. Never Sleep makes that request while you're plugged in and releases it when you unplug, turn it off, or quit. With **Appear active** on, it keeps the request on battery too, until 20% charge or until you lock the PC. If the app ever crashes, Windows releases it.

You can see it for yourself from an administrator terminal:

```powershell
powercfg /requests
```

### About Appear active

After about 50 seconds without input, this option sends Windows a mouse movement of zero pixels. No key presses, and no pointer wandering across your screen.

It works on its own, without **Keep awake on power**. On battery it keeps the PC and the screen on, which **uses your battery**. It pauses at 20% charge until you plug in, and while the PC is locked.

Windows counts that as activity, so **your PC may not lock by itself**, at home or on the go. Press <kbd>Win</kbd>+<kbd>L</kbd> when you walk away. On a work PC, check that your company allows it. An "available" status isn't guaranteed, and it hasn't been confirmed with Teams yet.

## Good to know

This is an early release, developed on a desktop PC. Laptops, battery changes, Modern Standby and UPS units are covered only by simulated tests so far, and Windows 10 and ARM64 aren't supported. Closing a laptop's lid still does whatever Windows is set to do. The [user guide](docs/guide.md) has the full list of limits.

## Help wanted

You don't need to write code to make a difference:

- 💻 **Have a laptop?** Tell us what happens when you unplug, reconnect, sleep and resume, also with **Appear active** on battery. This is the most useful report right now.
- 💬 **Use Teams, Slack or another chat app?** Tell us whether **Appear active** works for you.
- 🌍 **Speak another language?** Every text lives in one file, [`src/text.rs`](src/text.rs), ready for translations.
- 🐛 **Found a bug or have an idea?** [Open an issue](https://github.com/IlTeo285/never-sleep-windows/issues). Pull requests are welcome too; start from the [development guide](docs/development.md).

If Never Sleep saved your overnight job, a ⭐ helps others find it.

## Thank you

**[Never Sleep for Mac](https://github.com/nearbycoder/never-sleep), by Josh Hamilton ([@nearbycoder](https://github.com/nearbycoder)),** is where all of this started. The idea, the power policy, the window design and that lovely glowing icon come from the original project. Thank you for building it, and for sharing it under a license that made this version possible. **On a Mac? [Get the original](https://github.com/nearbycoder/never-sleep), and give it a star.**

**[Rune](https://github.com/anomalyco/rune), by Anomaly,** is the Rust UI library that draws every pixel of the window. Thank you for making native apps in Rust such a pleasure to look at.

This is an unofficial, independent adaptation. It isn't affiliated with or endorsed by either project.

## License

[MIT](LICENSE). The licenses of Rune and the other libraries are in [licenses](licenses).
