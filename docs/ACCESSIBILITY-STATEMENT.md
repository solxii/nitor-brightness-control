# Accessibility statement: Nitor

## Scope

This statement covers Nitor and Nitor Plus version 0.6.0 on Windows 10 (1809 and later) and Windows 11, x64 and ARM64, and its website <https://solxii.github.io/nitor-brightness-control/>.

## Inspired by

We want Nitor to be accessible to everyone. It is inspired by the [SOLXII accessibility guidelines](https://solxii.github.io/principles), which draw on WCAG 2.2 level AA and, for desktop software, the relevant parts of EN 301 549 v3.2.1 (assistive technology, user preferences, documentation).

## Where we are

Close, but not there yet. The gaps below are known and planned; the main one is that the app has been checked by code review and automated checks, not yet with screen readers on real hardware.

## What works

- **Keyboard:** every action can be done without a mouse. Tray icons and menu: Win+B, arrows, Enter, the menu key. Flyout, Settings and map picker: Tab and Shift+Tab, arrows for sliders and choices (Page Up/Down and Home/End for larger steps), Space or Enter to activate, Esc to close. The support popup: Tab and Shift+Tab between its three controls, Enter or Space to activate, Esc for "Not now". The focused control has a visible 2 px ring.
- **Screen readers and voice control:** the flyout, Settings, the map picker and the support popup expose every control through UI Automation with a name, a role and its state or value. Names start with the visible label, so voice commands match what is on screen. Sliders say their value with units. Changes the user did not cause (an available update, the support reminder) are announced politely. The support popup opens without taking focus, except while a screen reader is running; then it opens focused.
- **High contrast and colours:** in Windows high contrast mode the interface and the tray icons use the system colours. No information is given by colour alone. The "Not now" button has a boundary of at least 3:1 contrast.
- **Text size and scaling:** the flyout, Settings and the support popup follow display scaling and the Windows text size setting (up to 225%). Text wraps; nothing is cut off.
- **Motion and time limits:** animations follow the Windows "Show animations" setting. The only timer is the support popup, which closes after a minute; it pauses while it has focus or the pointer is over it, and everything in it is also in Settings.
- **Language:** English and Italian, following the Windows language. Accessible names and error messages are translated, and errors say what happened and what to do next.
- **Command line:** every brightness action is also available from the command line.
- **Website:** skip link, headings in order, real table headers, usable at 320 px width and 400% zoom, no third-party requests.

## Known gaps and plan

| Gap | Who it affects | Workaround | Plan |
|-----|----------------|------------|------|
| Not yet tested with Narrator, NVDA or Voice Access on real hardware, or with Accessibility Insights | Screen reader and voice control users | None needed if it works; please report problems | Test before the next release and fix what turns up |
| The colour picker has no custom-colour dialog | Users who want an exact colour | Type a hex value (`#RRGGBB`) in the field | No plan to add a dialog |
| English and Italian only | Users of other languages | None | Add languages when volunteers translate them |
| The command line prints in English only | Users who run it in another language | The interface itself is translated | Translate it with the interface |
| The Ko-fi button opens a web page outside Nitor | Anyone | Everything else works without it | None; it is optional |

## How we checked

- **Date:** 2026-12-08, version 0.6.0
- **Method:** code review against the guidelines; automated checks (unit tests of the contrast calculations, linting of the code and the website markup).
- **Still missing:** manual tests with Narrator, NVDA, Voice Access, Windows high contrast themes, 200% display scaling and 200% text size, and Accessibility Insights for Windows, on real hardware.

## Feedback

Found something that doesn't work for you? Open an issue at <https://github.com/solxii/nitor-brightness-control/issues> or write to solxii.mission@proton.me. We reply within 7 days and track every report until it is fixed or explained.

*Last updated: 2026-12-08*
