# gpui-pre-windows 0.3.12, patched for Komando

This is gpui-pre-windows 0.3.12 from crates.io (Zed's `gpui_windows` at `d2a4fb6`), used
through `[patch.crates-io]` in Komando's `Cargo.toml`. `komando.patch` holds the changes as a
diff against the published crate. Each change is marked `Komando:` in the source.

The first three are about how the window behaves while Windows moves, resizes, minimizes or
hides it. The next two make startup shorter. None changes what a frame looks like. The sixth
keeps copied secrets out of Clipboard History. The seventh stops resizing from reallocating
GPU memory at every step. The eighth builds the first frame while the GPU driver loads. The
ninth and tenth leave out work and memory the first frame doesn't need. The eleventh keeps the
window transparent after a graphics device is lost.

## 1. A hidden or minimized window isn't invalidated every vblank

The vsync thread (`begin_vsync_thread` in `platform.rs`) called
`RedrawWindow(RDW_INVALIDATE)` on every window after each vblank, including hidden and
minimized ones. Those windows draw nothing (the frame callback is parked while minimized), but
each `WM_PAINT` still went through `DefWindowProc`, at display rate.
[zed-industries/zed#66221](https://github.com/zed-industries/zed/issues/66221) measured ~3% of a
core for a minimized window, and ~0.7% with this change. Komando hides into the tray by default,
so this was the cost of every hour it sat there.

Now the loop skips a window that is hidden or iconic. Nothing is lost on the way back:

- Showing it sends `WM_SHOWWINDOW`, which already draws.
- Restoring it sends `WM_SIZE`, and the window class has `CS_HREDRAW | CS_VREDRAW`, so the
  whole window is invalidated. The next vblank invalidates it too.

## 2. Dragging the window doesn't redraw it

GPUI answers every `WM_MOVE` with `Window::bounds_changed`, which calls `refresh()`: a full
layout and paint of every view, bypassing view caches, for each step of a drag, though nothing
in the window changed. [Cyenoch/solid-gpui#2](https://github.com/Cyenoch/solid-gpui/issues/2)
measured ~4 ms of CPU per `WM_MOVE` for an application tree, and that work runs on the thread
that is also running the drag.

Between `WM_ENTERSIZEMOVE` and `WM_EXITSIZEMOVE`, `handle_move_msg` now records that the window
moved and reports it once when the loop ends. Outside the loop (Win+arrow keys, a program
calling `SetWindowPos`), moves are reported as before. Nothing else depends on the per-step
report:

- Crossing onto another monitor still goes through `set_display` at once, and a DPI change
  through `WM_DPICHANGED`.
- `Window::bounds()` reads the window's position live, and `state.origin` is still updated
  on every `WM_MOVE`.
- When a window moves under a still cursor, Windows sends a synthetic `WM_MOUSEMOVE`, which
  updates the pointer position.

Komando and gpui-component don't observe window bounds.

## 3. Resizing by an edge presents each new size right away

GPUI resizes the swap chain on `WM_SIZE` and draws on the next `WM_PAINT` or on the move/size
loop's timer. Windows delivers both only when no other input is waiting. While an edge is being
dragged, the mouse keeps input waiting, so DWM shows the old frame stretched to the new size
(DirectComposition swap chains use `DXGI_SCALING_STRETCH`) and the content trails the edge.
Microsoft's advice is to render a complete frame right after `ResizeBuffers`
([Q&A](https://learn.microsoft.com/en-us/answers/a/12751382)).

Inside the move/size loop, `handle_size_msg` now draws and presents straight after resizing.
The loop runs from `DefWindowProc`, outside any GPUI update, so the draw can borrow the app.
The draw guard still defers a draw that would nest. Windows coalesces mouse moves, so a slow
frame means fewer resize steps, not a backlog. The loop's timer still runs; after a resize
frame it finds the window clean and does nothing.

Outside the loop (maximize, Snap, restore) `WM_SIZE` is followed straight away by the
`WM_PAINT` that `CS_HREDRAW | CS_VREDRAW` causes, so the patch leaves it alone.

That draw asks for `require_presentation` (`draw_window_presenting`). Without it GPUI's frame
pacing applies: with Windows' Energy Saver on (GPUI's low power mode) or an inactive window,
it draws at most every 33 ms and skips a request inside that interval. A skipped resize step
left the stretched frame up until a later step or the loop's timer drew. Only the resize
draw bypasses pacing; `WM_PAINT` and the timer keep it.

The loop's timer used to run every queued GPUI task before drawing. Busy terminals can keep
that queue full, and the edge stood still until it was empty. It now stops after 4 ms
(`SIZE_MOVE_TASK_BUDGET`), draws, and returns to Windows; what is left runs on the next tick
or from the platform window's wake-up message, which is still pending while tasks remain.
`run_foreground_task` already had a 10 ms budget for the same reason.

[zed-industries/zed#65729](https://github.com/zed-industries/zed/pull/65729), which is open,
goes further: it draws on `WM_SIZING`, before the window takes the new size. Revisit this
change if that PR is merged.

## 4. The DirectX devices are created while the app starts

Creating the Direct3D 11 device loads and initializes the GPU driver: about 120 ms on an
RTX 5070 Ti, the longest step of startup. GPUI created it on the main thread in `run`, after
DirectWrite, and only then let the app finish launching, so nothing else could happen meanwhile.
A second device costs about as much as the first, so creating a throwaway device earlier (what
Komando used to do) only pre-paid part of it.

`WindowsPlatform::new` now starts `DirectXDevices::new` on a thread of its own before anything
else. `connect_initially` decides between windowed and headless as before, but leaves the
devices for the first window: its first draw collects them (`PendingGpu::ensure_attached`,
see 8), and starts vsync then. Until that moment the main thread sets up DirectWrite and the platform window, and
the app runs its launch callback: Komando registers its fonts and reads its settings, Hosts and
Highlight Rules there. Measured with Komando's startup trace, its first frame came 62 ms sooner
(237 → 175 ms, median of 10 warm launches).

- The device can be used from any thread; only its immediate context is single-threaded, and
  after the hand-over only the main thread uses it.
- Starting headless, or switching to headless before the first window, drops the thread's
  devices. A later switch to windowed creates new ones, as before.
- If DirectX can't be initialized, the app still stops with `failed to initialize DirectX`, now
  when its first window opens.

## 5. The system font collection isn't refreshed at startup

`DirectWriteTextSystem::new` asked for the system font collection with `checkForUpdates` set,
which makes DirectWrite check for font changes before answering: about 50 ms, on the main
thread. Without it, DirectWrite answers from the font cache service, which follows font
installs on its own. A font lookup that misses still fetches the collection again with the
check (`select_and_cache_font`), so a font installed moments before Komando started is found
when it's used. It can be missing from the font list in Settings until Komando restarts.
[zed-industries/zed#66001](https://github.com/zed-industries/zed/pull/66001) made the same
change upstream.

## 6. Copied secrets stay out of Clipboard History

Komando's Vault copies a password or key for 30 seconds and then takes it off the clipboard.
Clipboard History (Win+V) and cloud clipboard sync keep their own copy, which that doesn't
reach. Text written with the metadata `komando:secret` (`write_string` in `clipboard.rs`) is
also given the formats Windows reads for this: `CanIncludeInClipboardHistory` and
`CanUploadToCloudClipboard` set to 0, and `ExcludeClipboardContentFromMonitorProcessing`
([clipboard formats](https://learn.microsoft.com/en-us/windows/win32/dataxchg/clipboard-formats#cloud-clipboard-and-clipboard-history-formats)).
They are written while the clipboard is still open, with the text.

## 7. Path textures are made on demand and survive resizing

Paths (Komando draws box-drawing glyphs and spinners with them) are rasterized into a 4x
multisampled texture, resolved into a second texture, then copied to the window. Both were
the window's exact size and were recreated with every `ResizeBuffers`: at 3840x2160 about
158 MB allocated and freed per resize step, whether the frame drew a path or not.

`DirectXResources` now holds them as `Option<PathTargets>`. They are created when a frame
first draws a path, rounded up to whole multiples of 256 pixels, and kept by `resize` while
the window still fits and they aren't more than a step too large. Paths are still rasterized
with the window's viewport, so each lands on the same pixels as before, and
`path_sprite_fragment` reads the texel under its pixel with `Load` rather than sampling at
window-relative coordinates (identical at pixel centers, and independent of the texture's
size). Zed replaced the intermediate textures altogether in
[zed-industries/zed#66809](https://github.com/zed-industries/zed/pull/66809), with a new
path renderer; drop this change if that is picked up.

## 8. The first frame is built while the GPU driver loads

With 4, `open_window` still waited for the device thread before creating the window, so the
window, the workspace, layout and the first frame's glyphs all came after the driver had
loaded. Now the first window opens without a renderer and waits only when it first draws:

- `DirectXAtlas::new_pending` allocates tiles and keeps their pixels in memory until
  `attach_devices` creates the textures and uploads them, so glyphs and icons are rasterized
  for the first frame before the device exists.
- The window is placed hidden and shown right after its first frame is presented
  (`PendingShow`), so it never appears empty. `zoom` and `toggle_fullscreen` before then are
  applied when it's shown. `visibility` reports it visible meanwhile, so GPUI draws it.
- The swap chain is created at the window's real size instead of 1x1 and resized at once.
- OLE drag-and-drop and Direct Manipulation are registered in a task after the window opens;
  the drag-drop helper is created on the first drag. The AccessKit adapter (UI Automation) is
  created on the first `WM_GETOBJECT` asking for it, not when the window opens.
- The system appearance is read from the registry (`AppsUseLightTheme`), falling back to
  WinRT `UISettings` with High Contrast on.
- The device is created with `D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS`
  (GPUI draws from one thread), the adapter name is only read when it will be logged, and the
  pipelines share one blend state.

Komando's `build.rs` also delay-loads DLLs that startup doesn't use. Measured with Komando's
startup trace on an RTX 5070 Ti, the first frame came 30 ms sooner (194 → 164 ms, median of 10
warm launches), and the window appears already drawn.

## 9. Pipelines are made when a frame first draws with them

The renderer created all eight pipelines before the first frame, and the driver may compile a
shader when it's created. NVIDIA's keeps the result per executable, so the first start after an
update paid for all of them. Each is now a `LazyPipeline`, made by the first `update_buffer` that
has something to draw. Together with 10 and Komando compiling its Highlight Rules after the first
frame, pinned to one CPU of a Ryzen 7 9800X3D (medians of 7, development builds, until the window
is visible): 292 → 221 ms with no shaders cached, 210 → 193 ms with them.

## 10. Bundled fonts aren't copied

`CreateInMemoryFontFileReference` copies the font unless it's given an owner for the memory.
Fonts passed as `Cow::Borrowed` are `'static`, so `add_fonts` names the factory as the owner and
DirectWrite reads them where they are, in the executable.

## 11. A window stays transparent when recovering from a lost device takes two attempts

`handle_device_lost` retries up to five times, as creating things fails for a moment while a driver
resets. Each attempt asked whether the window uses DirectComposition by looking at
`direct_composition`, which the attempt before had already taken: the second one went on without
composition, with an opaque swap chain, and Mica was gone until Komando restarted. It is now asked
once, before the first attempt. Not tested: it takes a driver reset with a failing first attempt.

## Checking it

These changes only build on Windows. The crate and the Komando library type-check for
`x86_64-pc-windows-msvc`. Window behavior needs a Windows machine:

- **Tray:** with minimize-to-tray on, minimize, then watch Komando's CPU in Task Manager. It
  should stay near zero instead of a steady few percent. Restore from the tray icon; the window
  should show current terminal output at once.
- **Drag:** drag the window around with a busy terminal and the minimap open. The drag should
  stay smooth, and Komando's CPU shouldn't climb. Drag onto a monitor with another scale; the
  window should redraw at that scale.
- **Resize:** drag the right or bottom edge quickly. The content should follow the edge
  instead of stretching and catching up. Drag the left or top edge, and drag across monitors.
- **Energy Saver:** turn on Energy Saver (or unplug a laptop with battery saver on) and drag
  the right edge quickly. The content should follow the edge as smoothly as with it off.
- **Paths:** with `htop` or another program drawing box characters, and a spinner (an SFTP
  transfer), resize in small and large steps, then shrink. Lines and corners should stay
  where they were, right up to the window's right and bottom edges.
- **Snap:** Win+arrows, dragging to a corner, and maximize/restore should each draw the new
  size straight away.
- **Clipboard:** with Clipboard History on, copy a password from the Vault page, then press
  Win+V. It should not be listed, while text copied from a terminal is.
- **Startup:** run with `KOMANDO_STARTUP_TRACE=1` and `KOMANDO_LOG=info` and read the log
  (`docs/development.md`, Profiling). `window opened` should come well before
  `first frame drawn`, and `highlights compiled` after it. The window should appear with its content
  drawn, maximized or full screen if it was closed that way. Drag a file onto a terminal and
  check Narrator still reads the window.

To update gpui: copy the new gpui-pre-windows release here and apply `komando.patch`, fixing
anything that conflicts, or drop changes upstream has made unnecessary. Then regenerate the
patch with `diff -ruN` against the published crate.
