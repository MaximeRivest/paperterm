//! Renderer-owned base color palette. alacritty_terminal's Term only stores
//! runtime overrides (OSC 4/10/11...); the embedder supplies the defaults.
//! Tuned for e-ink: default fg black, bg white.

use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};

pub struct Palette {
    base: [Rgb; 269],
}

impl Palette {
    pub fn new() -> Self {
        let mut base = [Rgb { r: 0, g: 0, b: 0 }; 269];
        const ANSI: [(u8, u8, u8); 16] = [
            (0, 0, 0),
            (170, 0, 0),
            (0, 130, 0),
            (150, 90, 0),
            (0, 0, 170),
            (150, 0, 150),
            (0, 140, 140),
            (190, 190, 190),
            (85, 85, 85),
            (255, 60, 60),
            (0, 180, 0),
            (200, 130, 0),
            (70, 70, 255),
            (220, 80, 220),
            (0, 190, 190),
            (255, 255, 255),
        ];
        for (i, (r, g, b)) in ANSI.iter().enumerate() {
            base[i] = Rgb { r: *r, g: *g, b: *b };
        }
        for i in 0..216 {
            let (r, g, b) = (i / 36, (i / 6) % 6, i % 6);
            let c = |v: usize| if v == 0 { 0 } else { (v * 40 + 55) as u8 };
            base[16 + i] = Rgb { r: c(r), g: c(g), b: c(b) };
        }
        for i in 0..24 {
            let v = (i * 10 + 8) as u8;
            base[232 + i] = Rgb { r: v, g: v, b: v };
        }
        base[NamedColor::Foreground as usize] = Rgb { r: 0, g: 0, b: 0 };
        base[NamedColor::Background as usize] = Rgb { r: 255, g: 255, b: 255 };
        base[NamedColor::Cursor as usize] = Rgb { r: 0, g: 0, b: 0 };
        base[NamedColor::BrightForeground as usize] = Rgb { r: 0, g: 0, b: 0 };
        base[NamedColor::DimForeground as usize] = Rgb { r: 96, g: 96, b: 96 };
        for i in 0..8 {
            let n = base[i];
            base[NamedColor::DimBlack as usize + i] = Rgb {
                r: (n.r as u16 * 3 / 4) as u8,
                g: (n.g as u16 * 3 / 4) as u8,
                b: (n.b as u16 * 3 / 4) as u8,
            };
        }
        Self { base }
    }

    pub fn resolve(&self, color: Color, overrides: &Colors) -> Rgb {
        match color {
            Color::Spec(rgb) => rgb,
            Color::Named(named) => overrides[named as usize].unwrap_or(self.base[named as usize]),
            Color::Indexed(idx) => {
                overrides[idx as usize].unwrap_or(self.base[idx as usize])
            }
        }
    }

    /// Resolve a cell's foreground and background strictly to 1-bit monochrome
    /// (`BLACK = 0x0000` or `WHITE = 0xFFFF`) so no color or intermediate gray
    /// pixels ever reach the Gallery 3 panel.
    ///
    /// Contrast is always preserved: syntax colors on the default background
    /// render as crisp black on white, while explicit dark/colored backgrounds
    /// (status bars, visual selections, search highlights) and `INVERSE` cells
    /// render as crisp white on black.
    #[inline]
    pub fn resolve_mono(
        &self,
        fg: Color,
        bg: Color,
        inverse: bool,
        overrides: &Colors,
    ) -> (u16, u16) {
        const BLACK: u16 = 0x0000;
        const WHITE: u16 = 0xFFFF;

        let mut invert_bg = if matches!(bg, Color::Named(NamedColor::Background)) {
            false
        } else {
            let fg_luma = luma(self.resolve(fg, overrides));
            let bg_luma = luma(self.resolve(bg, overrides));
            bg_luma < 210 || bg_luma < fg_luma
        };

        if inverse {
            invert_bg = !invert_bg;
        }

        if invert_bg {
            (WHITE, BLACK)
        } else {
            (BLACK, WHITE)
        }
    }
}

/// Approximate perceived luminance (0..=255) using integer BT.601 weights.
#[inline]
fn luma(c: Rgb) -> u16 {
    (77 * c.r as u16 + 150 * c.g as u16 + 29 * c.b as u16) >> 8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mono_preserves_contrast_for_editor_highlights() {
        let pal = Palette::new();
        let overrides = Colors::default();
        const BLACK: u16 = 0x0000;
        const WHITE: u16 = 0xFFFF;

        // Default text: black on white.
        assert_eq!(
            pal.resolve_mono(
                Color::Named(NamedColor::Foreground),
                Color::Named(NamedColor::Background),
                false,
                &overrides
            ),
            (BLACK, WHITE)
        );

        // Bright syntax color on default bg: still crisp black on white (never invisible).
        assert_eq!(
            pal.resolve_mono(
                Color::Named(NamedColor::BrightYellow),
                Color::Named(NamedColor::Background),
                false,
                &overrides
            ),
            (BLACK, WHITE)
        );
        assert_eq!(
            pal.resolve_mono(
                Color::Named(NamedColor::BrightWhite),
                Color::Named(NamedColor::Background),
                false,
                &overrides
            ),
            (BLACK, WHITE)
        );

        // INVERSE status bar / visual selection: white on black.
        assert_eq!(
            pal.resolve_mono(
                Color::Named(NamedColor::Foreground),
                Color::Named(NamedColor::Background),
                true,
                &overrides
            ),
            (WHITE, BLACK)
        );

        // Explicit colored bg (e.g. vim yellow search highlight with black text): white on black.
        assert_eq!(
            pal.resolve_mono(
                Color::Named(NamedColor::Black),
                Color::Named(NamedColor::Yellow),
                false,
                &overrides
            ),
            (WHITE, BLACK)
        );

        // Explicit dark theme (white on black): white on black.
        assert_eq!(
            pal.resolve_mono(
                Color::Named(NamedColor::White),
                Color::Named(NamedColor::Black),
                false,
                &overrides
            ),
            (WHITE, BLACK)
        );

        // Explicit near-white bg (e.g. Solarized Light): black on white.
        assert_eq!(
            pal.resolve_mono(
                Color::Spec(Rgb { r: 88, g: 110, b: 117 }),
                Color::Spec(Rgb { r: 253, g: 246, b: 227 }),
                false,
                &overrides
            ),
            (BLACK, WHITE)
        );
    }
}
