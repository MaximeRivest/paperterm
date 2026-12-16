//! Direct reMarkable Paper Pro e-ink waveform engine backend (takeover mode).
//!
//! Drives the vendor `libqsgepaper.so` (`EPFramebuffer`) directly with zero
//! `xochitl` / Qt Scene Graph compositing overhead, enabling per-update
//! waveform selection:
//! - `CONTENT_MONO` + `MODE_FASTEST (0)`: instant live-ink partial updates
//! - `CONTENT_MONO` + `MODE_QUALITY (3)`: clean partial de-ghosting (no flash)
//! - `CONTENT_MONO` + `MODE_FULL (4)` + `full=1`: complete panel clear
//!
//! Loading order:
//! 1. `libquill.so` (if present in `LD_LIBRARY_PATH`, `.`, or `/home/root/quill`)
//! 2. Zero-SDK direct `dlopen` of `/usr/lib/libQt6Core.so.6`,
//!    `/usr/lib/libQt6Gui.so.6`, and `/usr/lib/plugins/scenegraph/libqsgepaper.so`
//!    using clean-room `QImage` constructor observation (with
//!    `EPFramebuffer::getAuxFramebuffer` fallback).

use std::ffi::{c_char, c_int, c_ulong, c_void, CStr, CString};
use std::io;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::Mutex;

pub const CONTENT_MONO: i32 = 0;
#[allow(dead_code)]
pub const CONTENT_COLOR: i32 = 1;

/// Ultra-fast pen-only waveform (OS 3.26–3.27 Mono mode 0; on OS 3.28+ `Pen`
/// leaves Gallery 3 red/magenta residue when erasing black text).
pub const MODE_FASTEST: i32 = 0;
/// Fast clean monochrome waveform on OS 3.28+/3.29 (empirically verified on
/// OS 3.29.1.0: fast typing/editing with no red ghosting).
pub const MODE_FAST_V329: i32 = 2;
/// Crisp non-flashing mono quality waveform on OS 3.26–3.27 (with `CONTENT_MONO`).
pub const MODE_QUALITY_V326: i32 = 3;
/// High-quality ghost-clearing waveform (`full = true` for complete panel clear).
pub const MODE_FULL: i32 = 4;

/// Qt `QImage::Format` values used by `libqsgepaper`.
const QIMAGE_FORMAT_RGB32: i32 = 4;
const QIMAGE_FORMAT_ARGB32: i32 = 5;
const QIMAGE_FORMAT_ARGB32_PREMUL: i32 = 6;
const QIMAGE_FORMAT_RGB16: i32 = 7;

/// Qt 6 `QRect` ABI layout on 64-bit Linux: 4 `i32`s, inclusive bottom-right
/// (`x2 = x + w - 1`, `y2 = y + h - 1`). Trivially copyable -> passed in two
/// 64-bit registers on AArch64 AAPCS64.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct QRect {
    x1: i32,
    y1: i32,
    x2: i32,
    y2: i32,
}

