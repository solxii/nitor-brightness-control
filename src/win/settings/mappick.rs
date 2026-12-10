//! Nitor Plus: the offline map popup. An equirectangular world map from the embedded
//! Natural Earth data (`assets/world-110m.bin`): click to place a marker, mouse wheel to
//! zoom (1x-8x) around the cursor, drag to pan, then confirm. Themed like Settings (and
//! following Windows' high contrast and text size) and built on its drawing helpers (a
//! child module of `settings`). No network involved.
//!
//! Keyboard: the window holds the focus, on the map first. On the map the arrow keys move
//! the marker (1 degree, Shift 0.1), + and - zoom, Space marks the view center. Tab goes
//! map, Use, Cancel; Enter or Space presses a button, Enter on the map confirms, Esc
//! cancels. UI Automation sees the map (with its value as words) and both buttons.

use super::*;
use crate::auto::map::{View, decode_rings, round2};
use crate::win::uia::{self, Element, Op, Role};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ADD, VK_OEM_MINUS, VK_OEM_PLUS, VK_SUBTRACT};
use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, SWP_NOMOVE};

const WORLD: &[u8] = include_bytes!("../../../assets/world-110m.bin");
const MAP_CLASS: PCWSTR = w!("NitorMapPicker");
/// Client size in DIP: the map (2:1) above a bar with the coordinates and the buttons.
const MAP_W: f32 = 720.0;
const MAP_H: f32 = 360.0;
/// Least height of the bar (more with larger text).
const BAR_H: f32 = 64.0;
/// Pointer travel (DIP) that turns a click into a drag.
const SLOP: f32 = 4.0;
/// Zoom factor of one wheel notch or one + / - key press.
const NOTCH_ZOOM: f64 = 1.25;
/// Degrees one arrow key moves the marker, and with Shift.
const STEP: f64 = 1.0;
const STEP_FINE: f64 = 0.1;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Press {
    Use,
    Cancel,
}

/// Where the keyboard focus is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Focus {
    Map,
    Button(Press),
}

/// What a key press asks of the window; applied once the state is released.
#[derive(Default)]
struct KeyOut {
    handled: bool,
    close: bool,
    confirm: bool,
    /// The element that now has the focus (for UI Automation).
    focus: Option<i32>,
    /// The marker moved.
    value: bool,
}

/// The bottom bar: how tall it is, and its parts.
struct Bar {
    h: f32,
    buttons: [(Press, Rect); 2],
    /// Coordinates line and hint, from the left edge to the buttons.
    text: Rect,
    coords_h: f32,
}

static UIA: uia::Source = uia::Source {
    elements: uia_elements,
    act: uia_act,
    scroll: None,
};

fn uia_elements() -> Option<Vec<Element>> {
    with_map(|m| m.elements())
}

/// Run a UIA request; the actions that close the window happen with the state released.
fn uia_act(id: i32, op: Op) {
    let Some((hwnd, what)) = with_map(|m| (m.hwnd, m.uia_op(id, op))) else {
        return;
    };
    finish(hwnd, what);
}

struct DragState {
    from: (f32, f32),
    last: (f32, f32),
    moved: bool,
}

struct Map {
    hwnd: HWND,
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    text_font: &'static str,
    icon_font: &'static str,
    fonts: Fonts,
    /// `(dpi, text size)` the fonts were made for.
    font_key: (u32, u32),
    target: Option<Target>,
    /// All land rings as one even-odd path in `(lon, -lat)` degrees.
    land: Option<ID2D1PathGeometry>,
    theme: Theme,
    pal: Pal,
    accent: Rgb,
    lang: Lang,
    dpi: u32,
    /// Windows' text size (1.0 to 2.25).
    ts: f32,
    focus: Focus,
    /// Draw the focus ring (not after a mouse click).
    ring: bool,
    view: View,
    /// `(lon, lat)`, like the view.
    marker: Option<(f64, f64)>,
    drag: Option<DragState>,
    hover: Option<Press>,
    pick: fn(f64, f64),
}

thread_local! {
    static MAP: RefCell<Option<Map>> = const { RefCell::new(None) };
}

