//! The support reminder: a small popup near the tray, styled like the flyout, that says
//! once in a long while that supporting the project is an option (rules in `crate::support`).
//!
//! It does not take focus when it appears (`WS_EX_NOACTIVATE`), unless a screen reader is
//! running: then it opens focused, on its first button. A click (or a UI Automation focus
//! request) makes it activatable, and from then on the keyboard works: Tab and Shift+Tab
//! move between the three controls, Enter or Space activates, Escape is "Not now". It exists
//! only while shown (the window and every Direct2D/DirectWrite object are created on demand
//! and destroyed on close) and closes by itself after a minute without interaction, a minute
//! that does not run while it has focus or the pointer is over it. Like the flyout, `show`
//! runs while the app is borrowed, so the outcome is only reported from the window
//! procedure, after the state borrow is released.

use super::flyout::{Rect, Target, colors, create_window, make_target, rounded, set_dwm_int};
use super::icon::{color_f, has_family};
use super::theme::{Theme, text_scale};
use super::uia::{self, Element, Op, Role};
use super::util;
use crate::color::{Rgb, ensure_contrast, mix, text_on};
use crate::i18n::{Key, Lang, tr};
use crate::support::KOFI_URL;
use std::cell::RefCell;
use std::sync::OnceLock;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dwm::{
    DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
    ValidateRect,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE, VK_RETURN,
    VK_SHIFT, VK_SPACE, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, DestroyWindow, GWL_EXSTYLE, GetClientRect, GetSystemMetrics, GetWindowLongPtrW,
    HWND_TOPMOST, IDC_ARROW, KillTimer, LoadCursorW, RegisterClassExW, SM_CXSCREEN, SM_CYSCREEN,
    SPI_GETSCREENREADER, SWP_NOACTIVATE, SWP_SHOWWINDOW, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, SetWindowTextW,
    SystemParametersInfoW, WM_DPICHANGED, WM_ERASEBKGND, WM_GETOBJECT, WM_KEYDOWN, WM_KILLFOCUS,
    WM_LBUTTONDOWN, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_PAINT, WM_SETFOCUS, WM_TIMER, WNDCLASSEXW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};
use windows::core::{BOOL, HSTRING, PCWSTR, w};
use windows_numerics::Vector2;

/// How the popup was closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// "Support on Ko-fi" (the page was opened).
    Kofi,
    NotNow,
    /// A minute without interaction.
    Timeout,
}

/// Reason and whether "Don't remind me again" was ticked; delivered through [`init`].
type OnClose = fn(Reason, bool);

static ON_CLOSE: OnceLock<OnClose> = OnceLock::new();

const WIDTH: f32 = 340.0;
const PAD: f32 = 16.0;
const MARGIN: f32 = 12.0;
const BOX: f32 = 16.0;
/// Interaction-free time after which the popup closes itself.
const AUTO_CLOSE_MS: u32 = 60_000;
const TIMER_CLOSE: usize = 1;
/// `WM_MOUSELEAVE` (not exposed by the bindings).
const WM_MOUSELEAVE: u32 = 0x02A3;
/// `MA_ACTIVATE` / `MA_NOACTIVATE`: whether a click activates the window.
const MA_ACTIVATE: isize = 1;
const MA_NOACTIVATE: isize = 3;
/// `D2DERR_RECREATE_TARGET`: the render target must be recreated.
const D2DERR_RECREATE_TARGET: windows::core::HRESULT = windows::core::HRESULT(0x8899000Cu32 as i32);

/// Register the window class. Once, on the UI thread.
pub fn init(on_close: OnClose) {
    let _ = ON_CLOSE.set(on_close);
    // SAFETY: plain class registration; the class name is copied by the call.
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else {
            return;
        };
        let class = class_name();
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wnd_proc),
            hInstance: HINSTANCE(module.0),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(class.as_ptr()),
            ..Default::default()
        };
        RegisterClassExW(&wc);
    }
}