impl QRect {
    #[inline]
    fn from_xywh(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self {
            x1: x,
            y1: y,
            x2: x + w - 1,
            y2: y + h - 1,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Candidate {
    object: usize,
    pixels: usize,
    width: i32,
    height: i32,
    stride: i64,
    format: i32,
}

type ImageCtor = unsafe extern "C" fn(
    *mut c_void,
    *mut u8,
    i32,
    i32,
    i64,
    i32,
    *const c_void,
    *mut c_void,
);

static CAPTURE: AtomicBool = AtomicBool::new(false);
static QT_GUI_HANDLE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static REAL_C1: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static REAL_C2: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static CANDIDATES: Mutex<Vec<Candidate>> = Mutex::new(Vec::new());

unsafe fn resolve_real_ctor(sym: &[u8], slot: &AtomicPtr<c_void>) -> ImageCtor {
    let cached = slot.load(Ordering::Acquire);
    if !cached.is_null() {
        return std::mem::transmute::<*mut c_void, ImageCtor>(cached);
    }
    let gui = QT_GUI_HANDLE.load(Ordering::Acquire);
    let handle = if !gui.is_null() { gui } else { libc::RTLD_NEXT };
    let ptr = libc::dlsym(handle, sym.as_ptr() as *const c_char);
    if ptr.is_null() {
        let msg = b"paperterm: fatal: failed to resolve real QImage ctor\n";
        libc::write(2, msg.as_ptr() as *const c_void, msg.len());
        libc::abort();
    }
    slot.store(ptr, Ordering::Release);
    std::mem::transmute::<*mut c_void, ImageCtor>(ptr)
}

unsafe fn observe_image(
    this: *mut c_void,
    pixels: *mut u8,
    width: i32,
    height: i32,
    stride: i64,
    format: i32,
) {
    if !CAPTURE.load(Ordering::Acquire) {
        return;
    }
    if let Ok(mut list) = CANDIDATES.lock() {
        list.push(Candidate {
            object: this as usize,
            pixels: pixels as usize,
            width,
            height,
            stride,
            format,
        });
    }
}

/// Complete-object Qt 6 `QImage(uchar*, int, int, qsizetype, Format, Cleanup, void*)` hook.
#[export_name = "_ZN6QImageC1EPhiixNS_6FormatEPFvPvES2_"]
pub unsafe extern "C" fn paperterm_qimage_c1(
    this: *mut c_void,
    pixels: *mut u8,
    width: i32,
    height: i32,
    stride: i64,
    format: i32,
    cleanup: *const c_void,
    info: *mut c_void,
) {
    let real = resolve_real_ctor(b"_ZN6QImageC1EPhiixNS_6FormatEPFvPvES2_\0", &REAL_C1);
    real(this, pixels, width, height, stride, format, cleanup, info);
    observe_image(this, pixels, width, height, stride, format);
}

/// Base-object alias for the same Qt 6 `QImage` constructor.
#[export_name = "_ZN6QImageC2EPhiixNS_6FormatEPFvPvES2_"]
pub unsafe extern "C" fn paperterm_qimage_c2(
    this: *mut c_void,
    pixels: *mut u8,
    width: i32,
    height: i32,
    stride: i64,
    format: i32,
    cleanup: *const c_void,
    info: *mut c_void,
) {
    let real = resolve_real_ctor(b"_ZN6QImageC2EPhiixNS_6FormatEPFvPvES2_\0", &REAL_C2);
    real(this, pixels, width, height, stride, format, cleanup, info);
    observe_image(this, pixels, width, height, stride, format);
}

struct QuillFns {
    swap_ex: unsafe extern "C" fn(c_int, c_int, c_int, c_int, c_int, c_int, c_int) -> c_ulong,
    process_events: Option<unsafe extern "C" fn()>,
}

enum SwapFn {
    /// reMarkable OS 3.28–3.29+: `swapBuffers(QRect, EPScreenMode, QFlags<UpdateFlag>)`
    V329(unsafe extern "C" fn(*mut c_void, QRect, c_int, c_int) -> c_ulong),
    /// reMarkable OS 3.26–3.27: `swapBuffers(QRect, EPContentType, EPScreenMode, QFlags<UpdateFlag>)`
    V326(unsafe extern "C" fn(*mut c_void, QRect, c_int, c_int, c_int) -> c_ulong),
}

struct DirectFns {
    instance: *mut c_void,
    swap_buffers: SwapFn,
    process_events: Option<unsafe extern "C" fn(c_int, c_int)>,
}

enum Engine {
    Quill(QuillFns),
    Direct(DirectFns),
}

pub struct EpfbEngine {
    engine: Engine,
    pub ptr: *mut u8,
    pub width: usize,
    pub height: usize,
    pub stride: usize,
    pub is_rgb565: bool,
}

unsafe impl Send for EpfbEngine {}

impl EpfbEngine {
    /// Open the direct e-paper engine (`libquill.so` if installed, else direct
    /// `libqsgepaper.so` via `dlopen`).
    pub fn open() -> io::Result<Self> {
        let prefer_direct = std::env::var("PAPERTERM_DIRECT_NO_QUILL").as_deref() == Ok("1");
        if !prefer_direct {
            if let Ok(eng) = Self::try_open_quill() {
                eprintln!(
                    "paperterm: takeover via libquill.so ({}x{}, stride={})",
                    eng.width, eng.height, eng.stride
                );
                return Ok(eng);
            }
        }
        let eng = Self::open_direct_libqsgepaper()?;
        eprintln!(
            "paperterm: takeover via direct libqsgepaper.so ({}x{}, stride={})",
            eng.width, eng.height, eng.stride
        );
        Ok(eng)
    }

    fn try_open_quill() -> io::Result<Self> {
        let paths = [
            "libquill.so",
            "./libquill.so",
            "/home/root/quill/libquill.so",
        ];
        let mut handle = std::ptr::null_mut();
        for p in paths {
            let c = CString::new(p).unwrap();
            let h = unsafe { libc::dlopen(c.as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL) };
            if !h.is_null() {
                handle = h;
                break;
            }
        }
        if handle.is_null() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "libquill.so not found"));
        }

        unsafe {
            let init: unsafe extern "C" fn() -> c_int = load_sym(handle, "quill_init")?;
            let width_fn: unsafe extern "C" fn() -> c_int = load_sym(handle, "quill_width")?;
            let height_fn: unsafe extern "C" fn() -> c_int = load_sym(handle, "quill_height")?;
            let stride_fn: unsafe extern "C" fn() -> c_int = load_sym(handle, "quill_stride")?;
            let buf_fn: unsafe extern "C" fn() -> *mut u8 = load_sym(handle, "quill_buffer")?;
            let swap_ex: unsafe extern "C" fn(
                c_int,
                c_int,
                c_int,
                c_int,
                c_int,
                c_int,
                c_int,
            ) -> c_ulong = load_sym(handle, "quill_swap_ex")?;
            let process_events: Option<unsafe extern "C" fn()> =
                load_sym(handle, "quill_process_events").ok();

            let rc = init();
            if rc != 0 {
                return Err(io::Error::other(format!("quill_init failed (rc={rc})")));
            }
            let width = width_fn();
            let height = height_fn();
            let stride = stride_fn();
            let ptr = buf_fn();
            if ptr.is_null() || width <= 0 || height <= 0 || stride < width * 4 {
                return Err(io::Error::other(format!(
                    "quill returned invalid framebuffer: {width}x{height} stride={stride}"
                )));
            }

            Ok(Self {
                engine: Engine::Quill(QuillFns {
                    swap_ex,
                    process_events,
                }),
                ptr,
                width: width as usize,
                height: height as usize,
                stride: stride as usize,
                is_rgb565: false,
            })
        }
    }

