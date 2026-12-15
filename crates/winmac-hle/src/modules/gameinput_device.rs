//! Live input-device detection for automatic button prompts.
//!
//! Tracks whether the player is actively using keyboard/mouse or a game
//! controller, and inspects connected HID gamepads via Win32 Raw Input to
//! distinguish PlayStation (`0x054C`) and Nintendo (`0x057E`) pads from Xbox
//! and generic XInput pads. The prompt hook reads the published atomics on
//! every UI frame, so reads are lock-free and wait-free.

use std::sync::atomic::{AtomicU8, Ordering};
#[cfg(any(windows, test))]
use std::time::{Duration, Instant};

use super::{PADS, PadState};

/// Which kind of input device the player is actively using.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum ActiveDevice {
    #[default]
    Keyboard = 0,
    Controller = 1,
}

impl ActiveDevice {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Controller,
            _ => Self::Keyboard,
        }
    }
}

/// Which controller button family is connected for auto-detected controller prompts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum ControllerKind {
    #[default]
    Xbox = 0,
    PlayStation = 1,
    Nintendo = 2,
}

impl ControllerKind {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::PlayStation,
            2 => Self::Nintendo,
            _ => Self::Xbox,
        }
    }
}

static ACTIVE_DEVICE: AtomicU8 = AtomicU8::new(ActiveDevice::Keyboard as u8);
static CONTROLLER_KIND: AtomicU8 = AtomicU8::new(ControllerKind::Xbox as u8);

/// The last input device the player actively used (lock-free, read each UI frame).
pub fn active_device() -> ActiveDevice {
    ActiveDevice::from_u8(ACTIVE_DEVICE.load(Ordering::Relaxed))
}

/// The detected controller prompt family (lock-free, read each UI frame).
pub fn controller_kind() -> ControllerKind {
    ControllerKind::from_u8(CONTROLLER_KIND.load(Ordering::Relaxed))
}

pub(super) fn publish_active_device(device: ActiveDevice) {
    if ACTIVE_DEVICE.swap(device as u8, Ordering::Relaxed) != device as u8 {
        tracing::info!(?device, controller = ?controller_kind(), "prompts: active input device changed");
    }
}

pub(super) fn publish_controller_kind(kind: ControllerKind) {
    if CONTROLLER_KIND.swap(kind as u8, Ordering::Relaxed) != kind as u8 {
        tracing::info!(controller = ?kind, "prompts: detected controller kind");
    }
}

/// Stick deflection magnitude required to count as intentional input.
const STICK_THRESHOLD: f32 = 0.25;
/// Trigger pull required to count as intentional input.
const TRIGGER_THRESHOLD: f32 = 0.10;
/// Cumulative mouse travel (px/counts) required to switch from controller to keyboard/mouse.
const MOUSE_TRAVEL_THRESHOLD: f32 = 16.0;
/// Time window (µs) over which mouse travel accumulates before resetting.
const MOUSE_TRAVEL_WINDOW_US: u64 = 300_000;

/// Inputs observed on one poll tick.
pub(super) struct Sample<'a> {
    /// Post-`seen_input` and post-dead-zone host pads (`Some` means a real pad is connected).
    pub pads: &'a [Option<PadState>; PADS],
    /// Whether `WINMAC_ONE_PAD` is active (when `false` and a host pad is connected,
    /// the keyboard stand-in pad is disconnected and only the host pad drives gameplay).
    pub one_pad: bool,
    /// Real host virtual keys held down (with `script_keys` already filtered out).
    pub host_keys: &'a [u8],
    /// Mouse pad state (scroll wheel pulses, legacy mouse triggers, stick-mode look).
    pub mouse_pad: PadState,
    /// Currently held mouse buttons bitmask (`MOUSE_HELD`, bits 0..5).
    pub mouse_buttons: u32,
    /// Raw mouse delta `(dx, dy)` drained from `MOTION_DX`/`MOTION_DY` on this poll.
    pub mouse_motion: (f32, f32),
    /// Poll timestamp in microseconds.
    pub now_us: u64,
}