fn class_name() -> Vec<u16> {
    util::wide("NitorSupport")
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Hit {
    None,
    Check,
    Kofi,
    NotNow,
}

/// Keyboard order: the same as the reading order on screen.
const ORDER: [Hit; 3] = [Hit::Check, Hit::NotNow, Hit::Kofi];

#[derive(Default)]
struct Layout {
    width: f32,
    height: f32,
    scale: f32,
    title: Rect,
    body: Rect,
    check: Rect,
    check_box: Rect,
    check_label: Rect,
    kofi: Rect,
    not_now: Rect,
}

impl Layout {
    fn hit(&self, x: f32, y: f32) -> Hit {
        if self.kofi.contains(x, y) {
            Hit::Kofi
        } else if self.not_now.contains(x, y) {
            Hit::NotNow
        } else if self.check.contains(x, y) {
            Hit::Check
        } else {
            Hit::None
        }
    }

    fn rect(&self, hit: Hit) -> Rect {
        match hit {
            Hit::Kofi => self.kofi,
            Hit::NotNow => self.not_now,
            Hit::Check => self.check,
            Hit::None => Rect::default(),
        }
    }
}

/// Width and height of `text` set in `format` within `max_w`.
fn measure(
    dwrite: &IDWriteFactory,
    format: &IDWriteTextFormat,
    text: &str,
    max_w: f32,
) -> (f32, f32) {
    let wide: Vec<u16> = text.encode_utf16().collect();
    let mut m = DWRITE_TEXT_METRICS::default();
    // SAFETY: valid factory and format; the layout and metrics are local.
    let ok = unsafe {
        dwrite
            .CreateTextLayout(&wide, format, max_w, 10_000.0)
            .and_then(|l| l.GetMetrics(&mut m))
    };
    match ok {
        Ok(()) => (m.widthIncludingTrailingWhitespace, m.height),
        Err(_) => (max_w, 0.0),
    }
}

/// The "Not now" button's outline: at least 3:1 against the popup (WCAG 1.4.11).
fn button_edge(bg: Rgb, text: Rgb) -> Rgb {
    ensure_contrast(mix(text, bg, 0.45), bg, 3.0)
}

struct Fonts {
    title: IDWriteTextFormat,
    body: IDWriteTextFormat,
    label: IDWriteTextFormat,
    button: IDWriteTextFormat,
}

struct State {
    hwnd: HWND,
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    text_font: &'static str,
    /// Win11 backdrop + corners were accepted by DWM.
    acrylic: bool,
    theme: Theme,
    lang: Lang,
    dpi: u32,
    /// The work area of the monitor it sits on, and the corner it is pinned to.
    work: RECT,
    right: bool,
    bottom: bool,
    fonts: Option<(u32, Fonts)>,
    /// Windows "Text size" (1.0 to 2.25), read when the popup opens.
    text_scale: f32,
    layout: Layout,
    target: Option<Target>,
    hover: Hit,
    /// The pointer is over the popup (a leave notification is pending).
    tracking_leave: bool,
    /// Whether clicks activate it (it is not `WS_EX_NOACTIVATE` any more).
    activatable: bool,
    /// The window has the keyboard focus.
    has_focus: bool,
    /// The control the keyboard is on (drawn with a focus ring); `None` until a key is used.
    focus: Hit,
    /// "Don't remind me again".
    dont_remind: bool,
}

/// Whether a screen reader is running (`SPI_GETSCREENREADER`).
fn screen_reader_running() -> bool {
    let mut on = BOOL(0);
    // SAFETY: `on` is valid for the call, as the query requires.
    unsafe {
        SystemParametersInfoW(
            SPI_GETSCREENREADER,
            0,
            Some(&mut on as *mut BOOL as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
            && on.as_bool()
    }
}

/// Let the popup take the keyboard focus (it opens without, and a click or a UI Automation
/// focus request is what changes that). Call with the state released.
fn activate(hwnd: HWND) {
    let first = with_state(|st| !std::mem::replace(&mut st.activatable, true)).unwrap_or(false);
    // SAFETY: our own window; focus calls fail harmlessly when Windows refuses them.
    unsafe {
        if first {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex & !(WS_EX_NOACTIVATE.0 as isize));
        }
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
    }
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Run `f` on the state, unless it does not exist or is borrowed (re-entrant message).
fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|cell| {
        cell.try_borrow_mut()
            .ok()
            .and_then(|mut s| s.as_mut().map(f))
    })
}

/// The popup exists exactly while it is shown.
pub fn is_open() -> bool {
    STATE.with(|s| !matches!(s.try_borrow(), Ok(s) if s.is_none()))
}

/// Show the popup near `anchor` (screen coordinates of a tray icon; `None`: the bottom right
/// of the primary screen). Without focus, unless a screen reader is running (then it is
/// focused, on its first button). Whether it was created.
pub fn show(anchor: Option<POINT>, lang: Lang) -> bool {
    if is_open() {
        return false;
    }
    let reader = screen_reader_running();
    let Some(mut st) = State::create(reader) else {
        return false;
    };
    st.lang = lang;
    st.text_scale = text_scale();
    if reader {
        st.focus = Hit::NotNow;
    }
    // SAFETY: plain system queries with valid out-pointers.
    let anchor = anchor.unwrap_or_else(|| unsafe {
        POINT {
            x: GetSystemMetrics(SM_CXSCREEN) - 1,
            y: GetSystemMetrics(SM_CYSCREEN) - 1,
        }
    });
    // SAFETY: as above.
    unsafe {
        let mon = MonitorFromPoint(anchor, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = GetMonitorInfoW(mon, &mut info);
        let (mut dx, mut dy) = (96, 96);
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        st.dpi = dx;
        st.work = info.rcWork;
    }
    st.right = anchor.x > (st.work.left + st.work.right) / 2;
    st.bottom = anchor.y > (st.work.top + st.work.bottom) / 2;
    if st.ensure_fonts().is_none() {
        return false;
    }
    let hwnd = st.hwnd;
    let (x, y, w, h) = st.geometry();
    STATE.with(|s| *s.borrow_mut() = Some(st));
    // SAFETY: plain window calls on our own window; the state borrow is released.
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            x,
            y,
            w,
            h,
            if reader {
                SWP_SHOWWINDOW
            } else {
                SWP_SHOWWINDOW | SWP_NOACTIVATE
            },
        );
        // The title is what a screen reader or the task switcher calls the window.
        let _ = SetWindowTextW(hwnd, &HSTRING::from(tr(lang, Key::SupportTitle)));
        SetTimer(Some(hwnd), TIMER_CLOSE, AUTO_CLOSE_MS, None);
    }
    if reader {
        activate(hwnd);
        uia::focus_changed(hwnd, &UIA, hit_id(Hit::NotNow));
    }
    // Without a screen reader it does not take the focus, so assistive technology is told
    // about it instead. Everything in it is also in Settings (Ko-fi button, the switch).
    let said = format!(
        "{}. {}",
        tr(lang, Key::SupportTitle),
        tr(lang, Key::SupportText)
    );
    uia::announce(hwnd, &UIA, &said);
    true
}