    fn open_direct_libqsgepaper() -> io::Result<Self> {
        unsafe {
            let qt_core = dlopen_any(&["libQt6Core.so.6", "/usr/lib/libQt6Core.so.6"])?;
            let qt_gui = dlopen_any(&["libQt6Gui.so.6", "/usr/lib/libQt6Gui.so.6"])?;
            QT_GUI_HANDLE.store(qt_gui, Ordering::Release);

            ensure_qcore_application(qt_core)?;

            let process_events: Option<unsafe extern "C" fn(c_int, c_int)> = load_sym(
                qt_core,
                "_ZN16QCoreApplication13processEventsE6QFlagsIN10QEventLoop17ProcessEventsFlagEEi",
            )
            .ok();

            let ep_lib = dlopen_any(&[
                "/usr/lib/plugins/scenegraph/libqsgepaper.so",
                "libqsgepaper.so",
            ])?;

            let instance_fn: unsafe extern "C" fn() -> *mut c_void =
                load_sym(ep_lib, "_ZN13EPFramebuffer8instanceEv")?;

            let swap_buffers = if let Ok(f) = load_sym::<
                unsafe extern "C" fn(*mut c_void, QRect, c_int, c_int) -> c_ulong,
            >(
                ep_lib,
                "_ZN13EPFramebuffer11swapBuffersE5QRect12EPScreenMode6QFlagsINS_10UpdateFlagEE",
            ) {
                eprintln!("paperterm: epfb resolved OS 3.28+/3.29 swapBuffers(QRect, EPScreenMode, Flags)");
                SwapFn::V329(f)
            } else if let Ok(f) = load_sym::<
                unsafe extern "C" fn(*mut c_void, QRect, c_int, c_int, c_int) -> c_ulong,
            >(
                ep_lib,
                "_ZN13EPFramebuffer11swapBuffersE5QRect13EPContentType12EPScreenMode6QFlagsINS_10UpdateFlagEE",
            ) {
                eprintln!("paperterm: epfb resolved OS 3.26/3.27 swapBuffers(QRect, EPContentType, EPScreenMode, Flags)");
                SwapFn::V326(f)
            } else {
                return Err(io::Error::other(
                    "dlsym failed: neither 3.28+ nor 3.26/3.27 EPFramebuffer::swapBuffers found",
                ));
            };

            if let Ok(mut list) = CANDIDATES.lock() {
                list.clear();
            }
            CAPTURE.store(true, Ordering::Release);
            let instance = instance_fn();
            CAPTURE.store(false, Ordering::Release);
            if instance.is_null() {
                return Err(io::Error::other("EPFramebuffer::instance() returned null"));
            }

            let selected = select_captured_candidate().or_else(|e| {
                eprintln!("paperterm: epfb capture note: {e}");
                probe_aux_framebuffer_fallback(ep_lib, qt_gui, instance)
            })?;

            eprintln!(
                "paperterm: epfb selected buffer {}x{} stride={} qt_fmt={}",
                selected.width, selected.height, selected.stride, selected.format
            );

            Ok(Self {
                engine: Engine::Direct(DirectFns {
                    instance,
                    swap_buffers,
                    process_events,
                }),
                ptr: selected.pixels as *mut u8,
                width: selected.width as usize,
                height: selected.height as usize,
                stride: selected.stride as usize,
                is_rgb565: selected.format == QIMAGE_FORMAT_RGB16,
            })
        }
    }