/// Non-gameplay, OS, and WinMac overlay/capture keys that should not flip
/// controller prompts back to keyboard.
pub(super) fn is_ignored_key(vk: u8) -> bool {
    matches!(
        vk,
        0x2C        // VK_SNAPSHOT (PrintScreen)
        | 0x5B..=0x5D // VK_LWIN / VK_RWIN (Cmd) / VK_APPS
        | 0x75      // VK_F6 (PC mouse capture release)
        | 0x77      // VK_F8 (Xbox mouse capture release)
        | 0x79      // VK_F10 (WinMac settings overlay toggle)
        | 0x90..=0x91 // VK_NUMLOCK / VK_SCROLL
        | 0xA6..=0xB7 // Browser, volume, media, and launch keys
    )
}

/// Whether `pad` has intentional button, trigger, or stick input.
pub(super) fn pad_is_active(pad: &PadState) -> bool {
    pad.buttons != 0
        || pad.left_trigger > TRIGGER_THRESHOLD
        || pad.right_trigger > TRIGGER_THRESHOLD
        || pad.left_x.hypot(pad.left_y) > STICK_THRESHOLD
        || pad.right_x.hypot(pad.right_y) > STICK_THRESHOLD
}

/// Per-`State` active input device tracker.
#[derive(Debug, Default)]
pub(super) struct Tracker {
    active: ActiveDevice,
    user_interacted: bool,
    mouse_travel: f32,
    mouse_motion_us: u64,
}

impl Tracker {
    #[cfg(test)]
    pub(super) fn active(&self) -> ActiveDevice {
        self.active
    }

    pub(super) fn reset_mouse_travel(&mut self) {
        self.mouse_travel = 0.0;
    }

    pub(super) fn observe(&mut self, sample: Sample<'_>) -> ActiveDevice {
        let any_pad = sample.pads.iter().any(Option::is_some);
        if !sample.one_pad {
            self.mouse_travel = 0.0;
            self.active = if any_pad {
                ActiveDevice::Controller
            } else {
                ActiveDevice::Keyboard
            };
            return self.active;
        }

        let pad_active = sample.pads.iter().flatten().any(pad_is_active);
        let key_active = sample.host_keys.iter().any(|&vk| !is_ignored_key(vk));
        let mouse_button_or_wheel = sample.mouse_buttons != 0
            || sample.mouse_pad.buttons != 0
            || sample.mouse_pad.left_trigger > TRIGGER_THRESHOLD
            || sample.mouse_pad.right_trigger > TRIGGER_THRESHOLD;
        let mouse_stick_active =
            sample.mouse_pad.right_x.hypot(sample.mouse_pad.right_y) > STICK_THRESHOLD;

        if pad_active {
            self.mouse_travel = 0.0;
        } else {
            let len = sample.mouse_motion.0.hypot(sample.mouse_motion.1);
            if len > 0.0 {
                if sample.now_us.saturating_sub(self.mouse_motion_us) > MOUSE_TRAVEL_WINDOW_US {
                    self.mouse_travel = 0.0;
                }
                self.mouse_travel += len;
                self.mouse_motion_us = sample.now_us;
            }
        }
        let mouse_moved = self.mouse_travel >= MOUSE_TRAVEL_THRESHOLD;
        let kb_active = key_active || mouse_button_or_wheel || mouse_stick_active || mouse_moved;

        match (pad_active, kb_active) {
            (true, false) => {
                self.user_interacted = true;
                self.mouse_travel = 0.0;
                self.active = ActiveDevice::Controller;
            }
            (false, true) => {
                self.user_interacted = true;
                self.mouse_travel = 0.0;
                self.active = ActiveDevice::Keyboard;
            }
            (true, true) => {}
            (false, false) => {
                if !self.user_interacted {
                    self.active = if any_pad {
                        ActiveDevice::Controller
                    } else {
                        ActiveDevice::Keyboard
                    };
                }
            }
        }
        self.active
    }
}

pub(super) const VENDOR_SONY: u32 = 0x054C;
pub(super) const VENDOR_NINTENDO: u32 = 0x057E;

const HID_USAGE_PAGE_GENERIC: u16 = 0x01;
const HID_USAGE_JOYSTICK: u16 = 0x04;
const HID_USAGE_GAMEPAD: u16 = 0x05;
const HID_USAGE_MULTI_AXIS: u16 = 0x08;

/// Whether a HID top-level collection is a game controller (Generic Desktop
/// joystick, gamepad, or multi-axis controller).
pub(super) fn is_hid_gamepad(usage_page: u16, usage: u16) -> bool {
    usage_page == HID_USAGE_PAGE_GENERIC
        && matches!(usage, HID_USAGE_JOYSTICK | HID_USAGE_GAMEPAD | HID_USAGE_MULTI_AXIS)
}

