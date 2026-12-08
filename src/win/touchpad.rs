//! Precision Touchpad two-finger scrolling over tray icons via Raw Input (spec §9).
//! Windows synthesizes touchpad scrolling above the low-level mouse hook, so the hook never
//! sees it. While the wheel hook is armed, the app window also receives the pad's raw HID
//! reports (`WM_INPUT`); the gesture maths lives in [`crate::gesture`]. Nothing is registered,
//! and no `WM_INPUT` arrives, while disarmed. UI thread only.

use std::cell::RefCell;
use std::collections::HashMap;

use windows::Win32::Devices::HumanInterfaceDevice::{
    HIDP_CAPS, HIDP_STATUS_SUCCESS, HIDP_VALUE_CAPS, HidP_GetCaps, HidP_GetUsageValue,
    HidP_GetUsages, HidP_GetValueCaps, HidP_Input, PHIDP_PREPARSED_DATA,
};
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, POINT};
use windows::Win32::UI::Input::{
    GetRawInputData, GetRawInputDeviceInfoW, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER,
    RID_INPUT, RIDEV_INPUTSINK, RIDEV_REMOVE, RIDI_PREPARSEDDATA, RIM_TYPEHID,
    RegisterRawInputDevices,
};
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

use super::util::log;
use super::wheel;
use crate::gesture::{self, Scroll};

const PAGE_GENERIC_DESKTOP: u16 = 0x01;
const USAGE_X: u16 = 0x30;
const USAGE_Y: u16 = 0x31;
const PAGE_DIGITIZER: u16 = 0x0D;
const USAGE_TOUCH_PAD: u16 = 0x05;
const USAGE_TIP_SWITCH: u16 = 0x42;
const USAGE_CONTACT_ID: u16 = 0x51;
const USAGE_CONTACT_COUNT: u16 = 0x54;

/// A contact frame being assembled. Hybrid pads split one frame over several reports: the first
/// carries the contact count, the rest carry 0 and more contact slots.
#[derive(Default)]
struct Frame {
    /// Contact slots announced for this frame and not yet read (0 = no frame open).
    remaining: usize,
    /// Contacts touching so far, `(contact id, y)`.
    down: Vec<(u32, i32)>,
}

struct Device {
    /// HID preparsed data, as `u64` for alignment.
    preparsed: Vec<u64>,
    /// Link collections that hold a contact, in report order.
    links: Vec<u16>,
    /// Logical Y range of the pad.
    y_span: i32,
    frame: Frame,
}

impl Device {
    fn data(&self) -> PHIDP_PREPARSED_DATA {
        PHIDP_PREPARSED_DATA(self.preparsed.as_ptr() as isize)
    }