    pub fn is_v329_abi(&self) -> bool {
        matches!(
            &self.engine,
            Engine::Direct(DirectFns {
                swap_buffers: SwapFn::V329(_),
                ..
            })
        )
    }

    /// Push a clipped dirty rectangle directly to the e-ink waveform engine.
    #[allow(clippy::too_many_arguments)]
    pub fn swap(&self, x: i32, y: i32, w: i32, h: i32, mode: i32, full: bool, content_type: i32) {
        let Some((cx, cy, cw, ch)) = clip_rect(x, y, w, h, self.width as i32, self.height as i32)
        else {
            return;
        };
        unsafe {
            match &self.engine {
                Engine::Quill(q) => {
                    (q.swap_ex)(cx, cy, cw, ch, mode, if full { 1 } else { 0 }, content_type);
                }
                Engine::Direct(d) => {
                    let rect = QRect::from_xywh(cx, cy, cw, ch);
                    let flags = if full { 1 } else { 0 };
                    match d.swap_buffers {
                        SwapFn::V329(f) => {
                            f(d.instance, rect, mode, flags);
                        }
                        SwapFn::V326(f) => {
                            f(d.instance, rect, content_type, mode, flags);
                        }
                    }
                }
            }
        }
    }

    pub fn process_events(&self) {
        unsafe {
            match &self.engine {
                Engine::Quill(q) => {
                    if let Some(f) = q.process_events {
                        f();
                    }
                }
                Engine::Direct(d) => {
                    if let Some(f) = d.process_events {
                        f(0, 0);
                    }
                }
            }
        }
    }
}

fn clip_rect(x: i32, y: i32, w: i32, h: i32, max_w: i32, max_h: i32) -> Option<(i32, i32, i32, i32)> {
    if w <= 0 || h <= 0 || max_w <= 0 || max_h <= 0 {
        return None;
    }
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = x.saturating_add(w).min(max_w);
    let y1 = y.saturating_add(h).min(max_h);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some((x0, y0, x1 - x0, y1 - y0))
}

unsafe fn dlopen_any(paths: &[&str]) -> io::Result<*mut c_void> {
    let mut last_err = String::new();
    for p in paths {
        let c = CString::new(*p).unwrap();
        let h = libc::dlopen(c.as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL);
        if !h.is_null() {
            return Ok(h);
        }
        let err = libc::dlerror();
        if !err.is_null() {
            last_err = CStr::from_ptr(err).to_string_lossy().into_owned();
        }
    }
    Err(io::Error::other(format!(
        "dlopen failed for {:?}: {}",
        paths, last_err
    )))
}

unsafe fn load_sym<T: Copy>(handle: *mut c_void, name: &str) -> io::Result<T> {
    let c = CString::new(name).unwrap();
    let ptr = libc::dlsym(handle, c.as_ptr());
    if ptr.is_null() {
        return Err(io::Error::other(format!("dlsym failed: {name}")));
    }
    Ok(std::mem::transmute_copy(&ptr))
}

