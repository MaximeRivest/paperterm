//! Raw Linux `evdev` input for takeover mode:
//! - Physical keyboards (Type Folio, USB-C, Bluetooth HID) with modifiers,
//!   hardware key repeat, hot-plug rescan, and e-ink shortcuts.
//! - Multitouch (Protocol B, `EVIOCGABS`-scaled) for OSK taps, drag scrollback,
//!   and 5-finger tap exit.
//! - Marker / stylus tap for OSK interaction.
//! - Power button for clean exit (restores `xochitl`).

use std::ffi::CString;
use std::os::fd::RawFd;

use crate::keys::KeyAction;
use crate::qtfb::{
    InputEvent, INPUT_PEN_PRESS, INPUT_PEN_RELEASE, INPUT_TOUCH_PRESS, INPUT_TOUCH_RELEASE,
    INPUT_TOUCH_UPDATE,
};

const EV_SYN: u16 = 0;
const SYN_REPORT: u16 = 0;
const EV_KEY: u16 = 1;
const EV_ABS: u16 = 3;

const ABS_X: u16 = 0;
const ABS_Y: u16 = 1;
const ABS_PRESSURE: u16 = 24;
const ABS_MT_SLOT: u16 = 47;
const ABS_MT_POSITION_X: u16 = 53;
const ABS_MT_POSITION_Y: u16 = 54;
const ABS_MT_TRACKING_ID: u16 = 57;

const BTN_TOUCH: u16 = 330;
const KEY_POWER: u16 = 116;

// Linux keycodes for keyboard detection and modifier tracking.
const KEY_ESC: u16 = 1;
const KEY_BACKSPACE: u16 = 14;
const KEY_TAB: u16 = 15;
const KEY_ENTER: u16 = 28;
const KEY_LEFTCTRL: u16 = 29;
const KEY_A: u16 = 30;
const KEY_LEFTSHIFT: u16 = 42;
const KEY_RIGHTSHIFT: u16 = 54;
const KEY_LEFTALT: u16 = 56;
const KEY_SPACE: u16 = 57;
const KEY_CAPSLOCK: u16 = 58;
const KEY_F1: u16 = 59;
const KEY_F10: u16 = 68;
const KEY_F11: u16 = 87;
const KEY_F12: u16 = 88;
const KEY_KPENTER: u16 = 96;
const KEY_RIGHTCTRL: u16 = 97;
const KEY_RIGHTALT: u16 = 100;
const KEY_HOME: u16 = 102;
const KEY_UP: u16 = 103;
const KEY_PAGEUP: u16 = 104;
const KEY_LEFT: u16 = 105;
const KEY_RIGHT: u16 = 106;
const KEY_END: u16 = 107;
const KEY_DOWN: u16 = 108;
const KEY_PAGEDOWN: u16 = 109;
const KEY_INSERT: u16 = 110;
const KEY_DELETE: u16 = 111;

const EVIOCGRAB: libc::c_ulong = 0x4004_4590;
const MAX_SLOTS: usize = 16;
const MAX_EVENT_NODES: usize = 16;

const DEFAULT_TOUCH_MAX_X: i32 = 2124;
const DEFAULT_TOUCH_MAX_Y: i32 = 2832;
const DEFAULT_PEN_MAX_X: i32 = 11180;
const DEFAULT_PEN_MAX_Y: i32 = 15340;

#[repr(C)]
#[derive(Default)]
struct InputAbsInfo {
    value: i32,
    minimum: i32,
    maximum: i32,
    fuzz: i32,
    flat: i32,
    resolution: i32,
}

#[inline]
const fn eviocgbit(ev: u32, len: u32) -> libc::c_ulong {
    ((2u32 << 30) | (len << 16) | ((b'E' as u32) << 8) | (0x20 + ev)) as libc::c_ulong
}

#[inline]
const fn eviocgabs(abs: u16) -> libc::c_ulong {
    ((2u32 << 30) | ((std::mem::size_of::<InputAbsInfo>() as u32) << 16) | ((b'E' as u32) << 8) | (0x40 + abs as u32))
        as libc::c_ulong
}

