# What this fork changes

This is a fork of [trycua/cua](https://github.com/trycua/cua). It changes only Cua Driver, and mostly its Windows part, for [Pi Agent Computer Use](https://github.com/alexshpunt/pi-agent-computer-use) and its command `desktop-axi`. All other code is the code of upstream.

- The branch `pi-computer-use` is upstream `main` with our changes. A daily sync keeps it current.
- [Maintain the fork](docs/FORK.md) tells how the sync works and how to repair it.
- [Our changes since Cua Driver 0.73.6](docs/fork/changes-since-0.73.md) lists each earlier change and what happened to it.

## Changes for all systems

The code is in `libs/cua-driver/rust/crates/cua-driver-core/src/fork`.

| Change | How to turn it on |
| --- | --- |
| Three presses of the physical Escape key in one second stop all input of the driver. Each later action fails with the code `human_stop`. | `CUA_ESCAPE_STOP=1` |
| Drivers of different agents do their foreground actions one after the other. | `CUA_SHARED_INPUT_LOCK=1` |
| An agent claims a window, and the drivers of other agents refuse to change it: `claim_window`, `release_window`. | Always on |
| Timed keys, buttons, moves, wheel turns and pen strokes in one call: `input_timeline`. | Always on |

## Changes for Windows

The code is in files of its own in `libs/cua-driver/rust/crates/platform-windows/src`.

| Change | Files |
| --- | --- |
| After an action in front, the window of the person comes back to the front (`CUA_FOCUS_RETURN=1`). | `focus_return.rs`, `human_input.rs` |
| A list of the agents on the desktop, a cursor for each of them and marks at the place of each action (`CUA_DESKTOP_ACTIVITY=1`). | `activity` |
| Clicks that Windows Forms and combo boxes understand, and a fast read of short lists. | `uia/told_click.rs`, `uia/small_control.rs`, `win32/combo.rs` |
| Keys and clicks with Ctrl, Shift or Alt in a background window, and refusals where a program drops posted input. | `input/key_state.rs`, `input/route_matrix.rs` |
| All elements of a window in the tree, not only those with an action. | `uia/full_tree.rs`, `msaa.rs` |
| The tray, the taskbar and native menus. | `win32/special.rs` |
| A window of another program inside the target counts as a part of it. | `win32/embedded.rs` |
| Minimize, maximize, restore and a picture of a minimized window. | `os/window_state.rs`, `minimized_peek.rs` |
| Foreground keys and text in a classic console window, such as PowerShell. | `input/console.rs` |
| A real pointer move with `hover` and a wheel turn at a point with `scroll`. | `os/hover.rs`, `os/scroll.rs` |

`CUA_DRIVER_ALLOW_DEBUGGING_LAUNCH=1` permits the start of a browser with a debugging port.

## Rules for a change

- Put new code into a file of the fork. Keep the hooks in files of upstream few and small, because each of them can conflict with the next merge.
- Offer the repair of a general fault to upstream as a pull request. Remove it here when upstream has it.
