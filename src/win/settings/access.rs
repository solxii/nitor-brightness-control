//! Keyboard and UI Automation for the Settings window: the Tab order over controls and text
//! fields, keys on the focused control, the focus ring, and the elements that screen readers
//! and voice control see. A child module of `settings`, so it builds on that file's pieces.

use super::*;
use crate::win::uia::{self, Element, Op, Role, Scroll, Scroller};

/// Where the keyboard focus can be.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Stop {
    Ctl(Ctl),
    /// One thumb of monitor `i`'s brightness limits.
    Handle(usize, Handle),
    /// A text field: monitor index (0 for a global field) and kind.
    Field(usize, Kind),
}

/// What a key press did; applied by `finish_key` once the state is released.
#[derive(Default)]
pub(super) struct KeyOut {
    pub(super) action: Option<Action>,
    /// A text field to give the focus to.
    pub(super) edit: Option<HWND>,
    /// The key was used (otherwise it goes to `DefWindowProcW`).
    pub(super) handled: bool,
    /// The focused element (for UIA events), and whether it changed.
    pub(super) focus: Option<i32>,
    pub(super) moved: bool,
}

pub(super) static UIA: uia::Source = uia::Source {
    elements: uia_elements,
    act: uia_act,
    scroll: Some(Scroller {
        view: uia_view,
        by: uia_scroll,
    }),
};

fn uia_elements() -> Option<Vec<Element>> {
    with_state(|st| st.elements())
}

fn uia_view() -> Option<(f64, f64)> {
    with_state(|st| st.scroll_view()).flatten()
}

fn uia_scroll(by: Scroll) {
    if let Some((hwnd, true)) = with_state(|st| (st.hwnd, st.scroll_cmd(by))) {
        invalidate(hwnd);
    }
}

fn uia_act(id: i32, op: Op) {
    if let Some((hwnd, out)) = with_state(|st| (st.hwnd, st.uia_op(id, op))) {
        finish_key(hwnd, out);
    }
}

/// Apply a `KeyOut` with the state released: focus a field, run the action, repaint, and
/// tell assistive technology what changed.
pub(super) fn finish_key(hwnd: HWND, out: KeyOut) {
    if let Some(edit) = out.edit {
        // SAFETY: our own child window; selecting all mirrors Tab into a dialog field.
        unsafe {
            let _ = SetFocus(Some(edit));
            SendMessageW(
                edit,
                windows::Win32::UI::Controls::EM_SETSEL,
                Some(WPARAM(0)),
                Some(LPARAM(-1)),
            );
        }
    } else if out.moved {
        // A control of the window itself: the window holds the keyboard focus (a no-op
        // after a key press; needed when UI Automation moves the focus here).
        // SAFETY: our own window; no state borrow is held.
        unsafe {
            let _ = SetFocus(Some(hwnd));
        }
    }
    let changed = out.action.is_some();
    emit(out.action);
    invalidate(hwnd);
    if let Some(id) = out.focus {
        if out.moved && out.edit.is_none() {
            uia::focus_changed(hwnd, &UIA, id);
        }
        if changed {
            uia::value_changed(hwnd, &UIA, id);
        }
    }
}

fn same_group(a: Ctl, b: Ctl) -> bool {
    match (a, b) {
        (Ctl::Choice(x, _), Ctl::Choice(y, _)) => x == y,
        (Ctl::Swatch(i, _), Ctl::Swatch(j, _)) => i == j,
        #[cfg(feature = "plus")]
        (Ctl::Auto(x), Ctl::Auto(y)) => automation::same_group(x, y),
        _ => false,
    }
}

/// The same place for the Tab order: equal, or options of one choice.
fn same_place(a: Stop, b: Stop) -> bool {
    a == b || matches!((a, b), (Stop::Ctl(x), Stop::Ctl(y)) if same_group(x, y))
}