/// Construct a leaked `QCoreApplication` (matching `quill_c.cpp`) using the
/// runtime `qVersion()` from `libQt6Core.so.6` as `ApplicationFlags`.
unsafe fn ensure_qcore_application(qt_core: *mut c_void) -> io::Result<()> {
    // Check QCoreApplication::self first so we never create a second instance.
    if let Ok(self_sym) = load_sym::<*const *mut c_void>(qt_core, "_ZN16QCoreApplication4selfE") {
        if !self_sym.is_null() && !(*self_sym).is_null() {
            return Ok(());
        }
    }

    let app_flags = parse_qt_version_flags(qt_core);
    let ctor: unsafe extern "C" fn(*mut c_void, *mut c_int, *mut *mut c_char, c_int) =
        load_sym(qt_core, "_ZN16QCoreApplicationC1ERiPPci")?;

    // Leak argc, argv, and QCoreApplication storage deliberately: the vendor
    // EPFramebuffer singleton has no public shutdown and keeps referencing Qt
    // state until process exit.
    let argc = Box::leak(Box::new(1 as c_int));
    let name = CString::new("paperterm").unwrap().into_raw();
    let argv = Box::leak(Box::new([name, std::ptr::null_mut()]));
    let app_mem = Box::into_raw(Box::new([0u128; 64])) as *mut c_void;
    ctor(app_mem, argc as *mut c_int, argv.as_mut_ptr(), app_flags);
    Ok(())
}

unsafe fn parse_qt_version_flags(qt_core: *mut c_void) -> c_int {
    if let Ok(qver) = load_sym::<unsafe extern "C" fn() -> *const c_char>(qt_core, "qVersion") {
        let ptr = qver();
        if !ptr.is_null() {
            if let Ok(s) = CStr::from_ptr(ptr).to_str() {
                if let Some(flags) = version_str_to_flags(s) {
                    return flags;
                }
            }
        }
    }
    // Fallback Qt 6.8.0 ApplicationFlags.
    0x060800
}

fn version_str_to_flags(s: &str) -> Option<c_int> {
    let mut parts = s.trim().split('.');
    let major: i32 = parts.next()?.parse().ok()?;
    let minor: i32 = parts.next()?.parse().ok()?;
    let patch: i32 = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    Some((major << 16) | (minor << 8) | patch)
}

fn select_captured_candidate() -> io::Result<Candidate> {
    let raw = CANDIDATES
        .lock()
        .map_err(|_| io::Error::other("candidate mutex poisoned"))?;

    let mut valid: Vec<Candidate> = Vec::new();
    for &c in raw.iter() {
        let bpp = match c.format {
            QIMAGE_FORMAT_RGB32 | QIMAGE_FORMAT_ARGB32 | QIMAGE_FORMAT_ARGB32_PREMUL => 4,
            QIMAGE_FORMAT_RGB16 => 2,
            _ => continue,
        };
        if c.object == 0 || c.pixels == 0 || c.width <= 0 || c.height <= 0 {
            continue;
        }
        let min_stride = i64::from(c.width) * bpp;
        if c.stride < min_stride || c.stride > i64::from(i32::MAX) {
            continue;
        }
        if !valid
            .iter()
            .any(|v| v.object == c.object && v.pixels == c.pixels)
        {
            valid.push(c);
        }
    }

    if valid.is_empty() {
        for (i, c) in raw.iter().enumerate() {
            eprintln!(
                "paperterm: epfb raw candidate {i}: {}x{} stride={} fmt={}",
                c.width, c.height, c.stride, c.format
            );
        }
        return Err(io::Error::other(
            "no compatible QImage captured during EPFramebuffer::instance()",
        ));
    }

    if let Ok(idx_str) = std::env::var("QUILL_AUX_BUFFER_INDEX") {
        if !idx_str.is_empty() {
            let idx: usize = idx_str.parse().map_err(|_| {
                io::Error::other(format!("invalid QUILL_AUX_BUFFER_INDEX={idx_str}"))
            })?;
            return valid.get(idx).copied().ok_or_else(|| {
                io::Error::other(format!(
                    "QUILL_AUX_BUFFER_INDEX={idx} out of range (found {})",
                    valid.len()
                ))
            });
        }
    }

    if valid.len() == 1 {
        return Ok(valid[0]);
    }

    // Multiple RGB32 candidates: prefer an exact native 1620x2160 panel buffer if unique.
    let native: Vec<Candidate> = valid
        .iter()
        .copied()
        .filter(|c| c.width == 1620 && c.height == 2160)
        .collect();
    if native.len() == 1 {
        return Ok(native[0]);
    }

    for (i, c) in valid.iter().enumerate() {
        eprintln!(
            "paperterm: epfb candidate {i}: {}x{} stride={} format={}",
            c.width, c.height, c.stride, c.format
        );
    }
    Err(io::Error::other(
        "ambiguous EPFramebuffer candidates; set QUILL_AUX_BUFFER_INDEX",
    ))
}

