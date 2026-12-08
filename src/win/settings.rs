//! The Settings window (spec §10): a normal top-level window drawn like Windows 11 Settings.
//! Grouped cards with label-left/control-right rows, Mica backdrop, light/dark theme,
//! Direct2D controls, and native EDIT children for text input.
//!
//! Layout of this file:
//! - public API: `Snapshot` in, `Action` out.
//! - geometry: `State::layout` builds one list of `Node`s in content coordinates; painting
//!   and hit-testing both read it, and so does the placement of the EDIT children.
//! - `State`: the thread-local state and its input methods.
//! - painting, EDIT children, window procedure.
//! - Nitor Plus: `automation` (the Automation and Location sections, place search) and
//!   `mappick` (the offline map popup) are child modules, so they share this file's
//!   private building blocks.
//!
//! Re-entrancy: `open`/`update` run while the app is borrowed, so they never call
//! `on_action`. The window procedure releases the state borrow before it emits an action,
//! because the app's handler calls back into `update`.

use super::icon::{color_f, has_family};
use super::theme::{self, Theme};
use super::uia;
use super::util;
use crate::color::{PALETTE, Rgb, ensure_contrast, mix, text_on, ui};
use crate::config::{Config, MonitorSettings, TrayStyle};
#[cfg(feature = "plus")]
use crate::config::{LocationSource, OverrideMode};
#[cfg(feature = "plus")]
use crate::i18n::PlusKey;
use crate::i18n::{Key, Lang, tr, tr_with};
use crate::update;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::OnceLock;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dwm::{
    DWMSBT_MAINWINDOW, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_UNKNOWN;
use windows::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, CreateSolidBrush, DEFAULT_CHARSET,
    DeleteObject, GetMonitorInfoW, HBRUSH, HDC, HFONT, HGDIOBJ, InvalidateRect,
    MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, OUT_DEFAULT_PRECIS, SetBkColor,
    SetTextColor, ValidateRect,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{MARGINS, SetWindowTheme};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, GetKeyState, ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT,
    TrackMouseEvent, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RETURN,
    VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, EN_KILLFOCUS, EN_SETFOCUS, ES_AUTOHSCROLL,
    GetClientRect, GetCursorPos, GetParent, GetWindowTextW, IDC_ARROW, IsIconic, LWA_ALPHA,
    LoadCursorW, RegisterClassExW, SW_HIDE, SW_RESTORE, SW_SHOW, SWP_NOACTIVATE, SWP_NOZORDER,
    SWP_SHOWWINDOW, SendMessageW, SetForegroundWindow, SetLayeredWindowAttributes, SetWindowPos,
    SetWindowTextW, ShowWindow, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CAPTURECHANGED, WM_CHAR,
    WM_CLOSE, WM_COMMAND, WM_CTLCOLOREDIT, WM_CTLCOLORSTATIC, WM_DESTROY, WM_DPICHANGED,
    WM_ERASEBKGND, WM_GETOBJECT, WM_KEYDOWN, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCDESTROY, WM_PAINT, WM_SETFOCUS, WM_SETFONT, WM_SETTINGCHANGE,
    WM_SIZE, WM_SYSCOLORCHANGE, WM_THEMECHANGED, WM_TIMER, WNDCLASSEXW, WS_CAPTION, WS_CHILD,
    WS_CLIPCHILDREN, WS_EX_LAYERED, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU,
};
use windows::core::{HRESULT, HSTRING, PCWSTR, w};
use windows_numerics::{Matrix3x2, Vector2};

mod access;
#[cfg(feature = "plus")]
mod automation;
#[cfg(feature = "plus")]
mod mappick;
mod scrollbar;

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/// How the app currently sees one monitor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MonitorState {
    Active,
    Unresponsive,
    ReadOnly,
    NotControllable,
    /// Built-in panel while "Control built-in display" is off.
    BuiltInOff,
    Hidden,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MonitorInfo {
    pub id: String,
    pub friendly: String,
    pub color: Rgb,
    pub state: MonitorState,
    /// Built-in (laptop) panel.
    pub internal: bool,
    /// Plus: how its color temperature is set (`None` until decided or while off).
    #[cfg(feature = "plus")]
    pub color_method: Option<crate::auto::color::Method>,
    /// Plus: its video gains did not work this session (it uses gamma).
    #[cfg(feature = "plus")]
    pub color_unsupported: bool,
    /// Plus: HDR / advanced color is on (no color change possible).
    #[cfg(feature = "plus")]
    pub hdr: bool,
}

/// Where the update check stands, shown in the General card.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum UpdateStatus {
    #[default]
    Idle,
    Checking,
    /// Running version.
    UpToDate(String),
    /// Newer version found.
    Available(String),
    Failed(String),
}

/// Everything the window shows: the config plus what only the app knows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub config: Config,
    pub lang: Lang,
    pub update: UpdateStatus,
    /// The config file in use (`Nitor.log` is next to it).
    pub config_path: String,
    pub log_path: String,
    /// Known monitors in tray order.
    pub monitors: Vec<MonitorInfo>,
    /// Plus: this PC has an ambient light sensor.
    #[cfg(feature = "plus")]
    pub sensor_available: bool,
    /// Plus: Windows' own adaptive brightness is on and the built-in display is automated.
    #[cfg(feature = "plus")]
    pub adaptive_conflict: bool,
    /// Plus: Windows accepts gamma ramps warmer than 4000 K (`GdiIcmGammaRange` is set).
    #[cfg(feature = "plus")]
    pub warm_range_ok: bool,
    /// Plus: Windows Night Light is on while color automation is.
    #[cfg(feature = "plus")]
    pub night_light: bool,
    /// Plus: outcome of the last weather fetch.
    #[cfg(feature = "plus")]
    pub weather_status: crate::auto::weather::Status,
}

/// A change to one monitor's settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MonitorEdit {
    Color(Rgb),
    Alias(Option<String>),
    Badge(Option<char>),
    Shown(bool),
    /// Brightness limits `(min, max)`.
    Limits(u8, u8),
    /// Plus: how its color temperature is set.
    #[cfg(feature = "plus")]
    ColorMethod(crate::config::ColorMethodPref),
    /// Plus: write the monitor's original gains back and use Software color.
    #[cfg(feature = "plus")]
    RestoreColors,
    MoveUp,
    MoveDown,
}

/// Plus: a change to the `[auto]` settings.
#[cfg(feature = "plus")]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AutoEdit {
    Enabled(bool),
    /// Day and night levels, 0..=100.
    Day(u8),
    Night(u8),
    UseSensor(bool),
    Weather(bool),
    ColorEnabled(bool),
    /// Day and night temperature in kelvin.
    DayKelvin(u32),
    NightKelvin(u32),
    /// "Allow warmer than 4000 K (experimental)".
    Warm(bool),
    /// Enable the extended gamma range in the registry (asks for administrator rights).
    WarmRange,
    Override(OverrideMode),
    Source(LocationSource),
    /// A typed coordinate, already validated.
    Latitude(f64),
    Longitude(f64),
    /// A chosen place (search result or map point): both coordinates, source manual.
    Place(f64, f64),
}

/// What the user asked for; delivered through the function given to [`init`].
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Autostart(bool),
    /// `None`: follow Windows.
    Language(Option<Lang>),
    InternalDisplay(bool),
    CheckUpdates(bool),
    CheckNow,
    Install,
    TrayStyle(TrayStyle),
    WheelStep(u8),
    RefreshOnOpen(bool),
    WriteInterval(u32),
    OpenConfig,
    OpenLog,
    SupportReminders(bool),
    /// A monitor, by stable ID.
    Monitor(String, MonitorEdit),
    #[cfg(feature = "plus")]
    Auto(AutoEdit),
}

static ON_ACTION: OnceLock<fn(Action)> = OnceLock::new();

const CLASS: PCWSTR = w!("NitorSettings");

/// Register the window class. Once, on the UI thread.
pub fn init(on_action: fn(Action)) {
    let _ = ON_ACTION.set(on_action);
    // SAFETY: plain class registration with a static class name.
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else {
            return;
        };
        let hinst = HINSTANCE(module.0);
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: super::util::app_icon(false),
            hIconSm: super::util::app_icon(true),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassExW(&wc);
    }
}

/// Show the window (or bring the open one to the front).
pub fn open(snap: Snapshot) {
    let existing = with_state(|st| {
        st.set_snapshot(snap.clone());
        st.hwnd
    });
    let Some(hwnd) = existing.or_else(|| create(snap)) else {
        return;
    };
    invalidate(hwnd);
    // SAFETY: plain window calls on our own window; the state borrow is released.
    unsafe {
        let cmd = if IsIconic(hwnd).as_bool() {
            SW_RESTORE
        } else {
            SW_SHOW
        };
        let _ = ShowWindow(hwnd, cmd);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
    }
}

/// New config/monitor data while open. Never emits an action.
pub fn update(snap: Snapshot) {
    let result = with_state(|st| {
        let before = st.snap.update.clone();
        let changed = st.set_snapshot(snap);
        (st.hwnd, changed, st.update_result_text(&before))
    });
    if let Some((hwnd, true, said)) = result {
        invalidate(hwnd);
        // The status line changed under the user's hands: say what it now says.
        if let Some(text) = said {
            uia::announce(hwnd, &access::UIA, &text);
        }
    }
}

pub fn is_open() -> bool {
    with_state(|_| ()).is_some()
}

// ---------------------------------------------------------------------------
// Metrics (DIP at 100%)
// ---------------------------------------------------------------------------

/// Client size of the window.
const WIDTH: f32 = 560.0;
const HEIGHT: f32 = 640.0;
const MARGIN: f32 = 24.0;
const PAD: f32 = 16.0;
const TOP: f32 = 8.0;
const HEAD_H: f32 = 36.0;
const ROW_H: f32 = 52.0;
/// Vertical padding of a row, and the gap between a row's text and its controls.
const VPAD: f32 = 10.0;
const GAP: f32 = 12.0;
/// Narrowest a row's text may get beside its controls before they move below it.
const LABEL_MIN: f32 = 110.0;
const MON_ROW_H: f32 = 64.0;
const PALETTE_ROW_H: f32 = 48.0;
const SECTION_GAP: f32 = 8.0;
const CARD_GAP: f32 = 8.0;
const BOTTOM: f32 = 16.0;
const FIELD_H: f32 = 32.0;
const SWITCH_W: f32 = 40.0;
const SWITCH_H: f32 = 20.0;
const SEG_H: f32 = 32.0;
const BTN: f32 = 32.0;
const SLIDER_H: f32 = 28.0;
const THUMB_R: f32 = 9.0;
const TRACK_H: f32 = 4.0;
const SWATCH_R: f32 = 10.0;
const SWATCH_STEP: f32 = 30.0;
const MON_DOT_R: f32 = 11.0;
const EDIT_H: f32 = 20.0;
const EDIT_PAD: f32 = 8.0;
const RADIUS: f32 = 4.0;
/// Scroll distance of one wheel notch.
const NOTCH: f32 = 56.0;

const INTERVAL_MIN: u32 = 20;
const INTERVAL_MAX: u32 = 500;
const INTERVAL_STEP: u32 = 10;
const WHEEL_STEPS: [u8; 4] = [1, 2, 5, 10];
const LANGS: [Option<Lang>; 3] = [None, Some(Lang::En), Some(Lang::It)];
const STYLES: [TrayStyle; 2] = [TrayStyle::Text, TrayStyle::Pill];

/// `WM_MOUSELEAVE` (not exposed by the bindings).
const WM_MOUSELEAVE: u32 = 0x02A3;
/// An EDIT asks its parent to restore the model text (Esc); `lparam` is the EDIT.
const WM_REVERT: u32 = WM_APP + 1;
/// From an EDIT: Tab (wparam 1: with Shift) to the next or previous control.
const WM_TAB_ON: u32 = WM_APP + 3;
const EDIT_SUBCLASS: usize = 1;
/// A place search finished (Plus).
#[cfg(feature = "plus")]
const WM_SEARCH_DONE: u32 = WM_APP + 2;
/// `D2DERR_RECREATE_TARGET`: the render target must be recreated.
const D2DERR_RECREATE_TARGET: HRESULT = HRESULT(0x8899000Cu32 as i32);