#[inline]
fn bit_is_set(bits: &[u8], code: u16) -> bool {
    let idx = (code as usize) / 8;
    let mask = 1u8 << ((code as usize) % 8);
    bits.get(idx).is_some_and(|&b| b & mask != 0)
}

fn query_abs_range(fd: RawFd, code: u16, default_max: i32) -> (i32, i32) {
    let mut info = InputAbsInfo::default();
    let rc = unsafe { libc::ioctl(fd, eviocgabs(code), &mut info as *mut InputAbsInfo) };
    if rc == 0 && info.maximum > info.minimum {
        (info.minimum, info.maximum)
    } else {
        (0, default_max)
    }
}

#[inline]
fn scale_axis(val: i32, min: i32, max: i32, screen_len: usize) -> i32 {
    if max <= min || screen_len == 0 {
        return 0;
    }
    let clamped = val.clamp(min, max) as i64;
    let span = (max - min) as i64;
    (((clamped - min as i64) * (screen_len as i64 - 1)) / span) as i32
}

fn open_evdev(path: &str, grab: bool) -> Option<RawFd> {
    let cpath = CString::new(path).ok()?;
    let fd = unsafe { libc::open(cpath.as_ptr(), libc::O_RDONLY | libc::O_NONBLOCK) };
    if fd < 0 {
        return None;
    }
    if grab {
        unsafe { libc::ioctl(fd, EVIOCGRAB, 1i32) };
    }
    Some(fd)
}

fn is_keyboard_fd(fd: RawFd) -> bool {
    let mut key_bits = [0u8; 96];
    let rc = unsafe {
        libc::ioctl(
            fd,
            eviocgbit(EV_KEY as u32, key_bits.len() as u32),
            key_bits.as_mut_ptr(),
        )
    };
    if rc < 0 {
        return false;
    }
    bit_is_set(&key_bits, KEY_A)
        && bit_is_set(&key_bits, KEY_ENTER)
        && bit_is_set(&key_bits, KEY_SPACE)
}

pub enum EvdevEvent {
    Pointer(InputEvent),
    Key { action: KeyAction, ctrl: bool, alt: bool },
    FullRefresh,
    Quit,
}

#[derive(Clone, Copy, Default)]
struct TouchSlot {
    active: bool,
    was_active: bool,
    id: i32,
    raw_x: i32,
    raw_y: i32,
    dirty: bool,
}

#[derive(Default)]
struct Modifiers {
    lshift: bool,
    rshift: bool,
    lctrl: bool,
    rctrl: bool,
    lalt: bool,
    ralt: bool,
    caps: bool,
}

impl Modifiers {
    #[inline]
    fn shift(&self) -> bool {
        self.lshift || self.rshift
    }
    #[inline]
    fn ctrl(&self) -> bool {
        self.lctrl || self.rctrl
    }
    #[inline]
    fn alt(&self) -> bool {
        self.lalt || self.ralt
    }
}

struct KbdDevice {
    node: usize,
    fd: RawFd,
    mods: Modifiers,
}

impl Drop for KbdDevice {
    fn drop(&mut self) {
        unsafe {
            libc::ioctl(self.fd, EVIOCGRAB, 0i32);
            libc::close(self.fd);
        }
    }
}

pub struct EvdevInputs {
    screen_w: usize,
    screen_h: usize,
    touch_fd: Option<RawFd>,
    touch_x: (i32, i32),
    touch_y: (i32, i32),
    touch_slots: [TouchSlot; MAX_SLOTS],
    touch_cur: usize,
    touch_quit_sent: bool,

    pen_fd: Option<RawFd>,
    pen_x: (i32, i32),
    pen_y: (i32, i32),
    pen_rx: i32,
    pen_ry: i32,
    pen_pressure: i32,
    pen_touching: bool,
    pen_down_sent: bool,
    pen_have: bool,

