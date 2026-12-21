//! Follow real input before merging devices into the single player slot.
//! The UI callback reads one atomic. It never polls a controller or takes a hub lock.
use super::{KeyState, PADS, PadState};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
#[cfg(any(windows, test))]
use std::time::{Duration, Instant};
use winmac_game::prompts::{self, Style};

static AUTO: AtomicBool = AtomicBool::new(false);
static LAST: AtomicU8 = AtomicU8::new(0);
const XBOX: u8 = 0;
const NATIVE: u8 = 1;
const KEYS: u8 = 2;
const NINTENDO: u8 = 3;

const VENDOR_SONY: u32 = 0x054C;
const VENDOR_NINTENDO: u32 = 0x057E;

const HID_USAGE_PAGE_GENERIC: u16 = 0x01;
const HID_USAGE_JOYSTICK: u16 = 0x04;
const HID_USAGE_GAMEPAD: u16 = 0x05;
const HID_USAGE_MULTI_AXIS: u16 = 0x08;

pub fn enable() {
    if let Some((keys, menu)) = super::bound_keys() {
        prompts::use_bound_keys(keys, menu);
        if let Some(spin) = super::spin_key() {
            prompts::use_spin_key(spin);
        }
    }
    AUTO.store(true, Ordering::Relaxed);
}

pub fn current() -> Option<Style> {
    let last = LAST.load(Ordering::Relaxed);
    // macOS port: `WINMAC_PAD_ICONS=playstation` draws PlayStation icons for a pad that comes through Wine's XInput
    // (a DualShock 4 there reads as an Xbox pad; only a DualSense has the native route).
    if last == XBOX && pad_icons_playstation() {
        return Some(Style::PlayStation);
    }
    // macOS port: `WINMAC_NATIVE_PAD_ICONS=xbox` keeps the title's own Xbox icons for a pad on the native route that
    // is no DualSense (an Xbox-layout pad that calls itself a DualShock 4).
    if last == NATIVE && native_pad_icons_xbox() {
        return None;
    }
    style(last, super::menu_prompts())
}

fn native_pad_icons_xbox() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("WINMAC_NATIVE_PAD_ICONS").is_ok_and(|v| v.trim().eq_ignore_ascii_case("xbox")))
}

fn prompts_on_connect() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("WINMAC_PROMPTS_ON_CONNECT").as_deref() != Ok("0"))
}

fn pad_icons_playstation() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("WINMAC_PAD_ICONS").is_ok_and(|v| v.trim().eq_ignore_ascii_case("playstation"))
    })
}

/// macOS port: polls in a row with no pad before the prompts go back to keys, so a slot that reads empty for a
/// moment (a re-armed XInput read) does not flip them.
const GONE_POLLS: u32 = 30;

fn style(last: u8, menu: bool) -> Option<Style> {
    match last {
        NATIVE => Some(Style::PlayStation),
        NINTENDO => Some(Style::Nintendo),
        KEYS if menu => Some(Style::MenuKeys),
        KEYS => Some(Style::KeyCaps),
        _ => None,
    }
}

/// Whether a HID top-level collection is a game controller (Generic Desktop
/// joystick, gamepad, or multi-axis controller).
#[cfg(any(windows, test))]
fn is_hid_gamepad(usage_page: u16, usage: u16) -> bool {
    usage_page == HID_USAGE_PAGE_GENERIC
        && matches!(usage, HID_USAGE_JOYSTICK | HID_USAGE_GAMEPAD | HID_USAGE_MULTI_AXIS)
}

/// Classifies connected HID gamepads' USB vendor IDs into a prompt family.
#[cfg(any(windows, test))]
fn family_from_vendors(vendors: impl IntoIterator<Item = u32>) -> u8 {
    let mut family = XBOX;
    for vid in vendors {
        match vid {
            VENDOR_SONY => return NATIVE,
            VENDOR_NINTENDO => family = NINTENDO,
            _ => {}
        }
    }
    family
}

/// Rate-limited detector that queries HID vendor IDs only when XInput slot
/// connectivity changes, plus one delayed retry if the initial probe falls back
/// to Xbox (in case Wine's HID RawInput list lags behind `WINEXINPUT`).
#[cfg(any(windows, test))]
#[derive(Default)]
struct HidDetector {
    last_mask: u8,
    cached: u8,
    retry_at: Option<Instant>,
}

#[cfg(any(windows, test))]
impl HidDetector {
    fn reset(&mut self) {
        self.last_mask = 0;
        self.cached = XBOX;
        self.retry_at = None;
    }