/// Reading order: by row (a row's controls share its center line), then left to right.
fn order(r: Rect) -> (i32, i32) {
    (r.cy().round() as i32, r.l.round() as i32)
}

fn stop_id(stop: Stop) -> i32 {
    uia::id_of(&format!("{stop:?}"))
}

impl State {
    pub(super) fn role(&self, c: Ctl) -> Role {
        match c {
            Ctl::Toggle(_) => Role::CheckBox,
            Ctl::Choice(..) | Ctl::Swatch(..) => Role::Radio,
            Ctl::Slider(_) => Role::Slider,
            Ctl::Button(_) => Role::Button,
            #[cfg(feature = "plus")]
            Ctl::Auto(a) => automation::auto_role(a),
        }
    }

    fn checked(&self, c: Ctl) -> bool {
        match c {
            Ctl::Toggle(t) => self.toggle_on(t),
            #[cfg(feature = "plus")]
            Ctl::Auto(a) => self.auto_checked(a),
            _ => false,
        }
    }

    fn selected(&self, c: Ctl) -> bool {
        match c {
            Ctl::Choice(c, k) => self.choice_selected(c, k),
            Ctl::Swatch(i, k) => self
                .snap
                .monitors
                .get(i)
                .is_some_and(|m| m.color == PALETTE[k]),
            #[cfg(feature = "plus")]
            Ctl::Auto(a) => self.auto_selected(a),
            _ => false,
        }
    }

    /// The monitor a control belongs to, for its accessible name.
    fn monitor_of(&self, stop: Stop) -> Option<usize> {
        let i = match stop {
            Stop::Handle(i, _) => i,
            Stop::Ctl(Ctl::Toggle(Toggle::Shown(i)))
            | Stop::Ctl(Ctl::Slider(Slide::Range(i)))
            | Stop::Ctl(Ctl::Button(Btn::Color(i) | Btn::Up(i) | Btn::Down(i)))
            | Stop::Ctl(Ctl::Swatch(i, _)) => i,
            #[cfg(feature = "plus")]
            Stop::Ctl(Ctl::Auto(a)) => automation::auto_monitor(a)?,
            Stop::Field(i, kind) if matches!(kind, Kind::Alias | Kind::Badge | Kind::Hex) => i,
            _ => return None,
        };
        (i < self.snap.monitors.len()).then_some(i)
    }

    /// A slider's value and bounds, in the units it shows.
    fn range(&self, stop: Stop) -> Option<uia::Range> {
        match stop {
            Stop::Ctl(Ctl::Slider(Slide::Interval)) => Some(uia::Range {
                value: f64::from(self.snap.config.general.write_interval_ms),
                min: f64::from(INTERVAL_MIN),
                max: f64::from(INTERVAL_MAX),
                step: f64::from(INTERVAL_STEP),
            }),
            Stop::Handle(i, h) => {
                let ms = self.mon_settings(i);
                let v = if h == Handle::Min { ms.min } else { ms.max };
                Some(uia::Range {
                    value: f64::from(v),
                    min: 0.0,
                    max: 100.0,
                    step: 1.0,
                })
            }
            #[cfg(feature = "plus")]
            Stop::Ctl(Ctl::Auto(a)) => self.auto_range(a),
            _ => None,
        }
    }

