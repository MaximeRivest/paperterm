//! paperterm — terminal emulator for the reMarkable Paper Pro.
//! alacritty_terminal core + dual display backend (`qtfb` AppLoad or direct
//! `libqsgepaper`/`quill` takeover) + PSF2 renderer + OSK + raw evdev input.
//!
//! Environment knobs (all optional; fast monochrome defaults active out of the box):
//! - `PAPERTERM_BACKEND=auto|direct` (auto uses `qtfb` when `QTFB_KEY` is set, else direct takeover)
//! - `PAPERTERM_REFRESH_MODE=ufast|fast` (qtfb mode; default: `ufast`)
//! - `PAPERTERM_COLOR=0|1` (default: `0`, strict 1-bit B&W + `NO_COLOR=1`)
//! - `PAPERTERM_CURSOR=block|underline|bar` (default: `block`)
//! - `PAPERTERM_OSK=1|0` (default: `1`; set `0` with a physical keyboard)
//! - `PAPERTERM_OSK_FLASH=0|1` (default: `0`, avoids 2 extra refreshes per tap)
//! - `PAPERTERM_COALESCE_MS` (default: `4`, settle window for multi-chunk redraws)
//! - `PAPERTERM_MIN_FRAME_MS` (default: `25` direct / `50` qtfb)
//! - `PAPERTERM_DEGHOST_MS` (direct mode idle Mode-3 clean pass; default: `1200`, `0` disables)
//! - `PAPERTERM_FONT=12x24|16x32|32x64` (default: `16x32`)

mod dirty;
mod display;
mod epfb;
mod evdev;
mod font;
mod keys;
mod osk;
mod palette;
mod qtfb;
mod render;
mod surface;

use std::io::{ErrorKind, Read, Write};
use std::num::NonZeroUsize;
use std::os::fd::RawFd;
use std::os::unix::io::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::term::{Config, LineDamageBounds, Term, TermDamage};
use alacritty_terminal::tty::{self, ChildEvent, EventedPty, EventedReadWrite, Options, Shell};
use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};
use polling::{Event as PollEvent, Events, PollMode, Poller};

use crate::dirty::{DirtyRegion, Rect};
use crate::display::Display;
use crate::evdev::{EvdevEvent, EvdevInputs};
use crate::keys::KeyAction;
use crate::render::{CursorStyle, ScreenCache, TermArea};
use crate::surface::Surface;

const OSK_H: usize = 460;
const IDLE_POLL_MS: u64 = 300;
const DIRECT_QT_PUMP_MS: u64 = 25;
const DIRECT_QT_PUMP_WINDOW_MS: u64 = 1500;
const DEFAULT_COALESCE_MS: u64 = 4;
const DEFAULT_QTFB_MIN_FRAME_MS: u64 = 50;
const DEFAULT_DIRECT_MIN_FRAME_MS: u64 = 25;
const DEFAULT_DEGHOST_IDLE_MS: u64 = 1200;
const KBD_RESCAN_SECS: u64 = 2;

const FONT_16X32: &[u8] = include_bytes!("../fonts/spleen-16x32.psfu");
const FONT_12X24: &[u8] = include_bytes!("../fonts/spleen-12x24.psfu");
const FONT_32X64: &[u8] = include_bytes!("../fonts/spleen-32x64.psfu");

#[derive(Clone)]
struct Listener(mpsc::Sender<Event>);

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        let _ = self.0.send(event);
    }
}

