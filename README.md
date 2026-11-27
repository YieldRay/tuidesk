# tuidesk

A persistent terminal desktop in the spirit of [tuios](https://github.com/Gaurav-Gosain/tuios) — a cross-platform TUI window manager for **macOS, Linux, and Windows**, written in Rust. Each window hosts a real PTY inside a mouse-first desktop with floating and tiled windows, virtual spaces, a bottom dock, and background sessions that survive detaching.

## Installation

Install the latest prebuilt binary into `~/.local/bin`:

```bash
curl -fsSL https://raw.githubusercontent.com/YieldRay/tuidesk/main/install.sh | sh
```

Install the latest rolling snapshot from `main` (or a specific release tag):

```bash
curl -fsSL https://raw.githubusercontent.com/YieldRay/tuidesk/main/install.sh | sh -s -- --snapshot
curl -fsSL https://raw.githubusercontent.com/YieldRay/tuidesk/main/install.sh | sh -s -- v0.1.0
```

Or install from source with Cargo:

```bash
cargo install --git https://github.com/YieldRay/tuidesk
```

Or from a local checkout:

```bash
cargo install --path .
# or run directly:
cargo run --release
```

## Quick Start

```bash
# Start or reattach to the default session
tuidesk

# Start or reattach to a named session
tuidesk attach work

# List all running sessions
tuidesk sessions

# Inspect spaces and windows in a session (does not start a daemon)
tuidesk list
tuidesk list work

# Stop a session daemon and terminate its windows (-y / --yes skips confirmation)
tuidesk kill
tuidesk kill work -y
```

The first launch opens a desktop with a single terminal window and a dock along the bottom. A background daemon owns every PTY, space, and layout, so detaching leaves your shells and running jobs alive.

### First Minute

- **New window:** press `n` on the desktop, double-click empty desktop space, or pick a shell from the `≡` dock menu.
- **Move, snap & maximize:** drag a title bar to move; drag to the left/right edge (half) or any corner (quarter) with a live dashed preview; double-click to maximize; dragging a maximized or snapped window away restores its pre-snap size under the cursor.
- **Resize:** drag any border or corner — edges highlight on hover, flush borders between adjacent tiled windows resize together, the PTY resizes live, and a centered `cols×rows` badge shows the inner size.
- **Tile & arrange:** right-click a title bar or dock pill for `Tile left` / `Tile right` / `Tile top` / `Tile bottom`, or open the `≡` menu for `Tile master + stack`, `Tile grid`, and `Cascade`.
- **Scrollback:** scroll inside any window to view history; click the bottom-right `↑ N/M` badge (or type) to jump back to live output.
- **Menu & detach:** click the `≡` dock button (or right-click empty desktop space), press `m` / `Alt+Space` on the desktop, or use `Ctrl+B m` / `Ctrl+B d` inside a focused window.

## Features

### Floating & Tiled Real Terminals

Every window hosts a real PTY inside a single-row rounded frame using standard Unicode glyphs (`┤ title ├`), requiring no Nerd Font.

- **Native terminal feel:** new windows inherit your current working directory, focused windows mirror application cursor shapes (`DECSCUSR` block / underline / bar), apps using `OSC 52` copy directly to your host clipboard, and dragging or double-clicking text inside a window selects and copies pane text without capturing window borders.
- **Platform-native window controls:**
  - **macOS / Linux:** red/yellow/green dots in a clean gap on the left (`● ● ●`) that dim neutrally when unfocused and reveal `⊗ ⊖ ⊕` across the group on hover; title sits on the right.
  - **Windows:** minimize `−`, maximize `□` (`❐` when maximized), and close `✕` in a clean gap on the right, inverting on hover (red on close); title sits on the left.
- **Live drag & resize feedback:** active drag/resize highlights the window frame, hover highlights draggable borders/corners, dragging to a desktop edge or corner shows a dashed snap preview, shared borders between flush tiled windows resize together, and resizing shows a live `cols×rows` inner-grid overlay.
- **Smart layouts:** snap windows to halves or quarters (preserved across terminal resizes and restored on drag-away), arrange visible windows into **Master + Stack** (focused window primary on the left, others stacked on the right) or an **aspect-aware grid**, or cascade them.

### Mouse-First Desktop

- Left-click to focus and raise; drag title bars to move; drag edges/corners to resize.
- Drag or double-click text inside a shell window to select and copy it to the host clipboard via OSC 52.
- Scroll inside a window to browse up to 2,000 lines of scrollback, with a clickable `↑ N/M` badge on the bottom-right border to return to live output.
- Mouse-aware apps (`vim`, `htop`, `tmux`) receive translated SGR, UTF-8, or X10 mouse events; hover motion is forwarded only when the app requests any-event tracking (`DECSET 1003`).
- Right-click empty desktop space, a window title bar, a dock window pill, or a space chip for context menus (right-clicking a new target switches menus in one click).
- Middle-click a dock window pill or space chip to close it (with the same safety confirmations as clicking close).

### Virtual Spaces & Notifications

A session holds any number of virtual desktops, each with its own windows, stacking order, focus, and minimized state. Processes keep running while their space is hidden.

- Click a space chip on the dock to switch, or click `+` to create a space. Right-click a chip for `Switch to this space`, `Rename…`, `Move focused window here`, and `Close space`.
- Space chips and window pills show `◆` while a foreground job is active, and `•` when an unfocused or off-space window rings the terminal bell or finishes a background job (cleared automatically on focus).
- Switching spaces restores per-space focus and fits windows to the current terminal dimensions.

### Bottom Dock & Scrollable Menus

- Dock groups (the `≡` menu button, space chips, and active-space window pills) are separated by subtle `│` dividers, with a right-aligned `[session]` badge for named sessions when space permits.
- Hovering the icon-only dock buttons (`≡`, `+`, and `+N`) shows their labels, and hovering a clipped dock pill, space chip, or window title reveals the full text in a tooltip after a short dwell; it prefers the space above the element and falls back below when the top edge is too close.
- On narrow screens or with many spaces/windows, overflowing spaces and windows each collapse into a `+N` pill that opens a scrollable picker showing active/focused (`●`), hidden (`○`), busy (`◆`), and alert (`•`) states (while keeping the active space visible on the dock).
- All menus scroll vertically on compact terminals (`▲`/`▼` indicators on the border) via mouse wheel or keyboard navigation.
- The `≡` menu discovers available shells automatically (`$SHELL`, `/etc/shells`, PowerShell, `cmd.exe`, WSL).

### Safe Window Lifecycle

- Closing an idle shell closes immediately; closing a window with an active foreground job (`vim`, pagers, builds) prompts to confirm (`Cancel` / `Close Anyway`).
- Clean exits (`exit`, `Ctrl+D`, exit code `0`) close their window automatically.
- Non-zero exits stay open with an `[exit N]` title suffix so error output remains readable; press `Enter`, `Esc`, or `q` (or click close) to dismiss.
- Closing a non-empty space or choosing `Quit and close all` (when windows are open) asks for confirmation with the affected counts.

### Persistent & Theme-Independent

- Detaching leaves the daemon and all child PTYs running; re-running `tuidesk` restores spaces, window geometry, minimized states, focus, and terminal buffers.
- No UI chrome paints opaque background colors — windows, menus, dialogs, and the dock inherit your terminal's own background and ANSI palette, working cleanly on both light and dark themes.

## Keyboard

### Focused Window & Prefix Shortcuts

Focused windows forward normal keys and pastes straight to their PTY. By default, a tmux-style prefix key (`Ctrl+B`, configurable via `--prefix` or `TUIDESK_PREFIX`) arms window and space chords inside a focused window, showing `^B …` in the dock while waiting for the next key.

- **Send literal prefix:** press the prefix key twice (e.g. `Ctrl+B Ctrl+B`) to send the raw control byte to the running application.
- **Toggle raw passthrough:** press `Ctrl+B P`, toggle **Window shortcuts** in the `≡` menu, or launch with `--prefix none` to pass every key directly to the focused window (`RAW` appears in the dock).

| Chord (after prefix) | Action |
| --- | --- |
| `Ctrl+B` (repeat) | Send literal prefix byte to the focused window |
| `c` | New terminal window |
| `x` | Close focused window (confirms when busy) |
| `z` | Toggle maximize / restore |
| `n` / `p` or `Tab` / `Shift+Tab` | Focus next / previous window in the active space |
| `←` / `→` / `↑` / `↓` | Snap focused window left / right / top / bottom |
| `t` / `g` | Tile master + stack / tile grid |
| `1` … `9`, `[` / `]` | Switch to space 1–9, previous / next space |
| `m` | Open the session menu |
| `f` | Focus desktop |
| `d` | Detach (leave daemon and windows running) |
| `P` | Toggle window shortcuts on / off (raw mode) |
| `?` | Show shortcuts help |
| `Esc` | Cancel armed prefix |

### Desktop Route

Active when no window is focused (click empty desktop space, press `Ctrl+B f`, pick `Focus desktop`, or minimize all windows). Desktop shortcuts are bare keys (no prefix needed), and an empty desktop displays a clickable shortcut card.

| Key | Action |
| --- | --- |
| `←` / `→` or `h` / `l` | Select a window pill |
| `Enter` | Focus or restore the selected window |
| `Delete` / `Backspace` | Close the selected window |
| `Tab` | Focus the most recent window in the active space |
| `n` | New terminal window |
| `1` … `9` | Switch to space 1–9 |
| `[` / `]` | Previous / next space |
| `m`, `Alt+Space` | Open the session menu |
| `?` | Show shortcuts help |
| `Esc` | Clear window selection |
| `q` | Detach (leave daemon and windows running) |

### Modal Routes

| Modal | Keys |
| --- | --- |
| **Menu** | `↑` / `↓` or `k` / `j` move, `PageUp` / `PageDown` scroll, `Home` / `End` jump, `Enter` activate, `Esc` dismiss |
| **Rename space** | First typed character or paste replaces the highlighted name; `←` / `→` keep text for editing, `Backspace` delete char, `Ctrl+W` delete word, `Ctrl+U` clear, `Enter` apply, `Esc` cancel |
| **Confirmation dialog** | `↑` / `↓`, `←` / `→`, or `Tab` switch choice, `Enter` confirm selection, `y` / `n` answer directly, `Esc` cancel |

## Nesting

`tuidesk` can run inside one of its own windows. Give the inner instance a separate session name so it runs its own daemon instead of attaching to the outer session:

```bash
tuidesk attach inner --prefix ctrl-a
```

Use a distinct `--prefix` (or `--prefix none` / `Ctrl+B P` raw mode), or press the outer prefix twice (`Ctrl+B Ctrl+B`) to forward it into the inner session or nested `tmux`.

## CLI Reference

```
tuidesk [OPTIONS] [COMMAND]

Commands:
  attach [SESSION]         Attach to or create a session [default: default]
  list [SESSION]           List active windows in a session [default: default]
  sessions                 List all active sessions
  kill [SESSION]           Stop a session daemon and terminate all its windows [default: default]
      -y, --yes            Skip the confirmation prompt

Options:
      --prefix <KEY>       Window shortcut prefix key (e.g. ctrl-b, ctrl-a, none)
                           [default: ctrl-b; env: TUIDESK_PREFIX]
  -h, --help               Print help
  -V, --version            Print version
```

Session sockets and locks live in a private per-user directory (`$XDG_RUNTIME_DIR/tuidesk` when available, otherwise `/tmp/tuidesk-<uid>` on Unix, or the local application data directory on Windows). Set `TUIDESK_STATE_DIR` to override this path.

## Releasing

Releases are managed with [`cargo-release`](https://github.com/crate-ci/cargo-release) so `Cargo.toml`, `Cargo.lock`, and the `vX.Y.Z` git tag stay in sync (crates.io publishing is disabled; pushing the tag triggers `.github/workflows/release.yml` to build and publish GitHub Release artifacts):

```bash
cargo install cargo-release

# Preview the release (dry-run by default)
cargo release patch

# Bump version, commit, tag vX.Y.Z, and push to trigger GitHub Releases
cargo release patch --execute   # or minor / major / 0.2.0
```
