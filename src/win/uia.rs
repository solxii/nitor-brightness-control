//! UI Automation for the custom-drawn windows (flyout, Settings, support popup), so screen
//! readers and voice control can find, read and use their controls.
//!
//! Each window describes its controls as a flat list of [`Element`]s, in reading order, and
//! handles [`Op`]s on them. This module turns that into a UIA fragment tree: the window is
//! the root (its title, frame and focus come from the system's HWND provider), the elements
//! are its children. Providers hold no state of their own: every call asks the window again,
//! so they can never show stale data, and a call for a closed window or a vanished element
//! fails cleanly with `UIA_E_ELEMENTNOTAVAILABLE`.
//!
//! The providers are not agile and ask for COM threading, so UIA calls them on the UI thread
//! (the windows' state lives in thread-locals there). The windows' state accessors refuse
//! re-entrant borrows, so a call that arrives while a window is busy just fails.

// The UIA IDs matched below are Windows constants with their SDK names.
#![allow(non_upper_case_globals)]

use crate::i18n::unit_text;
use crate::win::util;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{ClientToScreen, ScreenToClient};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, SAFEARRAY};
use windows::Win32::System::Ole::{SafeArrayCreateVector, SafeArrayPutElement};
use windows::Win32::System::Variant::{VARIANT, VT_I4};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::OBJID_CLIENT;
use windows::core::{
    BOOL, BSTR, Error, HRESULT, IUnknown, IUnknownImpl, Interface, PCWSTR, Result, implement,
};

/// What kind of control an element is; decides its UIA control type and pattern.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    /// Invoke pattern.
    Button,
    /// Toggle pattern (`checked`).
    CheckBox,
    /// Selection item pattern (`selected`); one choice of a group.
    Radio,
    /// Range value pattern (`range`).
    Slider,
    /// Static text, read but not used.
    Text,
    /// A custom control (the map picker's map); its `value_text` is offered as the Value
    /// pattern.
    Custom,
}

/// A slider's value, in the units it shows.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Range {
    pub value: f64,
    pub min: f64,
    pub max: f64,
    /// Arrow-key step; Page Up/Down moves ten.
    pub step: f64,
}

/// One control as UIA sees it.
#[derive(Clone, Debug)]
pub struct Element {
    /// Stable for as long as the control exists (part of its UIA runtime ID).
    pub id: i32,
    pub role: Role,
    /// Starts with the visible label, so voice commands match what is on screen.
    pub name: String,
    /// Client coordinates (device pixels); empty when scrolled out of view.
    pub rect: RECT,
    pub enabled: bool,
    pub focused: bool,
    pub checked: bool,
    pub selected: bool,
    pub range: Range,
    /// Extra description (a row's hint line).
    pub help: Option<String>,
    /// A slider's value as words with its unit ("65%", "4500 K"): offered as the Value
    /// pattern next to the range, which is what screen readers speak.
    pub value_text: Option<String>,
    /// A button that opens or closes something (`Some(open)`): Expand/collapse pattern.
    pub expanded: Option<bool>,
    /// A section heading (level 2).
    pub heading: bool,
}

impl Element {
    pub fn new(id: i32, role: Role, name: String, rect: RECT) -> Element {
        Element {
            id,
            role,
            name,
            rect,
            enabled: true,
            focused: false,
            checked: false,
            selected: false,
            range: Range::default(),
            help: None,
            value_text: None,
            expanded: None,
            heading: false,
        }
    }

    /// A slider's `range`, with its value spoken in `unit` ("%", "K", "ms").
    pub fn with_range(mut self, range: Range, unit: &str) -> Element {
        self.value_text = Some(unit_text(range.value, unit));
        self.range = range;
        self
    }
}

/// What assistive technology asks a control to do.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Op {
    Invoke,
    Toggle,
    Select,
    SetValue(f64),
    Focus,
}

