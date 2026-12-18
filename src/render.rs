//! Pixel-level drawing into a `Surface` (either `qtfb` RGB565 or direct
//! `libqsgepaper`/`quill` RGB32), optimized for strict 1-bit monochrome
//! (`BLACK`/`WHITE`) with a shadow cell cache so only visually changed cells
//! are rasterized and refreshed.

use crate::font::Psf2Font;
use crate::palette::Palette;
use crate::surface::{rgb565_to_bgra, PixFmt, Surface};
use alacritty_terminal::event::EventListener;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Term, TermMode};
use alacritty_terminal::vte::ansi::Rgb;

pub const SCREEN_W: usize = 1620;
pub const SCREEN_H: usize = 2160;

#[inline]
pub fn rgb565(c: Rgb) -> u16 {
    (((c.r as u16) >> 3) << 11) | (((c.g as u16) >> 2) << 5) | ((c.b as u16) >> 3)
}

pub const WHITE: u16 = 0xFFFF;
pub const BLACK: u16 = 0x0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorStyle {
    Block,
    Underline,
    Bar,
}

impl CursorStyle {
    pub fn from_env() -> Self {
        match std::env::var("PAPERTERM_CURSOR").as_deref() {
            Ok("underline") | Ok("under") => Self::Underline,
            Ok("bar") | Ok("beam") => Self::Bar,
            _ => Self::Block,
        }
    }
}

pub fn fill_rect(surf: &mut Surface, x: usize, y: usize, w: usize, h: usize, c: u16) {
    surf.fill_rect(x, y, w, h, c);
}

pub fn invert_rect(surf: &mut Surface, x: usize, y: usize, w: usize, h: usize) {
    surf.invert_rect(x, y, w, h);
}

/// Draw one glyph cell directly into row slices. `bold` uses classic double-strike.
#[allow(clippy::too_many_arguments)]
pub fn draw_glyph(
    surf: &mut Surface,
    font: &Psf2Font,
    x: usize,
    y: usize,
    c: char,
    fg: u16,
    bg: u16,
    bold: bool,
) {
    if x >= surf.w || y >= surf.h {
        return;
    }
    if c == ' ' {
        surf.fill_rect(x, y, font.width, font.height, bg);
        return;
    }

    let glyph = font.glyph(c);
    let bpr = font.bytes_per_row();
    let row_px_w = font.width.min(surf.w - x);
    let rows = font.height.min(surf.h - y);
    let stride = surf.stride;
    let fmt = surf.fmt;
    let fb = surf.bytes_mut();

    match fmt {
        PixFmt::Rgb565 => {
            let fg_lo = (fg & 0xff) as u8;
            let fg_hi = (fg >> 8) as u8;
            let bg_lo = (bg & 0xff) as u8;
            let bg_hi = (bg >> 8) as u8;

            for gy in 0..rows {
                let glyph_row = &glyph[gy * bpr..(gy + 1) * bpr];
                let row_start = (y + gy) * stride + x * 2;
                let dst_row = &mut fb[row_start..row_start + row_px_w * 2];

                let mut prev_lsb = 0u8;
                for (bi, &raw) in glyph_row.iter().enumerate() {
                    let px_start = bi * 8;
                    if px_start >= row_px_w {
                        break;
                    }
                    let bits = if bold {
                        raw | (raw >> 1) | (prev_lsb << 7)
                    } else {
                        raw
                    };
                    prev_lsb = raw & 1;

                    let px_count = (row_px_w - px_start).min(8);
                    let dst = &mut dst_row[px_start * 2..(px_start + px_count) * 2];

                    if bits == 0 && bg_lo == bg_hi {
                        dst.fill(bg_lo);
                        continue;
                    }
                    if bits == 0xFF && fg_lo == fg_hi {
                        dst.fill(fg_lo);
                        continue;
                    }

                    for k in 0..px_count {
                        let on = bits & (0x80 >> k) != 0;
                        if on {
                            dst[k * 2] = fg_lo;
                            dst[k * 2 + 1] = fg_hi;
                        } else {
                            dst[k * 2] = bg_lo;
                            dst[k * 2 + 1] = bg_hi;
                        }
                    }
                }
            }
        }
        PixFmt::Rgb32 => {
            let fg_px = rgb565_to_bgra(fg);
            let bg_px = rgb565_to_bgra(bg);
            let bg_is_white = bg_px == [0xFF, 0xFF, 0xFF, 0xFF];
            let fg_is_white = fg_px == [0xFF, 0xFF, 0xFF, 0xFF];

            for gy in 0..rows {
                let glyph_row = &glyph[gy * bpr..(gy + 1) * bpr];
                let row_start = (y + gy) * stride + x * 4;
                let dst_row = &mut fb[row_start..row_start + row_px_w * 4];

                let mut prev_lsb = 0u8;
                for (bi, &raw) in glyph_row.iter().enumerate() {
                    let px_start = bi * 8;
                    if px_start >= row_px_w {
                        break;
                    }
                    let bits = if bold {
                        raw | (raw >> 1) | (prev_lsb << 7)
                    } else {
                        raw
                    };
                    prev_lsb = raw & 1;

                    let px_count = (row_px_w - px_start).min(8);
                    let dst = &mut dst_row[px_start * 4..(px_start + px_count) * 4];

                    if bits == 0 && bg_is_white {
                        dst.fill(0xFF);
                        continue;
                    }
                    if bits == 0xFF && fg_is_white {
                        dst.fill(0xFF);
                        continue;
                    }

                    for (k, px) in dst.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                        *px = if bits & (0x80 >> k) != 0 { fg_px } else { bg_px };
                    }
                }
            }
        }
    }
}