fn with_map<R>(f: impl FnOnce(&mut Map) -> R) -> Option<R> {
    MAP.with(|cell| {
        cell.try_borrow_mut()
            .ok()
            .and_then(|mut s| s.as_mut().map(f))
    })
}

/// Open the popup over `owner` (or bring the open one to the front). `initial` is the
/// current location `(lat, lon)`, if any; `pick` receives the confirmed point.
pub(super) fn open(
    owner: HWND,
    lang: Lang,
    dpi: u32,
    initial: Option<(f64, f64)>,
    pick: fn(f64, f64),
) {
    if let Some(hwnd) = with_map(|m| m.hwnd) {
        // SAFETY: our own window.
        unsafe {
            let _ = SetForegroundWindow(hwnd);
        }
        return;
    }
    if let Some(hwnd) = create(owner, lang, dpi, initial, pick) {
        // SAFETY: our own window.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetFocus(Some(hwnd));
        }
        invalidate(hwnd);
    }
}

/// The land as a single path geometry, in `(lon, -lat)` so a plain scale maps it.
fn land_geometry(d2d: &ID2D1Factory) -> Option<ID2D1PathGeometry> {
    let rings = decode_rings(WORLD)?;
    // SAFETY: factory and sink calls with valid arguments; the sink is closed before use.
    unsafe {
        let geometry = d2d.CreatePathGeometry().ok()?;
        let sink = geometry.Open().ok()?;
        sink.SetFillMode(D2D1_FILL_MODE_ALTERNATE);
        for ring in &rings {
            let pts: Vec<Vector2> = ring.iter().map(|&(x, y)| Vector2::new(x, -y)).collect();
            sink.BeginFigure(pts[0], D2D1_FIGURE_BEGIN_FILLED);
            sink.AddLines(&pts[1..]);
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        }
        sink.Close().ok()?;
        Some(geometry)
    }
}

fn create(
    owner: HWND,
    lang: Lang,
    dpi: u32,
    initial: Option<(f64, f64)>,
    pick: fn(f64, f64),
) -> Option<HWND> {
    let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU;
    // SAFETY: plain Win32/COM creation; every pointer passed outlives its call.
    unsafe {
        let hinst = HINSTANCE(GetModuleHandleW(None).ok()?.0);
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(map_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: crate::win::util::app_icon(false),
            hIconSm: crate::win::util::app_icon(true),
            lpszClassName: MAP_CLASS,
            ..Default::default()
        };
        // Fails harmlessly when the class exists from an earlier popup.
        RegisterClassExW(&wc);

        let s = dpi as f32 / 96.0;
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: (MAP_W * s).round() as i32,
            bottom: ((MAP_H + BAR_H) * s).round() as i32,
        };
        let _ = AdjustWindowRectExForDpi(&mut rc, style, false, WINDOW_EX_STYLE(0), dpi);
        let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
        // Centered over the Settings window.
        let mut at = RECT::default();
        let _ = GetWindowRect(owner, &mut at);
        let x = at.left + (at.right - at.left - w) / 2;
        let y = at.top + (at.bottom - at.top - h) / 2;

        let title = util::wide(tr(lang, Key::Plus(PlusKey::MapTitle)));
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            MAP_CLASS,
            PCWSTR(title.as_ptr()),
            style,
            x,
            y,
            w,
            h,
            Some(owner),
            None,
            Some(hinst),
            None,
        )
        .ok()?;

        let theme = Theme::read();
        let ts = theme::text_scale();
        set_dark(hwnd, !theme.apps_light);
        let state = (|| {
            let d2d: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).ok()?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).ok()?;
            let text_font = if has_family(&dwrite, "Segoe UI Variable Text") {
                "Segoe UI Variable Text"
            } else {
                "Segoe UI"
            };
            Some(Map {
                hwnd,
                land: land_geometry(&d2d),
                d2d,
                fonts: make_fonts(&dwrite, text_font, "Segoe UI", (dpi, ts))?,
                font_key: (dpi, ts.to_bits()),
                dwrite,
                text_font,
                icon_font: "Segoe UI",
                target: None,
                pal: pal(&theme, false),
                accent: theme.app_accent(),
                theme,
                lang,
                dpi,
                ts,
                focus: Focus::Map,
                ring: true,
                view: View::default(),
                marker: initial.map(|(lat, lon)| (lon, lat)),
                drag: None,
                hover: None,
                pick,
            })
        })();
        let Some(state) = state else {
            let _ = DestroyWindow(hwnd);
            return None;
        };
        MAP.with(|cell| *cell.borrow_mut() = Some(state));
        refit(hwnd);
        Some(hwnd)
    }
}