/// A window's side: its elements, and what to do with them. Both run on the UI thread and
/// must not be called while the window's state is borrowed (they borrow it themselves).
pub struct Source {
    pub elements: fn() -> Option<Vec<Element>>,
    pub act: fn(i32, Op),
    /// Set when the window scrolls (it then offers the Scroll pattern).
    pub scroll: Option<Scroller>,
}

/// A scroll request: a position in percent, or a number of lines or pages (negative: up).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Scroll {
    Percent(f64),
    Line(i32),
    Page(i32),
}

/// A scrolling window's side: where the view is, and how to move it. Both run on the UI
/// thread like [`Source`]'s.
pub struct Scroller {
    /// Scroll position and visible share of the content, both in percent; `None` when the
    /// window is gone or the content fits.
    pub view: fn() -> Option<(f64, f64)>,
    pub by: fn(Scroll),
}

/// A stable element ID from a control's description (FNV-1a, kept positive and non-zero).
pub fn id_of(key: &str) -> i32 {
    let mut h: u32 = 0x811C_9DC5;
    for b in key.bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    ((h & 0x7FFF_FFFF) | 1) as i32
}

fn not_available() -> Error {
    Error::from_hresult(HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32))
}

fn invalid_operation() -> Error {
    Error::from_hresult(HRESULT(UIA_E_INVALIDOPERATION as i32))
}

/// "Nothing" for an out-parameter: S_OK with the pointer left null.
fn none<T>() -> Result<T> {
    Err(Error::empty())
}

const OPTIONS: ProviderOptions =
    ProviderOptions(ProviderOptions_ServerSideProvider.0 | ProviderOptions_UseComThreading.0);

/// Answer `WM_GETOBJECT` for `hwnd`; `None` when the request is not for UIA (the caller
/// passes it on to `DefWindowProcW`).
pub fn get_object(
    hwnd: HWND,
    wparam: WPARAM,
    lparam: LPARAM,
    src: &'static Source,
) -> Option<LRESULT> {
    if lparam.0 as i32 != UiaRootObjectId {
        return None;
    }
    let root: IRawElementProviderSimple = Root {
        hwnd: hwnd.0 as isize,
        src,
    }
    .into();
    // SAFETY: plain call with our own window and a live provider.
    Some(unsafe { UiaReturnRawElementProvider(hwnd, wparam, lparam, &root) })
}

/// The window is going away: release what UIA holds for it.
pub fn disconnect(hwnd: HWND) {
    // SAFETY: a null provider with zero parameters tells UIA the window is gone.
    unsafe {
        UiaReturnRawElementProvider(hwnd, WPARAM(0), LPARAM(0), None);
    }
}

/// Is any assistive technology listening? Raising events costs nothing to skip otherwise.
pub fn listening() -> bool {
    // SAFETY: plain query.
    unsafe { UiaClientsAreListening().as_bool() }
}

fn item(hwnd: HWND, src: &'static Source, id: i32) -> IRawElementProviderSimple {
    Item {
        hwnd: hwnd.0 as isize,
        src,
        id,
    }
    .into()
}

/// Keyboard focus moved to element `id` (call with the window's state released).
pub fn focus_changed(hwnd: HWND, src: &'static Source, id: i32) {
    if listening() {
        // SAFETY: a live provider; failures only mean nobody gets the event.
        unsafe {
            let _ =
                UiaRaiseAutomationEvent(&item(hwnd, src, id), UIA_AutomationFocusChangedEventId);
        }
    }
}