/// Chooses a controller prompt family from connected HID gamepads' USB vendor IDs.
pub(super) fn controller_kind_from_vendors(vendors: impl IntoIterator<Item = u32>) -> ControllerKind {
    let mut kind = ControllerKind::Xbox;
    for vid in vendors {
        match vid {
            VENDOR_SONY => return ControllerKind::PlayStation,
            VENDOR_NINTENDO => kind = ControllerKind::Nintendo,
            _ => {}
        }
    }
    kind
}

/// Rate-limited detector that queries HID vendor IDs only when XInput slot
/// connectivity changes (plus one delayed retry if the initial probe falls back
/// to Xbox, in case Wine's HID registration lags behind `WINEXINPUT`).
#[cfg(any(windows, test))]
#[derive(Debug, Default)]
pub(super) struct ControllerDetector {
    last_mask: u8,
    cached: ControllerKind,
    retry_at: Option<Instant>,
}

#[cfg(any(windows, test))]
impl ControllerDetector {
    pub(super) fn update(
        &mut self,
        connected_mask: u8,
        now: Instant,
        probe: impl FnOnce() -> ControllerKind,
    ) -> Option<ControllerKind> {
        if connected_mask == 0 {
            let changed = self.last_mask != 0 || self.cached != ControllerKind::Xbox;
            self.last_mask = 0;
            self.cached = ControllerKind::Xbox;
            self.retry_at = None;
            return changed.then_some(ControllerKind::Xbox);
        }
        let mask_changed = connected_mask != self.last_mask;
        let retry_due = self.retry_at.is_some_and(|at| now >= at);
        if !mask_changed && !retry_due {
            return None;
        }
        self.last_mask = connected_mask;
        let kind = probe();
        self.cached = kind;
        // Wine's WINEXINPUT arrival can precede HID RawInput registration (and
        // rawinput_update_device_list caches for 2 s), so schedule one retry if
        // the initial check only saw the fallback Xbox kind.
        self.retry_at = if mask_changed && kind == ControllerKind::Xbox {
            Some(now + Duration::from_millis(2500))
        } else {
            None
        };
        Some(kind)
    }
}