/// Element IDs for UI Automation.
fn map_id() -> i32 {
    uia::id_of("map")
}

fn press_id(p: Press) -> i32 {
    uia::id_of(match p {
        Press::Use => "use",
        Press::Cancel => "cancel",
    })
}

fn focus_id(f: Focus) -> i32 {
    match f {
        Focus::Map => map_id(),
        Focus::Button(p) => press_id(p),
    }
}

impl Map {
    fn scale(&self) -> f32 {
        self.dpi as f32 / 96.0
    }

    /// The map viewport in device pixels.
    fn size(&self) -> (f64, f64) {
        let s = f64::from(self.scale());
        (f64::from(MAP_W) * s, f64::from(MAP_H) * s)
    }

    fn label(&self, p: Press) -> &'static str {
        tr(
            self.lang,
            Key::Plus(match p {
                Press::Use => PlusKey::MapUse,
                Press::Cancel => PlusKey::MapCancel,
            }),
        )
    }

    fn pt(&self, key: PlusKey) -> &'static str {
        tr(self.lang, Key::Plus(key))
    }

    /// The marker as a short line: "41.89, 12.51".
    fn coords(&self) -> String {
        self.marker.map_or("–".to_string(), |(lon, lat)| {
            format!("{lat:.2}, {lon:.2}")
        })
    }

    /// Size of `text` in `face`, wrapped to `w` pixels.
    fn text_size(&self, face: Face, text: &str, w: f32) -> (f32, f32) {
        let fmt = self.fonts.get(face);
        let line = 20.0 * self.scale() * self.ts;
        text_size(&self.dwrite, fmt, text, w).unwrap_or((w, line))
    }

    /// The bar below the map: as tall as its text and buttons need, with the buttons
    /// right to left from the corner and the text filling the rest.
    fn bar(&self) -> Bar {
        let (s, ts) = (self.scale(), self.ts);
        let h = BTN * s * ts;
        let mut right = (MAP_W - PAD) * s;
        let buttons = [Press::Use, Press::Cancel].map(|p| {
            let w = self.text_size(Face::Mid, self.label(p), 100_000.0).0 + 28.0 * s;
            let r = Rect::new(right - w, 0.0, right, h);
            right = r.l - 8.0 * s;
            (p, r)
        });
        let text_w = (buttons[1].1.l - 2.0 * PAD * s).max(80.0 * s);
        let (coords_h, _) = self.text_size(Face::Semi, &self.coords(), text_w);
        let hint_h = self
            .text_size(Face::Caption, self.pt(PlusKey::MapHint), text_w)
            .1;
        let bar_h = (BAR_H * s)
            .max(coords_h + hint_h + 16.0 * s)
            .max(h + 2.0 * 10.0 * s);
        let top = MAP_H * s;
        let buttons = buttons.map(|(p, r)| {
            let t = top + (bar_h - h) / 2.0;
            (p, Rect::new(r.l, t, r.r, t + h))
        });
        let block = coords_h + hint_h;
        let t = top + (bar_h - block) / 2.0;
        Bar {
            h: bar_h,
            buttons,
            text: Rect::new(PAD * s, t, PAD * s + text_w, t + block),
            coords_h,
        }
    }

    /// The outer window size for the map and its bar at the current DPI and text size.
    fn outer_size(&self) -> (i32, i32) {
        let s = self.scale();
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: (MAP_W * s).round() as i32,
            bottom: (MAP_H * s + self.bar().h).round() as i32,
        };
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU;
        // SAFETY: plain call with a valid rectangle.
        unsafe {
            let _ = AdjustWindowRectExForDpi(&mut rc, style, false, WINDOW_EX_STYLE(0), self.dpi);
        }
        (rc.right - rc.left, rc.bottom - rc.top)
    }

    fn button_at(&self, x: f32, y: f32) -> Option<Press> {
        self.bar()
            .buttons
            .into_iter()
            .find(|(p, r)| r.contains(x, y) && self.enabled(*p))
            .map(|(p, _)| p)
    }

    fn enabled(&self, p: Press) -> bool {
        p == Press::Cancel || self.marker.is_some()
    }

    fn in_map(&self, x: f32, y: f32) -> bool {
        let s = self.scale();
        x >= 0.0 && y >= 0.0 && x < MAP_W * s && y < MAP_H * s
    }

    /// Windows' colors or text size changed: remake what depends on them. Returns
    /// whether anything did (the window may need another size).
    fn on_settings_change(&mut self) -> bool {
        let ts = theme::text_scale();
        let theme = Theme::read();
        if ts == self.ts && theme == self.theme {
            return false;
        }
        self.ts = ts;
        self.theme = theme;
        self.pal = pal(&theme, false);
        self.accent = theme.app_accent();
        set_dark(self.hwnd, !theme.apps_light);
        self.ensure_fonts();
        true
    }

    fn ensure_fonts(&mut self) {
        let key = (self.dpi, self.ts.to_bits());
        if key == self.font_key {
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
        }
    }

    // --- input ------------------------------------------------------------

    fn mouse_down(&mut self, x: f32, y: f32) -> Option<Press> {
        self.ring = false;
        if self.in_map(x, y) {
            self.focus = Focus::Map;
            self.drag = Some(DragState {
                from: (x, y),
                last: (x, y),
                moved: false,
            });
            return None;
        }
        let press = self.button_at(x, y);
        if let Some(p) = press {
            self.focus = Focus::Button(p);
        }
        press
    }

    fn mouse_move(&mut self, x: f32, y: f32) {
        self.hover = self.button_at(x, y);
        let (w, h) = self.size();
        let slop = SLOP * self.scale();
        let Some(d) = &mut self.drag else { return };
        d.moved |= (x - d.from.0).abs() > slop || (y - d.from.1).abs() > slop;
        if d.moved {
            let (dx, dy) = (f64::from(x - d.last.0), f64::from(y - d.last.1));
            self.view = self.view.pan(dx, dy, w, h);
        }
        d.last = (x, y);
    }

    /// A click (no drag) on the map moves the marker.
    fn mouse_up(&mut self, x: f32, y: f32) {
        let (w, h) = self.size();
        if let Some(d) = self.drag.take() {
            if !d.moved {
                self.marker = Some(self.view.to_geo(f64::from(x), f64::from(y), w, h));
            }
        }
    }

    fn wheel(&mut self, x: f32, y: f32, delta: i32) {
        let (w, h) = self.size();
        let factor = NOTCH_ZOOM.powf(f64::from(delta) / 120.0);
        self.view = self.view.zoom_at(f64::from(x), f64::from(y), w, h, factor);
    }

    /// Tab order: the map, Use (when there is a marker), Cancel.
    fn stops(&self) -> Vec<Focus> {
        let mut stops = vec![Focus::Map];
        if self.enabled(Press::Use) {
            stops.push(Focus::Button(Press::Use));
        }
        stops.push(Focus::Button(Press::Cancel));
        stops
    }

    /// Put the marker at the view's center (the first arrow key or Space with none).
    fn mark_center(&mut self) {
        let (w, h) = self.size();
        self.marker = Some(self.view.to_geo(w / 2.0, h / 2.0, w, h));
    }

    /// Move the marker by `(dlon, dlat)` degrees and keep it in view.
    fn nudge(&mut self, dlon: f64, dlat: f64) {
        let Some((lon, lat)) = self.marker else {
            self.mark_center();
            return;
        };
        let (lon, lat) = (
            round2((lon + dlon).clamp(-180.0, 180.0)),
            round2((lat + dlat).clamp(-90.0, 90.0)),
        );
        self.marker = Some((lon, lat));
        let (w, h) = self.size();
        let margin = f64::from(24.0 * self.scale());
        let (x, y) = self.view.to_screen(lon, lat, w, h);
        let shift = |v: f64, max: f64| v.clamp(margin, max - margin) - v;
        self.view = self.view.pan(shift(x, w), shift(y, h), w, h);
    }

    /// Zoom around the marker (or the center of the map) by `factor`.
    fn zoom_key(&mut self, factor: f64) {
        let (w, h) = self.size();
        let (x, y) = self.marker.map_or((w / 2.0, h / 2.0), |(lon, lat)| {
            self.view.to_screen(lon, lat, w, h)
        });
        self.view = self.view.zoom_at(x, y, w, h, factor);
    }

    fn key(&mut self, vk: u16, shift: bool) -> KeyOut {
        let mut out = KeyOut {
            handled: true,
            ..KeyOut::default()
        };
        self.ring = true;
        let step = if shift { STEP_FINE } else { STEP };
        let before = self.marker;
        match vk {
            v if v == VK_ESCAPE.0 => out.close = true,
            v if v == VK_TAB.0 => {
                let stops = self.stops();
                let at = stops.iter().position(|&f| f == self.focus).unwrap_or(0);
                let n = stops.len();
                self.focus = stops[if shift {
                    (at + n - 1) % n
                } else {
                    (at + 1) % n
                }];
                out.focus = Some(focus_id(self.focus));
            }
            v if v == VK_RETURN.0 || v == VK_SPACE.0 => match self.focus {
                Focus::Button(Press::Cancel) => out.close = true,
                Focus::Button(Press::Use) => out.confirm = true,
                Focus::Map if v == VK_RETURN.0 => out.confirm = self.marker.is_some(),
                Focus::Map => {
                    if self.marker.is_none() {
                        self.mark_center();
                    }
                }
            },
            v if self.focus == Focus::Map && v == VK_LEFT.0 => self.nudge(-step, 0.0),
            v if self.focus == Focus::Map && v == VK_RIGHT.0 => self.nudge(step, 0.0),
            v if self.focus == Focus::Map && v == VK_UP.0 => self.nudge(0.0, step),
            v if self.focus == Focus::Map && v == VK_DOWN.0 => self.nudge(0.0, -step),
            v if v == VK_ADD.0 || v == VK_OEM_PLUS.0 => self.zoom_key(NOTCH_ZOOM),
            v if v == VK_SUBTRACT.0 || v == VK_OEM_MINUS.0 => self.zoom_key(1.0 / NOTCH_ZOOM),
            _ => out.handled = false,
        }
        out.value = self.marker != before;
        out
    }

    // --- UI Automation ----------------------------------------------------

    fn client_rect(r: Rect) -> RECT {
        RECT {
            left: r.l.round() as i32,
            top: r.t.round() as i32,
            right: r.r.round() as i32,
            bottom: r.b.round() as i32,
        }
    }

    /// "Latitude 41.89, longitude 12.51", or "No location selected".
    fn value_text(&self) -> String {
        match self.marker {
            Some((lon, lat)) => self
                .pt(PlusKey::MapValue)
                .replacen("{}", &format!("{lat:.2}"), 1)
                .replacen("{}", &format!("{lon:.2}"), 1),
            None => self.pt(PlusKey::MapNoLocation).to_string(),
        }
    }

    fn elements(&self) -> Vec<Element> {
        let (w, h) = self.size();
        // SAFETY: plain focus query.
        let active = unsafe { GetFocus() } == self.hwnd;
        let mut map = Element::new(
            map_id(),
            Role::Custom,
            self.pt(PlusKey::MapLabel).to_string(),
            Self::client_rect(Rect::new(0.0, 0.0, w as f32, h as f32)),
        );
        map.value_text = Some(self.value_text());
        map.help = Some(self.pt(PlusKey::MapHint).to_string());
        map.focused = active && self.focus == Focus::Map;
        let mut els = vec![map];
        for (p, r) in self.bar().buttons {
            let mut el = Element::new(
                press_id(p),
                Role::Button,
                self.label(p).to_string(),
                Self::client_rect(r),
            );
            el.enabled = self.enabled(p);
            el.focused = active && self.focus == Focus::Button(p);
            els.push(el);
        }
        els
    }

    /// A UIA request: what the window should do once the state is released.
    fn uia_op(&mut self, id: i32, op: Op) -> UiaDo {
        let target = [Press::Use, Press::Cancel]
            .into_iter()
            .find(|&p| press_id(p) == id);
        match (op, target) {
            (Op::Invoke, Some(Press::Use)) if self.enabled(Press::Use) => UiaDo::Confirm,
            (Op::Invoke, Some(Press::Cancel)) => UiaDo::Close,
            (Op::Focus, _) => {
                self.ring = true;
                self.focus = target.map_or(Focus::Map, Focus::Button);
                UiaDo::Focus(focus_id(self.focus))
            }
            _ => UiaDo::Nothing,
        }
    }

    // --- painting ---------------------------------------------------------

    fn paint(&mut self) {
        self.ensure_fonts();
        if sync_target(&mut self.target, &self.d2d, self.hwnd, false).is_none() {
            return;
        }
        let Some(target) = &self.target else {
            return;
        };
        let s = self.scale();
        let cv = Canvas {
            rt: &target.rt,
            brush: &target.brush,
            fonts: &self.fonts,
            pal: &self.pal,
            s,
        };
        let (w, h) = self.size();
        let map = Rect::new(0.0, 0.0, w as f32, h as f32);
        let (ocean, land) = if self.pal.hc {
            (self.pal.page, self.pal.text)
        } else {
            let ocean = mix(self.pal.page, self.accent, 0.1);
            (ocean, mix(ocean, self.pal.text, 0.2))
        };
        let px = s.max(1.0);

        // SAFETY: BeginDraw/EndDraw bracket all drawing on this render target; the
        // geometry belongs to the same factory.
        unsafe {
            cv.rt.BeginDraw();
            cv.rt.Clear(Some(&color_f(self.pal.page, 1.0)));
            cv.rt.FillRectangle(&map.d2d(), cv.pen(ocean, 1.0));
            cv.rt
                .PushAxisAlignedClip(&map.d2d(), D2D1_ANTIALIAS_MODE_ALIASED);
            if let Some(geometry) = &self.land {
                let sc = self.view.scale(w, h) as f32;
                cv.rt.SetTransform(&Matrix3x2 {
                    M11: sc,
                    M12: 0.0,
                    M21: 0.0,
                    M22: sc,
                    M31: (w / 2.0 - self.view.lon * f64::from(sc)) as f32,
                    M32: (h / 2.0 + self.view.lat * f64::from(sc)) as f32,
                });
                cv.rt.FillGeometry(geometry, cv.pen(land, 1.0), None);
                cv.rt.SetTransform(&Matrix3x2::identity());
            }
            // Graticule every 30 degrees (not in high contrast: lines over solid land
            // would only add noise).
            let line = |a: (f64, f64), b: (f64, f64)| {
                cv.rt.DrawLine(
                    Vector2::new(a.0 as f32, a.1 as f32),
                    Vector2::new(b.0 as f32, b.1 as f32),
                    cv.pen(self.pal.text, 0.14),
                    px,
                    None,
                );
            };
            if !self.pal.hc {
                for lon in (-180..=180).step_by(30) {
                    let (x, _) = self.view.to_screen(f64::from(lon), 0.0, w, h);
                    line((x, 0.0), (x, h));
                }
                for lat in (-90..=90).step_by(30) {
                    let (_, y) = self.view.to_screen(0.0, f64::from(lat), w, h);
                    line((0.0, y), (w, y));
                }
            }
            if let Some((lon, lat)) = self.marker {
                let (x, y) = self.view.to_screen(lon, lat, w, h);
                self.draw_marker(&cv, x as f32, y as f32);
            }
            if self.ring && self.focus == Focus::Map {
                // Inside the map's edge: a halo for contrast, then the 2 px ring.
                let o = map.inset(3.0 * s);
                cv.outline(o, 0.0, 5.0 * s, self.pal.page);
                cv.outline(o, 0.0, 2.0 * s, self.accent);
            }
            cv.rt.PopAxisAlignedClip();
        }
        self.draw_bar(&cv);

        // SAFETY: closes the BeginDraw above.
        let end = unsafe { cv.rt.EndDraw(None, None) };
        if matches!(end, Err(e) if e.code() == D2DERR_RECREATE_TARGET) {
            self.target = None;
        }
    }

    /// A crosshair ring with a halo so it reads on land, ocean and both themes.
    fn draw_marker(&self, cv: &Canvas, x: f32, y: f32) {
        let s = cv.s;
        let (r, arm) = (7.0 * s, 14.0 * s);
        for (color, width) in [(self.pal.page, 5.0 * s), (self.accent, 2.0 * s)] {
            let brush = cv.pen(color, 1.0);
            // SAFETY: drawing between BeginDraw/EndDraw on our own render target.
            unsafe {
                cv.rt.DrawEllipse(&ellipse(x, y, r), brush, width, None);
                for (a, b) in [
                    ((x - arm, y), (x - r, y)),
                    ((x + r, y), (x + arm, y)),
                    ((x, y - arm), (x, y - r)),
                    ((x, y + r), (x, y + arm)),
                ] {
                    cv.rt.DrawLine(
                        Vector2::new(a.0, a.1),
                        Vector2::new(b.0, b.1),
                        brush,
                        width,
                        None,
                    );
                }
            }
        }
    }

    fn draw_bar(&self, cv: &Canvas) {
        let (s, pal) = (cv.s, cv.pal);
        let bar = self.bar();
        let text = bar.text;
        let coords = Rect::new(text.l, text.t, text.r, text.t + bar.coords_h);
        cv.text(&self.coords(), &cv.fonts.semi, coords, pal.text, 1.0);
        let hint = Rect::new(text.l, coords.b, text.r, text.b);
        let hint_text = self.pt(PlusKey::MapHint);
        cv.text(
            hint_text,
            &cv.fonts.caption,
            hint,
            pal.text,
            pal.weak(ui::CAPTION_ALPHA),
        );
        let on_accent = self
            .theme
            .contrast
            .map_or_else(|| text_on(self.accent), |c| c.highlight_text);
        for (p, r) in bar.buttons {
            let hot = self.hover == Some(p);
            let pad = Rect::new(r.l + 4.0 * s, r.t, r.r - 4.0 * s, r.b);
            match p {
                Press::Cancel => {
                    let (fill, text) = if hot {
                        (pal.hot, pal.hot_text)
                    } else {
                        (pal.btn_face, pal.btn_text)
                    };
                    cv.fill(r, RADIUS * s, fill.0, fill.1);
                    cv.frame(r, RADIUS * s, pal.ctl, 1.0);
                    cv.text(self.label(p), &cv.fonts.mid, pad, text, 1.0);
                }
                Press::Use if !self.enabled(p) && pal.hc => {
                    cv.frame(r, RADIUS * s, pal.gray, 1.0);
                    cv.text(self.label(p), &cv.fonts.mid, pad, pal.gray, 1.0);
                }
                Press::Use => {
                    let alpha = match (self.enabled(p), hot) {
                        (false, _) => 0.35,
                        (true, true) => 0.85,
                        _ => 1.0,
                    };
                    cv.fill(r, RADIUS * s, self.accent, alpha);
                    cv.text(self.label(p), &cv.fonts.mid, pad, on_accent, alpha.max(0.6));
                }
            }
            if self.ring && self.focus == Focus::Button(p) {
                let o = r.inset(-3.0 * s);
                cv.outline(o, (RADIUS + 3.0) * s, 2.0 * s, self.accent);
            }
        }
    }
}

