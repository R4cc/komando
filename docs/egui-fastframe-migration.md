# Komando migration to egui and FastFrame

Source review on December 7, 2026, against Komando develop at `a8fce61`,
[egui and eframe 0.38.0](https://github.com/emilk/egui/releases/tag/0.38.0),
and [FastFrame v0.20.0](https://github.com/crmne/fastframe/releases/tag/v0.20.0).

**A one- to two-week prototype is worth considering. Budget 14–24 engineer-weeks for a
production migration with current feature parity on Windows, Linux and macOS.** The most
promising measurable gain is cheaper remote-desktop frame uploads. FastFrame could also
reduce the amount of custom desktop integration Komando maintains. Keep GPUI for shipping
until the prototype shows a meaningful gain and holds up under the terminal and Windows
workloads below. The estimates are based on source review. No prototype or runtime
comparison has been run.

## What carries over

| Area | Work involved |
|---|---|
| Protocols and saved data | Reuse SSH, Telnet, serial, local shell, SFTP/FTP, IronRDP and VNC, and the patched Alacritty/VTE parser and grid. The Library, Settings, Vault, imports and updater can keep their formats and implementations. The existing session input sink and event proxy are a starting point for the new UI. |
| Workspace and ordinary controls | Port sidebar, session tabs, split panes, forms, Settings, Vault, menus, theme previews and keyboard navigation. Move state and work currently owned by GPUI entities, subscriptions, focus handles and async tasks into the new frontend while preserving session lifetimes and focus behavior. |
| Terminal | Port the custom visible-row painter and cache, cell hit-testing, scrollback and resize behavior, selection and rich copy, links, search, mouse modes, IME composition and key routing. Reuse Predictive Echo's prediction logic and draw its overlay over the grid with the same prompt and copy behavior. |
| Files and Remote Desktop | Reuse transfer and desktop backends. Port virtualized file rows, keyboard selection, dialogs and desktop file drops. For RDP/VNC, port the viewer, input capture, DPI mapping, resize, clipboard and detached windows. Use a reusable texture for picture updates. |
| Native behavior and packaging | Reconnect the Windows tray, single-instance activation, elevated shells, system key capture and private clipboard writes to the new window integration. Verify the app on Windows 11, Linux X11 and Wayland, and Apple Silicon macOS with the current deployment targets. Keep the existing installers, release signing and update flow. |

`src/ui` contains 77 Rust files and roughly 45,000 lines at the reviewed commit, including
tests and logic that can carry over. That count gives a sense of the surface area. The costly
seams are visible in the [Workspace](../src/ui/workspace.rs), [terminal input and
painting](../src/ui/terminal_view.rs), [File Browser](../src/ui/file_browser.rs), [desktop
viewer](../src/ui/desktop_view.rs) and [Windows GPUI patches](../vendor/gpui-pre-windows/KOMANDO.md).
The [session interface](../src/session/mod.rs), [desktop engines](../src/desktop/mod.rs),
[model](../src/model.rs) and [Vault](../src/vault.rs) have their own code and tests.

## Benefits and trade-offs

- **Simpler code for ordinary screens.** egui describes the UI and observes interactions
  during each pass. Settings and forms could use fewer entity handles and callbacks.
  Active redraws still have to lay out the UI, so keep the visible terminal rows and file
  listings bounded. eframe supports worker-triggered repaint requests and independent native
  deferred viewports. Wake the relevant window when a Session changes and measure the
  resulting repaint rate under load. [egui immediate mode](https://github.com/emilk/egui/blob/0.38.0/README.md#why-immediate-mode) · [Repaint API](https://docs.rs/egui/0.38.0/egui/struct.Context.html#method.request_repaint_of) · [Native viewports](https://docs.rs/egui/0.38.0/egui/viewport/index.html)
- **A specific opportunity for RDP and VNC.** The desktop engine already tracks dirty
  rectangles. The GPUI viewer copies the previous frame into a new buffer, applies changes
  and hands GPUI a new image. An egui `TextureHandle` can stay allocated and receive partial
  updates. Measure the cost of pixel conversion, uploads and presentation on a busy desktop.
  This is a local rendering opportunity. Compression, connection latency and terminal
  parsing use the same engines. [Damage tracking](../src/desktop/mod.rs) · [Current image path](../src/ui/desktop_view.rs#L896) · [Texture API](https://docs.rs/egui/0.38.0/egui/struct.TextureHandle.html#method.set_partial)
- **Shared widgets and desktop integration.** Trial `fastframe-ui`, `fastframe-titlebar`
  and `fastframe-tray` for standard controls, caption buttons and tray events. Fonts, icons
  and themes can be adopted selectively while retaining Komando's palettes and terminal fonts.
  The FastFrame title-bar system menu has gaps on X11 and child viewports, and Linux tray
  behavior depends on a StatusNotifier host. Komando's custom tab strip, theme-preview menus
  and detached-desktop behavior still need app-specific code. FastFrame can try a second
  graphics backend at startup, which is worth testing on integrated GPUs and VMs. eframe
  typically uses wgpu, while Komando uses D3D11 on Windows today. [FastFrame crates](https://fastframe.dev/crates/) · [Title-bar behavior](https://github.com/crmne/fastframe/releases/tag/v0.20.0) · [Tray](https://fastframe.dev/fastframe-tray/) · [Graphics fallback](https://fastframe.dev/fastframe-graphics/) · [eframe backends](https://github.com/emilk/egui/blob/0.38.0/crates/eframe/README.md)
- **Text and accessibility need direct testing.** egui has shaping, native IME events and
  AccessKit integration. A custom terminal painter still has to place the IME candidates,
  preserve wide and combining cell alignment, and expose useful accessibility information.
  FastFrame's right-to-left labels rely on its egui fork. Its guide also lists fork fixes for
  Wayland clipboard and drops, Windows mixed DPI, and Mac quit behavior. The Alacritty-based
  `egui_term` widget is a renderer reference. It currently uses an older egui version and
  would need Komando's session and terminal behavior wired in. [egui shaping](https://github.com/emilk/egui/pull/8031) · [IME code](https://github.com/emilk/egui/blob/0.38.0/crates/egui-winit/src/lib.rs) · [Accessibility guide](https://github.com/emilk/egui/blob/0.38.0/docs/accessibility.md) · [FastFrame fork guide](https://github.com/crmne/fastframe/blob/v0.20.0/docs/_guide/getting-started.md#egui-and-winit-forks) · [egui_term manifest](https://github.com/kemokempo/egui_term/blob/main/Cargo.toml)
- **Dependency and release work.** FastFrame v0.20.0 uses Rust 1.98 or later and egui 0.38.
  It is Git-distributed. Use the same release tag for the selected crates and begin with stock
  egui and winit. Komando's current dependency audit rejects unknown Git sources, so adoption
  would need a source allowlist entry and a review of the selected crates' licenses for the
  audit and bundled notices. FastFrame's workspace is MIT, with separate terms for some crates
  and assets, including OFL-1.1 in the fonts crate. Its updater signs a checksum manifest with
  raw Ed25519 signatures. Komando uses a Minisign signature for each download, so retain
  Komando's updater and signing workflow during the UI port. [Tagged FastFrame guide](https://github.com/crmne/fastframe/blob/v0.20.0/docs/_guide/getting-started.md) · [FastFrame manifest](https://github.com/crmne/fastframe/blob/v0.20.0/Cargo.toml) · [Fonts license](https://github.com/crmne/fastframe/blob/v0.20.0/crates/fastframe-fonts/Cargo.toml) · [Dependency policy](../deny.toml) · [FastFrame updater](https://fastframe.dev/fastframe-update/) · [Komando updater](../src/update.rs)

## Effort and decision

Estimates are for one Rust desktop engineer with access to all three operating systems,
preserving current features and design. Each range includes verification of that workstream.
The total sums the workstreams and includes the prototype. A required fork or unexpected font,
driver or platform issue could widen the range.

| Workstream | Engineer-weeks |
|---|---:|
| Compare one real terminal Session and a remote-desktop texture in a prototype | 1–2 |
| Terminal renderer, input, scrollback and parity | 3–5 |
| App state, workspace, forms, Settings, Vault and themes | 3–5 |
| File Browser and transfer UI | 2–3 |
| RDP/VNC viewer, input capture and detached windows | 2–4 |
| Native integrations, accessibility, packaging and cross-platform regression testing | 3–5 |
| **Total** | **14–24** |

Use the same Session engine, transport settings, fixtures and hardware for both frontends.
Measure key-to-present latency and frame pacing while typing, resizing with long Scrollback
and reading bursty output. Record startup, idle and minimized CPU, memory, and remote-desktop
upload work at 1080p and 4K. On Windows, test Energy Saver, mixed DPI and Vault clipboard
history exclusion. On Linux, test paste and file drops on X11 and Wayland. On macOS, test IME,
keyboard routing and detached windows at the supported deployment target. The published GPUI
benchmark recorded 154 ms median warm launch and 29.7 MB private resident memory for one
idle SSH Session on one Windows machine. Re-run it at the same commit as the prototype.
Its throughput test stops at the terminal's cursor-position reply. Add a presentation
measurement to capture what the user sees. [Benchmark method](benchmarks.md) · [Existing performance tests](development.md) · [Windows behavior](../vendor/gpui-pre-windows/KOMANDO.md) · [Release targets](../.github/workflows/release.yml)

Continue toward a production port if the prototype preserves terminal and native behavior and
shows a repeatable improvement in rendering, hardware coverage or maintenance. If the gain is
mainly in ordinary desktop widgets, compare the cost of adopting a standalone helper such as
`fastframe-tray` with the cost of changing frontends. The tray crate has no egui dependency.
[FastFrame tray manifest](https://github.com/crmne/fastframe/blob/v0.20.0/crates/fastframe-tray/Cargo.toml)
