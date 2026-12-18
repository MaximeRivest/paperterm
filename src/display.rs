//! Unified display backend:
//! - `Qtfb`: AppLoad fullscreen shared-memory framebuffer (inside `xochitl`)
//! - `Direct`: Takeover direct `libqsgepaper` / `quill` hardware waveform engine

use std::io;
use std::os::fd::RawFd;

use crate::epfb::{self, EpfbEngine};
use crate::qtfb::{self, InputEvent, QtfbClient};
use crate::surface::{PixFmt, Surface, DEFAULT_H, DEFAULT_W};

pub enum Display {
    Qtfb(QtfbClient),
    Direct(EpfbEngine),
}

impl Display {
    /// Open either `qtfb` (default when launched from AppLoad with `QTFB_KEY`)
    /// or direct hardware takeover mode (only when `PAPERTERM_BACKEND=direct`,
    /// set by `paperterm-takeover.sh` after stopping `xochitl`).
    pub fn open() -> io::Result<(Self, Surface)> {
        let want_direct = std::env::var("PAPERTERM_BACKEND").as_deref() == Ok("direct");
        if want_direct {
            let eng = EpfbEngine::open()?;
            let fmt = if eng.is_rgb565 {
                PixFmt::Rgb565
            } else {
                PixFmt::Rgb32
            };
            let surface = unsafe {
                Surface::from_raw(
                    eng.ptr,
                    eng.stride * eng.height,
                    eng.width,
                    eng.height,
                    eng.stride,
                    fmt,
                )
            };
            return Ok((Self::Direct(eng), surface));
        }

        let key_str = std::env::var("QTFB_KEY").map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "QTFB_KEY not set (launch from AppLoad, or run paperterm-takeover.sh for direct mode)",
            )
        })?;
        let key: i32 = key_str
            .parse()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid QTFB_KEY"))?;
        let mut client = QtfbClient::connect(
            key,
            qtfb::FBFMT_RMPP_RGB565,
            DEFAULT_W,
            DEFAULT_H,
            2,
        )?;
        let _ = client.set_refresh_mode(qtfb::REFRESH_MODE_UFAST);
        let fb = client.framebuffer();
        let (ptr, len) = (fb.as_mut_ptr(), fb.len());
        let surface = unsafe {
            Surface::from_raw(ptr, len, DEFAULT_W, DEFAULT_H, DEFAULT_W * 2, PixFmt::Rgb565)
        };
        Ok((Self::Qtfb(client), surface))
    }

    pub fn is_direct(&self) -> bool {
        matches!(self, Self::Direct(_))
    }

    pub fn qtfb_fd(&self) -> Option<RawFd> {
        match self {
            Self::Qtfb(c) => Some(c.raw_fd()),
            Self::Direct(_) => None,
        }
    }

    /// Initial whole-screen crisp paint.
    pub fn update_all(&self, w: usize, h: usize) -> io::Result<()> {
        match self {
            Self::Qtfb(c) => c.update_all(),
            Self::Direct(e) => {
                let mode = if e.is_v329_abi() {
                    epfb::MODE_FAST_V329
                } else {
                    epfb::MODE_FULL_V326
                };
                e.swap(0, 0, w as i32, h as i32, mode, true, epfb::CONTENT_MONO);
                e.process_events();
                Ok(())
            }
        }
    }

    /// Low-latency monochrome partial update (`mode = 2` on OS 3.28+/3.29,
    /// `CONTENT_MONO` + `mode = 0` on OS 3.26–3.27).
    pub fn update_fast(&self, x: i32, y: i32, w: i32, h: i32) {
        match self {
            Self::Qtfb(c) => {
                let _ = c.update_partial(x, y, w, h);
            }
            Self::Direct(e) => {
                let mode = if e.is_v329_abi() {
                    epfb::MODE_FAST_V329
                } else {
                    epfb::MODE_FAST_V326
                };
                e.swap(x, y, w, h, mode, false, epfb::CONTENT_MONO);
            }
        }
    }

    /// Full-panel flashing clear to remove accumulated ghosting.
    pub fn full_refresh(&self, w: usize, h: usize) {
        match self {
            Self::Qtfb(c) => {
                let _ = c.request_full_refresh();
            }
            Self::Direct(e) => {
                let mode = if e.is_v329_abi() {
                    epfb::MODE_FAST_V329
                } else {
                    epfb::MODE_FULL_V326
                };
                e.swap(0, 0, w as i32, h as i32, mode, true, epfb::CONTENT_MONO);
                e.process_events();
            }
        }
    }

    /// Pump backend events. In `qtfb` mode returns input events (or Err on
    /// window close); in direct mode pumps Qt/libqsgepaper internal events.
    pub fn pump(&self) -> io::Result<Vec<InputEvent>> {
        match self {
            Self::Qtfb(c) => c.drain_events(),
            Self::Direct(e) => {
                e.process_events();
                Ok(Vec::new())
            }
        }
    }

    pub fn flush_events(&self) {
        if let Self::Direct(e) = self {
            e.process_events();
        }
    }

    pub fn terminate(&self) {
        if let Self::Qtfb(c) = self {
            c.terminate();
        }
    }
}