#[derive(Copy, Clone)]
struct GridSize {
    cols: usize,
    lines: usize,
}

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.lines
    }
    fn screen_lines(&self) -> usize {
        self.lines
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

struct FdSource(RawFd);
impl AsRawFd for FdSource {
    fn as_raw_fd(&self) -> RawFd {
        self.0
    }
}

/// Adaptive frame pacer for e-ink:
/// - Coalesces multi-chunk PTY redraws over a tiny settle window (`coalesce`).
/// - Caps continuous bursts/scrolling to `min_interval` so the display never
///   builds a refresh backlog behind keyboard input.
/// - Flushes single keystrokes and immediate UI actions with minimal latency.
struct FramePacer {
    coalesce: Duration,
    min_interval: Duration,
    last_flush: Instant,
    pty_dirty_since: Option<Instant>,
    last_pty_at: Option<Instant>,
    immediate_dirty: bool,
}

impl FramePacer {
    fn new(now: Instant, coalesce: Duration, min_interval: Duration) -> Self {
        Self {
            coalesce,
            min_interval,
            last_flush: now.checked_sub(min_interval).unwrap_or(now),
            pty_dirty_since: None,
            last_pty_at: None,
            immediate_dirty: false,
        }
    }

    fn mark_pty(&mut self, now: Instant) {
        self.pty_dirty_since.get_or_insert(now);
        self.last_pty_at = Some(now);
    }

    fn mark_immediate(&mut self) {
        self.immediate_dirty = true;
    }

    fn has_pending(&self) -> bool {
        self.immediate_dirty || self.pty_dirty_since.is_some()
    }

    fn next_deadline(&self, now: Instant) -> Option<Instant> {
        if !self.has_pending() {
            return None;
        }
        let earliest = self.last_flush + self.min_interval;
        if self.immediate_dirty {
            return Some(earliest.max(now));
        }
        let first = self.pty_dirty_since.unwrap();
        let last = self.last_pty_at.unwrap_or(first);
        let settle = last + self.coalesce;
        let max_defer = first + self.min_interval.max(self.coalesce.saturating_mul(3));
        Some(settle.min(max_defer).max(earliest))
    }

    fn is_ready(&self, now: Instant) -> bool {
        self.next_deadline(now).is_some_and(|d| now >= d)
    }

    fn poll_timeout(&self, now: Instant, idle: Duration) -> Duration {
        match self.next_deadline(now) {
            None => idle,
            Some(d) => d.saturating_duration_since(now),
        }
    }

    fn on_flushed(&mut self, now: Instant) {
        self.last_flush = now;
        self.on_no_change();
    }

    fn on_no_change(&mut self) {
        self.pty_dirty_since = None;
        self.last_pty_at = None;
        self.immediate_dirty = false;
    }
}

/// Tracks Mode-0 fast partial updates in direct takeover mode and schedules a
/// non-flashing Mode-3 partial quality refresh over only the affected area once
/// the user pauses typing.
struct DeghostTracker {
    idle_delay: Duration,
    region: DirtyRegion,
    fast_updates: usize,
    accumulated_area: usize,
    last_fast: Option<Instant>,
    screen_area: usize,
}

impl DeghostTracker {
    fn new(idle_delay: Duration, screen_w: usize, screen_h: usize) -> Self {
        Self {
            idle_delay,
            region: DirtyRegion::default(),
            fast_updates: 0,
            accumulated_area: 0,
            last_fast: None,
            screen_area: screen_w * screen_h,
        }
    }

    fn enabled(&self) -> bool {
        !self.idle_delay.is_zero()
    }

    fn record(&mut self, rects: &[Rect], now: Instant) {
        if !self.enabled() || rects.is_empty() {
            return;
        }
        for &r in rects {
            self.region.add(r.x, r.y, r.w, r.h);
            self.accumulated_area = self.accumulated_area.saturating_add(r.area());
        }
        self.fast_updates += 1;
        self.last_fast = Some(now);
    }

    fn needs_clean(&self) -> bool {
        if !self.enabled() || self.region.is_empty() {
            return false;
        }
        // Clean after >= 6 fast partial updates OR after a large scroll (>20% panel).
        self.fast_updates >= 6 || self.accumulated_area >= self.screen_area / 5
    }

    fn next_deadline(&self) -> Option<Instant> {
        if !self.needs_clean() {
            return None;
        }
        self.last_fast.map(|t| t + self.idle_delay)
    }

    fn maybe_clean(&mut self, now: Instant, display: &Display) {
        if self.next_deadline().is_some_and(|d| now >= d) {
            self.region.flush_display(display, true);
            self.reset();
        }
    }

    fn reset(&mut self) {
        self.region.clear();
        self.fast_updates = 0;
        self.accumulated_area = 0;
        self.last_fast = None;
    }
}

fn env_flag(name: &str, default: bool) -> bool {
    match std::env::var(name).as_deref() {
        Ok("1") | Ok("true") | Ok("yes") | Ok("on") => true,
        Ok("0") | Ok("false") | Ok("no") | Ok("off") => false,
        _ => default,
    }
}

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(default)
}