#[derive(Clone, Copy, Default)]
struct Rect {
    l: f32,
    t: f32,
    r: f32,
    b: f32,
}

impl Rect {
    fn new(l: f32, t: f32, r: f32, b: f32) -> Rect {
        Rect { l, t, r, b }
    }
    fn centered(cx: f32, cy: f32, w: f32, h: f32) -> Rect {
        Rect::new(cx - w / 2.0, cy - h / 2.0, cx + w / 2.0, cy + h / 2.0)
    }
    fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.l && x < self.r && y >= self.t && y < self.b
    }
    fn cx(&self) -> f32 {
        (self.l + self.r) / 2.0
    }
    fn cy(&self) -> f32 {
        (self.t + self.b) / 2.0
    }
    fn inset(&self, d: f32) -> Rect {
        Rect::new(self.l + d, self.t + d, self.r - d, self.b - d)
    }
    fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.l,
            top: self.t,
            right: self.r,
            bottom: self.b,
        }
    }
}

// ---------------------------------------------------------------------------
// Controls and layout
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Toggle {
    Autostart,
    Internal,
    Updates,
    RefreshOnOpen,
    SupportReminders,
    /// "Show in tray" of monitor `i`.
    Shown(usize),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Choice {
    Language,
    TrayStyle,
    WheelStep,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Slide {
    Interval,
    /// Brightness limits of monitor `i`.
    Range(usize),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Btn {
    CheckNow,
    Install,
    OpenConfig,
    OpenLog,
    Kofi,
    /// The color dot of monitor `i`: opens its palette.
    Color(usize),
    Up(usize),
    Down(usize),
}

/// Everything clickable.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Ctl {
    Toggle(Toggle),
    /// Option `k` of a segmented choice.
    Choice(Choice, usize),
    Slider(Slide),
    Button(Btn),
    /// Palette swatch `k` of monitor `i`.
    Swatch(usize, usize),
    #[cfg(feature = "plus")]
    Auto(automation::AutoCtl),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Alias,
    Badge,
    Hex,
    /// Plus: global fields (their `Edit` has no monitor).
    #[cfg(feature = "plus")]
    Lat,
    #[cfg(feature = "plus")]
    Lon,
    #[cfg(feature = "plus")]
    Search,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Handle {
    Min,
    Max,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Drag {
    Interval,
    Handle(usize, Handle),
    #[cfg(feature = "plus")]
    Level(automation::AutoCtl),
}

enum Node {
    Heading(Key, Rect),
    Card(Rect),
    Separator(Rect),
    /// A row's text: `rect` is the text block (title of height `th`, then the hint),
    /// `band` the top and bottom of the whole row (to match controls to their labels).
    Label {
        title: String,
        sub: Option<String>,
        rect: Rect,
        th: f32,
        band: (f32, f32),
        dim: bool,
    },
    /// Background of a segmented choice.
    Group(Rect),
    /// Box behind a native EDIT.
    Field {
        rect: Rect,
        mon: usize,
        kind: Kind,
    },
    /// Right-aligned value text.
    Value(String, Rect),
    /// Wrapped caption text spanning a row.
    #[cfg(feature = "plus")]
    Note(String, Rect),
    Ctl(Ctl, Rect),
}

struct Layout {
    nodes: Vec<Node>,
    /// Content height in device pixels.
    height: f32,
}

impl Layout {
    fn rect_of(&self, ctl: Ctl) -> Option<Rect> {
        self.nodes.iter().find_map(|n| match n {
            Node::Ctl(c, r) if *c == ctl => Some(*r),
            _ => None,
        })
    }

    fn hit(&self, x: f32, y: f32) -> Option<Ctl> {
        self.nodes.iter().find_map(|n| match n {
            Node::Ctl(c, r) if r.contains(x, y) => Some(*c),
            _ => None,
        })
    }

    fn field(&self, mon: usize, kind: Kind) -> Option<Rect> {
        self.nodes.iter().find_map(|n| match n {
            Node::Field {
                rect,
                mon: m,
                kind: k,
            } if *m == mon && *k == kind => Some(*rect),
            _ => None,
        })
    }
}

/// Appends rows to a layout, top to bottom, in device pixels. Text is measured, so rows
/// grow with the Windows text size and wrap long text instead of clipping it.
struct Builder<'a> {
    st: &'a State,
    s: f32,
    /// Windows' text size (1.0 to 2.25): scales controls that hold text.
    ts: f32,
    y: f32,
    nodes: Vec<Node>,
    /// Index in `nodes` where the open card's background goes, and the card's top.
    card: (usize, f32),
    first_row: bool,
}

impl<'a> Builder<'a> {
    fn new(st: &'a State) -> Builder<'a> {
        let s = st.scale();
        Builder {
            st,
            s,
            ts: st.ts,
            y: TOP * s,
            nodes: Vec::new(),
            card: (0, 0.0),
            first_row: true,
        }
    }

    fn d(&self, v: f32) -> f32 {
        v * self.s
    }

    /// Height of a control that holds text (button, segment, field).
    fn tall(&self, v: f32) -> f32 {
        v * self.s * self.ts
    }

    /// Width available to a row's content.
    fn avail(&self) -> f32 {
        self.d(WIDTH - 2.0 * MARGIN - 2.0 * PAD)
    }

    fn heading(&mut self, key: Key) {
        let w = self.d(WIDTH - 2.0 * MARGIN);
        let text = tr(self.st.lang(), key);
        let h = self
            .d(HEAD_H)
            .max(self.st.text_h(Face::Semi, text, w) + self.d(12.0));
        let r = Rect::new(self.d(MARGIN), self.y, self.d(WIDTH - MARGIN), self.y + h);
        self.nodes.push(Node::Heading(key, r));
        self.y = r.b;
    }

    fn begin_card(&mut self) {
        self.card = (self.nodes.len(), self.y);
        self.first_row = true;
    }

    fn end_card(&mut self, gap: f32) {
        let (at, top) = self.card;
        let r = Rect::new(self.d(MARGIN), top, self.d(WIDTH - MARGIN), self.y);
        self.nodes.insert(at, Node::Card(r));
        self.y += self.d(gap);
    }

    /// The next row of the open card, `h` pixels tall.
    fn row(&mut self, h: f32) -> Rect {
        let top = self.y;
        let (l, r) = (self.d(MARGIN), self.d(WIDTH - MARGIN));
        if !self.first_row {
            let sep = Rect::new(l + self.d(PAD), top, r - self.d(PAD), top + 1.0);
            self.nodes.push(Node::Separator(sep));
        }
        self.first_row = false;
        self.y += h;
        Rect::new(l, top, r, self.y)
    }

    /// Where controls start, from the right.
    fn edge(&self, row: Rect) -> f32 {
        row.r - self.d(PAD)
    }

    fn left(&self, row: Rect) -> f32 {
        row.l + self.d(PAD)
    }

    /// A `w`×`h` pixel box ending at `right`, centered vertically in `row`.
    fn slot(&self, row: Rect, right: f32, w: f32, h: f32) -> Rect {
        Rect::new(right - w, row.cy() - h / 2.0, right, row.cy() + h / 2.0)
    }

    fn ctl(&mut self, c: Ctl, r: Rect) {
        self.nodes.push(Node::Ctl(c, r));
    }

    /// Heights of a row's title and hint, wrapped to `w`.
    fn text_heights(&self, title: &str, sub: Option<&str>, w: f32) -> (f32, f32) {
        let th = self.st.text_h(Face::Body, title, w);
        (th, sub.map_or(0.0, |t| self.st.text_h(Face::Caption, t, w)))
    }

    /// Put a row's text block with its top left at `(x, top)`.
    fn put_label(&mut self, row: Rect, at: (f32, f32), w: f32, texts: (String, Option<String>)) {
        let (title, sub) = texts;
        let (th, sh) = self.text_heights(&title, sub.as_deref(), w);
        self.nodes.push(Node::Label {
            title,
            sub,
            rect: Rect::new(at.0, at.1, at.0 + w, at.1 + th + sh),
            th,
            band: (row.t, row.b),
            dim: false,
        });
    }

    /// A row of text only (at least `ROW_H` tall).
    fn text_row(&mut self, title: String) {
        let w = self.avail();
        let (th, _) = self.text_heights(&title, None, w);
        let row = self.row(self.d(ROW_H).max(th + 2.0 * self.d(VPAD)));
        self.put_label(row, (self.left(row), row.cy() - th / 2.0), w, (title, None));
    }

    /// A row with its title (and hint) at the left and a `cw`×`ch` cluster of controls at
    /// the right; returns the cluster. The cluster may shrink to `cw_min`; when the text
    /// would still get too narrow, the cluster moves below it.
    fn side_row(&mut self, title: String, sub: Option<String>, size: (f32, f32, f32)) -> Rect {
        let (cw, cw_min, ch) = size;
        let (gap, vp) = (self.d(GAP), self.d(VPAD));
        let avail = self.avail();
        let need = self.d(LABEL_MIN).max(0.3 * avail);
        let mut cw = cw.min(avail);
        if avail - cw - gap < need && cw_min < cw {
            cw = (avail - gap - need).max(cw_min);
        }
        let stacked = avail - cw - gap < need;
        let lw = if stacked { avail } else { avail - cw - gap };
        let (th, sh) = self.text_heights(&title, sub.as_deref(), lw);
        let text_h = th + sh;
        let h = if stacked {
            vp * 2.0 + text_h + self.d(8.0) + ch
        } else {
            vp * 2.0 + text_h.max(ch)
        };
        let row = self.row(h.max(self.d(ROW_H)));
        let right = self.edge(row);
        let (top, cluster) = if stacked {
            let c = Rect::new(right - cw, row.b - vp - ch, right, row.b - vp);
            (row.t + vp, c)
        } else {
            (row.cy() - text_h / 2.0, self.slot(row, right, cw, ch))
        };
        self.put_label(row, (self.left(row), top), lw, (title, sub));
        cluster
    }

    /// A row with a control cluster and no text.
    #[cfg(feature = "plus")]
    fn bare_row(&mut self, cw: f32, ch: f32) -> Rect {
        let row = self.row(self.d(ROW_H).max(ch + 2.0 * self.d(VPAD)));
        self.slot(row, self.edge(row), cw, ch)
    }

    fn toggle_row(&mut self, t: Toggle, title: String, sub: Option<String>) {
        self.switch_row(Ctl::Toggle(t), title, sub);
    }

    fn switch_row(&mut self, ctl: Ctl, title: String, sub: Option<String>) {
        let (w, h) = (self.d(SWITCH_W), self.d(SWITCH_H));
        let c = self.side_row(title, sub, (w, w, h));
        self.ctl(ctl, c);
    }

    /// A segmented choice: each option is as wide as the widest label (at least `min_w`
    /// DIP); the group never gets wider than the row.
    fn seg_row(&mut self, title: String, items: Vec<(Ctl, String)>, min_w: f32) {
        let n = items.len().max(1) as f32;
        let pad = self.d(20.0);
        let w = items
            .iter()
            .map(|(_, t)| self.st.text_w(Face::Mid, t) + pad)
            .fold(self.d(min_w), f32::max)
            .min(self.avail() / n);
        let g = self.side_row(title, None, (w * n, w * n, self.tall(SEG_H)));
        self.nodes.push(Node::Group(g));
        for (k, (c, _)) in items.into_iter().enumerate() {
            let l = g.l + w * k as f32;
            self.ctl(c, Rect::new(l, g.t, l + w, g.b));
        }
    }

    fn choice_row(&mut self, choice: Choice, n: usize, min_w: f32, title: String) {
        let items = (0..n)
            .map(|k| (Ctl::Choice(choice, k), self.st.choice_label(choice, k)))
            .collect();
        self.seg_row(title, items, min_w);
    }

    /// A text button of at least `min_w` DIP, with its row title.
    fn button_row(&mut self, c: Ctl, label: &str, min_w: f32, title: String, sub: Option<String>) {
        let w = self
            .d(min_w)
            .max(self.st.text_w(Face::Mid, label) + self.d(24.0));
        let r = self.side_row(title, sub, (w, w, self.tall(BTN)));
        self.ctl(c, r);
    }

    /// A text button alone on its row, right-aligned (a note above explains it).
    #[cfg(feature = "plus")]
    fn bare_button_row(&mut self, c: Ctl, label: &str) {
        let w = self.st.text_w(Face::Mid, label) + self.d(28.0);
        let r = self.bare_row(w, self.tall(BTN));
        self.ctl(c, r);
    }

    /// Title, slider and value; `sample` is the widest value, so the slider never moves.
    fn slider_row(&mut self, c: Ctl, title: String, value: String, sample: &str) {
        let (gap, vw) = (self.d(8.0), self.st.text_w(Face::Value, sample));
        let ch = self
            .d(SLIDER_H)
            .max(self.st.text_h(Face::Value, sample, vw));
        let size = (self.d(200.0) + gap + vw, self.d(110.0) + gap + vw, ch);
        let cl = self.side_row(title, None, size);
        let value_box = Rect::new(cl.r - vw, cl.t, cl.r, cl.b);
        self.nodes.push(Node::Value(value, value_box));
        self.ctl(c, Rect::new(cl.l, cl.t, value_box.l - gap, cl.b));
    }

    /// Title and a value on the right (wrapped when long).
    #[cfg(feature = "plus")]
    fn value_row(&mut self, title: String, text: String) {
        let w = (self.st.text_w(Face::Value, &text)).min(0.55 * self.avail());
        let h = self.st.text_h(Face::Value, &text, w);
        let cl = self.side_row(title, None, (w, w, h));
        self.nodes.push(Node::Value(text, cl));
    }

    /// A text field of about `w` DIP (wider with larger text, never past half the row).
    fn field_row(&mut self, f: (usize, Kind), w: f32, title: String, sub: Option<String>) {
        let fw = self.tall(w).min(0.55 * self.avail());
        let rect = self.side_row(title, sub, (fw, fw, self.tall(FIELD_H)));
        self.nodes.push(Node::Field {
            rect,
            mon: f.0,
            kind: f.1,
        });
    }

    /// A caption spanning the card, as tall as its text.
    #[cfg(feature = "plus")]
    fn note_row(&mut self, text: String) {
        let w = self.avail();
        let h = self.st.text_h(Face::Caption, &text, w);
        let row = self.row(h + 2.0 * self.d(6.0));
        let rect = Rect::new(
            self.left(row),
            row.t + self.d(6.0),
            self.edge(row),
            row.b - self.d(6.0),
        );
        self.nodes.push(Node::Note(text, rect));
    }

    /// A full-width clickable row of `text` (at least `min_h` DIP tall).
    #[cfg(feature = "plus")]
    fn pick_row(&mut self, c: Ctl, text: &str, min_h: f32) {
        let h = self.st.text_h(Face::Body, text, self.avail());
        let row = self.row(self.d(min_h).max(h + 2.0 * self.d(VPAD)));
        self.ctl(c, row);
    }
}

// ---------------------------------------------------------------------------
// Colors
// ---------------------------------------------------------------------------

struct Pal {
    /// Window background when there is no Mica.
    page: Rgb,
    /// Card fill and its opacity (translucent over Mica).
    card: (Rgb, f32),
    text: Rgb,
    /// Fill of text fields (also the EDIT background: opaque).
    field: Rgb,
    thumb: Rgb,
    /// Outline of the cards.
    edge: (Rgb, f32),
    /// High contrast is on: everything is opaque system colors.
    hc: bool,
    /// Opaque boundary of buttons, segmented groups, switches and the slider track, and
    /// of text fields (WCAG 1.4.11: 3:1 against the surface).
    ctl: Rgb,
    field_edge: Rgb,
    /// Resting fill, hover fill and text of buttons and segments, and the text on a
    /// hovered one.
    btn_face: (Rgb, f32),
    hot: (Rgb, f32),
    btn_text: Rgb,
    hot_text: Rgb,
    sep: (Rgb, f32),
    /// Disabled text in high contrast.
    gray: Rgb,
    /// What the card looks like, as one opaque color: monitor colors must show on it.
    surface: Rgb,
}

impl Pal {
    /// Opacity for secondary text and soft marks: solid in high contrast.
    fn weak(&self, alpha: f32) -> f32 {
        if self.hc { 1.0 } else { alpha }
    }

    /// Color and opacity for something disabled.
    fn faded(&self, alpha: f32) -> (Rgb, f32) {
        if self.hc {
            (self.gray, 1.0)
        } else {
            (self.text, alpha)
        }
    }
}

fn pal(theme: &Theme, mica: bool) -> Pal {
    if let Some(c) = theme.contrast {
        // High contrast: the scheme's own colors, opaque, with visible outlines.
        return Pal {
            page: c.window,
            card: (c.window, 1.0),
            text: c.text,
            field: c.window,
            thumb: c.window,
            edge: (c.text, 1.0),
            hc: true,
            ctl: c.button_text,
            field_edge: c.text,
            btn_face: (c.button_face, 1.0),
            hot: (c.highlight, 1.0),
            btn_text: c.button_text,
            hot_text: c.highlight_text,
            sep: (c.text, 1.0),
            gray: c.gray,
            surface: c.window,
        };
    }
    if theme.apps_light {
        let card_alpha = if mica { ui::LIGHT_CARD_ALPHA } else { 1.0 };
        Pal {
            page: ui::LIGHT_PAGE,
            card: (ui::LIGHT_CARD, card_alpha),
            text: ui::LIGHT_TEXT,
            field: ui::LIGHT_FIELD,
            thumb: Rgb::WHITE,
            edge: (Rgb::BLACK, 0.12),
            hc: false,
            ctl: ui::EDGE,
            field_edge: ui::EDGE,
            btn_face: (ui::LIGHT_TEXT, 0.06),
            hot: (ui::LIGHT_TEXT, 0.1),
            btn_text: ui::LIGHT_TEXT,
            hot_text: ui::LIGHT_TEXT,
            sep: (ui::LIGHT_TEXT, 0.08),
            gray: ui::LIGHT_TEXT,
            surface: mix(ui::LIGHT_CARD, ui::LIGHT_PAGE, 1.0 - card_alpha),
        }
    } else {
        Pal {
            page: ui::DARK_PAGE,
            card: if mica {
                (Rgb::WHITE, 0.05)
            } else {
                (ui::DARK_CARD, 1.0)
            },
            text: Rgb::WHITE,
            field: ui::DARK_FIELD,
            thumb: ui::DARK_THUMB,
            edge: (Rgb::BLACK, 0.12),
            hc: false,
            ctl: ui::EDGE,
            field_edge: ui::EDGE,
            btn_face: (Rgb::WHITE, 0.06),
            hot: (Rgb::WHITE, 0.1),
            btn_text: Rgb::WHITE,
            hot_text: Rgb::WHITE,
            sep: (Rgb::WHITE, 0.08),
            gray: Rgb::WHITE,
            // The lightest dark surface a monitor color sits on (the slider thumb).
            surface: ui::DARK_THUMB,
        }
    }
}

fn colorref(c: Rgb) -> COLORREF {
    COLORREF(u32::from(c.r) | u32::from(c.g) << 8 | u32::from(c.b) << 16)
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

/// The text formats; all but `mid` and `glyph` wrap onto more lines.
struct Fonts {
    body: IDWriteTextFormat,
    semi: IDWriteTextFormat,
    caption: IDWriteTextFormat,
    value: IDWriteTextFormat,
    /// Centered, one line, ellipsis: button and segment labels.
    mid: IDWriteTextFormat,
    glyph: IDWriteTextFormat,
}

/// Measured text: `(face, wrap width, text)` to `(width, height)`.
type Measured = HashMap<(Face, u32, String), (f32, f32)>;

/// A text format, to measure text for the layout.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Face {
    Body,
    Semi,
    Caption,
    Value,
    Mid,
}

impl Fonts {
    fn get(&self, face: Face) -> &IDWriteTextFormat {
        match face {
            Face::Body => &self.body,
            Face::Semi => &self.semi,
            Face::Caption => &self.caption,
            Face::Value => &self.value,
            Face::Mid => &self.mid,
        }
    }
}

struct Target {
    rt: ID2D1HwndRenderTarget,
    brush: ID2D1SolidColorBrush,
}

/// A native EDIT child, placed over the `Field` node of its monitor (Plus: an empty
/// monitor is a global field, placed over the `Field` node with index 0).
struct Edit {
    hwnd: HWND,
    mon: String,
    kind: Kind,
    /// Accessible name last given to it.
    name: String,
}

struct State {
    hwnd: HWND,
    hinst: HINSTANCE,
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    text_font: &'static str,
    icon_font: &'static str,
    /// Mica backdrop accepted by DWM.
    mica: bool,
    /// Text formats and the `(dpi, text size)` they were made for.
    fonts: Fonts,
    font_key: (u32, u32),
    /// Measured text: `(face, wrap width, text)` to `(width, height)`.
    measured: RefCell<Measured>,
    target: Option<Target>,
    /// GDI font of the EDITs, with the `(dpi, text size)` it was made for.
    gdi_font: Option<((u32, u32), HFONT)>,
    /// Background brush of the EDITs (the field color).
    edit_brush: HBRUSH,
    edits: Vec<Edit>,

    snap: Snapshot,
    title_lang: Lang,
    theme: Theme,
    pal: Pal,
    dpi: u32,
    /// Windows' text size, 1.0 to 2.25 (Settings > Accessibility > Text size).
    ts: f32,
    /// Scroll offset in device pixels.
    scroll: f32,
    bar: scrollbar::BarState,
    hover: Option<Ctl>,
    drag: Option<Drag>,
    tracking_leave: bool,
    /// Keyboard focus (also set by clicks), whether to draw its ring (after a key), and
    /// the center line of where it last was (to continue Tab when it goes away).
    focus: Option<access::Stop>,
    focus_visible: bool,
    focus_y: f32,
    /// Monitor (by ID) whose palette is open.
    picker: Option<String>,
    #[cfg(feature = "plus")]
    auto: automation::AutoUi,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

thread_local! {
    /// Text color, field color and field brush for the EDITs. Kept outside `STATE` because
    /// Windows asks for them (WM_CTLCOLOR*) while the state is borrowed, e.g. during layout.
    static EDIT_STYLE: Cell<Option<(COLORREF, COLORREF, HBRUSH)>> = const { Cell::new(None) };
}

/// Theme a native control like the app (dark caret and selection in dark mode).
fn theme_edit(edit: HWND, light: bool) {
    let class = if light {
        w!("Explorer")
    } else {
        w!("DarkMode_Explorer")
    };
    // SAFETY: our own child window; the class name is static.
    unsafe {
        let _ = SetWindowTheme(edit, class, PCWSTR::null());
    }
}

/// Run `f` on the state, unless it does not exist or is borrowed (re-entrant message).
fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|cell| {
        cell.try_borrow_mut()
            .ok()
            .and_then(|mut s| s.as_mut().map(f))
    })
}

fn emit(action: Option<Action>) {
    if let (Some(a), Some(f)) = (action, ON_ACTION.get()) {
        f(a);
    }
}

fn invalidate(hwnd: HWND) {
    // SAFETY: plain repaint request for our own window.
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

/// `x` (0..=1) of a slider track, from a client coordinate.
fn frac_at(r: Rect, s: f32, x: f32) -> f32 {
    let (x0, x1) = (r.l + THUMB_R * s, r.r - THUMB_R * s);
    ((x - x0) / (x1 - x0)).clamp(0.0, 1.0)
}

fn x_at(r: Rect, s: f32, frac: f32) -> f32 {
    let (x0, x1) = (r.l + THUMB_R * s, r.r - THUMB_R * s);
    x0 + (x1 - x0) * frac
}

impl State {
    fn scale(&self) -> f32 {
        self.dpi as f32 / 96.0
    }

    fn lang(&self) -> Lang {
        self.snap.lang
    }

    fn mon_settings(&self, i: usize) -> MonitorSettings {
        self.snap
            .monitors
            .get(i)
            .and_then(|m| self.snap.config.monitors.get(&m.id))
            .cloned()
            .unwrap_or_default()
    }

    fn mon_name(&self, i: usize) -> String {
        let m = &self.snap.monitors[i];
        self.mon_settings(i)
            .alias
            .unwrap_or_else(|| m.friendly.clone())
    }

    // --- text measuring ---------------------------------------------------

    /// Size of `text` set in `face`, wrapped to `max_w` pixels (a huge width: one line).
    fn measure(&self, face: Face, text: &str, max_w: f32) -> (f32, f32) {
        let key = (
            face,
            max_w.clamp(1.0, 100_000.0).round() as u32,
            text.to_string(),
        );
        if let Some(&size) = self.measured.borrow().get(&key) {
            return size;
        }
        let measured = text_size(&self.dwrite, self.fonts.get(face), text, key.1 as f32);
        let line = 20.0 * self.scale() * self.ts;
        let size = measured.unwrap_or((text.chars().count() as f32 * line * 0.5, line));
        let mut cache = self.measured.borrow_mut();
        if cache.len() > 512 {
            cache.clear();
        }
        cache.insert(key, size);
        size
    }

    /// Width of `text` on one line, with a little slack so it never wraps when drawn.
    fn text_w(&self, face: Face, text: &str) -> f32 {
        self.measure(face, text, 100_000.0).0 + 2.0
    }

    /// Height of `text` wrapped to `w` pixels.
    fn text_h(&self, face: Face, text: &str, w: f32) -> f32 {
        self.measure(face, text, w).1
    }

    /// A monitor's color as drawn: lightened or darkened until it shows (3:1) on the card;
    /// the accent in high contrast.
    fn mon_color(&self, color: Rgb) -> Rgb {
        if self.pal.hc {
            self.theme.app_accent()
        } else {
            ensure_contrast(color, self.pal.surface, 3.0)
        }
    }

    // --- geometry ---------------------------------------------------------

    fn layout(&self) -> Layout {
        let lang = self.lang();
        let g = &self.snap.config.general;
        let t = |k: Key| tr(lang, k).to_string();
        let mut b = Builder::new(self);

        b.heading(Key::SecGeneral);
        b.begin_card();
        b.toggle_row(Toggle::Autostart, t(Key::MenuStartWithWindows), None);
        b.choice_row(Choice::Language, 3, 84.0, t(Key::LblLanguage));
        if self.snap.monitors.iter().any(|m| m.internal) {
            b.toggle_row(Toggle::Internal, t(Key::MenuInternalDisplay), None);
        }
        b.toggle_row(Toggle::Updates, t(Key::LblCheckUpdates), None);
        let version = tr_with(lang, Key::LblVersion, &update::version_label());
        b.button_row(
            Ctl::Button(Btn::CheckNow),
            &t(Key::BtnCheckNow),
            120.0,
            version,
            self.update_status_text(),
        );
        if let UpdateStatus::Available(v) = &self.snap.update {
            b.button_row(
                Ctl::Button(Btn::Install),
                &t(Key::BtnInstall),
                120.0,
                tr_with(lang, Key::UpdAvailable, v),
                None,
            );
        }
        b.button_row(
            Ctl::Button(Btn::Kofi),
            &t(Key::BtnKofi),
            90.0,
            t(Key::SupportTitle),
            Some(t(Key::SupportCaption)),
        );
        b.toggle_row(Toggle::SupportReminders, t(Key::LblSupportReminders), None);
        b.end_card(SECTION_GAP);

        b.heading(Key::SecTray);
        b.begin_card();
        b.choice_row(Choice::TrayStyle, 2, 96.0, t(Key::LblTrayStyle));
        b.choice_row(Choice::WheelStep, 4, 52.0, t(Key::LblWheelStep));
        b.toggle_row(
            Toggle::RefreshOnOpen,
            t(Key::LblRefreshOnOpen),
            Some(t(Key::LblRefreshOnOpenHint)),
        );
        b.end_card(SECTION_GAP);

        #[cfg(feature = "plus")]
        self.automation_layout(&mut b);

        b.heading(Key::SecMonitors);
        if self.snap.monitors.is_empty() {
            b.begin_card();
            b.text_row(t(Key::NoMonitors));
            b.end_card(SECTION_GAP);
        }
        for i in 0..self.snap.monitors.len() {
            self.monitor_card(&mut b, i);
        }

        b.heading(Key::SecAdvanced);
        b.begin_card();
        b.slider_row(
            Ctl::Slider(Slide::Interval),
            t(Key::LblWriteInterval),
            format!("{} ms", g.write_interval_ms),
            "500 ms",
        );
        b.button_row(
            Ctl::Button(Btn::OpenConfig),
            &t(Key::BtnOpen),
            110.0,
            t(Key::LblConfigFile),
            Some(self.snap.config_path.clone()),
        );
        b.button_row(
            Ctl::Button(Btn::OpenLog),
            &t(Key::BtnOpen),
            110.0,
            t(Key::LblLogFile),
            Some(self.snap.log_path.clone()),
        );
        b.end_card(0.0);

        Layout {
            height: b.y + b.d(BOTTOM),
            nodes: b.nodes,
        }
    }

    /// The update status line of the General card (none while idle or when a newer
    /// version is offered, which has its own row).
    fn update_status_text(&self) -> Option<String> {
        let lang = self.lang();
        match &self.snap.update {
            UpdateStatus::Idle | UpdateStatus::Available(_) => None,
            UpdateStatus::Checking => Some(tr(lang, Key::UpdChecking).to_string()),
            UpdateStatus::UpToDate(v) => Some(tr_with(lang, Key::UpdUpToDate, v)),
            UpdateStatus::Failed(e) => Some(tr_with(lang, Key::UpdCheckFailed, e)),
        }
    }

    /// The update check's outcome as a sentence, when it differs from `before` (a result,
    /// not "checking"), for a screen reader.
    fn update_result_text(&self, before: &UpdateStatus) -> Option<String> {
        let lang = self.lang();
        let now = &self.snap.update;
        if now == before {
            return None;
        }
        match now {
            UpdateStatus::Available(v) => Some(tr_with(lang, Key::UpdAvailable, v)),
            UpdateStatus::UpToDate(_) | UpdateStatus::Failed(_) => self.update_status_text(),
            UpdateStatus::Idle | UpdateStatus::Checking => None,
        }
    }

    /// One monitor's card: header, optional palette, name, badge, tray toggle and limits.
    fn monitor_card(&self, b: &mut Builder, i: usize) {
        let (lang, m) = (self.lang(), &self.snap.monitors[i]);
        let ms = self.mon_settings(i);
        let t = |k: Key| tr(lang, k).to_string();
        b.begin_card();

        // Header: color dot, name (wrapped) and state, move buttons.
        let (btn, gap) = (b.d(BTN), b.d(GAP));
        let (card_l, card_r) = (b.d(MARGIN), b.d(WIDTH - MARGIN));
        let dot_l = card_l + b.d(PAD);
        let down_l = card_r - b.d(PAD) - btn;
        let up_l = down_l - b.d(4.0) - btn;
        let text_l = dot_l + btn + gap;
        let text_w = up_l - gap - text_l;
        let state = match m.state {
            MonitorState::Active => None,
            MonitorState::Unresponsive => Some(Key::Unresponsive),
            MonitorState::ReadOnly => Some(Key::ReadOnly),
            MonitorState::NotControllable => Some(Key::StateNotControllable),
            MonitorState::BuiltInOff => Some(Key::StateBuiltInOff),
            MonitorState::Hidden => Some(Key::StateHidden),
        };
        let renamed = ms.alias.is_some().then(|| m.friendly.clone());
        let sub: Vec<String> = renamed.into_iter().chain(state.map(t)).collect();
        let dim = matches!(
            m.state,
            MonitorState::NotControllable | MonitorState::BuiltInOff | MonitorState::Hidden
        );
        let sub = (!sub.is_empty()).then(|| sub.join(" · "));
        let name = self.mon_name(i);
        let (th, sh) = b.text_heights(&name, sub.as_deref(), text_w);
        let row = b.row(b.d(MON_ROW_H).max(th + sh + 2.0 * b.d(VPAD)));
        let square = |l: f32| Rect::new(l, row.cy() - btn / 2.0, l + btn, row.cy() + btn / 2.0);
        b.ctl(Ctl::Button(Btn::Color(i)), square(dot_l));
        b.ctl(Ctl::Button(Btn::Up(i)), square(up_l));
        b.ctl(Ctl::Button(Btn::Down(i)), square(down_l));
        b.put_label(
            row,
            (text_l, row.cy() - (th + sh) / 2.0),
            text_w,
            (name, sub),
        );
        if let Some(Node::Label { dim: d, .. }) = b.nodes.last_mut() {
            *d = dim;
        }

        if self.picker.as_deref() == Some(m.id.as_str()) {
            let field_h = b.tall(FIELD_H);
            let row = b.row(b.d(PALETTE_ROW_H).max(field_h + 2.0 * b.d(VPAD)));
            for k in 0..PALETTE.len() {
                let cx = b.left(row) + b.d(14.0 + SWATCH_STEP * k as f32);
                let r = Rect::centered(cx, row.cy(), b.d(SWATCH_STEP), btn);
                b.ctl(Ctl::Swatch(i, k), r);
            }
            let rect = b.slot(row, b.edge(row), b.tall(96.0), field_h);
            b.nodes.push(Node::Field {
                rect,
                mon: i,
                kind: Kind::Hex,
            });
        }

        let hint = tr_with(lang, Key::HintAlias, &m.friendly);
        b.field_row((i, Kind::Alias), 220.0, t(Key::LblName), Some(hint));
        b.field_row((i, Kind::Badge), 56.0, t(Key::LblBadge), None);
        b.toggle_row(Toggle::Shown(i), t(Key::LblShowInTray), None);
        b.slider_row(
            Ctl::Slider(Slide::Range(i)),
            t(Key::LblLimits),
            format!("{} – {}", ms.min, ms.max),
            "100 – 100",
        );

        b.end_card(CARD_GAP);
    }

    fn client_height(&self) -> f32 {
        let mut rc = RECT::default();
        // SAFETY: valid window and out-pointer.
        let _ = unsafe { GetClientRect(self.hwnd, &mut rc) };
        (rc.bottom - rc.top) as f32
    }

    fn max_scroll(&self, layout: &Layout) -> f32 {
        (layout.height - self.client_height()).max(0.0)
    }

    fn enabled(&self, ctl: Ctl) -> bool {
        match ctl {
            Ctl::Button(Btn::Up(i)) => i > 0,
            Ctl::Button(Btn::Down(i)) => i + 1 < self.snap.monitors.len(),
            #[cfg(feature = "plus")]
            Ctl::Auto(c) => self.auto_enabled(c),
            _ => true,
        }
    }

    fn hit(&self, layout: &Layout, x: f32, y: f32) -> Option<Ctl> {
        layout.hit(x, y + self.scroll).filter(|&c| self.enabled(c))
    }

    // --- snapshot and sync -----------------------------------------------

    /// Take new data; returns whether anything changed.
    fn set_snapshot(&mut self, snap: Snapshot) -> bool {
        if snap == self.snap {
            return false;
        }
        if let Some(id) = &self.picker {
            if !snap.monitors.iter().any(|m| &m.id == id) {
                self.picker = None;
            }
        }
        self.snap = snap;
        self.sync_all();
        true
    }

    /// Bring everything that depends on the layout in line: title, scroll range, EDITs.
    fn sync_all(&mut self) {
        if self.title_lang != self.lang() {
            self.title_lang = self.lang();
            let title = util::wide(tr(self.lang(), Key::SettingsTitle));
            // SAFETY: our own window; `title` is NUL-terminated and outlives the call.
            unsafe {
                let _ = SetWindowTextW(self.hwnd, PCWSTR(title.as_ptr()));
            }
        }
        self.ensure_fonts();
        self.ensure_gdi_font();
        let layout = self.layout();
        self.scroll = self.scroll.clamp(0.0, self.max_scroll(&layout));
        self.sync_edits(&layout);
    }

    fn set_dpi(&mut self, dpi: u32) {
        self.scroll *= dpi as f32 / self.dpi as f32;
        self.dpi = dpi;
    }

    /// Colors or accessibility settings may have changed: redo what depends on them.
    fn on_theme_change(&mut self) {
        // Text size changes arrive as WM_SETTINGCHANGE too: relayout with the new fonts.
        let ts = theme::text_scale();
        if ts != self.ts {
            self.ts = ts;
            self.sync_all();
        }
        let theme = Theme::read();
        if theme == self.theme {
            return;
        }
        self.theme = theme;
        self.pal = pal(&self.theme, self.mica);
        set_dark(self.hwnd, !self.theme.apps_light);
        theme_edit(self.hwnd, self.theme.apps_light);
        // SAFETY: a new brush replaces the old one, which is deleted after the EDITs
        // were asked to repaint with the new one.
        unsafe {
            let old = std::mem::replace(
                &mut self.edit_brush,
                CreateSolidBrush(colorref(self.pal.field)),
            );
            self.publish_edit_style();
            for e in &self.edits {
                theme_edit(e.hwnd, self.theme.apps_light);
                invalidate(e.hwnd);
            }
            let _ = DeleteObject(HGDIOBJ(old.0));
        }
    }

    /// Hand the current EDIT colors and brush to `wnd_proc` (see `EDIT_STYLE`).
    fn publish_edit_style(&self) {
        let style = (
            colorref(self.pal.text),
            colorref(self.pal.field),
            self.edit_brush,
        );
        EDIT_STYLE.set(Some(style));
    }

    /// Scroll to `to` device pixels (clamped); returns whether the view moved.
    fn scroll_to(&mut self, to: f32) -> bool {
        let layout = self.layout();
        let to = to.clamp(0.0, self.max_scroll(&layout));
        let moved = to != self.scroll;
        self.scroll = to;
        if moved {
            self.sync_edits(&layout);
            self.bar_wake();
        }
        moved
    }

    fn scroll_by(&mut self, delta: i32) -> bool {
        self.scroll_to(self.scroll - delta as f32 / 120.0 * NOTCH * self.scale())
    }

    // --- input ------------------------------------------------------------

    fn mouse_move(&mut self, x: f32, y: f32) -> Option<Action> {
        let layout = self.layout();
        self.bar_move(&layout, x, y);
        self.hover = if self.bar.grab.is_some() {
            None
        } else {
            self.hit(&layout, x, y)
        };
        self.drag_to(&layout, x)
    }

    fn toggle_on(&self, t: Toggle) -> bool {
        let g = &self.snap.config.general;
        match t {
            Toggle::Autostart => g.autostart,
            Toggle::Internal => g.internal_display,
            Toggle::Updates => g.check_updates,
            Toggle::RefreshOnOpen => g.refresh_on_open,
            Toggle::SupportReminders => g.support_reminders,
            Toggle::Shown(i) => !self.mon_settings(i).hidden,
        }
    }

    fn choice_selected(&self, c: Choice, k: usize) -> bool {
        let g = &self.snap.config.general;
        match c {
            Choice::Language => Lang::from_setting(&g.language) == LANGS[k],
            Choice::TrayStyle => g.tray_style == STYLES[k],
            Choice::WheelStep => g.wheel_step == WHEEL_STEPS[k],
        }
    }

    fn choice_label(&self, c: Choice, k: usize) -> String {
        let lang = self.lang();
        match c {
            Choice::Language => match LANGS[k] {
                None => tr(lang, Key::LangAuto).to_string(),
                Some(Lang::En) => "English".to_string(),
                Some(Lang::It) => "Italiano".to_string(),
            },
            Choice::TrayStyle => match STYLES[k] {
                TrayStyle::Text => tr(lang, Key::StyleNumber).to_string(),
                TrayStyle::Pill => tr(lang, Key::StylePill).to_string(),
            },
            Choice::WheelStep => WHEEL_STEPS[k].to_string(),
        }
    }

    /// Slider position as `(low, high)` fractions; a single-thumb slider has low 0.
    fn slide_fracs(&self, s: Slide) -> (f32, f32) {
        match s {
            Slide::Interval => {
                let v = self
                    .snap
                    .config
                    .general
                    .write_interval_ms
                    .clamp(INTERVAL_MIN, INTERVAL_MAX);
                (
                    0.0,
                    (v - INTERVAL_MIN) as f32 / (INTERVAL_MAX - INTERVAL_MIN) as f32,
                )
            }
            Slide::Range(i) => {
                let ms = self.mon_settings(i);
                (f32::from(ms.min) / 100.0, f32::from(ms.max) / 100.0)
            }
        }
    }

    fn mouse_down(&mut self, x: f32, y: f32) -> Option<Action> {
        let layout = self.layout();
        if self.bar_down(&layout, x, y) {
            return None;
        }
        let ctl = self.hit(&layout, x, y)?;
        let action = self.press(&layout, ctl, x);
        self.focus_click(ctl);
        action
    }

    /// Act on `ctl` as a click at `x` would (sliders start a drag there).
    fn press(&mut self, layout: &Layout, ctl: Ctl, x: f32) -> Option<Action> {
        match ctl {
            Ctl::Toggle(t) => {
                let on = !self.toggle_on(t);
                Some(match t {
                    Toggle::Autostart => Action::Autostart(on),
                    Toggle::Internal => Action::InternalDisplay(on),
                    Toggle::Updates => Action::CheckUpdates(on),
                    Toggle::RefreshOnOpen => Action::RefreshOnOpen(on),
                    Toggle::SupportReminders => Action::SupportReminders(on),
                    Toggle::Shown(i) => self.monitor_action(i, MonitorEdit::Shown(on))?,
                })
            }
            Ctl::Choice(c, k) => Some(match c {
                Choice::Language => Action::Language(LANGS[k]),
                Choice::TrayStyle => Action::TrayStyle(STYLES[k]),
                Choice::WheelStep => Action::WheelStep(WHEEL_STEPS[k]),
            }),
            Ctl::Slider(Slide::Interval) => {
                self.drag = Some(Drag::Interval);
                self.drag_to(layout, x)
            }
            Ctl::Slider(Slide::Range(i)) => {
                // Grab the nearer handle; on a tie the one that can move toward the click.
                let (lo, hi) = self.slide_fracs(Slide::Range(i));
                let r = layout.rect_of(ctl)?;
                let s = self.scale();
                let (xl, xh) = (x_at(r, s, lo), x_at(r, s, hi));
                let (dl, dh) = ((x - xl).abs(), (x - xh).abs());
                let min = dl < dh || (dl == dh && x < xl);
                let which = if min { Handle::Min } else { Handle::Max };
                self.drag = Some(Drag::Handle(i, which));
                self.drag_to(layout, x)
            }
            Ctl::Button(b) => match b {
                Btn::CheckNow => Some(Action::CheckNow),
                Btn::Install => Some(Action::Install),
                Btn::OpenConfig => Some(Action::OpenConfig),
                Btn::OpenLog => Some(Action::OpenLog),
                Btn::Kofi => {
                    util::open_url(crate::support::KOFI_URL);
                    None
                }
                Btn::Color(i) => {
                    let id = self.snap.monitors.get(i)?.id.clone();
                    self.picker = if self.picker.as_ref() == Some(&id) {
                        None
                    } else {
                        Some(id)
                    };
                    self.sync_all();
                    None
                }
                Btn::Up(i) => self.monitor_action(i, MonitorEdit::MoveUp),
                Btn::Down(i) => self.monitor_action(i, MonitorEdit::MoveDown),
            },
            Ctl::Swatch(i, k) => self.monitor_action(i, MonitorEdit::Color(PALETTE[k])),
            #[cfg(feature = "plus")]
            Ctl::Auto(c) => self.auto_press(layout, c, x),
        }
    }

    fn monitor_action(&self, i: usize, edit: MonitorEdit) -> Option<Action> {
        Some(Action::Monitor(self.snap.monitors.get(i)?.id.clone(), edit))
    }

    fn drag_to(&mut self, layout: &Layout, x: f32) -> Option<Action> {
        let s = self.scale();
        match self.drag? {
            Drag::Interval => {
                let r = layout.rect_of(Ctl::Slider(Slide::Interval))?;
                let steps = (INTERVAL_MAX - INTERVAL_MIN) / INTERVAL_STEP;
                let k = (frac_at(r, s, x) * steps as f32).round() as u32;
                let ms = INTERVAL_MIN + k * INTERVAL_STEP;
                (ms != self.snap.config.general.write_interval_ms)
                    .then_some(Action::WriteInterval(ms))
            }
            #[cfg(feature = "plus")]
            Drag::Level(c) => self.auto_drag(layout, c, x),
            Drag::Handle(i, which) => {
                let r = layout.rect_of(Ctl::Slider(Slide::Range(i)))?;
                let v = (frac_at(r, s, x) * 100.0).round() as u8;
                let ms = self.mon_settings(i);
                let (lo, hi) = match which {
                    Handle::Min => (v.min(ms.max), ms.max),
                    Handle::Max => (ms.min, v.max(ms.min)),
                };
                if (lo, hi) == (ms.min, ms.max) {
                    return None;
                }
                self.monitor_action(i, MonitorEdit::Limits(lo, hi))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// EDIT children
// ---------------------------------------------------------------------------

fn get_text(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    // SAFETY: valid window and writable buffer.
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn set_text(hwnd: HWND, text: &str) {
    let wide = util::wide(text);
    // SAFETY: NUL-terminated buffer that outlives the call.
    unsafe {
        let _ = SetWindowTextW(hwnd, PCWSTR(wide.as_ptr()));
    }
}

impl State {
    /// The text an EDIT shows when it has no pending input.
    fn edit_text(&self, mon: &str, kind: Kind) -> String {
        #[cfg(feature = "plus")]
        if mon.is_empty() {
            return self.global_edit_text(kind);
        }
        let Some(i) = self.snap.monitors.iter().position(|m| m.id == mon) else {
            return String::new();
        };
        match kind {
            Kind::Alias => self.mon_settings(i).alias.unwrap_or_default(),
            Kind::Badge => self
                .mon_settings(i)
                .badge
                .map(String::from)
                .unwrap_or_default(),
            Kind::Hex => self.snap.monitors[i].color.to_hex(),
            // Global fields have no monitor and returned above.
            #[cfg(feature = "plus")]
            Kind::Lat | Kind::Lon | Kind::Search => String::new(),
        }
    }

    fn ensure_gdi_font(&mut self) {
        let key = (self.dpi, self.ts.to_bits());
        if self.gdi_font.is_some_and(|(k, _)| k == key) {
            return;
        }
        let height = -(14.0 * self.scale() * self.ts).round() as i32;
        let face = HSTRING::from(self.text_font);
        // SAFETY: plain GDI font creation; the face name outlives the call.
        let font = unsafe {
            CreateFontW(
                height,
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                0,
                &face,
            )
        };
        for e in &self.edits {
            // SAFETY: valid EDIT; the font is kept alive until after this loop.
            unsafe {
                SendMessageW(
                    e.hwnd,
                    WM_SETFONT,
                    Some(WPARAM(font.0 as usize)),
                    Some(LPARAM(1)),
                );
            }
        }
        if let Some((_, old)) = self.gdi_font.replace((key, font)) {
            // SAFETY: the EDITs no longer use the old font.
            unsafe {
                let _ = DeleteObject(HGDIOBJ(old.0));
            }
        }
    }

    fn make_edit(&self, mon: &str, kind: Kind) -> Option<Edit> {
        // SAFETY: plain child window creation; the subclass procedure is a static function.
        unsafe {
            // Layered + fully opaque: the window extends Mica over its whole client area,
            // and GDI (which the EDIT draws with) leaves alpha at 0, so a plain child
            // EDIT would show the backdrop through it. A layered child gets its own
            // opaque surface instead (Windows 8+).
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED,
                w!("EDIT"),
                PCWSTR::null(),
                WS_CHILD | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                0,
                0,
                0,
                0,
                Some(self.hwnd),
                None,
                Some(self.hinst),
                None,
            )
            .ok()?;
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
            let limit = match kind {
                Kind::Alias => 32,
                Kind::Badge => 2,
                Kind::Hex => 7,
                #[cfg(feature = "plus")]
                Kind::Lat | Kind::Lon => 10,
                #[cfg(feature = "plus")]
                Kind::Search => 60,
            };
            SendMessageW(
                hwnd,
                windows::Win32::UI::Controls::EM_SETLIMITTEXT,
                Some(WPARAM(limit)),
                None,
            );
            if let Some((_, font)) = self.gdi_font {
                SendMessageW(
                    hwnd,
                    WM_SETFONT,
                    Some(WPARAM(font.0 as usize)),
                    Some(LPARAM(1)),
                );
            }
            theme_edit(hwnd, self.theme.apps_light);
            let _ = SetWindowSubclass(hwnd, Some(edit_proc), EDIT_SUBCLASS, 0);
            Some(Edit {
                hwnd,
                mon: mon.to_string(),
                kind,
                name: String::new(),
            })
        }
    }

    /// One EDIT per monitor and field; each sits over its `Field` node (hidden without one).
    fn sync_edits(&mut self, layout: &Layout) {
        let ids: Vec<String> = self.snap.monitors.iter().map(|m| m.id.clone()).collect();
        self.edits.retain(|e| {
            let keep = ids.contains(&e.mon) || e.mon.is_empty();
            if !keep {
                // SAFETY: our own child window.
                unsafe {
                    let _ = DestroyWindow(e.hwnd);
                }
            }
            keep
        });
        for id in &ids {
            for kind in [Kind::Alias, Kind::Badge, Kind::Hex] {
                if !self.edits.iter().any(|e| &e.mon == id && e.kind == kind) {
                    if let Some(e) = self.make_edit(id, kind) {
                        self.edits.push(e);
                    }
                }
            }
        }
        #[cfg(feature = "plus")]
        self.ensure_global_edits();
        let s = self.scale();
        // SAFETY: plain focus query.
        let focused = unsafe { GetFocus() };
        for e in &self.edits {
            // Global fields (empty monitor) use field index 0.
            let field = if e.mon.is_empty() {
                layout.field(0, e.kind)
            } else {
                ids.iter()
                    .position(|id| id == &e.mon)
                    .and_then(|i| layout.field(i, e.kind))
            };
            // SAFETY: our own child windows.
            unsafe {
                let Some(f) = field else {
                    let _ = ShowWindow(e.hwnd, SW_HIDE);
                    continue;
                };
                let r = Rect::new(
                    f.l + EDIT_PAD * s,
                    f.cy() - EDIT_H * s * self.ts / 2.0 - self.scroll,
                    f.r - EDIT_PAD * s,
                    f.cy() + EDIT_H * s * self.ts / 2.0 - self.scroll,
                );
                let _ = SetWindowPos(
                    e.hwnd,
                    None,
                    r.l.round() as i32,
                    r.t.round() as i32,
                    (r.r - r.l).round() as i32,
                    (r.b - r.t).round() as i32,
                    SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
            // Never overwrite what the user is typing.
            let text = self.edit_text(&e.mon, e.kind);
            if e.hwnd != focused && get_text(e.hwnd) != text {
                set_text(e.hwnd, &text);
            }
        }
        self.name_edits(layout);
    }

    /// Put the model text back into `edit` (Esc, or input that changes nothing).
    fn restore_text(&self, edit: HWND) {
        if let Some(e) = self.edits.iter().find(|e| e.hwnd == edit) {
            set_text(edit, &self.edit_text(&e.mon, e.kind));
        }
    }

    /// The EDIT lost focus: turn its text into an action. Unusable input is reverted.
    fn commit(&mut self, edit: HWND) -> Option<Action> {
        let e = self.edits.iter().find(|e| e.hwnd == edit)?;
        #[cfg(feature = "plus")]
        if e.mon.is_empty() {
            return self.commit_global(edit);
        }
        let i = self.snap.monitors.iter().position(|m| m.id == e.mon)?;
        let text = get_text(edit);
        let text = text.trim();
        let ms = self.mon_settings(i);
        let change = match e.kind {
            Kind::Alias => {
                let alias = Some(text.to_string()).filter(|t| !t.is_empty());
                (alias != ms.alias).then_some(MonitorEdit::Alias(alias))
            }
            Kind::Badge => {
                let badge = text.chars().next();
                (badge != ms.badge).then_some(MonitorEdit::Badge(badge))
            }
            Kind::Hex => Rgb::from_hex(text)
                .filter(|&c| c != self.snap.monitors[i].color)
                .map(MonitorEdit::Color),
            // Global fields returned above.
            #[cfg(feature = "plus")]
            Kind::Lat | Kind::Lon | Kind::Search => None,
        };
        if change.is_none() {
            self.restore_text(edit);
        }
        self.monitor_action(i, change?)
    }
}

/// Subclass of the EDITs: Enter, Tab and Esc hand the focus back to the window (which
/// commits the text); Esc restores the old text first, Tab then moves on.
unsafe extern "system" fn edit_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    let key = wparam.0 as u16;
    if (msg == WM_KEYDOWN || msg == WM_CHAR)
        && (key == VK_RETURN.0 || key == VK_TAB.0 || key == VK_ESCAPE.0)
    {
        if msg == WM_KEYDOWN {
            // SAFETY: the parent of a live child; the state borrow is not held here.
            unsafe {
                if let Ok(parent) = GetParent(hwnd) {
                    if key == VK_ESCAPE.0 {
                        SendMessageW(parent, WM_REVERT, None, Some(LPARAM(hwnd.0 as isize)));
                    }
                    let _ = SetFocus(Some(parent));
                    if key == VK_TAB.0 {
                        let shift = GetKeyState(i32::from(VK_SHIFT.0)) < 0;
                        SendMessageW(parent, WM_TAB_ON, Some(WPARAM(usize::from(shift))), None);
                    }
                }
            }
        }
        // Swallow the key (and its WM_CHAR) so the EDIT does not beep.
        return LRESULT(0);
    }
    if msg == WM_NCDESTROY {
        // SAFETY: removes the subclass installed in `make_edit`.
        unsafe {
            let _ = RemoveWindowSubclass(hwnd, Some(edit_proc), EDIT_SUBCLASS);
        }
    }
    // SAFETY: default processing with the arguments we were given.
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

// ---------------------------------------------------------------------------
// Painting
// ---------------------------------------------------------------------------

fn ellipse(cx: f32, cy: f32, r: f32) -> D2D1_ELLIPSE {
    D2D1_ELLIPSE {
        point: Vector2::new(cx, cy),
        radiusX: r,
        radiusY: r,
    }
}

fn rounded(r: Rect, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect: r.d2d(),
        radiusX: radius,
        radiusY: radius,
    }
}

/// Drawing helpers bound to one frame.
struct Canvas<'a> {
    rt: &'a ID2D1HwndRenderTarget,
    brush: &'a ID2D1SolidColorBrush,
    fonts: &'a Fonts,
    pal: &'a Pal,
    s: f32,
}

impl Canvas<'_> {
    /// Select `color` at `alpha` and return the brush.
    fn pen(&self, color: Rgb, alpha: f32) -> &ID2D1SolidColorBrush {
        // SAFETY: the brush belongs to this render target.
        unsafe { self.brush.SetColor(&color_f(color, alpha)) };
        self.brush
    }

    fn text(&self, s: &str, font: &IDWriteTextFormat, r: Rect, color: Rgb, alpha: f32) {
        let utf16: Vec<u16> = s.encode_utf16().collect();
        // SAFETY: valid format/brush from the same factory/target; `utf16` outlives the call.
        unsafe {
            self.rt.DrawText(
                &utf16,
                font,
                &r.d2d(),
                self.pen(color, alpha),
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    fn circle(&self, cx: f32, cy: f32, r: f32, color: Rgb, alpha: f32) {
        // SAFETY: drawing on our own render target between BeginDraw/EndDraw.
        unsafe {
            self.rt
                .FillEllipse(&ellipse(cx, cy, r), self.pen(color, alpha))
        };
    }

    fn ring(&self, cx: f32, cy: f32, r: f32, width: f32, color: Rgb, alpha: f32) {
        // SAFETY: as above.
        unsafe {
            self.rt
                .DrawEllipse(&ellipse(cx, cy, r), self.pen(color, alpha), width, None)
        };
    }

    fn fill(&self, r: Rect, radius: f32, color: Rgb, alpha: f32) {
        // SAFETY: as above.
        unsafe {
            self.rt
                .FillRoundedRectangle(&rounded(r, radius), self.pen(color, alpha))
        };
    }

    /// 1 px outline just inside `r`.
    fn frame(&self, r: Rect, radius: f32, color: Rgb, alpha: f32) {
        let px = self.s.max(1.0);
        // SAFETY: as above.
        unsafe {
            self.rt.DrawRoundedRectangle(
                &rounded(r.inset(px / 2.0), radius),
                self.pen(color, alpha),
                px,
                None,
            )
        };
    }

    fn pill(&self, r: Rect, color: Rgb, alpha: f32) {
        self.fill(r, (r.b - r.t) / 2.0, color, alpha);
    }

    /// A `width` outline centered on `r`'s edge (the focus ring).
    fn outline(&self, r: Rect, radius: f32, width: f32, color: Rgb) {
        // SAFETY: as above.
        unsafe {
            self.rt
                .DrawRoundedRectangle(&rounded(r, radius), self.pen(color, 1.0), width, None)
        };
    }

    fn switch(&self, r: Rect, on: bool, accent: Rgb, enabled: bool) {
        let (s, pal) = (self.s, self.pal);
        let radius = (r.b - r.t) / 2.0;
        if !enabled && pal.hc {
            // Disabled in high contrast: gray outline and knob, no fill.
            let x = if on { r.r - 10.0 * s } else { r.l + 10.0 * s };
            self.frame(r, radius, pal.gray, 1.0);
            self.circle(x, r.cy(), 5.0 * s, pal.gray, 1.0);
            return;
        }
        if on {
            self.pill(r, accent, 1.0);
            self.circle(r.r - 10.0 * s, r.cy(), 6.0 * s, text_on(accent), 1.0);
        } else {
            self.frame(r, radius, pal.ctl, 1.0);
            self.circle(r.l + 10.0 * s, r.cy(), 5.0 * s, pal.ctl, 1.0);
        }
        if !enabled {
            // Greyed out: veil the switch with the card colour.
            self.fill(r, radius, pal.card.0, 0.6);
        }
    }

    /// Track, fill between `lo` and `hi` (fractions), thumbs.
    fn slider(&self, r: Rect, (lo, hi): (f32, f32), two: bool, color: Rgb, look: (bool, bool)) {
        let (hot, pressed) = look;
        let (s, pal) = (self.s, self.pal);
        let cy = r.cy();
        let track =
            |a: f32, b: f32| Rect::new(a, cy - TRACK_H * s / 2.0, b, cy + TRACK_H * s / 2.0);
        self.pill(track(r.l, r.r), pal.ctl, 1.0);
        let (xl, xh) = (x_at(r, s, lo), x_at(r, s, hi));
        self.pill(track(if two { xl } else { r.l }, xh), color, 1.0);
        let thumbs: &[f32] = if two { &[xl, xh] } else { &[xh] };
        for &x in thumbs {
            self.circle(x, cy, THUMB_R * s, pal.ctl, 1.0);
            self.circle(x, cy, (THUMB_R - 1.0) * s, pal.thumb, 1.0);
            let dot = match (pressed, hot) {
                (true, _) => 4.0,
                (_, true) => 6.0,
                _ => 5.0,
            };
            self.circle(x, cy, dot * s, color, 1.0);
        }
    }
}

/// Size of `text` set in `format` and wrapped to `max_w` pixels.
fn text_size(
    dwrite: &IDWriteFactory,
    format: &IDWriteTextFormat,
    text: &str,
    max_w: f32,
) -> Option<(f32, f32)> {
    let wide: Vec<u16> = text.encode_utf16().collect();
    let mut m = DWRITE_TEXT_METRICS::default();
    // SAFETY: valid factory and format; `wide` outlives the call; `m` is a valid out-pointer.
    unsafe {
        dwrite
            .CreateTextLayout(&wide, format, max_w, 100_000.0)
            .and_then(|l| l.GetMetrics(&mut m))
            .ok()?;
    }
    Some((m.width.ceil(), m.height.ceil()))
}

/// The text formats at `dpi`, with the text `ts` times larger (Windows' text size).
fn make_fonts(
    dwrite: &IDWriteFactory,
    text_font: &str,
    icon_font: &str,
    (dpi, ts): (u32, f32),
) -> Option<Fonts> {
    let s = dpi as f32 / 96.0;
    // Text sizes scale with `ts`; the icon glyphs do not.
    let make = |family: &str, size: f32, weight, align, wrap: bool| -> Option<IDWriteTextFormat> {
        // SAFETY: factory call with valid arguments; the text format is ours.
        unsafe {
            let f = dwrite
                .CreateTextFormat(
                    &HSTRING::from(family),
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size * s,
                    w!("en-us"),
                )
                .ok()?;
            f.SetTextAlignment(align).ok()?;
            f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)
                .ok()?;
            let wrapping = if wrap {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            };
            f.SetWordWrapping(wrapping).ok()?;
            Some(f)
        }
    };
    let (t, i) = (text_font, icon_font);
    let (reg, semi) = (DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD);
    let (lead, trail, mid) = (
        DWRITE_TEXT_ALIGNMENT_LEADING,
        DWRITE_TEXT_ALIGNMENT_TRAILING,
        DWRITE_TEXT_ALIGNMENT_CENTER,
    );
    let mid_font = make(t, 14.0 * ts, reg, mid, false)?;
    // One-line labels that still do not fit end in an ellipsis.
    // SAFETY: our own text format; the trimming sign is created for it.
    unsafe {
        let sign = dwrite.CreateEllipsisTrimmingSign(&mid_font).ok()?;
        let trimming = DWRITE_TRIMMING {
            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
            ..Default::default()
        };
        mid_font.SetTrimming(&trimming, &sign).ok()?;
    }
    Some(Fonts {
        body: make(t, 14.0 * ts, reg, lead, true)?,
        semi: make(t, 14.0 * ts, semi, lead, true)?,
        caption: make(t, 12.0 * ts, reg, lead, true)?,
        value: make(t, 14.0 * ts, reg, trail, true)?,
        mid: mid_font,
        glyph: make(i, 16.0, reg, mid, false)?,
    })
}

/// Create the render target of `hwnd` in `slot`, or resize the existing one.
fn sync_target(
    slot: &mut Option<Target>,
    d2d: &ID2D1Factory,
    hwnd: HWND,
    mica: bool,
) -> Option<()> {
    let mut rc = RECT::default();
    // SAFETY: valid window and out-pointer.
    unsafe { GetClientRect(hwnd, &mut rc).ok()? };
    let size = D2D_SIZE_U {
        width: (rc.right - rc.left).max(1) as u32,
        height: (rc.bottom - rc.top).max(1) as u32,
    };
    if let Some(t) = &*slot {
        // SAFETY: valid render target.
        unsafe {
            if t.rt.GetPixelSize() != size {
                t.rt.Resize(&size).ok()?;
            }
        }
        return Some(());
    }
    let props = D2D1_RENDER_TARGET_PROPERTIES {
        r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_UNKNOWN,
            alphaMode: if mica {
                D2D1_ALPHA_MODE_PREMULTIPLIED
            } else {
                D2D1_ALPHA_MODE_IGNORE
            },
        },
        dpiX: 96.0,
        dpiY: 96.0,
        usage: D2D1_RENDER_TARGET_USAGE_NONE,
        minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
    };
    let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
        hwnd,
        pixelSize: size,
        presentOptions: D2D1_PRESENT_OPTIONS_NONE,
    };
    // SAFETY: valid factory and property structs.
    unsafe {
        let rt = d2d.CreateHwndRenderTarget(&props, &hwnd_props).ok()?;
        let brush = rt
            .CreateSolidColorBrush(&color_f(Rgb::WHITE, 1.0), None)
            .ok()?;
        *slot = Some(Target { rt, brush });
    }
    Some(())
}

impl State {
    /// Remake the text formats when the DPI or Windows' text size changed.
    fn ensure_fonts(&mut self) {
        let key = (self.dpi, self.ts.to_bits());
        if self.font_key == key {
            return;
        }
        let made = make_fonts(
            &self.dwrite,
            self.text_font,
            self.icon_font,
            (self.dpi, self.ts),
        );
        if let Some(fonts) = made {
            self.fonts = fonts;
            self.font_key = key;
            self.measured.borrow_mut().clear();
        }
    }

    fn ensure_target(&mut self) -> Option<()> {
        sync_target(&mut self.target, &self.d2d, self.hwnd, self.mica)
    }

    fn paint(&mut self) {
        self.ensure_fonts();
        if self.ensure_target().is_none() {
            return;
        }
        let Some(target) = &self.target else {
            return;
        };
        let cv = Canvas {
            rt: &target.rt,
            brush: &target.brush,
            fonts: &self.fonts,
            pal: &self.pal,
            s: self.scale(),
        };
        let layout = self.layout();
        let client = Rect::new(0.0, 0.0, WIDTH * cv.s, self.client_height());

        // SAFETY: BeginDraw/EndDraw bracket all drawing on this render target.
        unsafe {
            cv.rt.BeginDraw();
            cv.rt.Clear(Some(&color_f(Rgb::BLACK, 0.0)));
            // High contrast turns the backdrop off: paint the page ourselves.
            if !self.mica || self.theme.contrast.is_some() {
                cv.rt
                    .FillRectangle(&client.d2d(), cv.pen(self.pal.page, 1.0));
            }
            cv.rt
                .SetTransform(&Matrix3x2::translation(0.0, -self.scroll));
        }
        for node in &layout.nodes {
            self.draw_node(&cv, node);
        }
        self.draw_focus(&cv, &layout);
        // SAFETY: as above.
        unsafe { cv.rt.SetTransform(&Matrix3x2::identity()) };
        self.draw_bar(&cv, &layout);

        // SAFETY: closes the BeginDraw above.
        let end = unsafe { cv.rt.EndDraw(None, None) };
        if matches!(end, Err(e) if e.code() == D2DERR_RECREATE_TARGET) {
            self.target = None;
        }
    }

    fn draw_node(&self, cv: &Canvas, node: &Node) {
        let (pal, fonts, s) = (cv.pal, cv.fonts, cv.s);
        match node {
            Node::Heading(key, r) => {
                cv.text(tr(self.lang(), *key), &fonts.semi, *r, pal.text, 1.0);
            }
            Node::Card(r) => {
                cv.fill(*r, RADIUS * 2.0 * s, pal.card.0, pal.card.1);
                cv.frame(*r, RADIUS * 2.0 * s, pal.edge.0, pal.edge.1);
            }
            Node::Separator(r) => cv.fill(*r, 0.0, pal.sep.0, pal.sep.1),
            Node::Label {
                title,
                sub,
                rect,
                th,
                dim,
                ..
            } => {
                let (color, a) = if *dim {
                    pal.faded(0.5)
                } else {
                    (pal.text, 1.0)
                };
                let top = Rect::new(rect.l, rect.t, rect.r, rect.t + th);
                cv.text(title, &fonts.body, top, color, a);
                if let Some(sub) = sub {
                    let bottom = Rect::new(rect.l, rect.t + th, rect.r, rect.b);
                    let sa = if *dim { a } else { pal.weak(ui::CAPTION_ALPHA) };
                    cv.text(sub, &fonts.caption, bottom, color, sa);
                }
            }
            Node::Group(r) => {
                cv.fill(*r, RADIUS * s, pal.btn_face.0, pal.btn_face.1);
                cv.frame(*r, RADIUS * s, pal.ctl, 1.0);
            }
            Node::Field { rect, mon, kind } => {
                cv.fill(*rect, RADIUS * s, pal.field, 1.0);
                cv.frame(*rect, RADIUS * s, pal.field_edge, 1.0);
                // SAFETY: plain focus query.
                let focus = unsafe { GetFocus() };
                let focused = self.edits.iter().any(|e| {
                    e.hwnd == focus
                        && e.kind == *kind
                        && (e.mon.is_empty()
                            || self.snap.monitors.get(*mon).is_some_and(|m| m.id == e.mon))
                });
                if focused {
                    // The standard focus ring: 2 px, 2 px outside the field.
                    let o = rect.inset(-3.0 * s);
                    cv.outline(o, (RADIUS + 3.0) * s, 2.0 * s, self.theme.app_accent());
                }
            }
            Node::Value(text, r) => cv.text(text, &fonts.value, *r, pal.text, pal.weak(0.85)),
            #[cfg(feature = "plus")]
            Node::Note(text, r) => cv.text(
                text,
                &fonts.caption,
                *r,
                pal.text,
                pal.weak(ui::CAPTION_ALPHA),
            ),
            Node::Ctl(ctl, r) => self.draw_ctl(cv, *ctl, *r),
        }
    }

    fn draw_ctl(&self, cv: &Canvas, ctl: Ctl, r: Rect) {
        let (pal, fonts, s) = (cv.pal, cv.fonts, cv.s);
        let accent = self.theme.app_accent();
        let hot = self.hover == Some(ctl);
        match ctl {
            Ctl::Toggle(t) => cv.switch(r, self.toggle_on(t), accent, true),
            Ctl::Choice(c, k) => {
                let label = self.choice_label(c, k);
                self.draw_segment(cv, r, &label, self.choice_selected(c, k), hot);
            }
            Ctl::Slider(slide) => {
                let (color, two) = match slide {
                    Slide::Interval => (accent, false),
                    Slide::Range(i) => (self.mon_color(self.snap.monitors[i].color), true),
                };
                let pressed = match (slide, self.drag) {
                    (Slide::Interval, Some(Drag::Interval)) => true,
                    (Slide::Range(i), Some(Drag::Handle(j, _))) => i == j,
                    _ => false,
                };
                cv.slider(r, self.slide_fracs(slide), two, color, (hot, pressed));
            }
            Ctl::Button(Btn::Color(i)) => {
                let m = &self.snap.monitors[i];
                let a = if matches!(m.state, MonitorState::Active | MonitorState::ReadOnly) {
                    1.0
                } else {
                    pal.weak(0.5)
                };
                cv.circle(r.cx(), r.cy(), MON_DOT_R * s, self.mon_color(m.color), a);
                if hot || self.picker.as_ref() == Some(&m.id) {
                    let ring = (MON_DOT_R + 2.0) * s;
                    cv.ring(r.cx(), r.cy(), ring, 1.5 * s, pal.text, pal.weak(0.8));
                }
            }
            Ctl::Button(b @ (Btn::Up(_) | Btn::Down(_))) => {
                let (color, a) = if self.enabled(ctl) {
                    (if hot { pal.hot_text } else { pal.text }, 0.9)
                } else {
                    pal.faded(0.3)
                };
                if hot {
                    cv.fill(r, RADIUS * s, pal.hot.0, pal.hot.1);
                }
                let glyph = if matches!(b, Btn::Up(_)) {
                    "\u{E70E}"
                } else {
                    "\u{E70D}"
                };
                cv.text(glyph, &fonts.glyph, r, color, pal.weak(a));
            }
            Ctl::Button(b) => {
                self.draw_button(cv, r, tr(self.lang(), btn_key(b)), hot);
            }
            Ctl::Swatch(i, k) => {
                let current = self.snap.monitors[i].color == PALETTE[k];
                let color = self.mon_color(PALETTE[k]);
                cv.circle(r.cx(), r.cy(), SWATCH_R * s, color, 1.0);
                let ring = (SWATCH_R + 2.0) * s;
                if current {
                    cv.ring(r.cx(), r.cy(), ring, 1.5 * s, pal.text, 1.0);
                } else if hot {
                    cv.ring(r.cx(), r.cy(), ring, 1.0 * s, pal.text, pal.weak(0.5));
                }
            }
            #[cfg(feature = "plus")]
            Ctl::Auto(c) => self.draw_auto(cv, c, r, hot),
        }
    }

    /// One option of a segmented choice.
    fn draw_segment(&self, cv: &Canvas, r: Rect, label: &str, selected: bool, hot: bool) {
        let (pal, s, accent) = (cv.pal, cv.s, self.theme.app_accent());
        let pad = Rect::new(r.l + 4.0 * s, r.t, r.r - 4.0 * s, r.b);
        if selected {
            cv.fill(r.inset(2.0 * s), (RADIUS - 1.0) * s, accent, 1.0);
            cv.text(label, &cv.fonts.mid, pad, text_on(accent), 1.0);
        } else {
            let color = if hot { pal.hot_text } else { pal.btn_text };
            if hot {
                cv.fill(r.inset(2.0 * s), (RADIUS - 1.0) * s, pal.hot.0, pal.hot.1);
            }
            cv.text(label, &cv.fonts.mid, pad, color, 1.0);
        }
    }

    fn draw_button(&self, cv: &Canvas, r: Rect, label: &str, hot: bool) {
        let (pal, s) = (cv.pal, cv.s);
        let (fill, text) = if hot {
            (pal.hot, pal.hot_text)
        } else {
            (pal.btn_face, pal.btn_text)
        };
        cv.fill(r, RADIUS * s, fill.0, fill.1);
        cv.frame(r, RADIUS * s, pal.ctl, 1.0);
        let pad = Rect::new(r.l + 4.0 * s, r.t, r.r - 4.0 * s, r.b);
        cv.text(label, &cv.fonts.mid, pad, text, 1.0);
    }
}

/// The text of a button (or, for the icon buttons, its accessible name).
fn btn_key(b: Btn) -> Key {
    match b {
        Btn::CheckNow => Key::BtnCheckNow,
        Btn::Install => Key::BtnInstall,
        Btn::Kofi => Key::BtnKofi,
        Btn::Color(_) => Key::A11yColor,
        Btn::Up(_) => Key::A11yMoveUp,
        Btn::Down(_) => Key::A11yMoveDown,
        Btn::OpenConfig | Btn::OpenLog => Key::BtnOpen,
    }
}

// ---------------------------------------------------------------------------
// Window
// ---------------------------------------------------------------------------

fn set_dark(hwnd: HWND, dark: bool) {
    let value = i32::from(dark);
    // SAFETY: valid window handle; the attribute value outlives the call.
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &value as *const i32 as *const _,
            size_of::<i32>() as u32,
        );
    }
}

/// Create the window on the monitor under the cursor, centered, and its state.
fn create(snap: Snapshot) -> Option<HWND> {
    ON_ACTION.get()?;
    let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
    // SAFETY: plain Win32/COM creation; every pointer passed outlives its call.
    unsafe {
        let mut cursor = POINT::default();
        let _ = GetCursorPos(&mut cursor);
        let mon = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = GetMonitorInfoW(mon, &mut info);
        let (mut dpi, mut dpi_y) = (96, 96);
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y);
        let work = info.rcWork;

        // Outer size for a client of `ch` pixels height; shrink the client to fit the screen.
        let s = dpi as f32 / 96.0;
        let cw = (WIDTH * s).round() as i32;
        let mut ch = (HEIGHT * s).round() as i32;
        let outer = |ch: i32| {
            let mut rc = RECT {
                left: 0,
                top: 0,
                right: cw,
                bottom: ch,
            };
            let _ = AdjustWindowRectExForDpi(&mut rc, style, false, WINDOW_EX_STYLE(0), dpi);
            (rc.right - rc.left, rc.bottom - rc.top)
        };
        let (mut w, mut h) = outer(ch);
        let avail = work.bottom - work.top;
        if h > avail {
            ch -= h - avail;
            (w, h) = outer(ch);
        }
        let x = work.left + (work.right - work.left - w) / 2;
        let y = work.top + (work.bottom - work.top - h) / 2;

        let hinst = HINSTANCE(GetModuleHandleW(None).ok()?.0);
        let title = util::wide(&update::product_title(tr(snap.lang, Key::SettingsTitle)));
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS,
            PCWSTR(title.as_ptr()),
            style,
            x,
            y,
            w,
            h,
            None,
            None,
            Some(hinst),
            None,
        )
        .ok()?;

        // Windows 11: Mica behind the whole window. If DWM rejects any of it, paint opaque.
        let theme = Theme::read();
        set_dark(hwnd, !theme.apps_light);
        theme_edit(hwnd, theme.apps_light);
        let backdrop = DWMSBT_MAINWINDOW.0;
        let mica = theme.is_win11
            && DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                &backdrop as *const i32 as *const _,
                size_of::<i32>() as u32,
            )
            .is_ok()
            && DwmExtendFrameIntoClientArea(
                hwnd,
                &MARGINS {
                    cxLeftWidth: -1,
                    cxRightWidth: -1,
                    cyTopHeight: -1,
                    cyBottomHeight: -1,
                },
            )
            .is_ok();

        let state = (|| {
            let d2d: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).ok()?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).ok()?;
            let text_font = if has_family(&dwrite, "Segoe UI Variable Text") {
                "Segoe UI Variable Text"
            } else {
                "Segoe UI"
            };
            let icon_font = if has_family(&dwrite, "Segoe Fluent Icons") {
                "Segoe Fluent Icons"
            } else {
                "Segoe MDL2 Assets"
            };
            let pal = pal(&theme, mica);
            let ts = theme::text_scale();
            Some(State {
                hwnd,
                hinst,
                fonts: make_fonts(&dwrite, text_font, icon_font, (dpi, ts))?,
                d2d,
                dwrite,
                text_font,
                icon_font,
                mica,
                font_key: (dpi, ts.to_bits()),
                measured: RefCell::new(Measured::new()),
                target: None,
                gdi_font: None,
                edit_brush: CreateSolidBrush(colorref(pal.field)),
                edits: Vec::new(),
                title_lang: snap.lang,
                snap,
                theme,
                pal,
                dpi,
                ts,
                scroll: 0.0,
                bar: scrollbar::BarState::default(),
                hover: None,
                drag: None,
                tracking_leave: false,
                focus: None,
                focus_visible: false,
                focus_y: 0.0,
                picker: None,
                #[cfg(feature = "plus")]
                auto: automation::AutoUi::default(),
            })
        })();
        let Some(state) = state else {
            let _ = DestroyWindow(hwnd);
            return None;
        };
        state.publish_edit_style();
        STATE.with(|cell| *cell.borrow_mut() = Some(state));
        with_state(State::sync_all);
        Some(hwnd)
    }
}

