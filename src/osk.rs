//! On-screen keyboard drawn inside our framebuffer (bottom band), driven by
//! qtfb touch events. Always visible — unlike the system overlay keyboard it
//! never covers the shell prompt, and key feedback is a tiny partial update.

use crate::font::Psf2Font;
use crate::keys::KeyAction;
use crate::render::{self, SCREEN_W};
use crate::surface::Surface;
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ModState {
    Off,
    Oneshot,
    Locked,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mod {
    Shift,
    Ctrl,
    Alt,
}

#[derive(Clone, Copy)]
pub enum KeyDef {
    /// normal char, shifted char
    Char(char, char),
    Named(KeyAction, &'static str),
    Modifier(Mod, &'static str),
    FullRefresh,
}

struct Key {
    def: KeyDef,
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

pub enum OskEvent {
    Send(KeyAction, bool, bool), // action, ctrl, alt
    FullRefresh,
    Redraw(Vec<(usize, usize, usize, usize)>), // dirty rects (may accompany Send)
}

pub struct Osk {
    keys: Vec<Key>,
    pub y0: usize,
    pub height: usize,
    key_flash: bool,
    shift: ModState,
    ctrl: ModState,
    alt: ModState,
    /// touch dev_id -> pressed key index
    pressed: HashMap<i32, usize>,
}

// Layout rows: (unit width, def). Units are relative per-row.
fn layout() -> Vec<Vec<(f32, KeyDef)>> {
    use KeyAction::*;
    use KeyDef::{Char, Modifier, Named};
    vec![
        vec![
            (1.3, Named(Esc, "esc")),
            (1.0, Char('`', '~')),
            (1.0, Char('1', '!')),
            (1.0, Char('2', '@')),
            (1.0, Char('3', '#')),
            (1.0, Char('4', '$')),
            (1.0, Char('5', '%')),
            (1.0, Char('6', '^')),
            (1.0, Char('7', '&')),
            (1.0, Char('8', '*')),
            (1.0, Char('9', '(')),
            (1.0, Char('0', ')')),
            (1.0, Char('-', '_')),
            (1.0, Char('=', '+')),
            (1.7, Named(Backspace, "bksp")),
        ],
        vec![
            (1.5, Named(Tab, "tab")),
            (1.0, Char('q', 'Q')),
            (1.0, Char('w', 'W')),
            (1.0, Char('e', 'E')),
            (1.0, Char('r', 'R')),
            (1.0, Char('t', 'T')),
            (1.0, Char('y', 'Y')),
            (1.0, Char('u', 'U')),
            (1.0, Char('i', 'I')),
            (1.0, Char('o', 'O')),
            (1.0, Char('p', 'P')),
            (1.0, Char('[', '{')),
            (1.0, Char(']', '}')),
            (1.5, Char('\\', '|')),
        ],
        vec![
            (1.8, Modifier(Mod::Ctrl, "ctrl")),
            (1.0, Char('a', 'A')),
            (1.0, Char('s', 'S')),
            (1.0, Char('d', 'D')),
            (1.0, Char('f', 'F')),
            (1.0, Char('g', 'G')),
            (1.0, Char('h', 'H')),
            (1.0, Char('j', 'J')),
            (1.0, Char('k', 'K')),
            (1.0, Char('l', 'L')),
            (1.0, Char(';', ':')),
            (1.0, Char('\'', '"')),
            (1.9, Named(Enter, "enter")),
        ],
        vec![
            (2.0, Modifier(Mod::Shift, "shift")),
            (1.0, Char('z', 'Z')),
            (1.0, Char('x', 'X')),
            (1.0, Char('c', 'C')),
            (1.0, Char('v', 'V')),
            (1.0, Char('b', 'B')),
            (1.0, Char('n', 'N')),
            (1.0, Char('m', 'M')),
            (1.0, Char(',', '<')),
            (1.0, Char('.', '>')),
            (1.0, Char('/', '?')),
            (1.2, Named(Up, "^")),
            (1.5, Named(Delete, "del")),
        ],
        vec![
            (1.6, Modifier(Mod::Alt, "alt")),
            (1.2, Named(Home, "home")),
            (1.2, Named(End, "end")),
            (5.0, Char(' ', ' ')),
            (1.2, Named(PgUp, "pgup")),
            (1.2, Named(PgDn, "pgdn")),
            (1.2, Named(Left, "<")),
            (1.2, Named(Down, "v")),
            (1.2, Named(Right, ">")),
            (1.2, KeyDef::FullRefresh),
        ],
    ]
}

impl Osk {
    pub fn new(y0: usize, height: usize, key_flash: bool) -> Self {
        let rows = layout();
        let row_h = height / rows.len();
        let mut keys = Vec::new();
        for (ri, row) in rows.iter().enumerate() {
            let total: f32 = row.iter().map(|(u, _)| u).sum();
            let unit = SCREEN_W as f32 / total;
            let mut x = 0f32;
            for (u, def) in row {
                let w = u * unit;
                keys.push(Key {
                    def: *def,
                    x: x.round() as usize,
                    y: y0 + ri * row_h,
                    w: (w.round() as usize).min(SCREEN_W - x.round() as usize),
                    h: row_h,
                });
                x += w;
            }
        }
        Self {
            keys,
            y0,
            height,
            key_flash,
            shift: ModState::Off,
            ctrl: ModState::Off,
            alt: ModState::Off,
            pressed: HashMap::new(),
        }
    }

    fn hit(&self, x: i32, y: i32) -> Option<usize> {
        let (x, y) = (x as usize, y as usize);
        self.keys
            .iter()
            .position(|k| x >= k.x && x < k.x + k.w && y >= k.y && y < k.y + k.h)
    }

    fn mod_state(&self, m: Mod) -> ModState {
        match m {
            Mod::Shift => self.shift,
            Mod::Ctrl => self.ctrl,
            Mod::Alt => self.alt,
        }
    }

    fn set_mod(&mut self, m: Mod, s: ModState) {
        match m {
            Mod::Shift => self.shift = s,
            Mod::Ctrl => self.ctrl = s,
            Mod::Alt => self.alt = s,
        }
    }

    /// Touch press at (x, y): returns events to act on.
    pub fn press(&mut self, dev_id: i32, x: i32, y: i32, fb: &mut Surface, font: &Psf2Font) -> Vec<OskEvent> {
        let Some(idx) = self.hit(x, y) else { return vec![] };
        self.pressed.insert(dev_id, idx);
        let mut dirty = vec![];
        let mut out = vec![];

        match self.keys[idx].def {
            KeyDef::Modifier(m, _) => {
                let next = match self.mod_state(m) {
                    ModState::Off => ModState::Oneshot,
                    ModState::Oneshot => ModState::Locked,
                    ModState::Locked => ModState::Off,
                };
                self.set_mod(m, next);
                // Only redraw the toggled modifier key (never the whole OSK band).
                self.draw_key(fb, font, idx, self.key_flash);
                dirty.push(self.key_rect(idx));
            }
            KeyDef::FullRefresh => {
                if self.key_flash {
                    self.draw_key(fb, font, idx, true);
                    dirty.push(self.key_rect(idx));
                }
                out.push(OskEvent::FullRefresh);
            }
            KeyDef::Char(c, shifted) => {
                let shift_on = self.shift != ModState::Off;
                let ch = if shift_on { shifted } else { c };
                let ctrl = self.ctrl != ModState::Off;
                let alt = self.alt != ModState::Off;
                out.push(OskEvent::Send(KeyAction::Char(ch), ctrl, alt));
                if self.key_flash {
                    self.draw_key(fb, font, idx, true);
                    dirty.push(self.key_rect(idx));
                }
                dirty.extend(self.consume_oneshots(fb, font));
            }
            KeyDef::Named(action, _) => {
                let ctrl = self.ctrl != ModState::Off;
                let alt = self.alt != ModState::Off;
                out.push(OskEvent::Send(action, ctrl, alt));
                if self.key_flash {
                    self.draw_key(fb, font, idx, true);
                    dirty.push(self.key_rect(idx));
                }
                dirty.extend(self.consume_oneshots(fb, font));
            }
        }
        if !dirty.is_empty() {
            out.push(OskEvent::Redraw(dirty));
        }
        out
    }

    pub fn release(&mut self, dev_id: i32, fb: &mut Surface, font: &Psf2Font) -> Vec<OskEvent> {
        let Some(idx) = self.pressed.remove(&dev_id) else { return vec![] };
        if !self.key_flash {
            return vec![];
        }
        self.draw_key(fb, font, idx, false);
        vec![OskEvent::Redraw(vec![self.key_rect(idx)])]
    }

    fn consume_oneshots(&mut self, fb: &mut Surface, font: &Psf2Font) -> Vec<(usize, usize, usize, usize)> {
        let mut dirty = vec![];
        for m in [Mod::Shift, Mod::Ctrl, Mod::Alt] {
            if self.mod_state(m) == ModState::Oneshot {
                self.set_mod(m, ModState::Off);
                for (i, k) in self.keys.iter().enumerate() {
                    if let KeyDef::Modifier(km, _) = k.def {
                        if km == m {
                            dirty.push((k.x, k.y, k.w, k.h));
                            let pressed = self.key_flash && self.pressed.values().any(|&p| p == i);
                            self.draw_key_i(fb, font, i, pressed);
                        }
                    }
                }
            }
        }
        dirty
    }

    fn key_rect(&self, idx: usize) -> (usize, usize, usize, usize) {
        let k = &self.keys[idx];
        (k.x, k.y, k.w, k.h)
    }

    pub fn draw_all(&self, fb: &mut Surface, font: &Psf2Font) {
        render::fill_rect(fb, 0, self.y0, SCREEN_W, self.height, render::WHITE);
        for i in 0..self.keys.len() {
            let pressed = self.key_flash && self.pressed.values().any(|&p| p == i);
            self.draw_key_i(fb, font, i, pressed);
        }
    }

    fn draw_key(&self, fb: &mut Surface, font: &Psf2Font, idx: usize, pressed: bool) {
        self.draw_key_i(fb, font, idx, pressed);
    }

    fn draw_key_i(&self, fb: &mut Surface, font: &Psf2Font, idx: usize, pressed: bool) {
        let k = &self.keys[idx];
        let (mut fg, mut bg) = (render::BLACK, render::WHITE);
        let latched = match k.def {
            KeyDef::Modifier(m, _) => self.mod_state(m),
            _ => ModState::Off,
        };
        if latched == ModState::Locked || pressed {
            std::mem::swap(&mut fg, &mut bg);
        }
        // Key body + border.
        render::fill_rect(fb, k.x, k.y, k.w, k.h, bg);
        let bw = 2;
        render::fill_rect(fb, k.x, k.y, k.w, bw, fg);
        render::fill_rect(fb, k.x, k.y + k.h - bw, k.w, bw, fg);
        render::fill_rect(fb, k.x, k.y, bw, k.h, fg);
        render::fill_rect(fb, k.x + k.w - bw, k.y, bw, k.h, fg);
        // One-shot latch marker: thick inner top bar.
        if latched == ModState::Oneshot {
            render::fill_rect(fb, k.x + bw, k.y + bw, k.w - 2 * bw, 8, fg);
        }
        // Static dual legend on symbol/number keys so Shift never needs a
        // full-keyboard redraw.
        match k.def {
            KeyDef::Char(c, shifted)
                if !c.is_ascii_alphabetic()
                    && c != ' '
                    && c != shifted
                    && k.w >= font.width * 2 + 16
                    && k.h >= font.height + 16 =>
            {
                let sx = k.x + k.w - font.width - 8;
                let sy = k.y + 8;
                render::draw_glyph(fb, font, sx, sy, shifted, fg, bg, false);

                let px = k.x + k.w.saturating_sub(font.width) / 2 - font.width / 2;
                let py = k.y + k.h.saturating_sub(font.height) / 2 + 6;
                render::draw_glyph(fb, font, px, py, c, fg, bg, false);
            }
            _ => {
                let label: String = match k.def {
                    KeyDef::Char(c, _) => c.to_string(),
                    KeyDef::Named(_, l) | KeyDef::Modifier(_, l) => l.to_string(),
                    KeyDef::FullRefresh => "rfsh".to_string(),
                };
                let tw = label.chars().count() * font.width;
                let tx = k.x + k.w.saturating_sub(tw) / 2;
                let ty = k.y + k.h.saturating_sub(font.height) / 2;
                render::draw_text(fb, font, tx, ty, &label, fg, bg);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::SCREEN_H;
    use crate::surface::PixFmt;

    const FONT_16X32: &[u8] = include_bytes!("../fonts/spleen-16x32.psfu");

    #[test]
    fn no_flash_char_tap_emits_zero_osk_redraws() {
        let font = Psf2Font::parse(FONT_16X32).unwrap();
        let mut osk = Osk::new(SCREEN_H - 460, 460, false);
        let mut buf = vec![0xFFu8; SCREEN_W * SCREEN_H * 2];
        let mut fb = Surface::from_slice(&mut buf, SCREEN_W, SCREEN_H, SCREEN_W * 2, PixFmt::Rgb565);

        // Find key 'a'.
        let k = osk.keys.iter().find(|k| matches!(k.def, KeyDef::Char('a', _))).unwrap();
        let (x, y) = ((k.x + k.w / 2) as i32, (k.y + k.h / 2) as i32);

        let press_ev = osk.press(1, x, y, &mut fb, &font);
        assert!(press_ev.iter().any(|e| matches!(e, OskEvent::Send(KeyAction::Char('a'), false, false))));
        assert!(!press_ev.iter().any(|e| matches!(e, OskEvent::Redraw(_))));

        let rel_ev = osk.release(1, &mut fb, &font);
        assert!(rel_ev.is_empty());
    }

    #[test]
    fn shift_toggle_and_consume_only_redraws_shift_key() {
        let font = Psf2Font::parse(FONT_16X32).unwrap();
        let mut osk = Osk::new(SCREEN_H - 460, 460, false);
        let mut buf = vec![0xFFu8; SCREEN_W * SCREEN_H * 2];
        let mut fb = Surface::from_slice(&mut buf, SCREEN_W, SCREEN_H, SCREEN_W * 2, PixFmt::Rgb565);

        let shift_key = osk.keys.iter().find(|k| matches!(k.def, KeyDef::Modifier(Mod::Shift, _))).unwrap();
        let shift_rect = (shift_key.x, shift_key.y, shift_key.w, shift_key.h);
        let (sx, sy) = ((shift_key.x + shift_key.w / 2) as i32, (shift_key.y + shift_key.h / 2) as i32);

        let ev = osk.press(1, sx, sy, &mut fb, &font);
        let rects: Vec<_> = ev.into_iter().filter_map(|e| match e {
            OskEvent::Redraw(r) => Some(r),
            _ => None,
        }).flatten().collect();
        assert_eq!(rects, vec![shift_rect]);

        // Tapping 'a' sends 'A' and only redraws the shift key to clear oneshot.
        let a_key = osk.keys.iter().find(|k| matches!(k.def, KeyDef::Char('a', _))).unwrap();
        let (ax, ay) = ((a_key.x + a_key.w / 2) as i32, (a_key.y + a_key.h / 2) as i32);
        let ev = osk.press(2, ax, ay, &mut fb, &font);
        assert!(ev.iter().any(|e| matches!(e, OskEvent::Send(KeyAction::Char('A'), false, false))));
        let rects: Vec<_> = ev.into_iter().filter_map(|e| match e {
            OskEvent::Redraw(r) => Some(r),
            _ => None,
        }).flatten().collect();
        assert_eq!(rects, vec![shift_rect]);
    }
}