    /// Read the touchpad layout of device `h`; the error is a short reason for the log.
    fn open(h: HANDLE) -> Result<Self, &'static str> {
        let mut size = 0u32;
        // SAFETY: a null buffer asks for the required size.
        unsafe { GetRawInputDeviceInfoW(Some(h), RIDI_PREPARSEDDATA, None, &mut size) };
        if size == 0 {
            return Err("no preparsed data");
        }
        let mut preparsed = vec![0u64; (size as usize).div_ceil(8)];
        // SAFETY: the buffer holds at least `size` bytes.
        let got = unsafe {
            GetRawInputDeviceInfoW(
                Some(h),
                RIDI_PREPARSEDDATA,
                Some(preparsed.as_mut_ptr().cast()),
                &mut size,
            )
        };
        if got == u32::MAX {
            return Err("preparsed data unreadable");
        }
        let mut dev = Self {
            preparsed,
            links: Vec::new(),
            y_span: 0,
            frame: Frame::default(),
        };
        let pp = dev.data();
        let mut caps = HIDP_CAPS::default();
        // SAFETY: `pp` points to valid preparsed data owned by `dev`.
        if unsafe { HidP_GetCaps(pp, &mut caps) } != HIDP_STATUS_SUCCESS {
            return Err("HidP_GetCaps failed");
        }
        let mut n = caps.NumberInputValueCaps;
        let mut vcaps = vec![HIDP_VALUE_CAPS::default(); usize::from(n)];
        // SAFETY: `vcaps` has room for `n` entries.
        let st = unsafe { HidP_GetValueCaps(HidP_Input, vcaps.as_mut_ptr(), &mut n, pp) };
        if st != HIDP_STATUS_SUCCESS {
            return Err("HidP_GetValueCaps failed");
        }
        let mut x = None;
        let mut y = None;
        let mut has_count = false;
        for c in vcaps.iter().take(usize::from(n)).filter(|c| !c.IsRange) {
            // SAFETY: `IsRange` is false, so `NotRange` is the active union member.
            let usage = unsafe { c.Anonymous.NotRange.Usage };
            match (c.UsagePage, usage) {
                (PAGE_DIGITIZER, USAGE_CONTACT_ID) => dev.links.push(c.LinkCollection),
                (PAGE_DIGITIZER, USAGE_CONTACT_COUNT) => has_count = true,
                (PAGE_GENERIC_DESKTOP, USAGE_X) => x = x.or(Some((c.LogicalMin, c.LogicalMax))),
                (PAGE_GENERIC_DESKTOP, USAGE_Y) => y = y.or(Some((c.LogicalMin, c.LogicalMax))),
                _ => {}
            }
        }
        dev.links.sort_unstable();
        dev.links.dedup();
        let (Some(x), Some(y)) = (x, y) else {
            return Err("no X/Y axes");
        };
        if dev.links.is_empty() || !has_count {
            return Err("no contact id or contact count");
        }
        dev.y_span = y.1 - y.0;
        if dev.y_span <= 0 {
            return Err("empty Y range");
        }
        log(&format!(
            "touchpad: device {:#x} active, x {}..{}, y {}..{}, {} contact slots",
            h.0 as usize,
            x.0,
            x.1,
            y.0,
            y.1,
            dev.links.len()
        ));
        Ok(dev)
    }

    /// Parse one input report. Returns the touching contacts once a frame is complete.
    /// `None` inside `Ok` means the frame needs more reports; `Err` means unparsable.
    fn report(&mut self, rpt: &mut [u8]) -> Result<Option<Vec<(u32, i32)>>, ()> {
        let pp = self.data();
        let value = |rpt: &[u8], page, link, usage| {
            let mut v = 0u32;
            // SAFETY: `v` is a valid out-pointer and `pp` is valid preparsed data.
            let st =
                unsafe { HidP_GetUsageValue(HidP_Input, page, Some(link), usage, &mut v, pp, rpt) };
            (st == HIDP_STATUS_SUCCESS).then_some(v)
        };
        let count = value(rpt, PAGE_DIGITIZER, 0, USAGE_CONTACT_COUNT).ok_or(())?;
        if count > 0 {
            self.frame = Frame {
                remaining: count as usize,
                down: Vec::new(),
            };
        }
        let take = self.links.len().min(self.frame.remaining);
        for i in 0..take {
            let link = self.links[i];
            let mut usages = [0u16; 8];
            let mut len = usages.len() as u32;
            // SAFETY: `usages` holds `len` entries; `pp` is valid preparsed data.
            let st = unsafe {
                HidP_GetUsages(
                    HidP_Input,
                    PAGE_DIGITIZER,
                    Some(link),
                    usages.as_mut_ptr(),
                    &mut len,
                    pp,
                    rpt,
                )
            };
            if st != HIDP_STATUS_SUCCESS {
                return Err(());
            }
            let tip = usages[..len as usize].contains(&USAGE_TIP_SWITCH);
            let id = value(rpt, PAGE_DIGITIZER, link, USAGE_CONTACT_ID).ok_or(())?;
            let y = value(rpt, PAGE_GENERIC_DESKTOP, link, USAGE_Y).ok_or(())?;
            if tip {
                self.frame.down.push((id, y as i32));
            }
        }
        self.frame.remaining -= take;
        if take > 0 && self.frame.remaining == 0 {
            return Ok(Some(std::mem::take(&mut self.frame.down)));
        }
        Ok(None)
    }
}