fn single_instance_lock() -> bool {
    let path = std::ffi::CString::new("/tmp/paperterm.lock").unwrap();
    unsafe {
        let fd = libc::open(path.as_ptr(), libc::O_CREAT | libc::O_RDWR, 0o644);
        if fd < 0 {
            return true; // can't lock: proceed anyway
        }
        // Leak the fd deliberately: the lock lives as long as the process.
        libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) == 0
    }
}

fn main() {
    if let Err(e) = run() {
        eprintln!("paperterm: fatal: {e}");
        std::process::exit(1);
    }
}

fn run() -> std::io::Result<()> {
    if !single_instance_lock() {
        eprintln!("paperterm: another instance is running, exiting");
        return Ok(());
    }

    let mono = !env_flag("PAPERTERM_COLOR", false);
    let show_osk = env_flag("PAPERTERM_OSK", true);
    let osk_flash = env_flag("PAPERTERM_OSK_FLASH", false);
    let cursor_style = CursorStyle::from_env();
    let refresh_mode = match std::env::var("PAPERTERM_REFRESH_MODE").as_deref() {
        Ok("fast") => qtfb::REFRESH_MODE_FAST,
        _ => qtfb::REFRESH_MODE_UFAST,
    };

    let font_data: &[u8] = match std::env::var("PAPERTERM_FONT").as_deref() {
        Ok("12x24") => FONT_12X24,
        Ok("32x64") => FONT_32X64,
        _ => FONT_16X32,
    };
    let font = font::Psf2Font::parse(font_data).map_err(std::io::Error::other)?;

    // ---- display backend (qtfb or direct libqsgepaper/quill takeover) ----
    let (display, mut surface) = Display::open(refresh_mode)?;
    let is_direct = display.is_direct();
    let screen_w = surface.w;
    let screen_h = surface.h;

    let coalesce = Duration::from_millis(env_u64("PAPERTERM_COALESCE_MS", DEFAULT_COALESCE_MS));
    let default_min_frame = if is_direct {
        DEFAULT_DIRECT_MIN_FRAME_MS
    } else {
        DEFAULT_QTFB_MIN_FRAME_MS
    };
    let min_frame = Duration::from_millis(env_u64("PAPERTERM_MIN_FRAME_MS", default_min_frame));
    let deghost_idle = if is_direct {
        Duration::from_millis(env_u64("PAPERTERM_DEGHOST_MS", DEFAULT_DEGHOST_IDLE_MS))
    } else {
        Duration::ZERO
    };

    // Geometry: terminal on top, optional OSK band at the bottom.
    let osk_h = if show_osk { OSK_H.min(screen_h / 2) } else { 0 };
    let term_h = screen_h - osk_h;
    let area = TermArea {
        cols: screen_w / font.width,
        rows: term_h / font.height,
        cw: font.width,
        ch: font.height,
        x0: (screen_w % font.width) / 2,
        y0: 0,
    };
    eprintln!(
        "paperterm: starting backend={} {}x{} ({}x{} cells), font {}x{}, mono={}, osk={}",
        if is_direct { "direct" } else { "qtfb" },
        screen_w,
        screen_h,
        area.cols,
        area.rows,
        font.width,
        font.height,
        mono,
        show_osk,
    );

    // ---- terminal + pty ----
    tty::setup_env();
    let size = GridSize { cols: area.cols, lines: area.rows };
    let (event_tx, event_rx) = mpsc::channel();
    let mut term: Term<Listener> = Term::new(
        Config { scrolling_history: 5000, ..Config::default() },
        &size,
        Listener(event_tx),
    );
    let mut parser: Processor<StdSyncHandler> = Processor::new();

    let window_size = WindowSize {
        num_cols: area.cols as u16,
        num_lines: area.rows as u16,
        cell_width: font.width as u16,
        cell_height: font.height as u16,
    };
    let mut env = std::collections::HashMap::new();
    let term_name = std::env::var("PAPERTERM_TERM").unwrap_or_else(|_| {
        if mono {
            "xterm".into()
        } else {
            "xterm-256color".into()
        }
    });
    env.insert("TERM".into(), term_name);
    if mono {
        env.insert("NO_COLOR".into(), "1".into());
    }
    env.insert("HOME".into(), "/home/root".into());
    env.insert(
        "PATH".into(),
        "/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin:/home/root:/home/root/node/bin".into(),
    );
    let shell_path = std::env::var("PAPERTERM_SHELL").unwrap_or_else(|_| "/usr/bin/bash".into());
    let pty_options = Options {
        shell: Some(Shell::new(shell_path, vec!["-l".into()])),
        working_directory: Some("/home/root".into()),
        drain_on_exit: false,
        env,
    };
    let mut pty = tty::new(&pty_options, window_size, 0)?;

    // ---- polling: 0=pty, 1=SIGCHLD, 2=qtfb, 3=evdev (takeover) ----
    let poller = Arc::new(Poller::new()?);
    let mut evdev_inputs = if is_direct {
        Some(EvdevInputs::open(screen_w, screen_h))
    } else {
        None
    };
    unsafe {
        pty.register(&poller, PollEvent::readable(0), PollMode::Level)?;
        if let Some(fd) = display.qtfb_fd() {
            poller.add_with_mode(&FdSource(fd), PollEvent::readable(2), PollMode::Level)?;
        }
        if let Some(ref inputs) = evdev_inputs {
            for fd in inputs.raw_fds() {
                poller.add_with_mode(&FdSource(fd), PollEvent::readable(3), PollMode::Level)?;
            }
        }
    }

    let sigterm = Arc::new(AtomicBool::new(false));
    signal_hook::flag::register(signal_hook::consts::SIGTERM, Arc::clone(&sigterm))?;
    signal_hook::flag::register(signal_hook::consts::SIGINT, Arc::clone(&sigterm))?;

    let palette = palette::Palette::new();
    let mut kbd = show_osk.then(|| osk::Osk::new(term_h, osk_h, osk_flash));
    let mut cache = ScreenCache::new(area.cols, area.rows);

    // Initial paint: white screen, optional keyboard, full crisp refresh.
    render::fill_rect(&mut surface, 0, 0, screen_w, screen_h, render::WHITE);
    if let Some(ref k) = kbd {
        k.draw_all(&mut surface, &font);
    }
    display.update_all(screen_w, screen_h)?;

    let mut events = Events::with_capacity(NonZeroUsize::new(32).unwrap());
    let mut buf = [0u8; 65536];
    let mut term_dirty = true;
    let mut dirty = DirtyRegion::default();
    let mut pacer = FramePacer::new(Instant::now(), coalesce, min_frame);
    let mut deghost = DeghostTracker::new(deghost_idle, screen_w, screen_h);
    let mut last_kbd_rescan = Instant::now();
    let mut last_direct_swap: Option<Instant> = None;
    pacer.mark_immediate();
    let mut drag: Option<(i32, i32)> = None;

    'main: loop {
        if sigterm.load(Ordering::Relaxed) {
            break 'main;
        }

        let loop_now = Instant::now();
        let idle = if is_direct
            && last_direct_swap.is_some_and(|t| {
                loop_now.duration_since(t) < Duration::from_millis(DIRECT_QT_PUMP_WINDOW_MS)
            })
        {
            // Keep Qt/libqsgepaper internal TMode timers responsive right after swaps.
            Duration::from_millis(DIRECT_QT_PUMP_MS)
        } else {
            Duration::from_millis(IDLE_POLL_MS)
        };
        let mut timeout = pacer.poll_timeout(loop_now, idle);
        if let Some(deg_at) = deghost.next_deadline() {
            timeout = timeout.min(deg_at.saturating_duration_since(loop_now));
        }

        events.clear();
        poller.wait(&mut events, Some(timeout))?;

        let now = Instant::now();
        let mut evdev_ready = false;

        for ev in events.iter() {
            match ev.key {
                1 => {
                    if let Some(ChildEvent::Exited(_)) = pty.next_child_event() {
                        break 'main;
                    }
                }
                0 if ev.readable => loop {
                    match pty.reader().read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            parser.advance(&mut term, &buf[..n]);
                            term_dirty = true;
                            pacer.mark_pty(now);
                        }
                        Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                        Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                },
                2 => {
                    let input = match display.pump() {
                        Ok(v) => v,
                        Err(_) => break 'main, // qtfb window closed
                    };
                    for iev in input {
                        handle_pointer_or_vkb(
                            iev,
                            kbd.as_mut(),
                            &display,
                            &mut surface,
                            &mut term,
                            &mut pty,
                            &font,
                            &area,
                            &mut dirty,
                            &mut drag,
                            &mut term_dirty,
                            &mut pacer,
                            &mut deghost,
                        )?;
                    }
                }
                3 => {
                    evdev_ready = true;
                }
                _ => {}
            }
        }

        if evdev_ready {
            if let Some(ref mut inputs) = evdev_inputs {
                for eev in inputs.drain_all() {
                    match eev {
                        EvdevEvent::Quit => break 'main,
                        EvdevEvent::FullRefresh => {
                            display.full_refresh(screen_w, screen_h);
                            deghost.reset();
                        }
                        EvdevEvent::Key { action, ctrl, alt } => {
                            send_key_to_pty(action, ctrl, alt, &mut term, &mut pty, &mut term_dirty, &mut pacer)?;
                        }
                        EvdevEvent::Pointer(iev) => {
                            handle_pointer_or_vkb(
                                iev,
                                kbd.as_mut(),
                                &display,
                                &mut surface,
                                &mut term,
                                &mut pty,
                                &font,
                                &area,
                                &mut dirty,
                                &mut drag,
                                &mut term_dirty,
                                &mut pacer,
                                &mut deghost,
                            )?;
                        }
                    }
                }
            }
        }

        // Periodically check for hot-plugged keyboards (e.g. Type Folio attached mid-session).
        if let Some(ref mut inputs) = evdev_inputs {
            if now.duration_since(last_kbd_rescan) >= Duration::from_secs(KBD_RESCAN_SECS) {
                last_kbd_rescan = now;
                for fd in inputs.rescan_keyboards() {
                    unsafe {
                        let _ = poller.add_with_mode(
                            &FdSource(fd),
                            PollEvent::readable(3),
                            PollMode::Level,
                        );
                    }
                }
            }
        }

        // Keep direct Qt/libqsgepaper event queue pumped cleanly.
        if is_direct {
            display.flush_events();
        }

        // Term-emitted events (query replies etc.).
        while let Ok(event) = event_rx.try_recv() {
            match event {
                Event::PtyWrite(text) => write_pty(&mut pty, text.as_bytes())?,
                Event::Exit | Event::ChildExit(_) => break 'main,
                Event::Wakeup => {
                    term_dirty = true;
                    pacer.mark_pty(now);
                }
                _ => {}
            }
        }

        let flush_now = Instant::now();
        if pacer.is_ready(flush_now) {
            if term_dirty {
                term_dirty = false;
                let damage: Option<Vec<LineDamageBounds>> = match term.damage() {
                    TermDamage::Full => None,
                    TermDamage::Partial(it) => Some(it.collect()),
                };
                term.reset_damage();

                match damage {
                    None => {
                        for row in 0..area.rows {
                            render::draw_line_diff(
                                &mut surface,
                                &font,
                                &palette,
                                &term,
                                &area,
                                &mut cache,
                                row,
                                0,
                                area.cols - 1,
                                mono,
                                cursor_style,
                                |x, y, w, h| dirty.add(x, y, w, h),
                            );
                        }
                    }
                    Some(lines) => {
                        for b in lines {
                            if b.line >= area.rows || b.left > b.right {
                                continue;
                            }
                            let left = b.left.min(area.cols - 1);
                            let right = b.right.min(area.cols - 1);
                            render::draw_line_diff(
                                &mut surface,
                                &font,
                                &palette,
                                &term,
                                &area,
                                &mut cache,
                                b.line,
                                left,
                                right,
                                mono,
                                cursor_style,
                                |x, y, w, h| dirty.add(x, y, w, h),
                            );
                        }
                    }
                }
                render::sync_cursor(
                    &mut surface,
                    &font,
                    &palette,
                    &term,
                    &area,
                    &mut cache,
                    mono,
                    cursor_style,
                    |x, y, w, h| dirty.add(x, y, w, h),
                );
            }

            let flushed = dirty.flush_display(&display, false);
            if !flushed.is_empty() {
                pacer.on_flushed(flush_now);
                deghost.record(&flushed, flush_now);
                if is_direct {
                    last_direct_swap = Some(flush_now);
                }
            } else {
                pacer.on_no_change();
            }
        } else if !dirty.is_empty() && !pacer.has_pending() {
            pacer.mark_immediate();
        } else if !pacer.has_pending() && dirty.is_empty() {
            // Idle in direct mode: run a quiet non-flashing Mode-3 clean pass
            // over only the areas recently updated in Mode-0.
            deghost.maybe_clean(flush_now, &display);
        }
    }

    eprintln!("paperterm: exiting");
    display.terminate();
    Ok(())
}