// ---------------------------------------------------------------------------
// UI Automation
// ---------------------------------------------------------------------------

static UIA: uia::Source = uia::Source {
    elements: uia_elements,
    act: uia_act,
    scroll: None,
};

fn hit_id(hit: Hit) -> i32 {
    uia::id_of(&format!("{hit:?}"))
}

fn uia_elements() -> Option<Vec<Element>> {
    with_state(|st| {
        let l = &st.layout;
        let rect = |r: Rect| RECT {
            left: r.l.round() as i32,
            top: r.t.round() as i32,
            right: r.r.round() as i32,
            bottom: r.b.round() as i32,
        };
        let t = |k: Key| tr(st.lang, k).to_string();
        let control = |hit: Hit, role: Role, key: Key| {
            let mut el = Element::new(hit_id(hit), role, t(key), rect(l.rect(hit)));
            el.focused = st.focus == hit;
            el
        };
        let mut check = control(Hit::Check, Role::CheckBox, Key::LblDontRemind);
        check.checked = st.dont_remind;
        vec![
            Element::new(
                uia::id_of("title"),
                Role::Text,
                t(Key::SupportTitle),
                rect(l.title),
            ),
            Element::new(
                uia::id_of("body"),
                Role::Text,
                t(Key::SupportText),
                rect(l.body),
            ),
            check,
            control(Hit::NotNow, Role::Button, Key::BtnNotNow),
            control(Hit::Kofi, Role::Button, Key::BtnSupport),
        ]
    })
}