/// Element `id`'s value, toggle state or selection changed.
pub fn value_changed(hwnd: HWND, src: &'static Source, id: i32) {
    if !listening() {
        return;
    }
    let Some(el) = (src.elements)().and_then(|v| v.into_iter().find(|e| e.id == id)) else {
        return;
    };
    let mut changes = Vec::new();
    match el.role {
        Role::Slider => {
            changes.push((UIA_RangeValueValuePropertyId, VARIANT::from(el.range.value)));
            if let Some(text) = &el.value_text {
                changes.push((
                    UIA_ValueValuePropertyId,
                    VARIANT::from(BSTR::from(text.as_str())),
                ));
            }
        }
        Role::Custom => {
            if let Some(text) = &el.value_text {
                changes.push((
                    UIA_ValueValuePropertyId,
                    VARIANT::from(BSTR::from(text.as_str())),
                ));
            }
        }
        Role::CheckBox => changes.push((
            UIA_ToggleToggleStatePropertyId,
            VARIANT::from(toggle_state(el.checked).0),
        )),
        Role::Radio => changes.push((
            UIA_SelectionItemIsSelectedPropertyId,
            VARIANT::from(el.selected),
        )),
        _ => {}
    }
    if let Some(open) = el.expanded {
        changes.push((
            UIA_ExpandCollapseExpandCollapseStatePropertyId,
            VARIANT::from(expand_state(open).0),
        ));
    }
    for (prop, value) in changes {
        // SAFETY: a live provider; failures only mean nobody gets the event.
        unsafe {
            let _ = UiaRaiseAutomationPropertyChangedEvent(
                &item(hwnd, src, id),
                prop,
                &VARIANT::default(),
                &value,
            );
        }
    }
}

/// Have screen readers say `text` (politely: after what they are reading).
pub fn announce(hwnd: HWND, src: &'static Source, text: &str) {
    if !listening() {
        return;
    }
    let root: IRawElementProviderSimple = Root {
        hwnd: hwnd.0 as isize,
        src,
    }
    .into();
    // SAFETY: a live provider and valid strings; failures only mean nothing is said.
    unsafe {
        let _ = UiaRaiseNotificationEvent(
            &root,
            NotificationKind_Other,
            NotificationProcessing_All,
            &BSTR::from(text),
            &BSTR::from("Nitor"),
        );
    }
}

/// Give the native EDIT `edit` an accessible name (it has no label window of its own).
pub fn name_edit(edit: HWND, name: &str) {
    // SAFETY: plain COM calls on the UI thread (COM is initialized there); our own window.
    unsafe {
        let Ok(svc) = CoCreateInstance::<_, IAccPropServices>(
            &CLSID_AccPropServices,
            None,
            CLSCTX_INPROC_SERVER,
        ) else {
            return;
        };
        let wide = util::wide(name);
        let _ = svc.SetHwndPropStr(
            edit,
            OBJID_CLIENT.0 as u32,
            0,
            PROPID_ACC_NAME,
            windows::core::PCWSTR(wide.as_ptr()),
        );
    }
}

fn toggle_state(on: bool) -> ToggleState {
    if on { ToggleState_On } else { ToggleState_Off }
}

fn expand_state(open: bool) -> ExpandCollapseState {
    if open {
        ExpandCollapseState_Expanded
    } else {
        ExpandCollapseState_Collapsed
    }
}

fn hwnd_of(raw: isize) -> HWND {
    HWND(raw as *mut core::ffi::c_void)
}

/// Client rectangle to screen `UiaRect`.
fn screen_rect(hwnd: HWND, r: RECT) -> UiaRect {
    let mut p = POINT {
        x: r.left,
        y: r.top,
    };
    // SAFETY: plain coordinate conversion for our own window.
    unsafe {
        let _ = ClientToScreen(hwnd, &mut p);
    }
    UiaRect {
        left: f64::from(p.x),
        top: f64::from(p.y),
        width: f64::from(r.right - r.left),
        height: f64::from(r.bottom - r.top),
    }
}

// ---------------------------------------------------------------------------
// Root: the window
// ---------------------------------------------------------------------------

#[implement(
    IRawElementProviderSimple,
    IRawElementProviderFragment,
    IRawElementProviderFragmentRoot,
    IScrollProvider,
    Agile = false
)]
struct Root {
    hwnd: isize,
    src: &'static Source,
}

