//! The Settings window's scrollbar: a Windows 11 style overlay. The content always has the
//! full width. A thin line shows while the page scrolls; near the right edge it grows into a
//! draggable thumb (a click on the rest of the strip pages); it hides again 1.5 s after the
//! last scroll or hover. In high contrast, or with "Always show scrollbars" on, it stays
//! visible. The timer runs only while the bar is shown (and not hovered or dragged).
//!
//! `State::bar` is the one geometry used by painting and hit-testing. UI Automation sees the
//! scrolling through the window's Scroll pattern (see `access`).

use super::*;
use crate::win::uia::Scroll;
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};

/// Timer ID of the hide delay.
pub(super) const TIMER: usize = 1;
const IDLE_MS: u32 = 1500;
/// Thumb width while scrolling and when grown, gap to the window edge, the strip near the
/// edge that grows and catches the mouse, and the shortest thumb (all at 96 DPI).
const THIN: f32 = 2.0;
const WIDE: f32 = 8.0;
const INSET: f32 = 2.0;
const REACH: f32 = 16.0;
const MIN_THUMB: f32 = 32.0;

#[derive(Default)]
pub(super) struct BarState {
    /// Scrolled or hovered within the last 1.5 s.
    shown: bool,
    /// The mouse is in the strip near the edge.
    hot: bool,
    /// While dragging: where in the thumb it was grabbed (device pixels from its top).
    pub(super) grab: Option<f32>,
}

/// Where the scrollbar is, in client coordinates.
pub(super) struct Bar {
    /// The strip near the edge: where the mouse grows and grabs it.
    zone: Rect,
    thumb: Rect,
}

impl State {
    fn bar_always(&self) -> bool {
        self.theme.contrast.is_some() || self.theme.always_scrollbars
    }

    fn bar_wide(&self) -> bool {
        self.bar_always() || self.bar.hot || self.bar.grab.is_some()
    }

    fn in_reach(&self, x: f32) -> bool {
        x >= (WIDTH - REACH) * self.scale()
    }

    /// The scrollbar as it is now; `None` when it is hidden or everything fits.
    fn bar(&self, layout: &Layout) -> Option<Bar> {
        let max = self.max_scroll(layout);
        if max <= 0.0 || !(self.bar.shown || self.bar_always()) {
            return None;
        }
        let (s, h) = (self.scale(), self.client_height());
        let w = WIDTH * s;
        let len = (h * h / layout.height).max(MIN_THUMB * s).min(h);
        let top = self.scroll / max * (h - len);
        let right = w - INSET * s;
        let width = if self.bar_wide() { WIDE } else { THIN } * s;
        Some(Bar {
            zone: Rect::new(w - REACH * s, 0.0, w, h),
            thumb: Rect::new(right - width, top, right, top + len),
        })
    }

    /// Show the bar and (re)start the hide delay.
    pub(super) fn bar_wake(&mut self) {
        self.bar.shown = true;
        if !self.bar_always() {
            // SAFETY: our own window; setting the same timer again restarts it.
            unsafe { SetTimer(Some(self.hwnd), TIMER, IDLE_MS, None) };
        }
    }

    /// The hide delay ran out; returns whether the bar went away (repaint).
    pub(super) fn bar_tick(&mut self) -> bool {
        if self.bar.hot || self.bar.grab.is_some() {
            return false;
        }
        self.bar.shown = false;
        // SAFETY: our own window and timer.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER);
        }
        true
    }

    /// The mouse moved: grow the bar near the edge, or drag the thumb.
    pub(super) fn bar_move(&mut self, layout: &Layout, x: f32, y: f32) {
        if let Some(grab) = self.bar.grab {
            let travel = self
                .bar(layout)
                .map_or(0.0, |b| self.client_height() - (b.thumb.b - b.thumb.t));
            if travel > 0.0 {
                self.scroll_to((y - grab) / travel * self.max_scroll(layout));
            }
        } else if self.drag.is_none() {
            self.bar.hot = self.max_scroll(layout) > 0.0 && self.in_reach(x);
            if self.bar.hot {
                self.bar_wake();
            }
        }
    }

    /// A button press; returns whether the bar took it (grab the thumb, or page).
    pub(super) fn bar_down(&mut self, layout: &Layout, x: f32, y: f32) -> bool {
        let Some(bar) = self.bar(layout).filter(|b| b.zone.contains(x, y)) else {
            return false;
        };
        if y >= bar.thumb.t && y < bar.thumb.b {
            self.bar.grab = Some(y - bar.thumb.t);
        } else {
            self.scroll_cmd(Scroll::Page(if y < bar.thumb.t { -1 } else { 1 }));
        }
        self.bar_wake();
        true
    }

    /// The button was released at `x` (or the capture was lost).
    pub(super) fn bar_release(&mut self, x: Option<f32>) {
        if self.bar.grab.take().is_some() {
            self.bar.hot = x.is_some_and(|x| self.in_reach(x));
            self.bar_wake();
        }
    }

    /// The mouse left the window: hide after the delay.
    pub(super) fn bar_leave(&mut self) {
        self.bar.hot = false;
        if self.bar.shown {
            self.bar_wake();
        }
    }

    /// Scroll by a line, a page or to a position in percent; returns whether the view moved.
    pub(super) fn scroll_cmd(&mut self, by: Scroll) -> bool {
        let layout = self.layout();
        let line = NOTCH * self.scale();
        let page = (self.client_height() - line).max(line);
        let to = match by {
            Scroll::Percent(p) => p as f32 / 100.0 * self.max_scroll(&layout),
            Scroll::Line(n) => self.scroll + n as f32 * line,
            Scroll::Page(n) => self.scroll + n as f32 * page,
        };
        self.scroll_to(to)
    }

    /// Scroll position and visible share, in percent, for UI Automation; `None` if it all fits.
    pub(super) fn scroll_view(&self) -> Option<(f64, f64)> {
        let layout = self.layout();
        let max = self.max_scroll(&layout);
        (max > 0.0).then(|| {
            (
                f64::from(self.scroll / max * 100.0),
                f64::from(self.client_height() / layout.height * 100.0),
            )
        })
    }

    pub(super) fn draw_bar(&self, cv: &Canvas, layout: &Layout) {
        let Some(bar) = self.bar(layout) else {
            return;
        };
        let t = bar.thumb;
        if self.theme.contrast.is_some() {
            // High contrast: an opaque strip with an edge, and a solid thumb.
            cv.fill(bar.zone, 0.0, self.pal.page, 1.0);
            let edge = Rect::new(
                bar.zone.l,
                bar.zone.t,
                bar.zone.l + cv.s.max(1.0),
                bar.zone.b,
            );
            cv.fill(edge, 0.0, self.pal.text, 1.0);
            cv.fill(t, (t.r - t.l) / 2.0, self.pal.text, 1.0);
        } else {
            let alpha = if self.bar.grab.is_some() {
                0.7
            } else if self.bar_wide() {
                0.55
            } else {
                0.4
            };
            cv.fill(t, (t.r - t.l) / 2.0, self.pal.text, alpha);
        }
    }
}