/// Draw a text label (no wrapping) — used by the on-screen keyboard.
pub fn draw_text(
    surf: &mut Surface,
    font: &Psf2Font,
    x: usize,
    y: usize,
    s: &str,
    fg: u16,
    bg: u16,
) {
    let mut cx = x;
    for c in s.chars() {
        if cx + font.width > surf.w {
            break;
        }
        draw_glyph(surf, font, cx, y, c, fg, bg, false);
        cx += font.width;
    }
}

/// Terminal grid geometry on screen.
pub struct TermArea {
    pub x0: usize,
    pub y0: usize,
    pub cols: usize,
    pub rows: usize,
    pub cw: usize,
    pub ch: usize,
}

impl TermArea {
    #[inline]
    pub fn cell_rect(&self, col: usize, row: usize) -> (usize, usize, usize, usize) {
        (self.x0 + col * self.cw, self.y0 + row * self.ch, self.cw, self.ch)
    }
}

const ATTR_BOLD: u8 = 1 << 0;
const ATTR_UNDERLINE: u8 = 1 << 1;
const ATTR_STRIKEOUT: u8 = 1 << 2;
const ATTR_CURSOR: u8 = 1 << 3;

#[derive(Clone, Copy, PartialEq, Eq)]
struct RenderedCell {
    c: char,
    fg: u16,
    bg: u16,
    attrs: u8,
}

impl RenderedCell {
    const BLANK: Self = Self {
        c: ' ',
        fg: WHITE,
        bg: WHITE,
        attrs: 0,
    };
}

/// Shadow snapshot of what is currently drawn in the framebuffer for the
/// terminal grid, enabling cell-level diffing to skip unchanged regions.
pub struct ScreenCache {
    cols: usize,
    rows: usize,
    cells: Vec<RenderedCell>,
    prev_cursor: Option<(usize, usize)>,
}

impl ScreenCache {
    /// Initialize cache assuming the screen has been cleared to `WHITE`.
    pub fn new(cols: usize, rows: usize) -> Self {
        Self {
            cols,
            rows,
            cells: vec![RenderedCell::BLANK; cols * rows],
            prev_cursor: None,
        }
    }

    pub fn prev_cursor(&self) -> Option<(usize, usize)> {
        self.prev_cursor
    }

    pub fn set_prev_cursor(&mut self, cursor: Option<(usize, usize)>) {
        self.prev_cursor = cursor;
    }

    #[inline]
    fn idx(&self, row: usize, col: usize) -> usize {
        row * self.cols + col
    }
}

