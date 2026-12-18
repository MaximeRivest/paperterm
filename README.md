# paperterm

A terminal emulator for the reMarkable Paper Pro with **fast monochrome partial e-ink updates**.

PaperTerm ships in **two versions** that can be installed side by side in AppLoad so you can choose at launch time:

- **PaperTerm** (`dist/paperterm/`) — runs inside `xochitl` via `qtfb`. Best for quick access alongside notebooks, instant switching, normal sleep/frontlight/Wi-Fi management, and OS-update stability.
- **PaperTerm (fastest)** (`dist/paperterm-fastest/`) — direct takeover mode: temporarily stops `xochitl` to drive `libqsgepaper` directly (`mode = 2` fast monochrome) with raw `evdev` input (Type Folio / USB keyboards, touch, pen, power button). Best for responsive terminal editors (`vim`, `neovim`, `nano`); always restores `xochitl` on exit.

Built on `alacritty_terminal` (alacritty's headless core: VTE parsing, PTY, grid,
damage tracking) with a strict 1-bit monochrome PSF2 renderer, shadow cell
diffing, disjoint dirty-rectangle tracking, and PTY burst coalescing.

## Architecture

```
 shell (bash/ash)
   │ pty
   ▼
 alacritty_terminal::Term        ← full xterm/VTE state machine + damage tracking
   │ changed cells only (shadow cache)
   ▼
 renderer (embedded PSF2 bitmap font, strict 1-bit B&W, disjoint dirty rects)
   ├── PaperTerm            → qtfb shm (/tmp/qtfb.sock, UFAST) → xochitl → e-ink panel
   └── PaperTerm (fastest)  → libqsgepaper EPFramebuffer (mode 2) + raw evdev → e-ink panel
```

Input (touch / on-screen keyboard / physical keyboards) arrives over `qtfb` in
**PaperTerm** or directly from `/dev/input/event*` in **PaperTerm (fastest)**;
the OSK is drawn in our framebuffer with minimal partial updates so typing never
flashes the screen.

## Install

PaperTerm requires a reMarkable Paper Pro with AppLoad installed (via
[remagic](https://github.com/maximerivest/remagic) or [Vellum](https://vellum.delivery)).

- **What to install:** install **both** `dist/paperterm/` (**PaperTerm**) and
  `dist/paperterm-fastest/` (**PaperTerm (fastest)**) to choose at launch time,
  or copy only the one you prefer into `/home/root/xovi/exthome/appload/`:

```sh
scp -r dist/paperterm dist/paperterm-fastest root@10.11.99.1:/home/root/xovi/exthome/appload/
ssh root@10.11.99.1 'systemctl restart xochitl'
```

- Or install the standard `qtfb` version via the remagic Store / CLI:

```sh
remagic install paperterm
```

Open **PaperTerm** or **PaperTerm (fastest)** from AppLoad. To leave:
- **PaperTerm:** run `exit` or use AppLoad's top-center close gesture.
- **PaperTerm (fastest):** run `exit` / `Ctrl+D`, press `Ctrl+Shift+Q`, tap with **5 fingers**, or press the **power button** (`xochitl` restarts automatically).

## Building

Install an aarch64 GNU cross-toolchain, then build and stage both AppLoad bundles:

```sh
cargo build --release --target aarch64-unknown-linux-gnu
./make-bundle.sh
```

The device uses glibc 2.39. `./make-bundle.sh` always stages **both** AppLoad
bundles side by side so you can choose at launch time:

- `dist/paperterm/` — **PaperTerm** (runs inside `xochitl` via `qtfb`)
- `dist/paperterm-fastest/` — **PaperTerm (fastest)** (stops `xochitl`, direct `libqsgepaper` mode 2 + raw `evdev`)

Copy both (or either one) to your tablet's AppLoad directory:

```sh
scp -r dist/paperterm dist/paperterm-fastest root@10.11.99.1:/home/root/xovi/exthome/appload/
ssh root@10.11.99.1 'systemctl restart xochitl'
```

## Fast Monochrome & Direct Takeover Mode

PaperTerm defaults to strict 1-bit monochrome (`0x0000` / `0xFFFF`, `NO_COLOR=1`)
with disjoint dirty-rectangle updates, shadow cell diffing, PTY burst coalescing,
and non-flashing OSK taps for responsive terminal editors (`vim`, `neovim`, `nano`).

For maximum responsiveness (bypassing `xochitl` / `qtfb` compositing completely),
launch **PaperTerm (fastest)** from AppLoad—or run its takeover script over SSH:

```sh
/home/root/xovi/exthome/appload/paperterm-fastest/paperterm-takeover.sh
```

Exit takeover mode via `exit` / `Ctrl+D`, `Ctrl+Shift+Q`, **5-finger tap**, or
the **power button**. Trigger an instant full refresh with `Ctrl+Shift+L`, `F5`,
or the OSK `rfsh` key.

### Environment Knobs

Optional overrides can be set in `external.manifest.json` or (in takeover mode)
`/home/root/xovi/exthome/appload/paperterm-fastest/paperterm.env`:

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