impl Root {
    fn child(&self, el: Option<&Element>) -> Result<IRawElementProviderFragment> {
        let el = el.ok_or_else(Error::empty)?;
        item(hwnd_of(self.hwnd), self.src, el.id).cast()
    }
}

impl IRawElementProviderSimple_Impl for Root_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(OPTIONS)
    }

    fn GetPatternProvider(&self, pattern: UIA_PATTERN_ID) -> Result<IUnknown> {
        if pattern == UIA_ScrollPatternId && self.src.scroll.is_some() {
            return Ok(self.to_interface::<IScrollProvider>().into());
        }
        none()
    }

    fn GetPropertyValue(&self, _prop: UIA_PROPERTY_ID) -> Result<VARIANT> {
        // Name, type and the rest come from the window's own (host) provider.
        Ok(VARIANT::default())
    }

    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        // SAFETY: plain call with our own window.
        unsafe { UiaHostProviderFromHwnd(hwnd_of(self.hwnd)) }
    }
}

impl IRawElementProviderFragment_Impl for Root_Impl {
    fn Navigate(&self, dir: NavigateDirection) -> Result<IRawElementProviderFragment> {
        let els = (self.src.elements)().ok_or_else(not_available)?;
        match dir {
            NavigateDirection_FirstChild => self.child(els.first()),
            NavigateDirection_LastChild => self.child(els.last()),
            _ => none(),
        }
    }

    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        // The host provider supplies the window's runtime ID.
        none()
    }

    fn BoundingRectangle(&self) -> Result<UiaRect> {
        Ok(UiaRect::default())
    }

    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        none()
    }

    fn SetFocus(&self) -> Result<()> {
        Ok(())
    }

    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        Ok(self.to_interface())
    }
}

impl IRawElementProviderFragmentRoot_Impl for Root_Impl {
    fn ElementProviderFromPoint(&self, x: f64, y: f64) -> Result<IRawElementProviderFragment> {
        let els = (self.src.elements)().ok_or_else(not_available)?;
        let mut p = POINT {
            x: x as i32,
            y: y as i32,
        };
        // SAFETY: plain coordinate conversion for our own window.
        unsafe {
            let _ = ScreenToClient(hwnd_of(self.hwnd), &mut p);
        }
        let hit = els.iter().find(|e| {
            let r = e.rect;
            p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom
        });
        match hit {
            Some(_) => self.child(hit),
            None => Ok(self.to_interface()),
        }
    }

    fn GetFocus(&self) -> Result<IRawElementProviderFragment> {
        let els = (self.src.elements)().ok_or_else(not_available)?;
        self.child(els.iter().find(|e| e.focused))
    }
}

impl Root {
    fn scroller(&self) -> Result<&'static Scroller> {
        self.src.scroll.as_ref().ok_or_else(not_available)
    }

    /// Scroll position and view size, or the "not scrollable" marker for both.
    fn view(&self) -> Result<(f64, f64)> {
        Ok((self.scroller()?.view)().unwrap_or((UIA_ScrollPatternNoScroll, 100.0)))
    }
}

impl IScrollProvider_Impl for Root_Impl {
    fn Scroll(&self, horizontal: ScrollAmount, vertical: ScrollAmount) -> Result<()> {
        if horizontal != ScrollAmount_NoAmount {
            return Err(invalid_operation());
        }
        let by = match vertical {
            ScrollAmount_SmallDecrement => Scroll::Line(-1),
            ScrollAmount_SmallIncrement => Scroll::Line(1),
            ScrollAmount_LargeDecrement => Scroll::Page(-1),
            ScrollAmount_LargeIncrement => Scroll::Page(1),
            _ => return Ok(()),
        };
        (self.scroller()?.by)(by);
        Ok(())
    }

