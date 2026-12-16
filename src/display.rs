//! Unified display backend:
//! - `Qtfb`: AppLoad windowed/fullscreen shared-memory framebuffer (inside `xochitl`)
//! - `Direct`: Takeover direct `libqsgepaper` / `quill` hardware waveform engine

use std::io;
use std::os::fd::RawFd;

use crate::epfb::{self, EpfbEngine};
use crate::qtfb::{self, InputEvent, QtfbClient};
use crate::surface::{PixFmt, Surface, DEFAULT_H, DEFAULT_W};

pub struct DirectConfig {
    pub fast_mode: i32,
    pub clean_mode: i32,
    pub full_mode: i32,
}

pub enum Display {
    Qtfb(QtfbClient),
    Direct(EpfbEngine, DirectConfig),
}

fn env_i32(name: &str) -> Option<i32> {
    std::env::var(name).ok().and_then(|s| s.parse().ok())
}

impl Display {
    /// Open either `qtfb` (default when launched from AppLoad with `QTFB_KEY`)
    /// or direct hardware takeover mode (only when `PAPERTERM_BACKEND=direct`,
    /// set by `paperterm-takeover.sh` after stopping `xochitl`).
    pub fn open(qtfb_refresh_mode: i32) -> io::Result<(Self, Surface)> {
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
            let (default_fast, default_clean, default_full) = if eng.is_v329_abi() {
                // OS 3.28+/3.29 empirically verified: mode 2 is fast and free of
                // Gallery 3 red ghosting; mode 4 cleans residual ghosting.
                (epfb::MODE_FAST_V329, epfb::MODE_FULL, epfb::MODE_FULL)
            } else {
                // OS 3.26-3.27 with explicit EPContentType::Mono.
                (epfb::MODE_FASTEST, epfb::MODE_QUALITY_V326, epfb::MODE_FULL)
            };
            let cfg = DirectConfig {
                fast_mode: env_i32("PAPERTERM_FAST_MODE").unwrap_or(default_fast),
                clean_mode: env_i32("PAPERTERM_CLEAN_MODE").unwrap_or(default_clean),
                full_mode: env_i32("PAPERTERM_FULL_MODE").unwrap_or(default_full),
            };
            eprintln!(
                "paperterm: direct waveform modes fast={} clean={} full={}",
                cfg.fast_mode, cfg.clean_mode, cfg.full_mode
            );
            return Ok((Self::Direct(eng, cfg), surface));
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
        let _ = client.set_refresh_mode(qtfb_refresh_mode);
        let fb = client.framebuffer();
        let (ptr, len) = (fb.as_mut_ptr(), fb.len());
        let surface = unsafe {
            Surface::from_raw(ptr, len, DEFAULT_W, DEFAULT_H, DEFAULT_W * 2, PixFmt::Rgb565)
        };
        Ok((Self::Qtfb(client), surface))
    }

    pub fn is_direct(&self) -> bool {
        matches!(self, Self::Direct(_, _))
    }

    pub fn qtfb_fd(&self) -> Option<RawFd> {
        match self {
            Self::Qtfb(c) => Some(c.raw_fd()),
            Self::Direct(_, _) => None,
        }
    }

    /// Initial whole-screen crisp paint.
    pub fn update_all(&self, w: usize, h: usize) -> io::Result<()> {
        match self {
            Self::Qtfb(c) => c.update_all(),
            Self::Direct(e, cfg) => {
                e.swap(0, 0, w as i32, h as i32, cfg.full_mode, true, epfb::CONTENT_MONO);
                e.process_events();
                Ok(())
            }
        }
    }

    /// Low-latency monochrome partial update (`EPScreenMode::Mono` on OS 3.29,
    /// `Mono` Mode 0 on OS 3.26–3.27; overrideable via `PAPERTERM_FAST_MODE`).
    pub fn update_fast(&self, x: i32, y: i32, w: i32, h: i32) {
        match self {
            Self::Qtfb(c) => {
                let _ = c.update_partial(x, y, w, h);
            }
            Self::Direct(e, cfg) => {
                e.swap(x, y, w, h, cfg.fast_mode, false, epfb::CONTENT_MONO);
            }
        }
    }

    /// Non-flashing crisp monochrome partial update used for automatic idle
    /// de-ghosting. No-op on `qtfb`.
    pub fn update_clean(&self, x: i32, y: i32, w: i32, h: i32) {
        if let Self::Direct(e, cfg) = self {
            e.swap(x, y, w, h, cfg.clean_mode, false, epfb::CONTENT_MONO);
        }
    }

    /// Full-panel flashing clear to remove accumulated ghosting.
    pub fn full_refresh(&self, w: usize, h: usize) {
        match self {
            Self::Qtfb(c) => {
                let _ = c.request_full_refresh();
            }
            Self::Direct(e, cfg) => {
                e.swap(0, 0, w as i32, h as i32, cfg.full_mode, true, epfb::CONTENT_MONO);
                e.process_events();
            }
        }
    }

    /// Pump backend events. In `qtfb` mode returns input events (or Err on
    /// window close); in direct mode pumps Qt/libqsgepaper internal events.
    pub fn pump(&self) -> io::Result<Vec<InputEvent>> {
        match self {
            Self::Qtfb(c) => c.drain_events(),
            Self::Direct(e, _) => {
                e.process_events();
                Ok(Vec::new())
            }
        }
    }

    pub fn flush_events(&self) {
        if let Self::Direct(e, _) = self {
            e.process_events();
        }
    }

    pub fn terminate(&self) {
        if let Self::Qtfb(c) = self {
            c.terminate();
        }
    }
}