    power_fd: Option<RawFd>,
    keyboards: Vec<KbdDevice>,
}

impl EvdevInputs {
    pub fn open(screen_w: usize, screen_h: usize) -> Self {
        let mut this = Self {
            screen_w,
            screen_h,
            touch_fd: None,
            touch_x: (0, DEFAULT_TOUCH_MAX_X),
            touch_y: (0, DEFAULT_TOUCH_MAX_Y),
            touch_slots: [TouchSlot::default(); MAX_SLOTS],
            touch_cur: 0,
            touch_quit_sent: false,
            pen_fd: None,
            pen_x: (0, DEFAULT_PEN_MAX_X),
            pen_y: (0, DEFAULT_PEN_MAX_Y),
            pen_rx: 0,
            pen_ry: 0,
            pen_pressure: 0,
            pen_touching: false,
            pen_down_sent: false,
            pen_have: false,
            power_fd: None,
            keyboards: Vec::new(),
        };

        for i in 0..MAX_EVENT_NODES {
            let name_path = format!("/sys/class/input/event{i}/device/name");
            let name = match std::fs::read_to_string(&name_path) {
                Ok(n) => n.trim().to_lowercase(),
                Err(_) => continue,
            };
            let dev_path = format!("/dev/input/event{i}");

            if this.touch_fd.is_none() && name.contains("touch") {
                if let Some(fd) = open_evdev(&dev_path, true) {
                    this.touch_x = query_abs_range(fd, ABS_MT_POSITION_X, DEFAULT_TOUCH_MAX_X);
                    this.touch_y = query_abs_range(fd, ABS_MT_POSITION_Y, DEFAULT_TOUCH_MAX_Y);
                    eprintln!(
                        "paperterm: evdev touch {dev_path} ({name}) x={:?} y={:?}",
                        this.touch_x, this.touch_y
                    );
                    this.touch_fd = Some(fd);
                    continue;
                }
            }

            if this.pen_fd.is_none()
                && (name.contains("marker") || name.contains("stylus") || name.contains("wacom"))
            {
                if let Some(fd) = open_evdev(&dev_path, true) {
                    this.pen_x = query_abs_range(fd, ABS_X, DEFAULT_PEN_MAX_X);
                    this.pen_y = query_abs_range(fd, ABS_Y, DEFAULT_PEN_MAX_Y);
                    eprintln!(
                        "paperterm: evdev pen {dev_path} ({name}) x={:?} y={:?}",
                        this.pen_x, this.pen_y
                    );
                    this.pen_fd = Some(fd);
                    continue;
                }
            }

            if this.power_fd.is_none()
                && (name.contains("powerkey") || name.contains("power button"))
            {
                if let Some(fd) = open_evdev(&dev_path, true) {
                    eprintln!("paperterm: evdev power {dev_path} ({name})");
                    this.power_fd = Some(fd);
                    continue;
                }
            }

            // Check if this node is a physical keyboard (Type Folio / USB / BT).
            if let Some(fd) = open_evdev(&dev_path, false) {
                if is_keyboard_fd(fd) {
                    unsafe { libc::ioctl(fd, EVIOCGRAB, 1i32) };
                    eprintln!("paperterm: evdev keyboard {dev_path} ({name})");
                    this.keyboards.push(KbdDevice {
                        node: i,
                        fd,
                        mods: Modifiers::default(),
                    });
                } else {
                    unsafe { libc::close(fd) };
                }
            }
        }

        this
    }