fn send_key_to_pty(
    action: KeyAction,
    ctrl: bool,
    alt: bool,
    term: &mut Term<Listener>,
    pty: &mut tty::Pty,
    term_dirty: &mut bool,
    pacer: &mut FramePacer,
) -> std::io::Result<()> {
    let bytes = keys::encode(action, ctrl, alt, *term.mode());
    write_pty(pty, &bytes)?;
    if term.grid().display_offset() != 0 {
        term.scroll_display(Scroll::Bottom);
        *term_dirty = true;
        pacer.mark_immediate();
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn handle_pointer_or_vkb(
    ev: qtfb::InputEvent,
    kbd: Option<&mut osk::Osk>,
    display: &Display,
    surface: &mut Surface,
    term: &mut Term<Listener>,
    pty: &mut tty::Pty,
    font: &font::Psf2Font,
    area: &TermArea,
    dirty: &mut DirtyRegion,
    drag: &mut Option<(i32, i32)>,
    term_dirty: &mut bool,
    pacer: &mut FramePacer,
    deghost: &mut DeghostTracker,
) -> std::io::Result<()> {
    match ev.input_type {
        qtfb::INPUT_VKB_PRESS => {
            if let Some((action, ctrl, alt)) = keys::decode_vkb(ev.x) {
                send_key_to_pty(action, ctrl, alt, term, pty, term_dirty, pacer)?;
            }
        }
        qtfb::INPUT_TOUCH_PRESS | qtfb::INPUT_PEN_PRESS => {
            if let Some(kbd) = kbd {
                if ev.y as usize >= kbd.y0 {
                    let osk_events = kbd.press(ev.dev_id, ev.x, ev.y, surface, font);
                    process_osk_events(
                        osk_events, display, surface.w, surface.h, term, pty, dirty, term_dirty,
                        pacer, deghost,
                    )?;
                    return Ok(());
                }
            }
            *drag = Some((ev.dev_id, ev.y));
        }
        qtfb::INPUT_TOUCH_UPDATE => {
            if let Some((id, last_y)) = *drag {
                if id == ev.dev_id {
                    let dy = ev.y - last_y;
                    let lines = dy / area.ch as i32;
                    if lines != 0 {
                        term.scroll_display(Scroll::Delta(lines));
                        *drag = Some((id, last_y + lines * area.ch as i32));
                        *term_dirty = true;
                        pacer.mark_immediate();
                    }
                }
            }
        }
        qtfb::INPUT_TOUCH_RELEASE | qtfb::INPUT_PEN_RELEASE => {
            if drag.map(|(id, _)| id) == Some(ev.dev_id) {
                *drag = None;
            }
            if let Some(kbd) = kbd {
                let osk_events = kbd.release(ev.dev_id, surface, font);
                process_osk_events(
                    osk_events, display, surface.w, surface.h, term, pty, dirty, term_dirty, pacer,
                    deghost,
                )?;
            }
        }
        _ => {}
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn process_osk_events(
    events: Vec<osk::OskEvent>,
    display: &Display,
    screen_w: usize,
    screen_h: usize,
    term: &mut Term<Listener>,
    pty: &mut tty::Pty,
    dirty: &mut DirtyRegion,
    term_dirty: &mut bool,
    pacer: &mut FramePacer,
    deghost: &mut DeghostTracker,
) -> std::io::Result<()> {
    for oev in events {
        match oev {
            osk::OskEvent::Send(action, ctrl, alt) => {
                send_key_to_pty(action, ctrl, alt, term, pty, term_dirty, pacer)?;
            }
            osk::OskEvent::FullRefresh => {
                display.full_refresh(screen_w, screen_h);
                deghost.reset();
            }
            osk::OskEvent::Redraw(rects) => {
                for (x, y, w, h) in rects {
                    dirty.add(x, y, w, h);
                }
                if !dirty.is_empty() {
                    pacer.mark_immediate();
                }
            }
        }
    }
    Ok(())
}

fn write_pty(pty: &mut tty::Pty, bytes: &[u8]) -> std::io::Result<()> {
    let mut written = 0;
    while written < bytes.len() {
        match pty.writer().write(&bytes[written..]) {
            Ok(n) => written += n,
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pacer_coalesces_pty_chunks_and_caps_bursts() {
        let t0 = Instant::now();
        let mut p = FramePacer::new(t0, Duration::from_millis(4), Duration::from_millis(50));

        p.mark_pty(t0);
        assert!(!p.is_ready(t0));
        assert!(!p.is_ready(t0 + Duration::from_millis(3)));
        assert!(p.is_ready(t0 + Duration::from_millis(4)));

        p.mark_pty(t0 + Duration::from_millis(2));
        assert!(!p.is_ready(t0 + Duration::from_millis(4)));
        assert!(p.is_ready(t0 + Duration::from_millis(6)));

        let t_flush = t0 + Duration::from_millis(6);
        p.on_flushed(t_flush);
        assert!(!p.has_pending());

        p.mark_pty(t_flush + Duration::from_millis(10));
        assert!(!p.is_ready(t_flush + Duration::from_millis(40)));
        assert!(p.is_ready(t_flush + Duration::from_millis(50)));
    }

    #[test]
    fn pacer_no_change_does_not_throttle_next_real_update() {
        let t0 = Instant::now();
        let mut p = FramePacer::new(t0, Duration::from_millis(4), Duration::from_millis(50));

        p.mark_pty(t0);
        p.on_no_change();

        let t1 = t0 + Duration::from_millis(5);
        p.mark_immediate();
        assert!(p.is_ready(t1));
    }

    #[test]
    fn deghost_tracker_triggers_after_idle_or_large_scroll() {
        let t0 = Instant::now();
        let mut d = DeghostTracker::new(Duration::from_millis(1200), 1620, 2160);

        // Single tiny keystroke does not immediately warrant a clean pass.
        d.record(&[Rect { x: 0, y: 0, w: 16, h: 32 }], t0);
        assert!(d.next_deadline().is_none());

        // 5 more fast updates => schedules clean pass at last_fast + 1200ms.
        for i in 1..=5 {
            d.record(
                &[Rect { x: i * 16, y: 0, w: 16, h: 32 }],
                t0 + Duration::from_millis(i as u64 * 50),
            );
        }
        assert_eq!(d.next_deadline(), Some(t0 + Duration::from_millis(250 + 1200)));

        // Reset clears pending clean pass.
        d.reset();
        assert!(d.next_deadline().is_none());

        // Large scroll (>20% screen) schedules clean pass after just 1 update.
        d.record(&[Rect { x: 0, y: 0, w: 1620, h: 1000 }], t0);
        assert_eq!(d.next_deadline(), Some(t0 + Duration::from_millis(1200)));
    }
}
