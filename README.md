# tuidesk

A terminal desktop in the spirit of [tuios](https://github.com/Gaurav-Gosain/tuios) — a TUI window manager for **macOS, Linux, and Windows**, written in Rust. Each window hosts a real PTY inside a mouse-friendly desktop with floating windows, a bottom dock, and sessions that keep running after the UI detaches.

## Installation

Install from GitHub:

```bash
cargo install --git https://github.com/YieldRay/tuidesk
```

Or from a local checkout:

```bash
cargo install --path .
# or just run it:
cargo run --release
```

Prebuilt binaries for Linux, macOS, and Windows are published to the rolling `v0.0.0` snapshot release by CI.

## Quick Start

```bash
# Start (or resume) the default session
tuidesk

# Start a named session
tuidesk --session work
```

The first launch opens a desktop with a single terminal window and a dock along the bottom. Everything you do — windows, spaces, layouts — is held by a background daemon, so you can detach and come back to exactly where you left off.

```bash
# List spaces and windows without opening the TUI
tuidesk list

# Stop the session daemon and terminate all of its windows
# (asks for confirmation on a terminal; --yes skips the prompt)
tuidesk kill
```

### Your first minute

- **New window:** press `n` on the desktop, or double-click empty desktop space.
- **Move a window:** drag its title bar. Double-click the title bar to maximize / restore.
- **Resize:** drag any border or corner — the PTY resizes live as you drag.
- **Focus:** click a window, or click its pill in the dock.
- **Menu:** click `≡ Menu`, or press `m` / `Ctrl+B` / `Alt+Space` on the desktop.
- **Detach:** press `q` on the desktop to leave everything running and return to your shell.

## Features

### Floating windows, real terminals

Every window hosts a real PTY. Window chrome is a single rounded border row holding the controls and a title capsule; the terminal grid starts on the next row.

- **macOS / Linux:** red/yellow/green circles on the left (close, minimize, maximize). Hovering swaps them for `⊗`, `⊖`, `⊕`. The title sits at the right of the border.
- **Windows:** controls on the right in Windows order — minimize `-`, maximize `□` (`❐` when maximized), close `✕` — inverting on hover. The title sits at the left.

### Mouse-first desktop

- Click to focus and raise a window.
- Drag the title bar to move; drag borders/corners to resize.
- Scroll inside a window to browse its scrollback — or, for mouse-aware apps (`vim`, `htop`), events are forwarded to the pane. Hover motion is forwarded only when the child enabled any-event tracking (`DECSET 1003`).
- Right-click empty desktop space (or a dock pill) for context menus.

### Multiple spaces

A session holds any number of virtual desktops, each with its own windows, stacking, focus, and minimized set. Processes keep running while their space is hidden.

- The dock shows a chip per space plus a `+` to create one. Click to switch; right-click a chip for `Switch`, `Rename…`, `Move focused window here`, and `Close space`.
- A chip shows `◆` when a window on that space has a foreground job, and renders dim when the space is empty.
- Switching spaces remembers each space's focus and re-fits its PTYs to the current terminal size.

### Bottom dock

- `≡ Menu` opens operations: spawn any discovered shell (`$SHELL`, `/etc/shells`, PowerShell/cmd/WSL), show/hide all windows, detach, or quit the session.
- Window pills behave like dock icons: left-click focuses (or hides a focused window), right-click opens Focus / Hide / Maximize / Move to space / Close. Only the active space's windows appear.

### Safe window lifecycle

- Closing an idle shell's window closes it immediately.
- Closing a window with a foreground process (`vim`, a pager, a long command) asks first: `Cancel` or `Close Anyway` (`Esc` cancels, `y` confirms).
- When a shell exits on its own (`exit`, Ctrl+D), its window closes automatically.
- Closing a space follows the same rule, and `Quit and close all` always confirms, reporting how many spaces and windows will be terminated.
- The dock marks windows running a foreground job with `◆`.

### Persistent sessions

Closing or detaching the TUI leaves the daemon and every PTY child alive. Re-running `tuidesk` reattaches and restores all spaces, window positions, sizes, minimized states, per-space focus, and terminal screen buffers.

### Theme independent

No UI surface paints a background colour. Windows, menus, dialogs, and the dock use your terminal's own background, and selection/focus states use reverse video, bold, dim, and your palette's ANSI colours — so light and dark themes both look right.

## Keyboard

A **focused window owns the keyboard** — every keystroke is encoded for its terminal.

**Desktop** (click empty space, choose `Focus desktop`, or minimize every window):

| Key | Action |
| --- | --- |
| `←` / `→` (or `h` / `l`) | Select a window pill |
| `Enter` | Focus or restore the selection |
| `Delete` | Close the selection |
| `n` | New terminal window |
| `1` … `9` | Switch to that space |
| `[` / `]` | Previous / next space |
| `m`, `Ctrl+B`, `Alt+Space` | Open the session menu |
| `Tab` | Focus the most recent window |
| `Esc` | Clear the selection |
| `q` | Detach, leaving processes alive |

**Modal states:**

- **Menu:** `↑` / `↓` move, `Enter` activates, `Esc` dismisses.
- **Close confirmation:** `↑` / `↓` or `Tab` choose, `Enter` activates, `Esc` cancels, `y` / `n` answer directly.

An empty desktop shows a clickable reference card of the shortcuts that currently apply.

## Nesting

`tuidesk` runs fine inside one of its own windows — rendering, mouse events, and keystrokes all pass through the layers. Give the inner instance its own session, otherwise it connects to the outer daemon and both views show the same windows:

```bash
tuidesk --session inner
```

`Ctrl+B` is delivered to the focused pane, so a nested `tuidesk` receives it as its own prefix. If the outer menu is open, `Ctrl+B` closes it and forwards the prefix.

## CLI Reference

```
tuidesk [OPTIONS] [COMMAND]

Options:
  -s, --session <NAME>   Session to attach to or create [default: default]
  -h, --help             Print help
  -V, --version          Print version

Commands:
  list                   List active windows in the session
  kill                   Stop the session daemon and terminate its windows
      --yes              Skip the kill confirmation prompt
```

State lives in a private per-user directory (`$XDG_RUNTIME_DIR/tuidesk` when available, otherwise `/tmp/tuidesk-<uid>` on Unix). Override it with the `TUIDESK_STATE_DIR` environment variable.