#[inline]
fn draw_rendered_cell(
    surf: &mut Surface,
    font: &Psf2Font,
    area: &TermArea,
    col: usize,
    row: usize,
    rc: RenderedCell,
    cursor_style: CursorStyle,
) {
    let (px, py, w, h) = area.cell_rect(col, row);
    draw_glyph(surf, font, px, py, rc.c, rc.fg, rc.bg, rc.attrs & ATTR_BOLD != 0);
    if rc.attrs & ATTR_UNDERLINE != 0 {
        fill_rect(surf, px, py + h - 2, w, 2, rc.fg);
    }
    if rc.attrs & ATTR_STRIKEOUT != 0 {
        fill_rect(surf, px, py + h / 2, w, 1, rc.fg);
    }
    if rc.attrs & ATTR_CURSOR != 0 {
        match cursor_style {
            CursorStyle::Block => invert_rect(surf, px, py, w, h),
            CursorStyle::Underline => {
                let uh = 4.min(h);
                invert_rect(surf, px, py + h - uh, w, uh);
            }
            CursorStyle::Bar => {
                let bw = 3.min(w);
                invert_rect(surf, px, py, bw, h);
            }
        }
    }
}

#[inline]
fn visible_cursor<T: EventListener>(term: &Term<T>, area: &TermArea) -> Option<(usize, usize)> {
    if term.mode().contains(TermMode::SHOW_CURSOR) && term.grid().display_offset() == 0 {
        let cursor: Point = term.grid().cursor.point;
        let crow = cursor.line.0;
        let ccol = cursor.column.0;
        if crow >= 0 && (crow as usize) < area.rows && ccol < area.cols {
            return Some((crow as usize, ccol));
        }
    }
    None
}

/// Render only cells in `left..=right` on `row` whose visual appearance differs
/// from `cache`, calling `emit_dirty(x, y, w, h)` for each contiguous changed run.
#[allow(clippy::too_many_arguments)]
pub fn draw_line_diff<T: EventListener, F: FnMut(usize, usize, usize, usize)>(
    surf: &mut Surface,
    font: &Psf2Font,
    palette: &Palette,
    term: &Term<T>,
    area: &TermArea,
    cache: &mut ScreenCache,
    row: usize,
    left: usize,
    right: usize,
    mono: bool,
    cursor_style: CursorStyle,
    mut emit_dirty: F,
) {
    if row >= area.rows || row >= cache.rows || left > right {
        return;
    }
    let display_offset = term.grid().display_offset();
    let line = Line(row as i32 - display_offset as i32);
    let colors = term.colors();
    let right = right.min(area.cols - 1).min(cache.cols - 1);
    let cursor_col = visible_cursor(term, area).and_then(|(cr, cc)| (cr == row).then_some(cc));

    let mut run_start: Option<usize> = None;

    for col in left..=right {
        let cell = &term.grid()[line][Column(col)];
        let is_cursor = cursor_col == Some(col);
        let inverse = cell.flags.contains(Flags::INVERSE);

        let (fg565, bg565) = if mono {
            palette.resolve_mono(cell.fg, cell.bg, inverse, colors)
        } else {
            let mut fg = palette.resolve(cell.fg, colors);
            let mut bg = palette.resolve(cell.bg, colors);
            if inverse {
                std::mem::swap(&mut fg, &mut bg);
            }
            (rgb565(fg), rgb565(bg))
        };

        let rc = if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
            let attrs = if is_cursor { ATTR_CURSOR } else { 0 };
            RenderedCell {
                c: ' ',
                fg: bg565,
                bg: bg565,
                attrs,
            }
        } else {
            let glyph_char = if cell.flags.contains(Flags::HIDDEN) || cell.c.is_control() {
                ' '
            } else {
                cell.c
            };
            let mut attrs = 0u8;
            if cell.flags.intersects(Flags::BOLD | Flags::DIM_BOLD) && glyph_char != ' ' {
                attrs |= ATTR_BOLD;
            }
            if cell.flags.intersects(Flags::ALL_UNDERLINES) {
                attrs |= ATTR_UNDERLINE;
            }
            if cell.flags.contains(Flags::STRIKEOUT) {
                attrs |= ATTR_STRIKEOUT;
            }
            if is_cursor {
                attrs |= ATTR_CURSOR;
            }
            // Canonicalize blank spaces with no decorations/cursor so fg color
            // changes on empty cells never cause redundant redraws.
            let fg_norm = if glyph_char == ' ' && attrs == 0 {
                bg565
            } else {
                fg565
            };
            RenderedCell {
                c: glyph_char,
                fg: fg_norm,
                bg: bg565,
                attrs,
            }
        };

        let slot = cache.idx(row, col);
        if cache.cells[slot] != rc {
            cache.cells[slot] = rc;
            draw_rendered_cell(surf, font, area, col, row, rc, cursor_style);
            if run_start.is_none() {
                run_start = Some(col);
            }
        } else if let Some(start) = run_start.take() {
            let (x, y, _, _) = area.cell_rect(start, row);
            emit_dirty(x, y, (col - start) * area.cw, area.ch);
        }
    }

    if let Some(start) = run_start {
        let (x, y, _, _) = area.cell_rect(start, row);
        emit_dirty(x, y, (right - start + 1) * area.cw, area.ch);
    }
}

