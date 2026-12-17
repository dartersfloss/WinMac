//! Follow real input before merging devices into the single player slot.
//! The UI callback reads one atomic. It never polls a controller or takes a hub lock.
use super::{KeyState, PADS, PadState};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use winmac_game::prompts::{self, Style};

static AUTO: AtomicBool = AtomicBool::new(false);
static LAST: AtomicU8 = AtomicU8::new(0);
const XBOX: u8 = 0;
const NATIVE: u8 = 1;
const KEYS: u8 = 2;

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
        KEYS if menu => Some(Style::MenuKeys),
        KEYS => Some(Style::KeyCaps),
        _ => None,
    }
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
    last: u8,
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
            self.update(pads, keys, mouse, connection, scripted);
            LAST.store(self.last, Ordering::Relaxed);
        }
    }

    fn update(
        &mut self,
        pads: [Option<PadState>; PADS],
        keys: &[KeyState],
        mouse: PadState,
        connection: u64,
        scripted: &[u8],
    ) {
        let family = if connection == 0 { XBOX } else { NATIVE };
        if connection != self.connection {
            self.connection = connection;
            self.pads = [None; PADS];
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
            assert_eq!(style(XBOX, menu), None);
        }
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
        assert_eq!(pc_keys(Y, false), [b'F', b'E']);
        assert_eq!(pc_keys(RightStick, false)[0], b'N');
        assert_eq!(pc_keys(LeftTrigger, false), [b'Z']);
        assert_eq!(pc_keys(LeftTrigger, true), [2, b'Z']);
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
