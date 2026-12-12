# Control ScreenCraft from an MCP client

Open ScreenCraft, choose the capture mode (Display, Window, Area or Camera) and inputs, then select
**Allow agent recording** next to **Record**. The same checkbox is available in the editor's
**Settings**. The permission is off on a new installation and your choice is saved across restarts. Enabling it lets processes
running as your user control the recorder in the same desktop session on Windows, or via
your private local socket on macOS and Linux.

Configure your MCP client to launch the installed `screencraft-cli` executable with
the single argument `mcp`, using stdio. The two processes communicate locally. The
recording belongs to the desktop app and continues between calls and if the client exits.

## Windows

The per-user installer ships the CLI beside ScreenCraft. To register that installation
with Codex from PowerShell:

```powershell
codex mcp add screencraft -- (Join-Path $env:LOCALAPPDATA 'Programs\ScreenCraft\screencraft-cli.exe') mcp
```

For a source checkout, install the native build prerequisites in the [main README](../README.md#install)
and run from the repository root:

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\build-windows.ps1 -AppOnly
codex mcp add screencraft -- (Resolve-Path .\target\release\screencraft-cli.exe).Path mcp
Start-Process .\target\release\screencraft.exe
```

## macOS and Linux

The macOS bundle ships the CLI at `ScreenCraft.app/Contents/MacOS/screencraft-cli`.
Grant Screen Recording permission to ScreenCraft. On Linux, complete the desktop
portal's source selection if prompted. For a source checkout on either platform:

```sh
cargo build --locked --release -p screencraft --bin screencraft -p screencraft-cli --bin screencraft-cli
codex mcp add screencraft -- "$PWD/target/release/screencraft-cli" mcp
./target/release/screencraft
```

## Recording

The CLI asks the running desktop app which tools its local control protocol supports.
Apps that predate capability discovery expose the three recording tools. When the app
is closed or agent recording is disabled, those tools stay listed and explain how
to connect when called. An incompatible control protocol yields an empty tool list.
The CLI refreshes the list on request and sends an MCP list-change notification when
the available tools change, including when you open or restart ScreenCraft.

| Tool | Result |
| --- | --- |
| `list_displays()` | Lists available displays with `display_id`, `name`, `width`, `height` in physical pixels, and `is_primary`. |
| `set_capture_area(display_id, x, y, width, height)` | Selects Area mode while idle and returns the selected rectangle. The recorder previews it before capture. |
| `start_recording()` | Waits for the countdown and first captured frame, then returns `recording_id`. Repeated starts share the active session. |
| `get_recording_status()` | Returns `state`, `recording_id` and `duration_ms`. States are `idle`, `countdown`, `starting`, `recording` and `finishing`. |
| `stop_recording(recording_id)` | Waits for the project to be saved and returns its absolute `project_path` and the playable `screen_path` (`screen.mp4`). |

On Windows and macOS, call `list_displays()` and use a returned ID. For example, if
display `0` is at least 1380 × 800 pixels, call `set_capture_area` with
`{"display_id":0,"x":100,"y":80,"width":1280,"height":720}`, then call
`start_recording()` separately when ready. The origin is the top-left pixel of that
display, including on monitors to the left of the primary display or with different
DPI settings. List displays again after changing the monitor layout.

The entire rectangle must fit on one display and be at least 2 × 2 pixels.
An invalid request keeps the current selection. The rectangle selects source
pixels; the recorder's output resolution limit and the encoder's even dimensions
still apply to the saved video. On Linux, select the source in the desktop portal
when recording starts. The CLI lists the three recording tools there.

When an agent starts a recording, the ScreenCraft recorder bar expands for the
three-second countdown without requesting keyboard focus. It says that an agent
is using MCP and whether it will record the screen or the camera. Select **Cancel**
to cancel the pending start. After the first captured frame, the bar switches to a
panel with the MCP label, elapsed time and **Stop**. Select **Stop** to save.

The recorder requests an always-on-top window and keeps the bar in place until
saving finishes. ScreenCraft stops and saves if the controls no longer fit or the
desktop reports that the bar was minimized or fully covered. Window visibility reporting
depends on the desktop environment. Windows and macOS request exclusion of the
recorder window from screen capture. On Linux the bar can appear in a recording
of the entire display.

Clearing **Allow agent recording** on the panel or in the editor settings cancels a countdown or stops and saves an active
MCP recording. A recording started by the user keeps its original controls when
a client queries or joins it.

The recording has no preset duration. After a manual Stop the same ID retrieves the
saved paths for the lifetime of the app instance, including while a newer session is
running. Discarded and unknown IDs return an error. When access is off or the app is
closed, the CLI reports how to enable it.