/// What a UIA request makes the window do.
enum UiaDo {
    Nothing,
    Confirm,
    Close,
    Focus(i32),
}

/// Do what the state asked for, now that it is released.
fn finish(hwnd: HWND, what: UiaDo) {
    match what {
        UiaDo::Confirm => confirm(hwnd),
        UiaDo::Close => close(hwnd),
        UiaDo::Focus(id) => {
            // SAFETY: our own window.
            unsafe {
                let _ = SetFocus(Some(hwnd));
            }
            invalidate(hwnd);
            uia::focus_changed(hwnd, &UIA, id);
        }
        UiaDo::Nothing => {}
    }
}

/// Resize the window to what its map and bar need (after a DPI or text size change).
fn refit(hwnd: HWND) {
    let Some((w, h)) = with_map(|m| m.outer_size()) else {
        return;
    };
    // SAFETY: our own window; the state borrow is released.
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            w,
            h,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

/// Confirm the marker (if any) and close; the state borrow is released before `pick` runs.
fn confirm(hwnd: HWND) {
    if let Some(Some((pick, (lon, lat)))) = with_map(|m| m.marker.map(|p| (m.pick, p))) {
        pick(lat, lon);
        close(hwnd);
    }
}

/// Client coordinates of a `WM_MOUSEWHEEL` (it carries screen coordinates).
fn wheel_point(hwnd: HWND, lparam: LPARAM) -> (f32, f32) {
    let mut p = POINT {
        x: i32::from(lparam.0 as u16 as i16),
        y: i32::from((lparam.0 >> 16) as u16 as i16),
    };
    // SAFETY: valid window and in/out point.
    unsafe {
        let _ = ScreenToClient(hwnd, &mut p);
    }
    (p.x as f32, p.y as f32)
}

unsafe extern "system" fn map_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            with_map(Map::paint);
            // SAFETY: our own window.
            unsafe {
                let _ = ValidateRect(Some(hwnd), None);
            }
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_DPICHANGED => {
            let dpi = (wparam.0 & 0xFFFF) as u32;
            with_map(|m| m.dpi = dpi);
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
            with_map(Map::ensure_fonts);
            refit(hwnd);
            invalidate(hwnd);
        }
        WM_SETTINGCHANGE | WM_SYSCOLORCHANGE | WM_THEMECHANGED => {
            if with_map(Map::on_settings_change) == Some(true) {
                refit(hwnd);
                invalidate(hwnd);
            }
        }
        WM_LBUTTONDOWN => {
            let (x, y) = point(lparam);
            let press = with_map(|m| m.mouse_down(x, y)).flatten();
            match press {
                Some(Press::Use) => confirm(hwnd),
                Some(Press::Cancel) => close(hwnd),
                None => {
                    // SAFETY: our own window; keeps the drag when the pointer leaves it.
                    unsafe { SetCapture(hwnd) };
                    invalidate(hwnd);
                }
            }
        }
        WM_MOUSEMOVE => {
            let (x, y) = point(lparam);
            with_map(|m| m.mouse_move(x, y));
            invalidate(hwnd);
        }
        WM_LBUTTONUP => {
            let (x, y) = point(lparam);
            let moved = with_map(|m| {
                let before = m.marker;
                m.mouse_up(x, y);
                m.marker != before
            });
            // SAFETY: releases a capture we may hold.
            unsafe {
                let _ = ReleaseCapture();
            }
            invalidate(hwnd);
            if moved == Some(true) {
                uia::value_changed(hwnd, &UIA, map_id());
            }
        }
        WM_CAPTURECHANGED => {
            with_map(|m| m.drag = None);
        }
        WM_MOUSEWHEEL => {
            let delta = i32::from((wparam.0 >> 16) as u16 as i16);
            let (x, y) = wheel_point(hwnd, lparam);
            with_map(|m| m.wheel(x, y, delta));
            invalidate(hwnd);
        }
        WM_KEYDOWN => {
            // SAFETY: plain key state query.
            let shift = unsafe { GetKeyState(i32::from(VK_SHIFT.0)) } < 0;
            let out = with_map(|m| m.key(wparam.0 as u16, shift)).unwrap_or_default();
            if !out.handled {
                // SAFETY: default processing with the arguments we were given.
                return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
            }
            invalidate(hwnd);
            if let Some(id) = out.focus {
                uia::focus_changed(hwnd, &UIA, id);
            }
            if out.value {
                uia::value_changed(hwnd, &UIA, map_id());
            }
            if out.confirm {
                confirm(hwnd);
            }
            if out.close {
                close(hwnd);
            }
        }
        WM_SETFOCUS | WM_KILLFOCUS => invalidate(hwnd),
        WM_GETOBJECT => {
            if let Some(r) = uia::get_object(hwnd, wparam, lparam, &UIA) {
                return r;
            }
            // SAFETY: default processing with the arguments we were given.
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        WM_CLOSE => close(hwnd),
        WM_DESTROY => {
            uia::disconnect(hwnd);
            MAP.with(|cell| cell.try_borrow_mut().ok().and_then(|mut s| s.take()));
        }
        // SAFETY: default processing with the arguments we were given.
        _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
    LRESULT(0)
}

fn close(hwnd: HWND) {
    // SAFETY: our own window; no state borrow is held.
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}