impl Drop for State {
    fn drop(&mut self) {
        // SAFETY: the window (and with it every EDIT) is gone; the objects are ours.
        unsafe {
            EDIT_STYLE.set(None);
            let _ = DeleteObject(HGDIOBJ(self.edit_brush.0));
            if let Some((_, font)) = self.gdi_font {
                let _ = DeleteObject(HGDIOBJ(font.0));
            }
        }
    }
}

fn point(lparam: LPARAM) -> (f32, f32) {
    (
        f32::from(lparam.0 as u16 as i16),
        f32::from((lparam.0 >> 16) as u16 as i16),
    )
}

/// Ask for one `WM_MOUSELEAVE` while the cursor is over the window.
fn track_leave(hwnd: HWND) {
    if with_state(|st| std::mem::replace(&mut st.tracking_leave, true)) != Some(false) {
        return;
    }
    let mut tme = TRACKMOUSEEVENT {
        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: TME_LEAVE,
        hwndTrack: hwnd,
        dwHoverTime: 0,
    };
    // SAFETY: `tme` is valid for the call.
    unsafe {
        let _ = TrackMouseEvent(&mut tme);
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            with_state(State::paint);
            // SAFETY: our own window.
            unsafe {
                let _ = ValidateRect(Some(hwnd), None);
            }
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_SIZE => {
            with_state(State::sync_all);
            invalidate(hwnd);
        }
        WM_DPICHANGED => {
            let dpi = (wparam.0 & 0xFFFF) as u32;
            with_state(|st| st.set_dpi(dpi));
            // SAFETY: for WM_DPICHANGED, lparam points to the suggested window rectangle.
            unsafe {
                let r = *(lparam.0 as *const RECT);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            with_state(State::sync_all);
            invalidate(hwnd);
        }
        WM_MOUSEMOVE => {
            let (x, y) = point(lparam);
            let action = with_state(|st| st.mouse_move(x, y)).flatten();
            track_leave(hwnd);
            emit(action);
            invalidate(hwnd);
        }
        WM_MOUSELEAVE => {
            with_state(|st| {
                st.hover = None;
                st.tracking_leave = false;
                st.bar_leave();
            });
            invalidate(hwnd);
        }
        WM_LBUTTONDOWN => {
            // Taking the focus commits a pending EDIT (and may change the layout) first.
            // SAFETY: our own window.
            unsafe {
                let _ = SetFocus(Some(hwnd));
            }
            let (x, y) = point(lparam);
            let (action, dragging, grabbing) = with_state(|st| {
                (
                    st.mouse_down(x, y),
                    st.drag.is_some(),
                    st.bar.grab.is_some(),
                )
            })
            .unwrap_or_default();
            if dragging || grabbing {
                // SAFETY: our own window.
                unsafe { SetCapture(hwnd) };
            }
            emit(action);
            invalidate(hwnd);
        }
        WM_LBUTTONUP => {
            let (x, _) = point(lparam);
            with_state(|st| {
                st.drag = None;
                st.bar_release(Some(x));
            });
            // SAFETY: releases a capture we may hold.
            unsafe {
                let _ = ReleaseCapture();
            }
            invalidate(hwnd);
        }
        WM_CAPTURECHANGED => {
            with_state(|st| {
                st.drag = None;
                st.bar_release(None);
            });
        }
        WM_MOUSEWHEEL => {
            let delta = i32::from((wparam.0 >> 16) as u16 as i16);
            if with_state(|st| st.scroll_by(delta)) == Some(true) {
                invalidate(hwnd);
            }
        }
        WM_TIMER if wparam.0 == scrollbar::TIMER => {
            if with_state(State::bar_tick) == Some(true) {
                invalidate(hwnd);
            }
        }
        WM_KEYDOWN if wparam.0 as u16 == VK_ESCAPE.0 => {
            close(hwnd);
        }
        WM_KEYDOWN => {
            // SAFETY: plain key state query.
            let shift = unsafe { GetKeyState(i32::from(VK_SHIFT.0)) } < 0;
            let out = with_state(|st| st.key(wparam.0 as u16, shift)).unwrap_or_default();
            if !out.handled {
                // SAFETY: default processing with the arguments we were given.
                return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
            }
            access::finish_key(hwnd, out);
        }
        WM_TAB_ON => {
            let out = with_state(|st| st.key(VK_TAB.0, wparam.0 != 0)).unwrap_or_default();
            access::finish_key(hwnd, out);
        }
        WM_SETFOCUS | WM_KILLFOCUS => invalidate(hwnd),
        WM_GETOBJECT => {
            if let Some(r) = uia::get_object(hwnd, wparam, lparam, &access::UIA) {
                return r;
            }
            // SAFETY: default processing with the arguments we were given.
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        WM_CLOSE => close(hwnd),
        WM_COMMAND => {
            let edit = HWND(lparam.0 as *mut c_void);
            match ((wparam.0 >> 16) & 0xFFFF) as u32 {
                EN_SETFOCUS => {
                    with_state(|st| st.focus_edit(edit));
                    invalidate(hwnd);
                }
                EN_KILLFOCUS => {
                    let action = with_state(|st| st.commit(edit)).flatten();
                    invalidate(hwnd);
                    emit(action);
                }
                _ => {}
            }
        }
        #[cfg(feature = "plus")]
        WM_SEARCH_DONE => {
            with_state(State::search_done);
            invalidate(hwnd);
        }
        WM_REVERT => {
            let edit = HWND(lparam.0 as *mut c_void);
            with_state(|st| st.restore_text(edit));
        }
        WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC => {
            if let Some((text, bg, brush)) = EDIT_STYLE.get() {
                let hdc = HDC(wparam.0 as *mut c_void);
                // SAFETY: `hdc` is the control's device context for the duration of this message.
                unsafe {
                    SetTextColor(hdc, text);
                    SetBkColor(hdc, bg);
                }
                return LRESULT(brush.0 as isize);
            }
            // SAFETY: default processing with the arguments we were given.
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        WM_SETTINGCHANGE | WM_SYSCOLORCHANGE | WM_THEMECHANGED => {
            with_state(State::on_theme_change);
            invalidate(hwnd);
        }
        WM_DESTROY => {
            uia::disconnect(hwnd);
            // Dropping the state frees the Direct2D target and the GDI objects.
            STATE.with(|cell| cell.try_borrow_mut().ok().and_then(|mut s| s.take()));
            util::trim_working_set();
        }
        // SAFETY: default processing with the arguments we were given.
        _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
    LRESULT(0)
}

/// Close the window; taking the focus first commits a pending EDIT.
fn close(hwnd: HWND) {
    // SAFETY: our own window; no state borrow is held.
    unsafe {
        let _ = SetFocus(Some(hwnd));
        let _ = DestroyWindow(hwnd);
    }
}
