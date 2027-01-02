<p align="center">
  <img src="site/nitor.png" alt="" width="96">
</p>

# Nitor Brightness Control

<p align="center">
  A <a href="https://solxii.github.io">SOLXII</a> project · <em>Parva sed diuturna</em> · <a href="https://solxii.github.io/nitor-brightness-control/">Website</a>
</p>
<p align="center">
  <a href="https://ko-fi.com/pippo97"><img src="https://ko-fi.com/img/githubbutton_sm.svg" alt="Support me on Ko-fi"></a>
</p>

Nitor is a lightweight, easy-to-use brightness control for external monitors on Windows, filling the gap Windows leaves.
Tiny, portable, no install.

## What it does

It's a single portable `.exe` that sits in the notification area with **one tray icon per monitor**, each showing that monitor's brightness as a number in its own color. **Scroll over an icon** to change that monitor's brightness. Hardware brightness is set over DDC/CI, the same way the monitor's own buttons do it.

- One small native exe: no installer, no runtime, no admin rights, no telemetry. The network is used only for the update check and, in Nitor Plus, the opt-in weather and location search (see [Privacy](#privacy)).
- Brightness only, done well. No overlays or gamma tricks (color temperature is an opt-in Nitor Plus feature).
- Windows 10 (1809+) and Windows 11, x64 and ARM64.
- English and Italian, following the Windows display language.

## What it doesn't do

- Monitors without DDC/CI can't be controlled: Nitor sets the monitor's own brightness, never a software dimming layer (see [Monitors that don't respond](#monitors-that-dont-respond)).
- No macOS or Linux version, and no Windows before 10 (1809).
- No global hotkeys and no time schedule yet: they are planned ([#21](https://github.com/solxii/nitor-brightness-control/issues/21), [#22](https://github.com/solxii/nitor-brightness-control/issues/22)), and the `[hotkeys]` and `[schedule]` sections of `Nitor.ini` are read but not used.
- No automation in Nitor: following the sun, the light sensor and color temperature are in Nitor Plus.
- Color temperature skips displays in HDR, and gamma ramps stop at 4000 K unless you allow a one-time system change (see [Undoing changes](#undoing-changes)).
- The exe isn't code-signed.

## Download

Windows 10 (1809+) and Windows 11. Put the exe in any folder and run it.

| Edition    | Intel or AMD (most PCs) | ARM (Snapdragon) |
|------------|-------------------------|------------------|
| Nitor      | [`Nitor-x64.exe`](https://github.com/solxii/nitor-brightness-control/releases/latest/download/Nitor-x64.exe) | [`Nitor-arm64.exe`](https://github.com/solxii/nitor-brightness-control/releases/latest/download/Nitor-arm64.exe) |
| Nitor Plus | [`NitorPlus-x64.exe`](https://github.com/solxii/nitor-brightness-control/releases/latest/download/NitorPlus-x64.exe) | [`NitorPlus-arm64.exe`](https://github.com/solxii/nitor-brightness-control/releases/latest/download/NitorPlus-arm64.exe) |

The ARM builds run only on ARM PCs (e.g. Surface Pro X, Copilot+ PCs); on an Intel/AMD PC they fail with "This app can't run on your PC". Older versions are on the [Releases](https://github.com/solxii/nitor-brightness-control/releases) page.

Verify your download with the published [SHA-256 checksums](https://github.com/solxii/nitor-brightness-control/releases/latest/download/SHA256SUMS.txt).

Not sure which processor you have? **Settings → System → About → System type**. The binary isn't code-signed, so Windows SmartScreen may warn on first launch ("More info" → "Run anyway").

Windows 11 hides new tray icons in the overflow menu. To keep Nitor's icons visible, drag them onto the taskbar, or turn them on in **Settings → Personalization → Taskbar → Other system tray icons**.

## Editions

- **Nitor** (`Nitor-x64.exe`, `Nitor-arm64.exe`): per-monitor brightness, everything described here.
- **Nitor Plus** (`NitorPlus-x64.exe`, `NitorPlus-arm64.exe`): everything in Nitor plus automation features: automatic brightness and color temperature (see below).

Both editions are free. Plus means more features, not a paid tier: nothing is behind a paywall. Each edition updates itself to the same edition's newer release. Build Plus with `cargo build --release --features plus`.

### Nitor Plus: automatic brightness and color temperature

Set your location (or let Windows provide it) and the day and night brightness in **Settings → Automation**, and Nitor follows the sun: dim at night, bright by day, changing gradually around dawn and dusk, each monitor within its own linked range. If the PC has an ambient light sensor, Nitor can follow the room's light instead. If you change a monitor by hand, automation leaves it alone until the next sunrise or sunset (or for a set number of minutes); **Pause automation for 1 hour** in the tray menu stops it temporarily. Nitor stays idle in between: it sleeps until the next change is due and does nothing else. Optionally (off by default) Nitor can dim the day level a little on cloudy days, using the cloud-cover forecast from Open-Meteo: it sends only your approximate location (rounded to about 10 km), at most every 3 hours; the light sensor, when used, takes precedence. On a laptop, turn off Windows' own "Change brightness automatically when lighting changes" so the two don't compete. 

**Color temperature.** Turn on *Automatic color temperature* in **Settings → Automation** and set a day and a night temperature (2700 to 6500 K); Nitor warms the screen after sunset on the same schedule, waking only when the color has moved by about 100 K. By default it uses a gamma ramp (software), which always works and never touches the monitor. Per monitor you can choose **Hardware** in the Color card to use the monitor's own RGB gains over DDC/CI instead; most monitors apply them only in their User/Custom color mode, and if the monitor ignores the change Nitor notices, puts the gains back and uses Software (Nitor saves the monitor's original values in `Nitor.ini` the first time you use Hardware and puts exactly those back when you return to 6500 K, turn it off, pause, switch method, or exit; your own changes apply immediately, while the automatic schedule writes at most every 5 minutes to spare the monitor's memory; if a write fails, the originals go straight back. **Restore monitor colors** under the Hardware choice writes them back and switches the monitor to Software). The built-in display always uses gamma. Windows limits gamma ramps to 4000 K; going warmer needs *Allow warmer than 4000 K (experimental)*, a one-time registry change that asks for administrator rights (you may need to sign out and in). Only that part, below 4000 K, is experimental. Displays in HDR are skipped. If Windows' own Night Light is on, Nitor shows a hint, since both would tint the screen. **Pause automation for 1 hour** restores neutral color until you resume.

**Color slider in the flyout.** Nitor Plus adds a row under the monitors with a slider from 2700 K (warm; 4000 K unless the experimental warm option is on) to 6500 K (neutral) that shows the current color temperature. With automatic color on, moving it holds the automation off like a manual brightness change (until the next sunrise or sunset, or for the set minutes) and then it resumes; with it off, the slider sets a fixed temperature that Nitor keeps and re-applies at start (6500 K goes back to neutral). While you drag, only the screen's gamma follows; monitors that use DDC/CI get the final value as soon as you let go.

**Location search.** In **Settings → Automation → Location**, type a city name and press Search to pick your place.

See [`docs/SPEC.md` §16](docs/SPEC.md#16-nitor-plus-automation).

## Usage

| Action | Result |
|---|---|
| Mouse wheel over an icon | Brightness ± step (default 5) |
| Two-finger scroll on a touchpad over an icon | Brightness ± step (fingers up = brighter) |
| Shift + wheel | ± 1 |
| Left click | Flyout with one slider per monitor; click a color dot to change that monitor's color |
| Right click | Rescan monitors · Settings · Start with Windows · Control built-in display (laptops) · Exit |

**Link all** (in the flyout footer) adds a master slider that moves every monitor together. Each monitor's slider then shows two small handles: drag them to set the range that monitor follows, so screens with different panels look equally bright.

**Laptops:** the built-in screen is left alone by default. Enable **Control built-in display** in the tray menu to get an icon and slider for it too.

### Command line

```
Nitor.exe [target] b <n | +n | -n> [[target] b ...]
Nitor.exe [target] color <#RRGGBB>
Nitor.exe list | get [target] | rescan | quit

target := alias | name-substring | serial | #index | all | cursor
```

Examples: `Nitor.exe b 50`, `Nitor.exe Dell b +10 LG b 30`, `Nitor.exe all b -20`.

Commands are sent to the running instance; if Nitor isn't running, it starts.

If both editions are installed, **Start with Windows** follows whichever you ran last; Nitor tells you when it switches the entry.

### Settings

**Settings** in the tray menu (or the gear in the flyout) opens a window with everything you can change: start with Windows, language, update checks, tray icon style and wheel step, and per monitor the color, name, badge, whether it shows in the tray, its brightness limits and its position in the tray. Changes apply immediately.

For power users everything is also in `Nitor.ini`, next to the exe when that folder is writable, otherwise in `%APPDATA%\Nitor\`; **Open config file** in the Settings window opens it. It also holds the options without a screen, such as the write interval. Nitor reads it again on **Rescan monitors**. See [`docs/SPEC.md` §10](docs/SPEC.md#10-configuration-and-portability) for all options.

## Updates

Nitor checks GitHub Releases for a newer version at every start and then at most once a day, and tells you with a tray notification (which Windows may hold back during quiet time or Focus). **Check for updates** shows the result in Settings (General: "Up to date", "vX available" with an **Install** button, or the error); without Settings open it uses a notification. Every check is logged in `Nitor.log`. It never installs anything on its own: choose **Update to x.y.z** in the tray menu to download the new exe, verify its SHA-256 checksum, replace itself and restart. The request carries only a `Nitor/<version>` user agent; as with any connection, GitHub also sees your IP address. To turn the automatic check off, untick **Check for updates automatically** in Settings (`check_updates = false` in `Nitor.ini`). If Nitor sits in a protected folder such as Program Files, Windows asks once for administrator permission to replace the exe; Nitor itself keeps running without it. Decline, and the release page opens instead.

## Privacy

Nitor has no telemetry, no tracking and no account.

Network requests it can make:

| When | Where | What is sent | Opt-in? |
|---|---|---|---|
| Update check, at start and then at most once a day | `api.github.com` | Only a `Nitor/<version>` user agent | No, can be turned off in Settings |
| Installing an update you chose | `github.com` (release files) | The same user agent | Only when you click **Update** |
| Cloudy-day dimming (Plus), at most every 3 hours | `api.open-meteo.com` | Your location rounded to about 10 km | Yes, off by default |
| Location search (Plus) | `geocoding-api.open-meteo.com` | The place name you type and the display language | Only when you press **Search** |

As with any connection, the server also sees your IP address. [GitHub](https://docs.github.com/en/site-policy/privacy-policies/github-general-privacy-statement) and [Open-Meteo](https://open-meteo.com/en/terms) explain how they handle it.

Your location, typed in or taken from Windows, is saved in `Nitor.ini` and used on your PC to work out sunrise and sunset. It leaves your PC only as listed above: rounded, if you turn on cloudy-day dimming, or as the place name you search for. The Ko-fi button only opens the page in your browser. For the website, emails and donations, see the [SOLXII privacy page](https://solxii.github.io/privacy.html).

## Undoing changes

- **Brightness and colors:** brightness stays where you last set it, as with the monitor's own buttons. Monitors set to **Hardware** color get their original values back when you return to 6500 K, turn color off, pause, switch method or exit; **Restore monitor colors** does it at any time.
- **Start with Windows:** untick it in the tray menu. It removes the `Nitor` value from `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
- **Warmer than 4000 K (Plus):** this is the only system-wide change. To undo it, run in an administrator prompt (skip this if another app also needs it):

  ```
  reg delete "HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ICM" /v GdiIcmGammaRange /f
  ```

- **Remove Nitor completely:** untick **Start with Windows**, exit Nitor, then delete the exe, `Nitor.ini` and `Nitor.log`. They are next to the exe, or in `%APPDATA%\Nitor\` when that folder wasn't writable.

## Monitors that don't respond

Nitor talks to monitors over DDC/CI. If a monitor doesn't get an icon or shows "–":

- Turn on **DDC/CI** in the monitor's on-screen menu (some models ship with it off).
- Docks, KVM switches, DisplayLink adapters and wireless displays often don't pass DDC/CI. Try a direct cable.
- Game modes, HDR presets and some driver color settings lock brightness; the tooltip says so when that happens.

## Accessibility

Nitor aims to be accessible to everyone. It is inspired by the SOLXII accessibility guidelines, which draw on WCAG 2.2 AA and, for desktop software, the relevant parts of EN 301 549; feedback on what gets in your way is welcome. What has been checked, and what hasn't yet, is in [docs/ACCESSIBILITY.md](docs/ACCESSIBILITY.md).

**What works**

- **Keyboard:** every action can be done without a mouse (table below). The focused control has a visible 2 px ring.
- **Screen readers and voice control:** the flyout, Settings, the map picker and the support popup expose each control through UI Automation with its name, role and value, so Narrator, NVDA and Voice Access can read and use them. Sliders say their value with units ("Brightness, Dell U2720Q, 65 percent"; colour temperature in kelvin). Changes you did not cause, such as an available update or the support reminder, are announced politely. Each tray icon's tooltip says the monitor and its brightness.
- **Map picker:** the location map can be used with the keyboard and is exposed to UI Automation; you can also type a place name instead.
- **Support popup:** it opens without taking the focus, unless a screen reader is running (then it opens focused). Click it, or use a screen reader, and the keyboard works. Its countdown (one minute) pauses while it has focus or the pointer is over it. Everything in it is also in Settings.
- **High contrast:** the flyout, Settings, the support popup and the tray icons use the system colours.
- **Windows text size and scaling:** the flyout, Settings and the support popup follow **Settings → Accessibility → Text size** and display scaling; text wraps instead of being cut off.
- **Command line:** `Nitor.exe b 50` and the other commands above do the same things without the interface.

**Keyboard**

| Where | Keys | Result |
|---|---|---|
| Tray | Win+B, arrows, Enter | Select a Nitor icon and open its flyout |
| Tray | Menu key or Shift+F10 | Open the tray menu |
| Flyout, Settings | Tab, Shift+Tab | Move between controls |
| Sliders | Left/Right or Up/Down | Change by 1 step |
| Sliders | Page Up, Page Down | Change by 10 |
| Sliders | Home, End | Minimum, maximum |
| Buttons, switches, choices | Space or Enter | Activate |
| Flyout, Settings, map picker | Esc | Close |
| Support popup | Tab, Shift+Tab | Check box, "Not now", "Support on Ko-fi" |
| Support popup | Enter or Space | Activate the focused control |
| Support popup | Esc | "Not now" |

**Known limitations**

- Which checks have been done with screen readers and other tools on real hardware is in [docs/ACCESSIBILITY.md](docs/ACCESSIBILITY.md).
- The colour picker has no custom-colour dialog; type a hex value (`#RRGGBB`) instead.
- English and Italian only; the interface and the accessible names follow the Windows language. More languages are welcome if volunteers translate them.
- The command line prints in English only.
- The Ko-fi button opens a web page, which is outside Nitor's control.

Found something that doesn't work with your setup? Please [open an issue](https://github.com/solxii/nitor-brightness-control/issues) or write to solxii.mission@proton.me.

## Building from source

Requires Rust (stable) with the MSVC toolchain on Windows:

```
cargo build --release
```

The platform-independent logic (CLI grammar, config, colors, write throttling) builds and tests on any OS with `cargo test`.

Dependencies:

- [`windows`](https://crates.io/crates/windows), [`windows-core`](https://crates.io/crates/windows-core), [`windows-numerics`](https://crates.io/crates/windows-numerics): Microsoft's bindings to the Windows API, the only way Nitor talks to the system.
- [`winresource`](https://crates.io/crates/winresource) (build only): embeds the icon, manifest and version info in the exe.

## Releasing

Bump `version` in `Cargo.toml` and merge to `main`: CI publishes `vX.Y.Z` automatically when that release doesn't exist yet (a matching pushed tag, or **Run workflow** with **release** ticked, also work). CI builds both exes and publishes them with `SHA256SUMS.txt`; running copies of Nitor pick the new version up through their update check.

## Contributing

Issues and pull requests are welcome. Contributions are reviewed against the [SOLXII principles](https://solxii.github.io/principles.html). How Nitor works is described in [`docs/SPEC.md`](docs/SPEC.md).

## Support

Nitor is free and open source. If it's useful to you, you can support me and this project on Ko-fi; it is entirely optional. Nitor shows a small, occasional reminder about this, which you can turn off in Settings (`support_reminders = false`).

[![Support me on Ko-fi](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/pippo97)

## License

Nitor is free software, released under the [GNU General Public License v3.0 or later](LICENSE). It is inspired by ClickMonitorDDC, [Twinkle Tray](https://github.com/xanderfrangos/twinkle-tray) and [Monitorian](https://github.com/emoacht/Monitorian), but shares no code with them.

---

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="site/assets/wordmark-dark.svg">
    <img src="site/assets/wordmark-light.svg" alt="SOLXII" width="300">
  </picture>
</p>