    fn SetScrollPercent(&self, horizontal: f64, vertical: f64) -> Result<()> {
        if horizontal != UIA_ScrollPatternNoScroll {
            return Err(invalid_operation());
        }
        if vertical != UIA_ScrollPatternNoScroll {
            if !(0.0..=100.0).contains(&vertical) {
                return Err(Error::from_hresult(HRESULT(0x8007_0057_u32 as i32)));
            }
            (self.scroller()?.by)(Scroll::Percent(vertical));
        }
        Ok(())
    }

    fn HorizontalScrollPercent(&self) -> Result<f64> {
        Ok(UIA_ScrollPatternNoScroll)
    }

    fn VerticalScrollPercent(&self) -> Result<f64> {
        Ok(self.view()?.0)
    }

    fn HorizontalViewSize(&self) -> Result<f64> {
        Ok(100.0)
    }

    fn VerticalViewSize(&self) -> Result<f64> {
        Ok(self.view()?.1)
    }

    fn HorizontallyScrollable(&self) -> Result<BOOL> {
        Ok(false.into())
    }

    fn VerticallyScrollable(&self) -> Result<BOOL> {
        Ok((self.scroller()?.view)().is_some().into())
    }
}

// ---------------------------------------------------------------------------
// Item: one control
// ---------------------------------------------------------------------------

#[implement(
    IRawElementProviderSimple,
    IRawElementProviderFragment,
    IInvokeProvider,
    IToggleProvider,
    IRangeValueProvider,
    IValueProvider,
    IExpandCollapseProvider,
    ISelectionItemProvider,
    Agile = false
)]
struct Item {
    hwnd: isize,
    src: &'static Source,
    id: i32,
}

impl Item {
    /// All elements and this one's index among them.
    fn find(&self) -> Result<(Vec<Element>, usize)> {
        let els = (self.src.elements)().ok_or_else(not_available)?;
        let i = els
            .iter()
            .position(|e| e.id == self.id)
            .ok_or_else(not_available)?;
        Ok((els, i))
    }

    fn el(&self) -> Result<Element> {
        let (mut els, i) = self.find()?;
        Ok(els.swap_remove(i))
    }

    /// Run `op` if this element still exists, is enabled and has `role`.
    fn act(&self, role: Role, op: Op) -> Result<()> {
        let el = self.el()?;
        if el.role != role || !el.enabled {
            return Err(invalid_operation());
        }
        (self.src.act)(self.id, op);
        Ok(())
    }
}

impl Item {
    /// Press the button if it is in state `now_open` (already in the wanted state: nothing to do).
    fn toggle_open(&self, now_open: bool) -> Result<()> {
        let el = self.el()?;
        if el.expanded != Some(now_open) || !el.enabled {
            return Ok(());
        }
        (self.src.act)(self.id, Op::Invoke);
        Ok(())
    }
}