fn uia_act(id: i32, op: Op) {
    let Some(hit) = ORDER.into_iter().find(|&h| hit_id(h) == id) else {
        return;
    };
    match (hit, op) {
        (Hit::Kofi, Op::Invoke) => finish(Reason::Kofi),
        (Hit::NotNow, Op::Invoke) => finish(Reason::NotNow),
        (Hit::Check, Op::Toggle) => {
            if let Some(hwnd) = with_state(|st| {
                st.dont_remind = !st.dont_remind;
                st.hwnd
            }) {
                restart_timer(hwnd);
                invalidate(hwnd);
                uia::value_changed(hwnd, &UIA, id);
            }
        }
        (_, Op::Focus) => {
            if let Some(hwnd) = with_state(|st| {
                st.focus = hit;
                st.hwnd
            }) {
                activate(hwnd);
                restart_timer(hwnd);
                invalidate(hwnd);
            }
        }
        _ => {}
    }
}

fn invalidate(hwnd: HWND) {
    // SAFETY: our own window.
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

/// Close without reporting (shutdown); whether it was open.
pub fn close() -> bool {
    STATE
        .with(|s| s.try_borrow_mut().ok().and_then(|mut s| s.take()))
        .map(|st| {
            drop(st);
            util::trim_working_set();
        })
        .is_some()
}

/// The system theme changed: restyle (also while open).
pub fn retheme() {
    let open = with_state(|st| {
        st.theme = Theme::read();
        set_dwm_int(
            st.hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            i32::from(!st.theme.taskbar_light),
        );
        if st.acrylic {
            set_dwm_int(st.hwnd, DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_TRANSIENTWINDOW.0);
        }
        st.hwnd
    });
    if let Some(hwnd) = open {
        // SAFETY: our own window.
        unsafe {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
}

/// Close for `reason` and report it. The state is taken out first, so the callback may
/// call back into this module.
fn finish(reason: Reason) {
    let state = STATE.with(|s| s.try_borrow_mut().ok().and_then(|mut s| s.take()));
    let Some(st) = state else { return };
    let dont_remind = st.dont_remind;
    drop(st);
    util::trim_working_set();
    if reason == Reason::Kofi {
        util::open_url(KOFI_URL);
    }
    if let Some(f) = ON_CLOSE.get() {
        f(reason, dont_remind);
    }
}

impl State {
    fn create(activatable: bool) -> Option<State> {
        // SAFETY: plain COM factory creation.
        let (d2d, dwrite) = unsafe {
            let d2d: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).ok()?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).ok()?;
            (d2d, dwrite)
        };
        let (hwnd, theme, acrylic) = create_window(
            &class_name(),
            if activatable {
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST
            } else {
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE
            },
        )?;
        let text_font = if has_family(&dwrite, "Segoe UI Variable Text") {
            "Segoe UI Variable Text"
        } else {
            "Segoe UI"
        };
        Some(State {
            hwnd,
            d2d,
            dwrite,
            text_font,
            acrylic,
            theme,
            lang: Lang::default(),
            dpi: 96,
            work: RECT::default(),
            right: true,
            bottom: true,
            fonts: None,
            text_scale: 1.0,
            layout: Layout::default(),
            target: None,
            hover: Hit::None,
            tracking_leave: false,
            activatable,
            has_focus: false,
            focus: Hit::None,
            dont_remind: false,
        })
    }

    fn scale(&self) -> f32 {
        self.dpi as f32 / 96.0
    }

    /// Window rectangle: pinned to its corner of the work area, inset by the margin.
    fn geometry(&self) -> (i32, i32, i32, i32) {
        let s = self.scale();
        let l = &self.layout;
        let (w, h) = (l.width as i32, l.height as i32);
        let m = (MARGIN * s).round() as i32;
        let x = if self.right {
            self.work.right - w - m
        } else {
            self.work.left + m
        };
        let y = if self.bottom {
            self.work.bottom - h - m
        } else {
            self.work.top + m
        };
        (
            x.clamp(self.work.left, (self.work.right - w).max(self.work.left)),
            y.clamp(self.work.top, (self.work.bottom - h).max(self.work.top)),
            w,
            h,
        )
    }

    fn ensure_fonts(&mut self) -> Option<()> {
        if self.fonts.as_ref().is_some_and(|(dpi, _)| *dpi == self.dpi) {
            return Some(());
        }
        let s = self.scale() * self.text_scale;
        let make = |size: f32, weight, align, para, wrap| -> Option<IDWriteTextFormat> {
            // SAFETY: factory call with valid arguments; the text format is ours.
            unsafe {
                let f = self
                    .dwrite
                    .CreateTextFormat(
                        &HSTRING::from(self.text_font),
                        None,
                        weight,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        size * s,
                        w!("en-us"),
                    )
                    .ok()?;
                f.SetTextAlignment(align).ok()?;
                f.SetParagraphAlignment(para).ok()?;
                f.SetWordWrapping(wrap).ok()?;
                Some(f)
            }
        };
        let (reg, semi) = (DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD);
        let (lead, mid) = (DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_CENTER);
        let (near, center) = (
            DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        );
        let wrap = DWRITE_WORD_WRAPPING_WRAP;
        let fonts = Fonts {
            title: make(14.0, semi, lead, near, wrap)?,
            body: make(12.0, reg, lead, near, wrap)?,
            label: make(12.0, reg, lead, center, wrap)?,
            button: make(12.0, reg, mid, center, wrap)?,
        };
        self.layout = self.build_layout(&fonts);
        self.fonts = Some((self.dpi, fonts));
        Some(())
    }

    /// Every rectangle, from the measured text: nothing is clipped at any text size, the
    /// buttons stack when they do not fit side by side.
    fn build_layout(&self, f: &Fonts) -> Layout {
        let s = self.scale();
        let (pad, gap, bpad) = (PAD * s, 8.0 * s, 14.0 * s);
        let w = WIDTH * s;
        let inner = w - 2.0 * pad;
        let text = |k: Key| tr(self.lang, k);
        let size = |font: &IDWriteTextFormat, k: Key, max_w: f32| {
            measure(&self.dwrite, font, text(k), max_w)
        };
        let title_h = size(&f.title, Key::SupportTitle, inner).1;
        let body_h = size(&f.body, Key::SupportText, inner).1;
        let label_x = (BOX + 8.0) * s;
        let check_h = size(&f.label, Key::LblDontRemind, inner - label_x)
            .1
            .max(24.0 * s);

        // Buttons: one row if both fit on it, else one above the other at full width.
        let one_line = |k: Key| size(&f.button, k, 10_000.0);
        let (kofi_w, kofi_h) = one_line(Key::BtnSupport);
        let (not_now_w, not_now_h) = one_line(Key::BtnNotNow);
        let kofi_w = (kofi_w + 2.0 * bpad).max(140.0 * s);
        let not_now_w = (not_now_w + 2.0 * bpad).max(96.0 * s);
        let row = kofi_w + gap + not_now_w <= inner;
        let tall = |h: f32| (h + 16.0 * s).max(32.0 * s);

        let (mut y, left, right) = (14.0 * s, pad, w - pad);
        let title = Rect::new(left, y, right, y + title_h);
        y += title_h + 4.0 * s;
        let body = Rect::new(left, y, right, y + body_h);
        y += body_h + 10.0 * s;
        let check = Rect::new(left, y, right, y + check_h);
        y += check_h + 12.0 * s;
        let (kofi, not_now);
        if row {
            let h = tall(kofi_h.max(not_now_h));
            kofi = Rect::new(right - kofi_w, y, right, y + h);
            not_now = Rect::new(kofi.l - gap - not_now_w, y, kofi.l - gap, y + h);
            y += h;
        } else {
            let h = tall(size(&f.button, Key::BtnNotNow, inner - 2.0 * bpad).1);
            not_now = Rect::new(left, y, right, y + h);
            y += h + gap;
            let h = tall(size(&f.button, Key::BtnSupport, inner - 2.0 * bpad).1);
            kofi = Rect::new(left, y, right, y + h);
            y += h;
        }
        Layout {
            width: w,
            height: y + pad,
            scale: s,
            title,
            body,
            check,
            check_box: Rect::new(
                check.l,
                check.cy() - BOX * s / 2.0,
                check.l + BOX * s,
                check.cy() + BOX * s / 2.0,
            ),
            check_label: Rect::new(check.l + label_x, check.t, check.r, check.b),
            kofi,
            not_now,
        }
    }

    fn ensure_target(&mut self) -> Option<()> {
        let mut rc = RECT::default();
        // SAFETY: valid window and out-pointer.
        unsafe { GetClientRect(self.hwnd, &mut rc).ok()? };
        let size = D2D_SIZE_U {
            width: (rc.right - rc.left).max(1) as u32,
            height: (rc.bottom - rc.top).max(1) as u32,
        };
        if let Some(t) = &self.target {
            // SAFETY: valid render target.
            unsafe {
                if t.rt.GetPixelSize() != size {
                    t.rt.Resize(&size).ok()?;
                }
            }
            return Some(());
        }
        self.target = Some(make_target(&self.d2d, self.hwnd, self.acrylic, size)?);
        Some(())
    }

    fn paint(&mut self) {
        if self.ensure_fonts().is_none() || self.ensure_target().is_none() {
            return;
        }
        let l = &self.layout;
        let s = l.scale;
        let colors = colors(&self.theme, self.acrylic);
        let accent = self.theme.tray_accent();
        let (Some((_, fonts)), Some(target)) = (&self.fonts, &self.target) else {
            return;
        };
        let (rt, brush) = (&target.rt, &target.brush);
        let pen = |color: Rgb, alpha: f32| {
            // SAFETY: the brush belongs to this render target.
            unsafe { brush.SetColor(&color_f(color, alpha)) };
            brush
        };
        let text = |t: &str, font: &IDWriteTextFormat, r: Rect, color: Rgb, alpha: f32| {
            let utf16: Vec<u16> = t.encode_utf16().collect();
            // SAFETY: valid format/brush from the same factory/target; `utf16` outlives the call.
            unsafe {
                rt.DrawText(
                    &utf16,
                    font,
                    &r.d2d(),
                    pen(color, alpha),
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    DWRITE_MEASURING_MODE_NATURAL,
                );
            }
        };
        let full = Rect::new(0.0, 0.0, l.width, l.height);
        let ring = self.theme.contrast.map_or(accent, |c| c.text);

        // SAFETY: BeginDraw/EndDraw bracket all drawing on this render target.
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&color_f(Rgb::BLACK, 0.0)));
            let (bg, alpha) = colors.bg;
            rt.FillRectangle(&full.d2d(), pen(bg, alpha));
        }
        text(
            tr(self.lang, Key::SupportTitle),
            &fonts.title,
            l.title,
            colors.text,
            1.0,
        );
        text(
            tr(self.lang, Key::SupportText),
            &fonts.body,
            l.body,
            colors.text,
            0.85,
        );

        // Checkbox.
        let b = l.check_box;
        // SAFETY: as above.
        unsafe {
            if self.dont_remind {
                rt.FillRoundedRectangle(&rounded(b, 3.0 * s), pen(accent, 1.0));
                let (x, y) = (b.l, b.t);
                for (p0, p1) in [((3.5, 8.5), (6.5, 11.5)), ((6.5, 11.5), (12.5, 4.5))] {
                    rt.DrawLine(
                        Vector2::new(x + p0.0 * s, y + p0.1 * s),
                        Vector2::new(x + p1.0 * s, y + p1.1 * s),
                        pen(text_on(accent), 1.0),
                        1.6 * s,
                        None,
                    );
                }
            } else {
                let edge = Rect::new(b.l + 0.5, b.t + 0.5, b.r - 0.5, b.b - 0.5);
                rt.DrawRoundedRectangle(&rounded(edge, 3.0 * s), pen(colors.text, 0.55), 1.0, None);
            }
        }
        text(
            tr(self.lang, Key::LblDontRemind),
            &fonts.label,
            l.check_label,
            colors.text,
            0.9,
        );

        // Buttons.
        let hot = |h: Hit| self.hover == h;
        // SAFETY: as above.
        unsafe {
            rt.FillRoundedRectangle(
                &rounded(l.kofi, 4.0 * s),
                pen(accent, if hot(Hit::Kofi) { 0.85 } else { 1.0 }),
            );
            rt.FillRoundedRectangle(
                &rounded(l.not_now, 4.0 * s),
                pen(colors.text, if hot(Hit::NotNow) { 0.16 } else { 0.08 }),
            );
        }
        text(
            tr(self.lang, Key::BtnSupport),
            &fonts.button,
            l.kofi,
            text_on(accent),
            1.0,
        );
        text(
            tr(self.lang, Key::BtnNotNow),
            &fonts.button,
            l.not_now,
            colors.text,
            1.0,
        );
        // SAFETY: as above.
        unsafe {
            let edge = Rect::new(
                l.not_now.l + 0.5,
                l.not_now.t + 0.5,
                l.not_now.r - 0.5,
                l.not_now.b - 0.5,
            );
            let line = button_edge(colors.bg.0, colors.text);
            rt.DrawRoundedRectangle(&rounded(edge, 4.0 * s), pen(line, 1.0), 1.0, None);
            // Keyboard focus: 2px ring, 2px away from the control.
            if self.focus != Hit::None {
                let r = l.rect(self.focus);
                let out = 3.0 * s;
                let around = Rect::new(r.l - out, r.t - out, r.r + out, r.b + out);
                rt.DrawRoundedRectangle(&rounded(around, 6.0 * s), pen(ring, 1.0), 2.0 * s, None);
            }
        }
        if !self.theme.is_win11 {
            // Windows 10: DWM draws no border for us.
            let edge = Rect::new(0.5, 0.5, l.width - 0.5, l.height - 0.5);
            // SAFETY: as above.
            unsafe { rt.DrawRectangle(&edge.d2d(), pen(colors.text, 0.2), 1.0, None) };
        }

        // SAFETY: closes the BeginDraw above.
        let end = unsafe { rt.EndDraw(None, None) };
        if matches!(end, Err(e) if e.code() == D2DERR_RECREATE_TARGET) {
            self.target = None;
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        // Release the render target before its window goes away.
        self.target = None;
        self.fonts = None;
        uia::disconnect(self.hwnd);
        // SAFETY: our own window, destroyed once on the thread that created it; this also
        // discards its auto-close timer.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_CLOSE);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn point(lparam: LPARAM) -> (f32, f32) {
    (
        f32::from(lparam.0 as u16 as i16),
        f32::from((lparam.0 >> 16) as u16 as i16),
    )
}