/// Queries Win32 Raw Input for connected HID gamepads and classifies their vendor IDs.
#[cfg(windows)]
pub(super) fn query_controller_kind() -> ControllerKind {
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
            return ControllerKind::Xbox;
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
    controller_kind_from_vendors(vendors)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::gameinput::A;

    fn empty_pads() -> [Option<PadState>; PADS] {
        [None; PADS]
    }

    fn pads_with(pad: PadState) -> [Option<PadState>; PADS] {
        let mut pads = [None; PADS];
        pads[0] = Some(pad);
        pads
    }

    fn sample<'a>(pads: &'a [Option<PadState>; PADS], host_keys: &'a [u8]) -> Sample<'a> {
        Sample {
            pads,
            one_pad: true,
            host_keys,
            mouse_pad: PadState::default(),
            mouse_buttons: 0,
            mouse_motion: (0.0, 0.0),
            now_us: 1_000_000,
        }
    }

    #[test]
    fn switches_to_controller_on_button_trigger_or_stick_and_ignores_drift() {
        let mut tracker = Tracker::default();
        // Start with keyboard interaction so idle pads won't switch automatically.
        let none = empty_pads();
        assert_eq!(tracker.observe(sample(&none, b"W")), ActiveDevice::Keyboard);

        // Stick wobble within 0.25 and trigger noise within 0.10 do not switch.
        let drift = pads_with(PadState {
            left_x: 0.20,
            left_y: 0.10,
            right_x: -0.15,
            left_trigger: 0.09,
            right_trigger: 0.10,
            ..Default::default()
        });
        assert_eq!(tracker.observe(sample(&drift, &[])), ActiveDevice::Keyboard);

        // Button press switches to Controller.
        let btn = pads_with(PadState { buttons: A, ..Default::default() });
        assert_eq!(tracker.observe(sample(&btn, &[])), ActiveDevice::Controller);

        // Back to Keyboard via key press.
        assert_eq!(tracker.observe(sample(&none, b"E")), ActiveDevice::Keyboard);

        // Trigger pull > 0.10 switches to Controller.
        let trig = pads_with(PadState { right_trigger: 0.15, ..Default::default() });
        assert_eq!(tracker.observe(sample(&trig, &[])), ActiveDevice::Controller);

        // Back to Keyboard, then stick deflection > 0.25 switches to Controller.
        assert_eq!(tracker.observe(sample(&none, b"E")), ActiveDevice::Keyboard);
        let stick = pads_with(PadState { left_x: 0.2, left_y: 0.2, ..Default::default() });
        assert_eq!(tracker.observe(sample(&stick, &[])), ActiveDevice::Controller);
    }

    #[test]
    fn switches_to_keyboard_on_key_mouse_button_scroll_stick_or_deliberate_motion() {
        let mut tracker = Tracker::default();
        let btn = pads_with(PadState { buttons: A, ..Default::default() });
        let idle = pads_with(PadState::default());
        assert_eq!(tracker.observe(sample(&btn, &[])), ActiveDevice::Controller);

        // Mouse button switches immediately.
        let mut s = sample(&idle, &[]);
        s.mouse_buttons = 1;
        assert_eq!(tracker.observe(s), ActiveDevice::Keyboard);

        // Back to controller, then mouse scroll pulse switches.
        assert_eq!(tracker.observe(sample(&btn, &[])), ActiveDevice::Controller);
        let mut s = sample(&idle, &[]);
        s.mouse_pad.buttons = 0x100;
        assert_eq!(tracker.observe(s), ActiveDevice::Keyboard);

        // Back to controller, then mouse stick-mode look switches.
        assert_eq!(tracker.observe(sample(&btn, &[])), ActiveDevice::Controller);
        let mut s = sample(&idle, &[]);
        s.mouse_pad.right_x = 0.5;
        assert_eq!(tracker.observe(s), ActiveDevice::Keyboard);

        // Back to controller: tiny jitter (< 16 px) does not switch.
        assert_eq!(tracker.observe(sample(&btn, &[])), ActiveDevice::Controller);
        let mut s = sample(&idle, &[]);
        s.mouse_motion = (3.0, 4.0); // 5 px
        s.now_us = 100_000;
        assert_eq!(tracker.observe(s), ActiveDevice::Controller);

        // Stale jitter after > 300 ms resets accumulation instead of triggering.
        let mut s = sample(&idle, &[]);
        s.mouse_motion = (10.0, 0.0); // 10 px alone (< 16), previous 5 px expired
        s.now_us = 500_000;
        assert_eq!(tracker.observe(s), ActiveDevice::Controller);

        // Deliberate movement within 300 ms accumulates past 16 px and switches.
        let mut s = sample(&idle, &[]);
        s.mouse_motion = (8.0, 0.0); // 10 + 8 = 18 >= 16
        s.now_us = 550_000;
        assert_eq!(tracker.observe(s), ActiveDevice::Keyboard);
    }

    #[test]
    fn ignores_system_overlay_and_media_keys() {
        let mut tracker = Tracker::default();
        let btn = pads_with(PadState { buttons: A, ..Default::default() });
        let idle = pads_with(PadState::default());
        assert_eq!(tracker.observe(sample(&btn, &[])), ActiveDevice::Controller);

        for vk in [0x2C, 0x5B, 0x5C, 0x5D, 0x75, 0x77, 0x79, 0x90, 0x91, 0xAF, 0xB3] {
            assert_eq!(
                tracker.observe(sample(&idle, &[vk])),
                ActiveDevice::Controller,
                "vk {vk:#x} should be ignored"
            );
        }
        // CapsLock (0x14) is bound to focus and must still count.
        assert_eq!(tracker.observe(sample(&idle, &[0x14])), ActiveDevice::Keyboard);
    }

    #[test]
    fn simultaneous_input_does_not_oscillate() {
        let mut tracker = Tracker::default();
        let btn = pads_with(PadState { buttons: A, ..Default::default() });
        assert_eq!(tracker.observe(sample(&btn, &[])), ActiveDevice::Controller);
        assert_eq!(tracker.observe(sample(&btn, b"W")), ActiveDevice::Controller);

        let none = empty_pads();
        assert_eq!(tracker.observe(sample(&none, b"W")), ActiveDevice::Keyboard);
        assert_eq!(tracker.observe(sample(&btn, b"W")), ActiveDevice::Keyboard);
    }

    #[test]
    fn initial_connected_pad_selects_controller_until_user_uses_keyboard() {
        let mut tracker = Tracker::default();
        let idle_pad = pads_with(PadState::default());
        assert_eq!(tracker.observe(sample(&idle_pad, &[])), ActiveDevice::Controller);

        // Once the user presses a key, the idle connected pad does not steal prompts back.
        assert_eq!(tracker.observe(sample(&idle_pad, b"W")), ActiveDevice::Keyboard);
        assert_eq!(tracker.observe(sample(&idle_pad, &[])), ActiveDevice::Keyboard);
    }

    #[test]
    fn separate_pad_mode_follows_pad_connection() {
        let mut tracker = Tracker::default();
        let idle_pad = pads_with(PadState::default());
        let none = empty_pads();

        let mut s = sample(&idle_pad, b"W");
        s.one_pad = false;
        assert_eq!(tracker.observe(s), ActiveDevice::Controller);

        let mut s = sample(&none, &[]);
        s.one_pad = false;
        assert_eq!(tracker.observe(s), ActiveDevice::Keyboard);
    }

    #[test]
    fn hid_vendor_and_usage_classification() {
        assert!(is_hid_gamepad(0x01, 0x04));
        assert!(is_hid_gamepad(0x01, 0x05));
        assert!(is_hid_gamepad(0x01, 0x08));
        assert!(!is_hid_gamepad(0x01, 0x02)); // mouse
        assert!(!is_hid_gamepad(0x01, 0x06)); // keyboard
        assert!(!is_hid_gamepad(0x0C, 0x05)); // consumer page

        assert_eq!(controller_kind_from_vendors([]), ControllerKind::Xbox);
        assert_eq!(controller_kind_from_vendors([0x045E]), ControllerKind::Xbox);
        assert_eq!(controller_kind_from_vendors([0x2DC8]), ControllerKind::Xbox);
        assert_eq!(controller_kind_from_vendors([VENDOR_SONY]), ControllerKind::PlayStation);
        assert_eq!(controller_kind_from_vendors([VENDOR_NINTENDO]), ControllerKind::Nintendo);
        assert_eq!(
            controller_kind_from_vendors([0x045E, VENDOR_SONY]),
            ControllerKind::PlayStation
        );
        assert_eq!(
            controller_kind_from_vendors([0x045E, VENDOR_NINTENDO]),
            ControllerKind::Nintendo
        );
    }

    #[test]
    fn controller_detector_probes_on_change_retries_once_on_xbox_and_resets() {
        let mut detector = ControllerDetector::default();
        let t0 = Instant::now();
        let mut probes = 0u32;

        // Disconnected: never probes.
        assert_eq!(detector.update(0, t0, || { probes += 1; ControllerKind::PlayStation }), None);
        assert_eq!(probes, 0);

        // Initial connect falls back to Xbox -> probes once and schedules one retry.
        assert_eq!(
            detector.update(0b0001, t0, || { probes += 1; ControllerKind::Xbox }),
            Some(ControllerKind::Xbox)
        );
        assert_eq!(probes, 1);

        // Before 2.5 s: no probe.
        assert_eq!(
            detector.update(0b0001, t0 + Duration::from_secs(1), || {
                probes += 1;
                ControllerKind::PlayStation
            }),
            None
        );
        assert_eq!(probes, 1);

        // At 2.5 s: single retry catches late HID arrival.
        assert_eq!(
            detector.update(0b0001, t0 + Duration::from_millis(2500), || {
                probes += 1;
                ControllerKind::PlayStation
            }),
            Some(ControllerKind::PlayStation)
        );
        assert_eq!(probes, 2);

        // Steady state after retry: never probes again.
        assert_eq!(
            detector.update(0b0001, t0 + Duration::from_secs(60), || {
                probes += 1;
                ControllerKind::Nintendo
            }),
            None
        );
        assert_eq!(probes, 2);

        // Disconnect resets back to Xbox without probing.
        assert_eq!(
            detector.update(0, t0 + Duration::from_secs(61), || {
                probes += 1;
                ControllerKind::Nintendo
            }),
            Some(ControllerKind::Xbox)
        );
        assert_eq!(probes, 2);

        // Reconnect immediately finding PlayStation does not schedule a retry.
        assert_eq!(
            detector.update(0b0001, t0 + Duration::from_secs(62), || {
                probes += 1;
                ControllerKind::PlayStation
            }),
            Some(ControllerKind::PlayStation)
        );
        assert_eq!(probes, 3);
        assert_eq!(
            detector.update(0b0001, t0 + Duration::from_secs(70), || {
                probes += 1;
                ControllerKind::Xbox
            }),
            None
        );
        assert_eq!(probes, 3);
    }
}