    fn update(
        &mut self,
        connected_mask: u8,
        now: Instant,
        probe: impl FnOnce() -> u8,
    ) -> u8 {
        if connected_mask == 0 {
            self.reset();
            return XBOX;
        }
        let mask_changed = connected_mask != self.last_mask;
        let retry_due = self.retry_at.is_some_and(|at| now >= at);
        if !mask_changed && !retry_due {
            return self.cached;
        }
        self.last_mask = connected_mask;
        let family = probe();
        self.cached = family;
        self.retry_at = if mask_changed && family == XBOX {
            Some(now + Duration::from_millis(2500))
        } else {
            None
        };
        family
    }
}

/// Queries Win32 Raw Input for connected HID gamepads and classifies their vendor IDs.
#[cfg(windows)]
fn query_hid_family() -> u8 {
    use std::ffi::c_void;
    use windows_sys::Win32::UI::Input::{
        GetRawInputDeviceInfoW, GetRawInputDeviceList, RAWINPUTDEVICELIST, RID_DEVICE_INFO,
        RIDI_DEVICEINFO, RIM_TYPEHID,
    };

    const MAX_DEVICES: usize = 256;
    let entry_size = size_of::<RAWINPUTDEVICELIST>() as u32;
    let mut devices = Vec::new();
    let mut written = 0usize;

    for _ in 0..2 {
        let mut count = 0u32;
        // SAFETY: null list with valid count pointer queries the device count.
        if unsafe { GetRawInputDeviceList(std::ptr::null_mut(), &mut count, entry_size) }
            == u32::MAX
            || count == 0
        {
            return XBOX;
        }
        let capped = (count as usize).min(MAX_DEVICES);
        let mut buf_count = capped as u32;
        devices.resize(capped, RAWINPUTDEVICELIST::default());
        // SAFETY: `devices` has space for `buf_count` entries of `entry_size` bytes each.
        let ret = unsafe {
            GetRawInputDeviceList(devices.as_mut_ptr(), &mut buf_count, entry_size)
        };
        if ret != u32::MAX {
            written = (ret as usize).min(devices.len());
            break;
        }
    }

    let mut vendors = Vec::new();
    for device in &devices[..written] {
        if device.dwType != RIM_TYPEHID {
            continue;
        }
        let mut info = RID_DEVICE_INFO {
            cbSize: size_of::<RID_DEVICE_INFO>() as u32,
            ..Default::default()
        };
        let mut size = size_of::<RID_DEVICE_INFO>() as u32;
        // SAFETY: `info` is a valid `RID_DEVICE_INFO` buffer of `size` bytes.
        let ret = unsafe {
            GetRawInputDeviceInfoW(
                device.hDevice,
                RIDI_DEVICEINFO,
                (&mut info as *mut RID_DEVICE_INFO).cast::<c_void>(),
                &mut size,
            )
        };
        if ret == u32::MAX {
            continue;
        }
        if info.dwType == RIM_TYPEHID {
            // SAFETY: `info.dwType == RIM_TYPEHID` selects the `hid` union variant.
            let hid = unsafe { info.Anonymous.hid };
            if is_hid_gamepad(hid.usUsagePage, hid.usUsage) {
                vendors.push(hid.dwVendorId);
            }
        }
    }
    family_from_vendors(vendors)
}

fn moved(before: PadState, after: PadState) -> bool {
    let axes = |s: PadState| {
        [
            s.left_x,
            s.left_y,
            s.right_x,
            s.right_y,
            s.left_trigger,
            s.right_trigger,
        ]
    };
    after.buttons & !before.buttons != 0
        || axes(after)
            .into_iter()
            .zip(axes(before))
            .any(|(a, b)| a.abs() > 0.3 && (b.abs() <= 0.3 || (a - b).abs() > 0.15))
}

#[derive(Default)]
pub(super) struct Tracker {
    pads: [Option<PadState>; PADS],
    mouse: PadState,
    keys: Vec<u8>,
    connection: u64,
    family: u8,
    last: u8,
    #[cfg(any(windows, test))]
    hid: HidDetector,
    /// macOS port: a pad was there at the last poll, and polls since the last pad went.
    present: bool,
    absent_polls: u32,
}

impl Tracker {
    pub(super) fn poll(
        &mut self,
        pads: [Option<PadState>; PADS],
        keys: &[KeyState],
        mouse: PadState,
        connection: u64,
        scripted: &[u8],
    ) {
        if AUTO.load(Ordering::Relaxed) {
            #[cfg(windows)]
            self.poll_with_probe(pads, keys, mouse, connection, scripted, Instant::now(), query_hid_family);
            #[cfg(not(windows))]
            self.update_with_family(pads, keys, mouse, connection, scripted, XBOX);
            LAST.store(self.last, Ordering::Relaxed);
        }
    }