/// Ensure both the previous and current cursor cells are synced even if
/// `TermDamage::Partial` did not explicitly cover one of them.
#[allow(clippy::too_many_arguments)]
pub fn sync_cursor<T: EventListener, F: FnMut(usize, usize, usize, usize)>(
    surf: &mut Surface,
    font: &Psf2Font,
    palette: &Palette,
    term: &Term<T>,
    area: &TermArea,
    cache: &mut ScreenCache,
    mono: bool,
    cursor_style: CursorStyle,
    mut emit_dirty: F,
) {
    let cur = visible_cursor(term, area);
    if let Some((pr, pc)) = cache.prev_cursor() {
        if Some((pr, pc)) != cur {
            draw_line_diff(
                surf, font, palette, term, area, cache, pr, pc, pc, mono, cursor_style,
                &mut emit_dirty,
            );
        }
    }
    if let Some((cr, cc)) = cur {
        draw_line_diff(
            surf, font, palette, term, area, cache, cr, cc, cc, mono, cursor_style,
            &mut emit_dirty,
        );
    }
    cache.set_prev_cursor(cur);
}

#[cfg(test)]
mod tests {
    use super::*;

    const FONT_16X32: &[u8] = include_bytes!("../fonts/spleen-16x32.psfu");

    #[allow(clippy::too_many_arguments)]
    fn draw_glyph_ref_565(
        fb: &mut [u8],
        font: &Psf2Font,
        x: usize,
        y: usize,
        c: char,
        fg: u16,
        bg: u16,
        bold: bool,
    ) {
        let glyph = font.glyph(c);
        let bpr = font.bytes_per_row();
        for gy in 0..font.height {
            let row = &glyph[gy * bpr..(gy + 1) * bpr];
            let py = y + gy;
            let mut prev_on = false;
            for gx in 0..font.width {
                let on = row[gx / 8] & (0x80 >> (gx % 8)) != 0;
                let ink = on || (bold && prev_on);
                let col = if ink { fg } else { bg };
                let i = (py * SCREEN_W + x + gx) * 2;
                fb[i] = (col & 0xff) as u8;
                fb[i + 1] = (col >> 8) as u8;
                prev_on = on;
            }
        }
    }