/// Interaction restarts the auto-close countdown.
fn restart_timer(hwnd: HWND) {
    // SAFETY: our own window; setting a timer with the same id replaces it.
    unsafe {
        SetTimer(Some(hwnd), TIMER_CLOSE, AUTO_CLOSE_MS, None);
    }
}

/// Tab and Shift+Tab move between the controls, Enter or Space activates, Escape is
/// "Not now". Any key restarts the countdown.
fn key_down(hwnd: HWND, vk: u16) {
    restart_timer(hwnd);
    let focus = with_state(|st| st.focus).unwrap_or(Hit::None);
    match vk {
        v if v == VK_ESCAPE.0 => finish(Reason::NotNow),
        v if v == VK_TAB.0 => {
            // SAFETY: plain key state query.
            let back = unsafe { GetKeyState(i32::from(VK_SHIFT.0)) } < 0;
            let at = ORDER.iter().position(|&h| h == focus);
            let n = ORDER.len();
            let next = match (at, back) {
                (None, false) => 0,
                (None, true) => n - 1,
                (Some(i), false) => (i + 1) % n,
                (Some(i), true) => (i + n - 1) % n,
            };
            with_state(|st| st.focus = ORDER[next]);
            invalidate(hwnd);
            uia::focus_changed(hwnd, &UIA, hit_id(ORDER[next]));
        }
        v if v == VK_RETURN.0 || v == VK_SPACE.0 => match focus {
            Hit::Kofi => finish(Reason::Kofi),
            Hit::NotNow => finish(Reason::NotNow),
            Hit::Check if vk == VK_SPACE.0 => {
                with_state(|st| st.dont_remind = !st.dont_remind);
                invalidate(hwnd);
                uia::value_changed(hwnd, &UIA, hit_id(Hit::Check));
            }
            _ => {}
        },
        _ => {}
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
        WM_MOUSEACTIVATE => {
            let on = with_state(|st| st.activatable).unwrap_or(false);
            return LRESULT(if on { MA_ACTIVATE } else { MA_NOACTIVATE });
        }
        WM_SETFOCUS => {
            with_state(|st| st.has_focus = true);
        }
        WM_KILLFOCUS => {
            with_state(|st| {
                st.has_focus = false;
                st.focus = Hit::None;
            });
            restart_timer(hwnd);
            invalidate(hwnd);
        }
        WM_KEYDOWN => key_down(hwnd, wparam.0 as u16),
        WM_GETOBJECT => {
            if let Some(r) = uia::get_object(hwnd, wparam, lparam, &UIA) {
                return r;
            }
            // SAFETY: default processing with the arguments we were given.
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        WM_TIMER if wparam.0 == TIMER_CLOSE => {
            // No countdown while it has focus or the pointer is over it.
            if with_state(|st| st.has_focus || st.tracking_leave).unwrap_or(false) {
                restart_timer(hwnd);
            } else {
                finish(Reason::Timeout);
            }
        }
        WM_DPICHANGED => {
            let dpi = (wparam.0 & 0xFFFF) as u32;
            let geo = with_state(|st| {
                (std::mem::replace(&mut st.dpi, dpi) != dpi && st.ensure_fonts().is_some())
                    .then(|| st.geometry())
            })
            .flatten();
            if let Some((x, y, w, h)) = geo {
                // SAFETY: our own window; no state borrow is held.
                unsafe {
                    let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOACTIVATE);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
        }
        WM_MOUSEMOVE => {
            let (x, y) = point(lparam);
            let changed = with_state(|st| {
                let h = st.layout.hit(x, y);
                let changed = std::mem::replace(&mut st.hover, h) != h;
                if !std::mem::replace(&mut st.tracking_leave, true) {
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
                changed
            });
            if changed == Some(true) {
                restart_timer(hwnd);
                // SAFETY: our own window.
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
        }
        WM_MOUSELEAVE => {
            with_state(|st| {
                st.hover = Hit::None;
                st.tracking_leave = false;
            });
            restart_timer(hwnd);
            // SAFETY: our own window.
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
        }
        WM_LBUTTONDOWN => {
            let (x, y) = point(lparam);
            let hit = with_state(|st| st.layout.hit(x, y)).unwrap_or(Hit::None);
            match hit {
                Hit::Kofi => finish(Reason::Kofi),
                Hit::NotNow => finish(Reason::NotNow),
                Hit::Check => {
                    with_state(|st| st.dont_remind = !st.dont_remind);
                    restart_timer(hwnd);
                    // SAFETY: our own window.
                    unsafe {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                Hit::None => {}
            }
            // A click on the popup itself is what lets the keyboard in.
            if matches!(hit, Hit::Check | Hit::None) {
                activate(hwnd);
            }
        }
        // SAFETY: default processing with the arguments we were given.
        _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::contrast_ratio;

    #[test]
    fn not_now_edge_is_visible() {
        // The popup's light and dark surfaces, and a high contrast scheme.
        for (bg, text) in [
            (Rgb::new(0xF9, 0xF9, 0xF9), Rgb::new(0x1B, 0x1B, 0x1B)),
            (Rgb::new(0x2C, 0x2C, 0x2C), Rgb::WHITE),
            (Rgb::BLACK, Rgb::WHITE),
        ] {
            assert!(contrast_ratio(button_edge(bg, text), bg) >= 3.0);
        }
    }
}