    #[cfg(any(windows, test))]
    fn poll_with_probe(
        &mut self,
        pads: [Option<PadState>; PADS],
        keys: &[KeyState],
        mouse: PadState,
        connection: u64,
        scripted: &[u8],
        now: Instant,
        probe: impl FnOnce() -> u8,
    ) {
        let xinput_family = if connection == 0 {
            let connected_mask = pads.iter().enumerate().fold(0u8, |mask, (i, pad)| {
                if pad.is_some() { mask | (1u8 << i) } else { mask }
            });
            self.hid.update(connected_mask, now, probe)
        } else {
            self.hid.reset();
            XBOX
        };
        self.update_with_family(pads, keys, mouse, connection, scripted, xinput_family);
    }

    #[cfg(test)]
    fn update(
        &mut self,
        pads: [Option<PadState>; PADS],
        keys: &[KeyState],
        mouse: PadState,
        connection: u64,
        scripted: &[u8],
    ) {
        self.update_with_family(pads, keys, mouse, connection, scripted, XBOX);
    }

    fn update_with_family(
        &mut self,
        pads: [Option<PadState>; PADS],
        keys: &[KeyState],
        mouse: PadState,
        connection: u64,
        scripted: &[u8],
        xinput_family: u8,
    ) {
        let family = if connection == 0 { xinput_family } else { NATIVE };
        let conn_changed = connection != self.connection;
        let family_changed = family != self.family;
        if conn_changed {
            self.connection = connection;
            self.pads = [None; PADS];
        }
        if conn_changed || family_changed {
            self.family = family;
            if self.last != KEYS {
                self.last = family;
            }
        }
        let physical_keys = keys
            .iter()
            .map(|k| k.virtual_key)
            .filter(|vk| !scripted.contains(vk));
        if physical_keys.clone().any(|vk| !self.keys.contains(&vk)) || moved(self.mouse, mouse) {
            self.last = KEYS;
        } else if pads
            .iter()
            .zip(self.pads)
            .any(|(now, old)| now.is_some_and(|p| moved(old.unwrap_or_default(), p)))
        {
            self.last = family;
        }
        // macOS port: a pad that connects switches the prompts to it at once, and when every pad has gone (for
        // `GONE_POLLS` polls in a row) they go back to keys, without waiting for a button or a key.
        // `WINMAC_PROMPTS_ON_CONNECT=0` leaves them to the last button, stick or key as before.
        let present = connection != 0 || pads.iter().any(Option::is_some);
        if present {
            if !self.present && prompts_on_connect() {
                self.last = family;
            }
            self.present = true;
            self.absent_polls = 0;
        } else if self.present {
            self.absent_polls += 1;
            if self.absent_polls >= GONE_POLLS {
                self.present = false;
                if prompts_on_connect() {
                    self.last = KEYS;
                }
            }
        }
        self.mouse = mouse;
        self.pads = pads;
        self.keys.clear();
        self.keys.extend(physical_keys);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_keyboard_prompts_change_with_menu_state() {
        assert_eq!(style(KEYS, true), Some(Style::MenuKeys));
        assert_eq!(style(KEYS, false), Some(Style::KeyCaps));
        for menu in [true, false] {
            assert_eq!(style(NATIVE, menu), Some(Style::PlayStation));
            assert_eq!(style(NINTENDO, menu), Some(Style::Nintendo));
            assert_eq!(style(XBOX, menu), None);
        }
    }

    #[test]
    fn hid_gamepad_and_vendor_classification() {
        assert!(is_hid_gamepad(HID_USAGE_PAGE_GENERIC, HID_USAGE_JOYSTICK));
        assert!(is_hid_gamepad(HID_USAGE_PAGE_GENERIC, HID_USAGE_GAMEPAD));
        assert!(is_hid_gamepad(HID_USAGE_PAGE_GENERIC, HID_USAGE_MULTI_AXIS));
        assert!(!is_hid_gamepad(HID_USAGE_PAGE_GENERIC, 0x02)); // mouse
        assert!(!is_hid_gamepad(HID_USAGE_PAGE_GENERIC, 0x06)); // keyboard
        assert!(!is_hid_gamepad(0x0C, HID_USAGE_GAMEPAD));

        assert_eq!(family_from_vendors([]), XBOX);
        assert_eq!(family_from_vendors([0x045E]), XBOX);
        assert_eq!(family_from_vendors([VENDOR_NINTENDO]), NINTENDO);
        assert_eq!(family_from_vendors([VENDOR_SONY]), NATIVE);
        assert_eq!(family_from_vendors([VENDOR_NINTENDO, VENDOR_SONY]), NATIVE);
    }

    #[test]
    fn hid_detector_rate_limits_and_retries_once_on_xbox_fallback() {
        let mut detector = HidDetector::default();
        let t0 = Instant::now();
        let mut calls = 0u32;

        // First arrival falls back to Xbox and schedules a single delayed retry.
        assert_eq!(detector.update(0b0001, t0, || { calls += 1; XBOX }), XBOX);
        assert_eq!(calls, 1);

        // Steady-state polls before retry window do not re-probe.
        assert_eq!(
            detector.update(0b0001, t0 + Duration::from_secs(1), || { calls += 1; NINTENDO }),
            XBOX
        );
        assert_eq!(calls, 1);

        // Delayed retry runs once and picks up the late-registered Nintendo HID device.
        assert_eq!(
            detector.update(0b0001, t0 + Duration::from_millis(2600), || { calls += 1; NINTENDO }),
            NINTENDO
        );
        assert_eq!(calls, 2);

        // No further probes while mask stays unchanged.
        assert_eq!(
            detector.update(0b0001, t0 + Duration::from_secs(10), || { calls += 1; NATIVE }),
            NINTENDO
        );
        assert_eq!(calls, 2);

        // Disconnect resets back to Xbox without calling probe.
        assert_eq!(
            detector.update(0, t0 + Duration::from_secs(11), || { calls += 1; NATIVE }),
            XBOX
        );
        assert_eq!(calls, 2);
    }

    #[test]
    fn tracker_uses_detected_hid_family_over_xinput_and_prefers_native_dualsense() {
        let mut t = Tracker::default();
        let rest = PadState::default();
        let mut pads = [None; PADS];
        pads[0] = Some(rest);

        // Nintendo pad connected over XInput updates controller prompts automatically.
        t.update_with_family(pads, &[], rest, 0, &[], NINTENDO);
        assert_eq!(t.last, NINTENDO);

        // Pressing a physical key switches to keyboard prompts.
        let keys = [KeyState { virtual_key: b'W', ..KeyState::default() }];
        t.update_with_family(pads, &keys, rest, 0, &[], NINTENDO);
        assert_eq!(t.last, KEYS);

        // Deliberate pad input switches back to the detected Nintendo family.
        pads[0].as_mut().unwrap().buttons = super::super::A;
        t.update_with_family(pads, &keys, rest, 0, &[], NINTENDO);
        assert_eq!(t.last, NINTENDO);

        // Native DualSense connection always takes PlayStation prompts regardless of XInput HID.
        t.update_with_family(pads, &[], rest, 5, &[], NINTENDO);
        assert_eq!(t.last, NATIVE);
    }

    #[test]
    fn tracker_invalidates_hid_cache_across_native_handoff_same_mask() {
        let mut t = Tracker::default();
        let rest = PadState::default();
        let t0 = Instant::now();
        let mut calls = 0u32;

        // 1. Wine slot 0 reports a Nintendo pad; probe caches Nintendo for mask 1.
        let mut pads = [None; PADS];
        pads[0] = Some(rest);
        t.poll_with_probe(pads, &[], rest, 0, &[], t0, || {
            calls += 1;
            NINTENDO
        });
        assert_eq!(t.last, NINTENDO);
        assert_eq!(calls, 1);

        // 2. Native DualSense takes over; detector resets without probing.
        t.poll_with_probe(pads, &[], rest, 5, &[], t0 + Duration::from_secs(1), || {
            calls += 1;
            NINTENDO
        });
        assert_eq!(t.last, NATIVE);
        assert_eq!(calls, 1);

        // 3. Return directly to Wine with slot 0 still populated (mask 1) and a button pressed,
        //    without an intermediate mask-0 Wine poll; probe re-runs and detects the swapped Xbox pad.
        pads[0].as_mut().unwrap().buttons = super::super::A;
        t.poll_with_probe(pads, &[], rest, 0, &[], t0 + Duration::from_secs(2), || {
            calls += 1;
            XBOX
        });
        assert_eq!(t.last, XBOX);
        assert_eq!(calls, 2);

        // 4. Steady-state Wine polling with unchanged mask does not re-probe.
        t.poll_with_probe(pads, &[], rest, 0, &[], t0 + Duration::from_millis(2500), || {
            calls += 1;
            NINTENDO
        });
        assert_eq!(t.last, XBOX);
        assert_eq!(calls, 2);
    }

    #[test]
    fn prompts_follow_deliberate_input_across_hotplug() {
        let mut t = Tracker::default();
        let rest = PadState::default();
        let mut pads = [None; PADS];
        pads[0] = Some(rest);
        t.update(pads, &[], rest, 7, &[]);
        assert_eq!(t.last, NATIVE);
        let keys = [KeyState {
            virtual_key: b'F',
            ..KeyState::default()
        }];
        t.update(pads, &keys, rest, 7, b"F");
        assert_eq!(t.last, NATIVE);
        t.update(pads, &keys, rest, 7, &[]);
        pads[0] = Some(PadState {
            left_x: 0.12,
            ..rest
        });
        t.update(pads, &keys, rest, 7, &[]);
        assert_eq!(t.last, KEYS);
        pads[0].as_mut().unwrap().buttons = super::super::A;
        t.update(pads, &keys, rest, 7, &[]);
        assert_eq!(t.last, NATIVE);
        t.update([None; PADS], &[], rest, 0, &[]);
        assert_eq!(t.last, XBOX);
        t.update(pads, &[], rest, 0, &[]);
        t.update(
            pads,
            &[],
            PadState {
                right_x: 0.8,
                ..rest
            },
            0,
            &[],
        );
        assert_eq!(t.last, KEYS);
        t.update(pads, &[], rest, 0, &[]);
        assert_eq!(t.last, KEYS);
        pads[0].as_mut().unwrap().right_trigger = 0.7;
        t.update(pads, &[], rest, 0, &[]);
        assert_eq!(t.last, XBOX);
    }

    #[test]
    fn prompts_switch_when_a_pad_connects_and_back_when_all_go() {
        let mut t = Tracker::default();
        let rest = PadState::default();
        let keys = [KeyState { virtual_key: b'W', ..KeyState::default() }];
        t.update([None; PADS], &keys, rest, 0, &[]);
        assert_eq!(t.last, KEYS);
        let mut pads = [None; PADS];
        pads[1] = Some(rest);
        t.update(pads, &keys, rest, 0, &[]);
        assert_eq!(t.last, XBOX, "a pad at rest that appears takes the prompts");
        t.update([None; PADS], &[], rest, 0, &[]);
        assert_eq!(t.last, XBOX, "one empty read keeps them");
        t.update(pads, &[], rest, 0, &[]);
        for _ in 0..GONE_POLLS {
            t.update([None; PADS], &[], rest, 0, &[]);
        }
        assert_eq!(t.last, KEYS);
        t.update([None; PADS], &[], rest, 9, &[]);
        assert_eq!(t.last, NATIVE, "a native pad that connects takes them too");
    }

    #[test]
    fn prompts_follow_the_enabled_keyboard_and_mouse_bindings() {
        use winmac_core::pad::PadControl::*;
        let bindings = super::super::bind::Bindings::parse(include_str!("controls-defaults.txt"));
        let pc_keys = |control, mouse| {
            super::super::prompt_keys(&bindings, false, mouse).into_iter().find(|p| p.0 == control).unwrap().1
        };
        assert_eq!(pc_keys(Y, false), [b'F']);
        assert_eq!(pc_keys(Right, false), [0x27, b'E']);
        assert_eq!(pc_keys(RightStick, false)[0], b'C');
        assert_eq!(pc_keys(RightStick, true)[..2], [b'C', 4]);
        assert!(pc_keys(LeftTrigger, false).is_empty());
        assert_eq!(pc_keys(LeftTrigger, true), [2]);
        // B (melee / climb) comes before the left button, which presses X only unarmed.
        assert_eq!(pc_keys(X, true), [b'B', 1]);
        assert!(pc_keys(RightTrigger, false).is_empty());
        assert_eq!(pc_keys(RightTrigger, true), [1]);
        for (control, key) in [
            (RightStickUp, b'I'), (RightStickDown, b'K'), (RightStickLeft, b'J'), (RightStickRight, b'L'),
        ] {
            assert_eq!(pc_keys(control, false), [key]);
            assert!(pc_keys(control, true).is_empty());
        }
        let custom = super::super::bind::Bindings::parse("enter_vehicle = J\nright_stick_up = O\n");
        let remapped = super::super::prompt_keys(&custom, false, false);
        assert!(remapped.contains(&(Y, vec![b'J'])));
        assert!(remapped.contains(&(RightStickUp, vec![b'O'])));
    }
}
