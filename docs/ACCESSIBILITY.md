# Accessibility notes: Nitor

These are working notes on how Nitor meets the [SOLXII accessibility guidelines](https://solxii.github.io/principles.html), and on what hasn't been checked yet. Problems to fix are tracked as [issues](https://github.com/solxii/nitor-brightness-control/issues). The README's "Accessibility" section is the user-facing summary, and the implementation is in the SPEC under "Accessibility".

## What is in place

- **Keyboard:** every action works without a mouse.
  - Tray icons and menu: Win+B, the arrows, Enter and the menu key.
  - Flyout, Settings and map picker: Tab and Shift+Tab move between controls. The arrows change sliders and choices, with Page Up/Down and Home/End for larger steps. Space or Enter activates, and Esc closes.
  - Support popup: Tab and Shift+Tab move between its three controls, Enter or Space activates, and Esc is "Not now".
  - The focused control has a visible 2 px ring.
- **Screen readers and voice control:** the flyout, Settings, the map picker and the support popup expose every control through UI Automation, with a name, a role and its state or value.
  - Names start with the visible label, so voice commands match what is on screen.
  - Sliders say their value with units.
  - Changes the user did not cause, such as an available update or the support reminder, are announced politely.
  - The support popup opens without taking focus, except while a screen reader is running; then it opens focused.
- **High contrast and colours:** in Windows high contrast the interface and the tray icons use the system colours. No information is given by colour alone. Text and control boundaries meet the WCAG contrast ratios; the calculations are unit-tested.
- **Text size and scaling:** the flyout, Settings and the support popup follow display scaling and the Windows text size setting, up to 225%. Text wraps and nothing is cut off.
- **Motion and time limits:**
  - Animations follow the Windows "Show animations" setting.
  - The only timer is the support popup's one-minute auto-close. It pauses while the popup has focus or the pointer is over it, and everything in the popup is also in Settings.
- **Language:** English and Italian, following the Windows language. Accessible names and error messages are translated, and errors say what to do next.
- **Command line:** every brightness action is also available from the command line.
- **Website:**
  - A skip link, headings in order and real table headers.
  - Usable at 320 px width and 400% zoom.
  - No third-party requests.

## How it has been checked

- Version 0.6.0 was checked by code review against the guidelines.
- Automated checks: unit tests of the contrast calculations, and linting of the code and the website markup.

## Not checked yet

These need tools or hardware we don't have at hand. Do them when someone can, and open an issue for anything that turns up.

- Keyboard only on real hardware: every task, including the support popup.
- Narrator and NVDA: every control announced with its name, role and value.
- Voice Access: controls reachable by their visible names, without "show numbers".
- High contrast (at least the Aquatic and Desert themes): everything visible and usable, tray icons included.
- Display scaling at 200% and Windows text size at 200%: nothing clipped or overlapping.
- Accessibility Insights for Windows (FastPass and the tab-stops check) on the flyout and Settings.
- The website with a browser checker at 320 px and 400% zoom.

## Known limitations

- The colour picker has no custom-colour dialog; you type a hex value (`#RRGGBB`) instead.
- The interface is in English and Italian only.
- The command line prints in English only.
- The Ko-fi button opens a web page outside Nitor.
