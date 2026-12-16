# paperterm

A terminal emulator for the reMarkable Paper Pro with **pixel-wise partial e-ink updates**.

Built on `alacritty_terminal` (alacritty's headless core: VTE parsing, PTY, grid,
damage tracking) with a custom e-ink renderer speaking the qtfb shared-memory
framebuffer protocol, packaged as an AppLoad (xovi) app.

## Architecture

```
 shell (bash/ash)
   │ pty
   ▼
 alacritty_terminal::Term        ← full xterm/VTE state machine + damage tracking
   │ damaged cells only
   ▼
 renderer (embedded PSF2 bitmap font, no AA)
   │ pixel writes
   ▼
 qtfb shared-memory framebuffer  ← UPDATE_PARTIAL(x, y, w, h) per damage rect
   │ unix SEQPACKET /tmp/qtfb.sock
   ▼
 AppLoad/xochitl compositor → e-ink panel (only touched pixels refresh)
```

Input (touch / on-screen keyboard / physical keyboards) arrives over the same
qtfb channel; the OSK is drawn by us and partial-updated so typing never
flashes the screen.

## Install

PaperTerm requires a reMarkable Paper Pro with
[remagic](https://github.com/maximerivest/remagic) installed. Open the remagic
Store on the tablet and tap **PaperTerm**, or install it from a computer:

```sh
remagic install paperterm
```

The app is installed at `/home/root/xovi/exthome/appload/paperterm/`. Open it
from AppLoad. Run `exit` or use AppLoad's top-center close gesture to leave.

## Building

Install an aarch64 GNU cross-toolchain, then build and stage the AppLoad bundle:

```sh
cargo build --release --target aarch64-unknown-linux-gnu
./make-bundle.sh
```

The device uses glibc 2.39. The staged app is written to `dist/paperterm/` and
can be installed locally with `remagic install ./dist/paperterm` (or copied
directly to `/home/root/xovi/exthome/appload/paperterm/` when using Vellum).

## Fast Monochrome & Direct Takeover Mode

PaperTerm defaults to strict 1-bit monochrome (`0x0000` / `0xFFFF`, `NO_COLOR=1`)
with disjoint dirty-rectangle updates, shadow cell diffing, PTY burst coalescing,
and non-flashing OSK taps for responsive terminal editors (`vim`, `neovim`, `nano`).

For maximum responsiveness (bypassing `xochitl` / `qtfb` compositing completely),
PaperTerm also includes a zero-SDK direct `libqsgepaper.so` / `quill` takeover
backend with per-update hardware waveform control and raw `evdev` input (Type
Folio / USB keyboards, touch, pen, and power button):

```sh
# Test takeover mode directly over SSH (stops xochitl, always restores it on exit):
/home/root/xovi/exthome/appload/paperterm/paperterm-takeover.sh

# Or build an AppLoad bundle that launches takeover mode directly:
./make-bundle.sh --takeover
```

Exit takeover mode via `exit` / `Ctrl+D`, `Ctrl+Shift+Q`, **5-finger tap**, or
the **power button**. Trigger an instant full refresh with `Ctrl+Shift+L`, `F5`,
or the OSK `rfsh` key.

### Environment Knobs

Optional overrides can be set in `external.manifest.json` or (in takeover mode)
`/home/root/xovi/exthome/appload/paperterm/paperterm.env`:

- `PAPERTERM_REFRESH_MODE=ufast|fast` (`qtfb` mode; default `ufast`)
- `PAPERTERM_FAST_MODE` / `PAPERTERM_CLEAN_MODE` / `PAPERTERM_FULL_MODE` (direct waveform modes; defaults `2` / `4` / `4` on OS 3.28+, `0` / `3` / `4` on OS 3.26–3.27)
- `PAPERTERM_DEGHOST_MS` (direct mode idle clean pass delay; default `1200`, `0` disables)
- `PAPERTERM_COLOR=0|1` (default `0`, strict 1-bit B&W)
- `PAPERTERM_CURSOR=block|underline|bar` (default `block`)
- `PAPERTERM_OSK=1|0` (default `1`; set `0` with a physical keyboard)
- `PAPERTERM_OSK_FLASH=0|1` (default `0`)
- `PAPERTERM_COALESCE_MS` (default `4`) / `PAPERTERM_MIN_FRAME_MS` (default `25` direct / `50` `qtfb`)
- `PAPERTERM_FONT=12x24|16x32|32x64` (default `16x32`)

---

## The remagic family

Part of **[remagic](https://github.com/maximerivest/remagic)** — tools to make your
reMarkable Paper Pro magical:

- **[remagic](https://github.com/maximerivest/remagic)** — one-command installer:
  developer mode → AppLoad → your apps.
- **[riddle](https://github.com/maximerivest/riddle)** — an enchanted diary that
  writes back.
- **paperterm** — this terminal emulator.
- **[quill](https://github.com/maximerivest/quill)** — the takeover display host for
  instant-ink apps.
