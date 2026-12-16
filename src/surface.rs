//! Dual-format pixel surface shared between `qtfb` (RGB565, 2 Bpp) and
//! direct `libqsgepaper` / `quill` takeover mode (QImage Format_RGB32, 4 Bpp
//! `B, G, R, 0xFF`).

use crate::render::{BLACK, SCREEN_H, SCREEN_W, WHITE};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixFmt {
    /// 2 bytes/pixel little-endian RGB565 (`qtfb` `FBFMT_RMPP_RGB565`).
    Rgb565,
    /// 4 bytes/pixel QImage `Format_RGB32`: bytes `[B, G, R, 0xFF]`.
    Rgb32,
}

pub struct Surface {
    ptr: *mut u8,
    len: usize,
    pub w: usize,
    pub h: usize,
    pub stride: usize,
    pub fmt: PixFmt,
}

// Single-threaded writer over a long-lived framebuffer mapping.
unsafe impl Send for Surface {}

#[inline]
pub fn rgb565_to_bgra(c: u16) -> [u8; 4] {
    if c == WHITE {
        return [0xFF, 0xFF, 0xFF, 0xFF];
    }
    if c == BLACK {
        return [0x00, 0x00, 0x00, 0xFF];
    }
    let r = (((c >> 11) & 0x1f) as u32 * 255 + 15) / 31;
    let g = (((c >> 5) & 0x3f) as u32 * 255 + 31) / 63;
    let b = ((c & 0x1f) as u32 * 255 + 15) / 31;
    [b as u8, g as u8, r as u8, 0xFF]
}

impl Surface {
    /// Wrap a raw framebuffer pointer.
    ///
    /// # Safety
    /// `ptr` must remain valid and uniquely written by this `Surface` for its
    /// entire lifetime, covering at least `len >= stride * h` bytes.
    pub unsafe fn from_raw(
        ptr: *mut u8,
        len: usize,
        w: usize,
        h: usize,
        stride: usize,
        fmt: PixFmt,
    ) -> Self {
        Self { ptr, len, w, h, stride, fmt }
    }

    #[cfg(test)]
    pub fn from_slice(buf: &mut [u8], w: usize, h: usize, stride: usize, fmt: PixFmt) -> Self {
        Self {
            ptr: buf.as_mut_ptr(),
            len: buf.len(),
            w,
            h,
            stride,
            fmt,
        }
    }

    #[inline]
    pub fn bytes_mut(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.ptr, self.len) }
    }

    #[inline]
    pub fn fill_rect(&mut self, x: usize, y: usize, w: usize, h: usize, c: u16) {
        if x >= self.w || y >= self.h || w == 0 || h == 0 {
            return;
        }
        let cw = w.min(self.w - x);
        let y_end = (y + h).min(self.h);
        let stride = self.stride;
        let fmt = self.fmt;
        let fb = self.bytes_mut();

        match fmt {
            PixFmt::Rgb565 => {
                let lo = (c & 0xff) as u8;
                let hi = (c >> 8) as u8;
                if lo == hi {
                    for row in y..y_end {
                        let start = row * stride + x * 2;
                        fb[start..start + cw * 2].fill(lo);
                    }
                } else {
                    for row in y..y_end {
                        let start = row * stride + x * 2;
                        for px in fb[start..start + cw * 2].as_chunks_mut::<2>().0 {
                            px[0] = lo;
                            px[1] = hi;
                        }
                    }
                }
            }
            PixFmt::Rgb32 => {
                let bgra = rgb565_to_bgra(c);
                if bgra == [0xFF, 0xFF, 0xFF, 0xFF] {
                    // Pure white: compiles straight to memset per row.
                    for row in y..y_end {
                        let start = row * stride + x * 4;
                        fb[start..start + cw * 4].fill(0xFF);
                    }
                } else {
                    for row in y..y_end {
                        let start = row * stride + x * 4;
                        for px in fb[start..start + cw * 4].as_chunks_mut::<4>().0 {
                            *px = bgra;
                        }
                    }
                }
            }
        }
    }

    #[inline]
    pub fn invert_rect(&mut self, x: usize, y: usize, w: usize, h: usize) {
        if x >= self.w || y >= self.h || w == 0 || h == 0 {
            return;
        }
        let cw = w.min(self.w - x);
        let y_end = (y + h).min(self.h);
        let stride = self.stride;
        let fmt = self.fmt;
        let fb = self.bytes_mut();

        match fmt {
            PixFmt::Rgb565 => {
                for row in y..y_end {
                    let start = row * stride + x * 2;
                    for b in &mut fb[start..start + cw * 2] {
                        *b = !*b;
                    }
                }
            }
            PixFmt::Rgb32 => {
                // Invert B, G, R while preserving opaque alpha (0xFF).
                for row in y..y_end {
                    let start = row * stride + x * 4;
                    for px in fb[start..start + cw * 4].as_chunks_mut::<4>().0 {
                        px[0] = !px[0];
                        px[1] = !px[1];
                        px[2] = !px[2];
                        px[3] = 0xFF;
                    }
                }
            }
        }
    }
}

pub const DEFAULT_W: usize = SCREEN_W;
pub const DEFAULT_H: usize = SCREEN_H;