impl IRawElementProviderSimple_Impl for Item_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(OPTIONS)
    }

    fn GetPatternProvider(&self, pattern: UIA_PATTERN_ID) -> Result<IUnknown> {
        let el = self.el()?;
        let unknown: IUnknown = match (el.role, pattern) {
            (Role::Button, UIA_InvokePatternId) => self.to_interface::<IInvokeProvider>().into(),
            (Role::CheckBox, UIA_TogglePatternId) => self.to_interface::<IToggleProvider>().into(),
            (Role::Slider, UIA_RangeValuePatternId) => {
                self.to_interface::<IRangeValueProvider>().into()
            }
            (Role::Slider | Role::Custom, UIA_ValuePatternId) if el.value_text.is_some() => {
                self.to_interface::<IValueProvider>().into()
            }
            (Role::Button, UIA_ExpandCollapsePatternId) if el.expanded.is_some() => {
                self.to_interface::<IExpandCollapseProvider>().into()
            }
            (Role::Radio, UIA_SelectionItemPatternId) => {
                self.to_interface::<ISelectionItemProvider>().into()
            }
            _ => return none(),
        };
        Ok(unknown)
    }

    fn GetPropertyValue(&self, prop: UIA_PROPERTY_ID) -> Result<VARIANT> {
        let el = self.el()?;
        let interactive = el.role != Role::Text;
        Ok(match prop {
            UIA_ControlTypePropertyId => VARIANT::from(
                match el.role {
                    Role::Button => UIA_ButtonControlTypeId,
                    Role::CheckBox => UIA_CheckBoxControlTypeId,
                    Role::Radio => UIA_RadioButtonControlTypeId,
                    Role::Slider => UIA_SliderControlTypeId,
                    Role::Text => UIA_TextControlTypeId,
                    Role::Custom => UIA_CustomControlTypeId,
                }
                .0,
            ),
            UIA_NamePropertyId => VARIANT::from(BSTR::from(el.name.as_str())),
            UIA_HelpTextPropertyId => match &el.help {
                Some(h) => VARIANT::from(BSTR::from(h.as_str())),
                None => VARIANT::default(),
            },
            UIA_ValueValuePropertyId => match &el.value_text {
                Some(t) => VARIANT::from(BSTR::from(t.as_str())),
                None => VARIANT::default(),
            },
            UIA_ValueIsReadOnlyPropertyId => VARIANT::from(true),
            UIA_HeadingLevelPropertyId if el.heading => VARIANT::from(HeadingLevel2.0),
            UIA_ExpandCollapseExpandCollapseStatePropertyId => match el.expanded {
                Some(open) => VARIANT::from(expand_state(open).0),
                None => VARIANT::default(),
            },
            UIA_AutomationIdPropertyId => VARIANT::from(BSTR::from(el.id.to_string().as_str())),
            UIA_IsEnabledPropertyId => VARIANT::from(el.enabled),
            UIA_IsKeyboardFocusablePropertyId => VARIANT::from(interactive && el.enabled),
            UIA_HasKeyboardFocusPropertyId => VARIANT::from(el.focused),
            UIA_IsControlElementPropertyId | UIA_IsContentElementPropertyId => VARIANT::from(true),
            UIA_IsOffscreenPropertyId => {
                let r = el.rect;
                VARIANT::from(r.right <= r.left || r.bottom <= r.top)
            }
            _ => VARIANT::default(),
        })
    }

    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        none()
    }
}

impl IRawElementProviderFragment_Impl for Item_Impl {
    fn Navigate(&self, dir: NavigateDirection) -> Result<IRawElementProviderFragment> {
        let (els, i) = self.find()?;
        let hwnd = hwnd_of(self.hwnd);
        let to = match dir {
            NavigateDirection_Parent => {
                return Ok(Root {
                    hwnd: self.hwnd,
                    src: self.src,
                }
                .into());
            }
            NavigateDirection_NextSibling => els.get(i + 1),
            NavigateDirection_PreviousSibling => i.checked_sub(1).and_then(|p| els.get(p)),
            _ => None,
        };
        let el = to.ok_or_else(Error::empty)?;
        item(hwnd, self.src, el.id).cast()
    }

    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        let ids = [UiaAppendRuntimeId as i32, self.id];
        // SAFETY: a fresh two-element vector filled in place; the caller frees it.
        unsafe {
            let sa = SafeArrayCreateVector(VT_I4, 0, ids.len() as u32);
            if sa.is_null() {
                return Err(Error::from_hresult(HRESULT(0x8007_000E_u32 as i32)));
            }
            for (k, v) in ids.iter().enumerate() {
                let k = k as i32;
                SafeArrayPutElement(sa, &k, v as *const i32 as *const _)?;
            }
            Ok(sa)
        }
    }

    fn BoundingRectangle(&self) -> Result<UiaRect> {
        let el = self.el()?;
        let r = el.rect;
        if r.right <= r.left || r.bottom <= r.top {
            return Ok(UiaRect::default());
        }
        Ok(screen_rect(hwnd_of(self.hwnd), r))
    }

    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        none()
    }

    fn SetFocus(&self) -> Result<()> {
        let el = self.el()?;
        if el.role == Role::Text || !el.enabled {
            return Err(invalid_operation());
        }
        (self.src.act)(self.id, Op::Focus);
        Ok(())
    }

    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        Ok(Root {
            hwnd: self.hwnd,
            src: self.src,
        }
        .into())
    }
}