#[derive(Default)]
struct State {
    /// `None`: the device was tried and cannot be used (logged once).
    devices: HashMap<isize, Option<Device>>,
    scroll: Scroll,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

fn register(flags: windows::Win32::UI::Input::RAWINPUTDEVICE_FLAGS, hwnd: HWND) {
    let dev = RAWINPUTDEVICE {
        usUsagePage: PAGE_DIGITIZER,
        usUsage: USAGE_TOUCH_PAD,
        dwFlags: flags,
        hwndTarget: hwnd,
    };
    // SAFETY: one valid RAWINPUTDEVICE and its exact size.
    let r = unsafe { RegisterRawInputDevices(&[dev], size_of::<RAWINPUTDEVICE>() as u32) };
    if let Err(e) = r {
        log(&format!("touchpad: RegisterRawInputDevices failed: {e}"));
    }
}

/// Start receiving touchpad reports on `hwnd` (also while another window has focus).
pub fn enable(hwnd: HWND) {
    register(RIDEV_INPUTSINK, hwnd);
}

/// Stop receiving touchpad reports and forget any gesture in progress.
pub fn disable() {
    register(RIDEV_REMOVE, HWND::default());
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.scroll.reset();
        for d in s.devices.values_mut().flatten() {
            d.frame = Frame::default();
        }
    });
}

/// Handle `WM_INPUT`: parse the reports and post wheel deltas for a two-finger scroll over a
/// Nitor icon. The caller still passes the message on to `DefWindowProc`.
pub fn on_input(lparam: LPARAM) {
    let handle = HRAWINPUT(lparam.0 as *mut _);
    let header = size_of::<RAWINPUTHEADER>() as u32;
    let mut size = 0u32;
    // SAFETY: a null buffer asks for the required size.
    unsafe { GetRawInputData(handle, RID_INPUT, None, &mut size, header) };
    if size == 0 {
        return;
    }
    let mut buf = vec![0u64; (size as usize).div_ceil(8)];
    // SAFETY: the buffer holds at least `size` bytes.
    let got = unsafe {
        GetRawInputData(
            handle,
            RID_INPUT,
            Some(buf.as_mut_ptr().cast()),
            &mut size,
            header,
        )
    };
    if got == u32::MAX {
        return;
    }
    // SAFETY: the buffer is 8-aligned and filled with a RAWINPUT of `got` bytes.
    let ri = unsafe { &*buf.as_ptr().cast::<RAWINPUT>() };
    if ri.header.dwType != RIM_TYPEHID.0 {
        return;
    }
    // SAFETY: dwType says the HID member of the union is active.
    let hid = unsafe { &ri.data.hid };
    let (each, n) = (hid.dwSizeHid as usize, hid.dwCount as usize);
    let start = hid.bRawData.as_ptr() as usize - buf.as_ptr() as usize;
    if each == 0 || start.saturating_add(each.saturating_mul(n)) > got as usize {
        return;
    }
    // SAFETY: bounds checked above; the bytes live in `buf`.
    let raw = unsafe { std::slice::from_raw_parts(hid.bRawData.as_ptr(), each * n) };
    let key = ri.header.hDevice.0 as isize;
    STATE.with(|s| {
        let s = &mut *s.borrow_mut();
        let entry = s.devices.entry(key).or_insert_with(|| {
            Device::open(ri.header.hDevice)
                .map_err(|why| log(&format!("touchpad: device {key:#x} unusable: {why}")))
                .ok()
        });
        for chunk in raw.chunks_exact(each) {
            let Some(dev) = entry.as_mut() else { return };
            let Ok(done) = dev.report(&mut chunk.to_vec()) else {
                log(&format!(
                    "touchpad: device {key:#x} report parsing failed, disabled"
                ));
                *entry = None;
                s.scroll.reset();
                return;
            };
            if let Some(contacts) = done {
                scroll_frame(&mut s.scroll, &contacts, dev.y_span);
            }
        }
    });
}

fn scroll_frame(scroll: &mut Scroll, contacts: &[(u32, i32)], y_span: i32) {
    let mut pt = POINT::default();
    // SAFETY: `pt` is a valid out-pointer.
    let _ = unsafe { GetCursorPos(&mut pt) };
    let Some(uid) = wheel::icon_at(pt) else {
        scroll.reset();
        return;
    };
    let delta = scroll.update(contacts, y_span);
    if delta != 0 && !gesture::hook_recent(wheel::since_hook_wheel()) {
        wheel::post_touchpad(uid, delta);
    }
}