    /// Rescan `/dev/input/event*` for newly attached keyboards (e.g. Type Folio
    /// snapped on after launch). Returns newly opened raw fds to register on
    /// the poller.
    pub fn rescan_keyboards(&mut self) -> Vec<RawFd> {
        let mut added = Vec::new();
        for i in 0..MAX_EVENT_NODES {
            if self.keyboards.iter().any(|k| k.node == i) {
                continue;
            }
            let dev_path = format!("/dev/input/event{i}");
            let Some(fd) = open_evdev(&dev_path, false) else {
                continue;
            };
            if is_keyboard_fd(fd) {
                unsafe { libc::ioctl(fd, EVIOCGRAB, 1i32) };
                let name = std::fs::read_to_string(format!("/sys/class/input/event{i}/device/name"))
                    .unwrap_or_default();
                eprintln!("paperterm: evdev keyboard hotplug {dev_path} ({})", name.trim());
                self.keyboards.push(KbdDevice {
                    node: i,
                    fd,
                    mods: Modifiers::default(),
                });
                added.push(fd);
            } else {
                unsafe { libc::close(fd) };
            }
        }
        added
    }

    pub fn raw_fds(&self) -> Vec<RawFd> {
        let mut fds = Vec::new();
        if let Some(fd) = self.touch_fd {
            fds.push(fd);
        }
        if let Some(fd) = self.pen_fd {
            fds.push(fd);
        }
        if let Some(fd) = self.power_fd {
            fds.push(fd);
        }
        for k in &self.keyboards {
            fds.push(k.fd);
        }
        fds
    }

    pub fn drain_all(&mut self) -> Vec<EvdevEvent> {
        let mut out = Vec::new();
        self.drain_power(&mut out);
        self.drain_touch(&mut out);
        self.drain_pen(&mut out);
        self.drain_keyboards(&mut out);
        out
    }

    fn drain_power(&mut self, out: &mut Vec<EvdevEvent>) {
        let Some(fd) = self.power_fd else { return };
        let mut buf = [0u8; 24 * 16];
        loop {
            let n = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
            if n <= 0 {
                break;
            }
            for ev in buf[..n as usize].as_chunks::<24>().0 {
                let etype = u16::from_le_bytes([ev[16], ev[17]]);
                let code = u16::from_le_bytes([ev[18], ev[19]]);
                let value = i32::from_le_bytes([ev[20], ev[21], ev[22], ev[23]]);
                if etype == EV_KEY && code == KEY_POWER && value == 1 {
                    out.push(EvdevEvent::Quit);
                }
            }
        }
    }

    fn drain_touch(&mut self, out: &mut Vec<EvdevEvent>) {
        let Some(fd) = self.touch_fd else { return };
        let mut buf = [0u8; 24 * 64];
        loop {
            let n = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
            if n <= 0 {
                break;
            }
            for ev in buf[..n as usize].as_chunks::<24>().0 {
                let etype = u16::from_le_bytes([ev[16], ev[17]]);
                let code = u16::from_le_bytes([ev[18], ev[19]]);
                let value = i32::from_le_bytes([ev[20], ev[21], ev[22], ev[23]]);

                if etype == EV_ABS {
                    match code {
                        ABS_MT_SLOT => {
                            self.touch_cur = (value.max(0) as usize).min(MAX_SLOTS - 1);
                        }
                        ABS_MT_TRACKING_ID => {
                            let s = &mut self.touch_slots[self.touch_cur];
                            if value != -1 {
                                s.active = true;
                                s.id = value;
                                s.dirty = true;
                            } else {
                                s.active = false;
                                s.dirty = true;
                            }
                        }
                        ABS_MT_POSITION_X => {
                            let s = &mut self.touch_slots[self.touch_cur];
                            s.raw_x = value;
                            s.dirty = true;
                        }
                        ABS_MT_POSITION_Y => {
                            let s = &mut self.touch_slots[self.touch_cur];
                            s.raw_y = value;
                            s.dirty = true;
                        }
                        _ => {}
                    }
                } else if etype == EV_SYN && code == SYN_REPORT {
                    let active_count = self.touch_slots.iter().filter(|s| s.active).count();
                    if active_count >= 5 {
                        if !self.touch_quit_sent {
                            self.touch_quit_sent = true;
                            out.push(EvdevEvent::Quit);
                        }
                    } else if active_count == 0 {
                        self.touch_quit_sent = false;
                    }

                    for s in &mut self.touch_slots {
                        if !s.dirty && s.active == s.was_active {
                            continue;
                        }
                        s.dirty = false;
                        let x = scale_axis(s.raw_x, self.touch_x.0, self.touch_x.1, self.screen_w);
                        let y = scale_axis(s.raw_y, self.touch_y.0, self.touch_y.1, self.screen_h);
                        if s.active && !s.was_active {
                            out.push(EvdevEvent::Pointer(InputEvent {
                                input_type: INPUT_TOUCH_PRESS,
                                dev_id: s.id,
                                x,
                                y,
                                d: 0,
                            }));
                        } else if !s.active && s.was_active {
                            out.push(EvdevEvent::Pointer(InputEvent {
                                input_type: INPUT_TOUCH_RELEASE,
                                dev_id: s.id,
                                x,
                                y,
                                d: 0,
                            }));
                        } else if s.active {
                            out.push(EvdevEvent::Pointer(InputEvent {
                                input_type: INPUT_TOUCH_UPDATE,
                                dev_id: s.id,
                                x,
                                y,
                                d: 0,
                            }));
                        }
                        s.was_active = s.active;
                    }
                }
            }
        }
    }