impl IInvokeProvider_Impl for Item_Impl {
    fn Invoke(&self) -> Result<()> {
        self.act(Role::Button, Op::Invoke)
    }
}

impl IToggleProvider_Impl for Item_Impl {
    fn Toggle(&self) -> Result<()> {
        self.act(Role::CheckBox, Op::Toggle)
    }

    fn ToggleState(&self) -> Result<ToggleState> {
        Ok(toggle_state(self.el()?.checked))
    }
}

impl IRangeValueProvider_Impl for Item_Impl {
    fn SetValue(&self, val: f64) -> Result<()> {
        let el = self.el()?;
        if !(el.range.min..=el.range.max).contains(&val) {
            return Err(Error::from_hresult(HRESULT(0x8007_0057_u32 as i32)));
        }
        self.act(Role::Slider, Op::SetValue(val))
    }

    fn Value(&self) -> Result<f64> {
        Ok(self.el()?.range.value)
    }

    fn IsReadOnly(&self) -> Result<BOOL> {
        Ok((!self.el()?.enabled).into())
    }

    fn Maximum(&self) -> Result<f64> {
        Ok(self.el()?.range.max)
    }

    fn Minimum(&self) -> Result<f64> {
        Ok(self.el()?.range.min)
    }

    fn LargeChange(&self) -> Result<f64> {
        Ok(self.el()?.range.step * 10.0)
    }

    fn SmallChange(&self) -> Result<f64> {
        Ok(self.el()?.range.step)
    }
}

impl IValueProvider_Impl for Item_Impl {
    fn SetValue(&self, _val: &PCWSTR) -> Result<()> {
        // Read-only: the range pattern is what changes a slider.
        Err(invalid_operation())
    }

    fn Value(&self) -> Result<BSTR> {
        let text = self.el()?.value_text.ok_or_else(not_available)?;
        Ok(BSTR::from(text.as_str()))
    }

    fn IsReadOnly(&self) -> Result<BOOL> {
        Ok(true.into())
    }
}

impl IExpandCollapseProvider_Impl for Item_Impl {
    fn Expand(&self) -> Result<()> {
        self.toggle_open(false)
    }

    fn Collapse(&self) -> Result<()> {
        self.toggle_open(true)
    }

    fn ExpandCollapseState(&self) -> Result<ExpandCollapseState> {
        let open = self.el()?.expanded.ok_or_else(not_available)?;
        Ok(expand_state(open))
    }
}

impl ISelectionItemProvider_Impl for Item_Impl {
    fn Select(&self) -> Result<()> {
        self.act(Role::Radio, Op::Select)
    }

    fn AddToSelection(&self) -> Result<()> {
        // Single selection: adding is selecting, unless it is already selected.
        if self.el()?.selected {
            return Ok(());
        }
        self.act(Role::Radio, Op::Select)
    }

    fn RemoveFromSelection(&self) -> Result<()> {
        Err(invalid_operation())
    }

    fn IsSelected(&self) -> Result<BOOL> {
        Ok(self.el()?.selected.into())
    }

    fn SelectionContainer(&self) -> Result<IRawElementProviderSimple> {
        none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_stable_positive_and_distinct() {
        let a = id_of("Toggle(Autostart)");
        assert_eq!(a, id_of("Toggle(Autostart)"));
        assert!(a > 0);
        assert_ne!(a, id_of("Toggle(Updates)"));
    }
}