unsafe fn probe_aux_framebuffer_fallback(
    ep_lib: *mut c_void,
    qt_gui: *mut c_void,
    instance: *mut c_void,
) -> io::Result<Candidate> {
    let getter_syms = [
        "_ZN13EPFramebuffer17getAuxFramebufferEv",
        "_ZN13EPFramebuffer14getFramebufferEv",
    ];
    let mut qimage_ptr = std::ptr::null_mut();
    for sym in getter_syms {
        if let Ok(f) = load_sym::<unsafe extern "C" fn(*mut c_void) -> *mut c_void>(ep_lib, sym) {
            let p = f(instance);
            if !p.is_null() {
                qimage_ptr = p;
                break;
            }
        }
    }
    if qimage_ptr.is_null() {
        return Err(io::Error::other(
            "QImage hook captured no framebuffer and EPFramebuffer::getAuxFramebuffer unavailable",
        ));
    }

    let bits_fn: unsafe extern "C" fn(*mut c_void) -> *mut u8 =
        load_sym(qt_gui, "_ZN6QImage4bitsEv")?;
    let width_fn: unsafe extern "C" fn(*const c_void) -> c_int =
        load_sym(qt_gui, "_ZNK6QImage5widthEv")?;
    let height_fn: unsafe extern "C" fn(*const c_void) -> c_int =
        load_sym(qt_gui, "_ZNK6QImage6heightEv")?;
    let stride_fn: unsafe extern "C" fn(*const c_void) -> i64 =
        load_sym(qt_gui, "_ZNK6QImage12bytesPerLineEv")?;
    let format_fn: unsafe extern "C" fn(*const c_void) -> c_int =
        load_sym(qt_gui, "_ZNK6QImage6formatEv")?;

    let pixels = bits_fn(qimage_ptr);
    let width = width_fn(qimage_ptr);
    let height = height_fn(qimage_ptr);
    let stride = stride_fn(qimage_ptr);
    let format = format_fn(qimage_ptr);

    if pixels.is_null() || width <= 0 || height <= 0 || stride < i64::from(width) * 4 {
        return Err(io::Error::other(format!(
            "fallback aux framebuffer invalid: {width}x{height} stride={stride} fmt={format}"
        )));
    }
    Ok(Candidate {
        object: qimage_ptr as usize,
        pixels: pixels as usize,
        width,
        height,
        stride,
        format,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qrect_uses_qt_inclusive_bottom_right() {
        let r = QRect::from_xywh(10, 20, 100, 50);
        assert_eq!(r, QRect { x1: 10, y1: 20, x2: 109, y2: 69 });
        assert_eq!(std::mem::size_of::<QRect>(), 16);
    }

    #[test]
    fn qt_version_string_parses_to_application_flags() {
        assert_eq!(version_str_to_flags("6.8.2"), Some(0x060802));
        assert_eq!(version_str_to_flags("6.10.1"), Some(0x060A01));
    }

    #[test]
    fn clip_rect_bounds_correctly() {
        assert_eq!(clip_rect(-10, 20, 30, 50, 1620, 2160), Some((0, 20, 20, 50)));
        assert_eq!(clip_rect(1600, 2150, 100, 100, 1620, 2160), Some((1600, 2150, 20, 10)));
        assert_eq!(clip_rect(1620, 0, 10, 10, 1620, 2160), None);
        assert_eq!(clip_rect(0, 0, 0, 10, 1620, 2160), None);
    }
}