    /// The unit a slider's value is spoken in.
    fn unit(&self, stop: Stop) -> &'static str {
        match stop {
            Stop::Ctl(Ctl::Slider(Slide::Interval)) => "ms",
            #[cfg(feature = "plus")]
            Stop::Ctl(Ctl::Auto(automation::AutoCtl::Color(_))) => "K",
            _ => "%",
        }
    }

    /// Move a slider to `value` the way a drag to that spot would.
    fn set_value(&mut self, layout: &Layout, stop: Stop, value: f64) -> Option<Action> {
        let r = self.range(stop)?;
        let (rect, drag) = match stop {
            Stop::Ctl(c @ Ctl::Slider(Slide::Interval)) => (layout.rect_of(c)?, Drag::Interval),
            Stop::Handle(i, h) => (
                layout.rect_of(Ctl::Slider(Slide::Range(i)))?,
                Drag::Handle(i, h),
            ),
            #[cfg(feature = "plus")]
            Stop::Ctl(c @ Ctl::Auto(a)) => (layout.rect_of(c)?, Drag::Level(a)),
            _ => return None,
        };
        let frac = ((value.clamp(r.min, r.max) - r.min) / (r.max - r.min)) as f32;
        let x = x_at(rect, self.scale(), frac);
        let prev = self.drag.replace(drag);
        let action = self.drag_to(layout, x);
        self.drag = prev;
        action
    }

    /// Everything the keyboard can reach, in reading order. A choice is one stop (its
    /// selected option); limits have one stop per thumb.
    fn stops(&self, layout: &Layout) -> Vec<(Stop, Rect)> {
        let mut out: Vec<(Stop, Rect)> = Vec::new();
        for node in &layout.nodes {
            match *node {
                Node::Ctl(Ctl::Slider(Slide::Range(i)), r) => {
                    out.push((Stop::Handle(i, Handle::Min), r));
                    out.push((Stop::Handle(i, Handle::Max), r));
                }
                Node::Ctl(c, r) if self.enabled(c) && self.role(c) == Role::Radio => {
                    let at = out
                        .iter()
                        .position(|(s, _)| matches!(*s, Stop::Ctl(o) if same_group(o, c)));
                    match at {
                        Some(k) if self.selected(c) => out[k] = (Stop::Ctl(c), r),
                        Some(_) => {}
                        None => out.push((Stop::Ctl(c), r)),
                    }
                }
                Node::Ctl(c, r) if self.enabled(c) => out.push((Stop::Ctl(c), r)),
                Node::Field { rect, mon, kind } => out.push((Stop::Field(mon, kind), rect)),
                _ => {}
            }
        }
        out.sort_by_key(|(_, r)| order(*r));
        out
    }

    /// The EDIT of a field stop.
    fn edit_for(&self, mon: usize, kind: Kind) -> Option<HWND> {
        let id = self.snap.monitors.get(mon).map(|m| m.id.as_str());
        self.edits
            .iter()
            .find(|e| e.kind == kind && (e.mon.is_empty() || Some(e.mon.as_str()) == id))
            .map(|e| e.hwnd)
    }

    /// An EDIT got the focus (click or Tab): it is the focus stop now.
    pub(super) fn focus_edit(&mut self, edit: HWND) {
        let Some(e) = self.edits.iter().find(|e| e.hwnd == edit) else {
            return;
        };
        let mon = if e.mon.is_empty() {
            Some(0)
        } else {
            self.snap.monitors.iter().position(|m| m.id == e.mon)
        };
        if let Some(mon) = mon {
            self.focus = Some(Stop::Field(mon, e.kind));
        }
    }

    /// A click on `ctl` puts the focus there (without the ring: that is for the keyboard).
    pub(super) fn focus_click(&mut self, ctl: Ctl) {
        self.focus_visible = false;
        self.focus = Some(match (ctl, self.drag) {
            (Ctl::Slider(Slide::Range(_)), Some(Drag::Handle(i, h))) => Stop::Handle(i, h),
            _ => Stop::Ctl(ctl),
        });
    }

    fn focus_on(&mut self, stop: Stop, r: Rect) -> Option<HWND> {
        self.focus = Some(stop);
        self.focus_y = r.cy();
        self.ensure_visible(r);
        match stop {
            Stop::Field(mon, kind) => self.edit_for(mon, kind),
            _ => None,
        }
    }

    /// Scroll so that `r` (content coordinates) is in view, with a margin.
    fn ensure_visible(&mut self, r: Rect) {
        let m = 16.0 * self.scale();
        let h = self.client_height();
        if r.t - m < self.scroll {
            self.scroll_to(r.t - m);
        } else if r.b + m > self.scroll + h {
            self.scroll_to(r.b + m - h);
        }
    }

    /// Arrows, Page Up/Down, Home/End without a slider: scroll the page.
    fn scroll_key(&mut self, vk: u16) -> bool {
        let by = match vk {
            v if v == VK_UP.0 => Scroll::Line(-1),
            v if v == VK_DOWN.0 => Scroll::Line(1),
            v if v == VK_PRIOR.0 => Scroll::Page(-1),
            v if v == VK_NEXT.0 => Scroll::Page(1),
            v if v == VK_HOME.0 => Scroll::Percent(0.0),
            v if v == VK_END.0 => Scroll::Percent(100.0),
            _ => return false,
        };
        self.scroll_cmd(by);
        true
    }

    /// Run a button, switch or option, as a click in its middle would.
    fn activate(&mut self, layout: &Layout, c: Ctl) -> Option<Action> {
        let r = layout.rect_of(c)?;
        let n = self.snap.monitors.len();
        let action = self.press(layout, c, r.cx());
        // Moving a monitor moves its card: keep the focus on the same monitor's button.
        let follow = match c {
            Ctl::Button(Btn::Up(i)) if i > 0 => Some(if i > 1 {
                Btn::Up(i - 1)
            } else {
                Btn::Down(i - 1)
            }),
            Ctl::Button(Btn::Down(i)) if i + 1 < n => Some(if i + 2 < n {
                Btn::Down(i + 1)
            } else {
                Btn::Up(i + 1)
            }),
            _ => None,
        };
        if let Some(b) = follow {
            self.focus = Some(Stop::Ctl(Ctl::Button(b)));
        }
        action
    }

    pub(super) fn key(&mut self, vk: u16, shift: bool) -> KeyOut {
        let layout = self.layout();
        let stops = self.stops(&layout);
        let mut out = KeyOut {
            handled: true,
            ..KeyOut::default()
        };
        let current = self
            .focus
            .and_then(|f| stops.iter().position(|(s, _)| same_place(*s, f)));

        if vk == VK_TAB.0 {
            self.focus_visible = true;
            let n = stops.len();
            if n == 0 {
                return out;
            }
            let next = match (current, shift) {
                (Some(p), false) => (p + 1) % n,
                (Some(p), true) => (p + n - 1) % n,
                // The focused control went away: continue from where it was.
                (None, false) if self.focus.is_some() => stops
                    .iter()
                    .position(|(_, r)| r.cy() > self.focus_y)
                    .unwrap_or(0),
                (None, true) if self.focus.is_some() => stops
                    .iter()
                    .rposition(|(_, r)| r.cy() < self.focus_y)
                    .unwrap_or(n - 1),
                (None, false) => 0,
                (None, true) => n - 1,
            };
            let (stop, r) = stops[next];
            out.edit = self.focus_on(stop, r);
            out.moved = true;
            out.focus = Some(stop_id(stop));
            return out;
        }

        let Some(p) = current else {
            out.handled = self.scroll_key(vk);
            return out;
        };
        let (stop, _) = stops[p];
        self.focus_visible = true;
        let activate = vk == VK_RETURN.0 || vk == VK_SPACE.0;
        match stop {
            Stop::Field(mon, kind) => {
                if activate {
                    out.edit = self.edit_for(mon, kind);
                } else {
                    out.handled = self.scroll_key(vk);
                }
            }
            _ if self.range(stop).is_some() => {
                let r = self.range(stop).unwrap_or_default();
                let to = match vk {
                    v if v == VK_LEFT.0 || v == VK_DOWN.0 => r.value - r.step,
                    v if v == VK_RIGHT.0 || v == VK_UP.0 => r.value + r.step,
                    v if v == VK_PRIOR.0 => r.value + 10.0 * r.step,
                    v if v == VK_NEXT.0 => r.value - 10.0 * r.step,
                    v if v == VK_HOME.0 => r.min,
                    v if v == VK_END.0 => r.max,
                    _ => {
                        out.handled = false;
                        return out;
                    }
                };
                out.action = self.set_value(&layout, stop, to);
            }
            Stop::Ctl(c) if self.role(c) == Role::Radio => {
                let step: isize = match vk {
                    v if v == VK_LEFT.0 || v == VK_UP.0 => -1,
                    v if v == VK_RIGHT.0 || v == VK_DOWN.0 => 1,
                    _ if activate => 0,
                    _ => {
                        out.handled = false;
                        return out;
                    }
                };
                let group: Vec<Ctl> = layout
                    .nodes
                    .iter()
                    .filter_map(|n| match *n {
                        Node::Ctl(o, _) if same_group(o, c) && self.enabled(o) => Some(o),
                        _ => None,
                    })
                    .collect();
                let at = group.iter().position(|&o| o == c).unwrap_or(0) as isize;
                let n = group.len().max(1) as isize;
                let Some(&to) = group.get((at + step).rem_euclid(n) as usize) else {
                    return out;
                };
                self.focus = Some(Stop::Ctl(to));
                out.moved = to != c;
                out.action = self.activate(&layout, to);
            }
            Stop::Ctl(c) => {
                if activate {
                    out.action = self.activate(&layout, c);
                } else {
                    out.handled = self.scroll_key(vk);
                }
            }
            // A thumb always has a range (handled above).
            Stop::Handle(..) => out.handled = false,
        }
        out.focus = self.focus.map(stop_id);
        out
    }

    // --- painting ---------------------------------------------------------

    /// The focus ring (content coordinates; drawn with the scroll transform in place).
    pub(super) fn draw_focus(&self, cv: &Canvas, layout: &Layout) {
        // SAFETY: plain focus query.
        if !self.focus_visible || unsafe { GetFocus() } != self.hwnd {
            return;
        }
        let Some(stop) = self.focus else { return };
        let Some((_, r)) = self
            .stops(layout)
            .into_iter()
            .find(|(s, _)| same_place(*s, stop))
        else {
            return;
        };
        let s = cv.s;
        let accent = self.theme.app_accent();
        let width = 2.0 * s;
        let r = match stop {
            Stop::Ctl(c) => layout.rect_of(c).unwrap_or(r),
            _ => r,
        };
        if let Some(range) = self.range(stop) {
            let frac = ((range.value - range.min) / (range.max - range.min)) as f32;
            let x = x_at(r, s, frac.clamp(0.0, 1.0));
            // 2 px ring, 2 px outside the thumb.
            cv.ring(x, r.cy(), (THUMB_R + 3.0) * s, width, accent, 1.0);
            return;
        }
        match stop {
            // Dots: 2 px outside their selection ring (which sits 2 px off the dot).
            Stop::Ctl(Ctl::Swatch(..)) => {
                cv.ring(r.cx(), r.cy(), (SWATCH_R + 6.0) * s, width, accent, 1.0)
            }
            Stop::Ctl(Ctl::Button(Btn::Color(_))) => {
                cv.ring(r.cx(), r.cy(), (MON_DOT_R + 6.0) * s, width, accent, 1.0);
            }
            // Everything else: the box, with the ring 2 px outside it (its center 3 px out).
            Stop::Ctl(c) if self.role(c) == Role::CheckBox => {
                let o = r.inset(-3.0 * s);
                cv.outline(o, (o.b - o.t) / 2.0, width, accent);
            }
            _ => {
                let o = r.inset(-3.0 * s);
                cv.outline(o, (RADIUS + 3.0) * s, width, accent);
            }
        }
    }

    // --- UI Automation ----------------------------------------------------

    /// The row title (and hint) next to a control at `r`.
    fn row_label(layout: &Layout, r: Rect) -> Option<(&str, Option<&str>)> {
        let cy = r.cy();
        layout.nodes.iter().find_map(|n| match n {
            Node::Label {
                title, sub, band, ..
            } if band.0 <= cy && cy <= band.1 => Some((title.as_str(), sub.as_deref())),
            _ => None,
        })
    }

    /// What a control is called: its own text first (so a voice command can say what is
    /// shown), then its row title, then its monitor.
    fn name_of(&self, layout: &Layout, stop: Stop, r: Rect) -> (String, Option<String>) {
        let lang = self.lang();
        let (title, hint) = match Self::row_label(layout, r) {
            Some((t, h)) => (Some(t.to_string()), h.map(str::to_string)),
            None => (None, None),
        };
        let own: Option<String> = match stop {
            Stop::Ctl(Ctl::Choice(c, k)) => Some(self.choice_label(c, k)),
            Stop::Ctl(Ctl::Swatch(_, k)) => {
                Some(tr_with(lang, Key::A11ySwatch, &(k + 1).to_string()))
            }
            Stop::Ctl(Ctl::Button(b)) => Some(tr(lang, btn_key(b)).to_string()),
            Stop::Handle(_, h) => Some(format!(
                "{}, {}",
                title.clone().unwrap_or_default(),
                tr(
                    lang,
                    if h == Handle::Min {
                        Key::A11yMin
                    } else {
                        Key::A11yMax
                    }
                )
            )),
            #[cfg(feature = "plus")]
            Stop::Ctl(Ctl::Auto(a)) => self.auto_label(a),
            Stop::Field(_, Kind::Hex) => Some(tr(lang, Key::A11yColor).to_string()),
            _ => None,
        };
        // The monitor header row is titled with the monitor's name: not repeated below.
        let header = matches!(
            stop,
            Stop::Ctl(Ctl::Button(Btn::Color(_) | Btn::Up(_) | Btn::Down(_)))
        );
        let mut parts: Vec<String> = Vec::new();
        match (own, title) {
            (Some(o), _) if matches!(stop, Stop::Handle(..)) => parts.push(o),
            (Some(o), Some(t)) if !header && o != t => {
                parts.push(o);
                parts.push(t);
            }
            (Some(o), _) => parts.push(o),
            (None, Some(t)) => parts.push(t),
            (None, None) => {}
        }
        if let Some(i) = self.monitor_of(stop) {
            parts.push(self.mon_name(i));
        }
        (parts.join(", "), hint)
    }

    /// Content rectangle to client `RECT`; empty when scrolled out of view.
    fn client_rect(&self, r: Rect) -> RECT {
        let (t, b) = (r.t - self.scroll, r.b - self.scroll);
        if b <= 0.0 || t >= self.client_height() {
            return RECT::default();
        }
        RECT {
            left: r.l.round() as i32,
            top: t.round() as i32,
            right: r.r.round() as i32,
            bottom: b.round() as i32,
        }
    }

    /// Every control (each option of a choice too), the section headings and the text
    /// lines, in reading order. Text fields are native EDITs: Windows exposes those itself.
    pub(super) fn elements(&self) -> Vec<Element> {
        let layout = self.layout();
        // SAFETY: plain focus query.
        let has_focus = unsafe { GetFocus() } == self.hwnd;
        let lang = self.lang();
        let mut items: Vec<(Rect, Element)> = Vec::new();
        let mut add = |stop: Stop, r: Rect, role: Role, st: &State| {
            let (name, help) = st.name_of(&layout, stop, r);
            let mut el = Element::new(stop_id(stop), role, name, st.client_rect(r));
            el.help = help;
            el.focused = has_focus && st.focus == Some(stop);
            if let Stop::Ctl(c) = stop {
                el.enabled = st.enabled(c);
                el.checked = st.checked(c);
                el.selected = st.selected(c);
            }
            if let Some(range) = st.range(stop) {
                el = el.with_range(range, st.unit(stop));
            }
            items.push((r, el));
        };
        for node in &layout.nodes {
            match *node {
                Node::Ctl(Ctl::Slider(Slide::Range(i)), r) => {
                    add(Stop::Handle(i, Handle::Min), r, Role::Slider, self);
                    add(Stop::Handle(i, Handle::Max), r, Role::Slider, self);
                }
                Node::Ctl(c, r) => add(Stop::Ctl(c), r, self.role(c), self),
                _ => {}
            }
        }
        // Text: headings, notes, and rows without a control (version line, monitor
        // state, current location).
        let has_ctl = |band: (f32, f32)| {
            layout.nodes.iter().any(|n| match n {
                Node::Ctl(_, r) | Node::Field { rect: r, .. } => {
                    band.0 <= r.cy() && r.cy() <= band.1
                }
                _ => false,
            })
        };
        for (k, node) in layout.nodes.iter().enumerate() {
            let (text, r, heading) = match node {
                Node::Heading(key, r) => (tr(lang, *key).to_string(), *r, true),
                #[cfg(feature = "plus")]
                Node::Note(text, r) => (text.clone(), *r, false),
                Node::Label {
                    title,
                    sub,
                    rect,
                    band,
                    ..
                } if !has_ctl(*band) => {
                    let value = layout.nodes.iter().find_map(|n| match n {
                        Node::Value(v, r) if band.0 <= r.cy() && r.cy() <= band.1 => Some(v),
                        _ => None,
                    });
                    let text = [Some(title), sub.as_ref(), value]
                        .into_iter()
                        .flatten()
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ");
                    (text, *rect, false)
                }
                _ => continue,
            };
            let id = uia::id_of(&format!("text {k} {text}"));
            let mut el = Element::new(id, Role::Text, text, self.client_rect(r));
            el.heading = heading;
            items.push((r, el));
        }
        items.sort_by_key(|(r, _)| order(*r));
        items.into_iter().map(|(_, e)| e).collect()
    }

    /// Run a UIA request on element `id`.
    fn uia_op(&mut self, id: i32, op: Op) -> KeyOut {
        let layout = self.layout();
        let mut out = KeyOut {
            handled: true,
            focus: Some(id),
            ..KeyOut::default()
        };
        let found = layout.nodes.iter().find_map(|n| match *n {
            Node::Ctl(Ctl::Slider(Slide::Range(i)), r) => [Handle::Min, Handle::Max]
                .into_iter()
                .map(|h| Stop::Handle(i, h))
                .find(|&s| stop_id(s) == id)
                .map(|s| (s, r)),
            Node::Ctl(c, r) => (stop_id(Stop::Ctl(c)) == id).then_some((Stop::Ctl(c), r)),
            _ => None,
        });
        let Some((stop, r)) = found else {
            return out;
        };
        match (op, stop) {
            (Op::Focus, _) => {
                self.focus_visible = true;
                out.edit = self.focus_on(stop, r);
                out.moved = true;
            }
            (Op::SetValue(v), _) => out.action = self.set_value(&layout, stop, v),
            (Op::Invoke | Op::Toggle | Op::Select, Stop::Ctl(c)) if self.enabled(c) => {
                out.action = self.activate(&layout, c);
            }
            _ => {}
        }
        out
    }

    /// Accessible names of the EDITs (they have no label window): set when they change.
    pub(super) fn name_edits(&mut self, layout: &Layout) {
        let names: Vec<String> = self
            .edits
            .iter()
            .map(|e| {
                let mon = if e.mon.is_empty() {
                    Some(0)
                } else {
                    self.snap.monitors.iter().position(|m| m.id == e.mon)
                };
                let Some(mon) = mon else {
                    return String::new();
                };
                let r = layout.field(mon, e.kind).unwrap_or_default();
                self.name_of(layout, Stop::Field(mon, e.kind), r).0
            })
            .collect();
        for (e, name) in self.edits.iter_mut().zip(names) {
            if !name.is_empty() && e.name != name {
                uia::name_edit(e.hwnd, &name);
                e.name = name;
            }
        }
    }
}