    #[test]
    fn fast_glyph_matches_reference_normal_and_bold_rgb565_and_rgb32() {
        let font = Psf2Font::parse(FONT_16X32).unwrap();
        let mut fb_fast = vec![0x5Au8; SCREEN_W * 64 * 2];
        let mut fb_ref = fb_fast.clone();
        let mut surf = Surface::from_slice(&mut fb_fast, SCREEN_W, 64, SCREEN_W * 2, PixFmt::Rgb565);

        for (i, ch) in [' ', 'A', 'W', '@', '#', 'g', '0', '~'].iter().enumerate() {
            draw_glyph(&mut surf, &font, i * 16, 0, *ch, BLACK, WHITE, false);
            draw_glyph_ref_565(&mut fb_ref, &font, i * 16, 0, *ch, BLACK, WHITE, false);

            draw_glyph(&mut surf, &font, i * 16, 32, *ch, WHITE, BLACK, true);
            draw_glyph_ref_565(&mut fb_ref, &font, i * 16, 32, *ch, WHITE, BLACK, true);
        }
        assert_eq!(fb_fast, fb_ref);

        // Verify Rgb32 produces matching black/white pixels with 0xFF alpha everywhere.
        let mut fb32 = vec![0x5Au8; SCREEN_W * 64 * 4];
        {
            let mut surf32 = Surface::from_slice(&mut fb32, SCREEN_W, 64, SCREEN_W * 4, PixFmt::Rgb32);
            draw_glyph(&mut surf32, &font, 0, 0, 'A', BLACK, WHITE, false);
            invert_rect(&mut surf32, 0, 0, 16, 32);
        }
        for row in 0..32 {
            for col in 0..16 {
                let off = (row * SCREEN_W + col) * 4;
                assert_eq!(fb32[off + 3], 0xFF, "alpha must remain opaque");
                assert_eq!(fb32[off], fb32[off + 1]);
                assert_eq!(fb32[off + 1], fb32[off + 2]);
            }
        }
    }

    #[test]
    fn cell_diff_skips_unchanged_eol_and_isolates_cursor_jump() {
        use crate::dirty::DirtyRegion;
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::grid::Dimensions;
        use alacritty_terminal::term::Config;
        use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};

        struct Dims(usize, usize);
        impl Dimensions for Dims {
            fn total_lines(&self) -> usize { self.1 }
            fn screen_lines(&self) -> usize { self.1 }
            fn columns(&self) -> usize { self.0 }
        }

        let font = Psf2Font::parse(FONT_16X32).unwrap();
        let palette = Palette::new();
        let area = TermArea { x0: 0, y0: 0, cols: 80, rows: 40, cw: 16, ch: 32 };
        let mut term = Term::new(Config::default(), &Dims(area.cols, area.rows), VoidListener);
        let mut parser: Processor<StdSyncHandler> = Processor::new();
        let mut cache = ScreenCache::new(area.cols, area.rows);
        let mut fb = vec![0xFFu8; SCREEN_W * SCREEN_H * 2];
        let mut surf = Surface::from_slice(&mut fb, SCREEN_W, SCREEN_H, SCREEN_W * 2, PixFmt::Rgb565);

        // Type "hi" + set foreground color + clear to end of line (\x1b[K).
        parser.advance(&mut term, b"hi\x1b[32m\x1b[K");
        let mut dirty = DirtyRegion::default();
        draw_line_diff(
            &mut surf, &font, &palette, &term, &area, &mut cache, 0, 0, area.cols - 1,
            true, CursorStyle::Block, |x, y, w, h| dirty.add(x, y, w, h),
        );
        sync_cursor(
            &mut surf, &font, &palette, &term, &area, &mut cache,
            true, CursorStyle::Block, |x, y, w, h| dirty.add(x, y, w, h),
        );
        let rects = dirty.take_rects();
        // Only "hi" + cursor at col 2 = 3 cells wide (48x32), NOT all 80 columns!
        assert_eq!(rects.len(), 1);
        assert_eq!(rects[0].w, 3 * 16);
        assert_eq!(rects[0].h, 32);

        // Now jump cursor to row 30, col 10 without changing any text.
        parser.advance(&mut term, b"\x1b[31;11H");
        let mut dirty = DirtyRegion::default();
        for row in 0..area.rows {
            draw_line_diff(
                &mut surf, &font, &palette, &term, &area, &mut cache, row, 0, area.cols - 1,
                true, CursorStyle::Block, |x, y, w, h| dirty.add(x, y, w, h),
            );
        }
        sync_cursor(
            &mut surf, &font, &palette, &term, &area, &mut cache,
            true, CursorStyle::Block, |x, y, w, h| dirty.add(x, y, w, h),
        );
        let rects = dirty.take_rects();
        // Strictly 2 tiny 16x32 cursor cells (old + new)!
        assert_eq!(rects.len(), 2);
        assert_eq!(rects[0].area(), 16 * 32);
        assert_eq!(rects[1].area(), 16 * 32);
    }
}