    fn drain_pen(&mut self, out: &mut Vec<EvdevEvent>) {
        let Some(fd) = self.pen_fd else { return };
        let mut buf = [0u8; 24 * 64];
        loop {
            let n = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
            if n <= 0 {
                break;
            }
            for ev in buf[..n as usize].as_chunks::<24>().0 {
                let etype = u16::from_le_bytes([ev[16], ev[17]]);
                let code = u16::from_le_bytes([ev[18], ev[19]]);
                let value = i32::from_le_bytes([ev[20], ev[21], ev[22], ev[23]]);

                match (etype, code) {
                    (EV_ABS, ABS_X) => {
                        self.pen_rx = value;
                        self.pen_have = true;
                    }
                    (EV_ABS, ABS_Y) => {
                        self.pen_ry = value;
                        self.pen_have = true;
                    }
                    (EV_ABS, ABS_PRESSURE) => {
                        self.pen_pressure = value;
                        self.pen_have = true;
                    }
                    (EV_KEY, BTN_TOUCH) => {
                        self.pen_touching = value != 0;
                        self.pen_have = true;
                    }
                    (EV_SYN, SYN_REPORT) if self.pen_have => {
                        self.pen_have = false;
                        let x = scale_axis(self.pen_rx, self.pen_x.0, self.pen_x.1, self.screen_w);
                        let y = scale_axis(self.pen_ry, self.pen_y.0, self.pen_y.1, self.screen_h);
                        let down = self.pen_touching && self.pen_pressure > 20;
                        if down && !self.pen_down_sent {
                            self.pen_down_sent = true;
                            out.push(EvdevEvent::Pointer(InputEvent {
                                input_type: INPUT_PEN_PRESS,
                                dev_id: -100,
                                x,
                                y,
                                d: 0,
                            }));
                        } else if !self.pen_touching && self.pen_down_sent {
                            self.pen_down_sent = false;
                            out.push(EvdevEvent::Pointer(InputEvent {
                                input_type: INPUT_PEN_RELEASE,
                                dev_id: -100,
                                x,
                                y,
                                d: 0,
                            }));
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn drain_keyboards(&mut self, out: &mut Vec<EvdevEvent>) {
        let mut buf = [0u8; 24 * 64];
        let mut disconnected = Vec::new();

        for (idx, kbd) in self.keyboards.iter_mut().enumerate() {
            loop {
                let n = unsafe {
                    libc::read(kbd.fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len())
                };
                if n == 0 {
                    break;
                }
                if n < 0 {
                    let err = std::io::Error::last_os_error();
                    if err.kind() == std::io::ErrorKind::WouldBlock {
                        break;
                    }
                    if err.kind() == std::io::ErrorKind::Interrupted {
                        continue;
                    }
                    // ENODEV (keyboard unplugged): drop and allow future hot-plug.
                    disconnected.push(idx);
                    break;
                }
                for ev in buf[..n as usize].as_chunks::<24>().0 {
                    let etype = u16::from_le_bytes([ev[16], ev[17]]);
                    let code = u16::from_le_bytes([ev[18], ev[19]]);
                    let value = i32::from_le_bytes([ev[20], ev[21], ev[22], ev[23]]);
                    if etype != EV_KEY {
                        continue;
                    }
                    if let Some(kev) = translate_key(code, value, &mut kbd.mods) {
                        out.push(kev);
                    }
                }
            }
        }

        for idx in disconnected.into_iter().rev() {
            eprintln!("paperterm: evdev keyboard disconnected");
            self.keyboards.swap_remove(idx);
        }
    }
}

impl Drop for EvdevInputs {
    fn drop(&mut self) {
        for fd in [self.touch_fd, self.pen_fd, self.power_fd].into_iter().flatten() {
            unsafe {
                libc::ioctl(fd, EVIOCGRAB, 0i32);
                libc::close(fd);
            }
        }
    }
}

fn translate_key(code: u16, value: i32, mods: &mut Modifiers) -> Option<EvdevEvent> {
    let pressed = value != 0; // 1 = press, 2 = repeat, 0 = release
    match code {
        KEY_LEFTSHIFT => {
            mods.lshift = pressed;
            return None;
        }
        KEY_RIGHTSHIFT => {
            mods.rshift = pressed;
            return None;
        }
        KEY_LEFTCTRL => {
            mods.lctrl = pressed;
            return None;
        }
        KEY_RIGHTCTRL => {
            mods.rctrl = pressed;
            return None;
        }
        KEY_LEFTALT => {
            mods.lalt = pressed;
            return None;
        }
        KEY_RIGHTALT => {
            mods.ralt = pressed;
            return None;
        }
        KEY_CAPSLOCK => {
            if value == 1 {
                mods.caps = !mods.caps;
            }
            return None;
        }
        _ => {}
    }

    if !pressed {
        return None;
    }

    let shift = mods.shift();
    let ctrl = mods.ctrl();
    let alt = mods.alt();

    // Built-in takeover shortcuts:
    // - Ctrl+Shift+L or F5 => instant clean full refresh
    // - Ctrl+Shift+Q => exit takeover and restore xochitl
    if (ctrl && shift && code == 38 /* KEY_L */) || (code == KEY_F1 + 4 /* KEY_F5 */ && !ctrl && !alt) {
        return Some(EvdevEvent::FullRefresh);
    }
    if ctrl && shift && code == 16 /* KEY_Q */ {
        return Some(EvdevEvent::Quit);
    }

    let action = match code {
        KEY_ESC => KeyAction::Esc,
        KEY_BACKSPACE => KeyAction::Backspace,
        KEY_TAB => KeyAction::Tab,
        KEY_ENTER | KEY_KPENTER => KeyAction::Enter,
        KEY_SPACE => KeyAction::Char(' '),
        KEY_UP => KeyAction::Up,
        KEY_DOWN => KeyAction::Down,
        KEY_LEFT => KeyAction::Left,
        KEY_RIGHT => KeyAction::Right,
        KEY_HOME => KeyAction::Home,
        KEY_END => KeyAction::End,
        KEY_PAGEUP => KeyAction::PgUp,
        KEY_PAGEDOWN => KeyAction::PgDn,
        KEY_INSERT => KeyAction::Insert,
        KEY_DELETE => KeyAction::Delete,
        c @ KEY_F1..=KEY_F10 => KeyAction::F((c - KEY_F1 + 1) as u8),
        KEY_F11 => KeyAction::F(11),
        KEY_F12 => KeyAction::F(12),
        _ => {
            let ch = keycode_to_char(code, shift, mods.caps)?;
            KeyAction::Char(ch)
        }
    };

    Some(EvdevEvent::Key { action, ctrl, alt })
}

fn keycode_to_char(code: u16, shift: bool, caps: bool) -> Option<char> {
    let alpha = |lo: char, hi: char| if shift ^ caps { hi } else { lo };
    let sym = |lo: char, hi: char| if shift { hi } else { lo };
    let c = match code {
        2 => sym('1', '!'),
        3 => sym('2', '@'),
        4 => sym('3', '#'),
        5 => sym('4', '$'),
        6 => sym('5', '%'),
        7 => sym('6', '^'),
        8 => sym('7', '&'),
        9 => sym('8', '*'),
        10 => sym('9', '('),
        11 => sym('0', ')'),
        12 => sym('-', '_'),
        13 => sym('=', '+'),
        16 => alpha('q', 'Q'),
        17 => alpha('w', 'W'),
        18 => alpha('e', 'E'),
        19 => alpha('r', 'R'),
        20 => alpha('t', 'T'),
        21 => alpha('y', 'Y'),
        22 => alpha('u', 'U'),
        23 => alpha('i', 'I'),
        24 => alpha('o', 'O'),
        25 => alpha('p', 'P'),
        26 => sym('[', '{'),
        27 => sym(']', '}'),
        30 => alpha('a', 'A'),
        31 => alpha('s', 'S'),
        32 => alpha('d', 'D'),
        33 => alpha('f', 'F'),
        34 => alpha('g', 'G'),
        35 => alpha('h', 'H'),
        36 => alpha('j', 'J'),
        37 => alpha('k', 'K'),
        38 => alpha('l', 'L'),
        39 => sym(';', ':'),
        40 => sym('\'', '"'),
        41 => sym('`', '~'),
        43 => sym('\\', '|'),
        44 => alpha('z', 'Z'),
        45 => alpha('x', 'X'),
        46 => alpha('c', 'C'),
        47 => alpha('v', 'V'),
        48 => alpha('b', 'B'),
        49 => alpha('n', 'N'),
        50 => alpha('m', 'M'),
        51 => sym(',', '<'),
        52 => sym('.', '>'),
        53 => sym('/', '?'),
        _ => return None,
    };
    Some(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evdev_keyboard_translates_modifiers_and_shortcuts() {
        let mut mods = Modifiers::default();

        // Plain 'a'
        assert!(matches!(
            translate_key(KEY_A, 1, &mut mods),
            Some(EvdevEvent::Key { action: KeyAction::Char('a'), ctrl: false, alt: false })
        ));

        // Shift + '1' => '!'
        assert!(translate_key(KEY_LEFTSHIFT, 1, &mut mods).is_none());
        assert!(matches!(
            translate_key(2, 1, &mut mods),
            Some(EvdevEvent::Key { action: KeyAction::Char('!'), ctrl: false, alt: false })
        ));

        // Ctrl+Shift+L => FullRefresh
        assert!(translate_key(KEY_LEFTCTRL, 1, &mut mods).is_none());
        assert!(matches!(
            translate_key(38, 1, &mut mods),
            Some(EvdevEvent::FullRefresh)
        ));

        // Ctrl+Shift+Q => Quit
        assert!(matches!(
            translate_key(16, 1, &mut mods),
            Some(EvdevEvent::Quit)
        ));

        // Release Shift: Ctrl+a => ctrl=true
        assert!(translate_key(KEY_LEFTSHIFT, 0, &mut mods).is_none());
        assert!(matches!(
            translate_key(KEY_A, 2, &mut mods), // repeat event
            Some(EvdevEvent::Key { action: KeyAction::Char('a'), ctrl: true, alt: false })
        ));
    }

    #[test]
    fn axis_scaling_clamps_and_maps_endpoints() {
        assert_eq!(scale_axis(0, 0, 2124, 1620), 0);
        assert_eq!(scale_axis(2124, 0, 2124, 1620), 1619);
        assert_eq!(scale_axis(1062, 0, 2124, 1620), 809);
        assert_eq!(scale_axis(-50, 0, 2124, 1620), 0);
        assert_eq!(scale_axis(9999, 0, 2124, 1620), 1619);
    }
}
