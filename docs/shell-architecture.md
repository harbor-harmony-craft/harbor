# The shell architecture

The two ports grew the same host code twice. Each mixes three different things in one crate: how
egui is driven, how HarmonyOS is talked to, and what one app happens to need. That is why every
missing feature looks like "add another call" instead of "implement one boundary". This page fixes
the boundaries first, so the code can be moved behind them and every future gap has an obvious
home.

## What went wrong

In `ports/gridcraft/native/rust/src/lib.rs` (1314 lines) and its ArkTS/C++ counterparts:

- the frame loop, the input queue and the repaint policy (the part any egui host has, on any
  platform) sit next to NAPI calls and EGL details;
- the platform services (file pickers, print, clipboard, IME, preferences, language) are written
  against GridCraft's needs, although every app wants them;
- the app adapter (`SheetApp` construction, `Services` callbacks) is woven through the same struct
  that owns textures and events.

The launcher port has the same shape, about half of its C++ is literally the same lines, and nothing
prevents a third app from copying both again.

## The layers and the boundaries

```
┌──────────────────────────────────────────────────────────────────────────────┐
│ app (upstream, untouched)         engine + ui-egui: logic(ctx), ui(ui)       │
└───────────────────────────────┬──────────────────────────────────────────────┘
                                │  AppHost  (logic / draw)          ← boundary 1
                                │  AppServices (open, save, print, …)
┌───────────────────────────────▼──────────────────────────────────────────────┐
│ shell-core (platform-independent)                                            │
│   frame driver, input→RawInput, FullOutput→RenderList, repaint policy,       │
│   IME/clipboard/window-command translation, viewports (later)                │
└───────────────────────────────┬──────────────────────────────────────────────┘
                                │  Platform trait                   ← boundary 2
┌───────────────────────────────▼──────────────────────────────────────────────┐
│ shell-ohos (HarmonyOS implementation of Platform)                            │
│   C ABI + NAPI, XComponent surface, EGL/GLES3 renderer, ArkTS page/ability   │
└───────────────────────────────┬──────────────────────────────────────────────┘
                                │  NAPI + ArkTS + XComponent        ← boundary 3
┌───────────────────────────────▼──────────────────────────────────────────────┐
│ HarmonyOS                                                                    │
└──────────────────────────────────────────────────────────────────────────────┘
```

### Boundary 1 — the app

The only thing an app supplies. Deliberately small, because the upstream UI crates already are:

```rust
/// What the app asks the host for. These mirror the upstream callback structs one to one
/// (`gridcraft_ui_egui::Services`, the launcher's `Host`), so an adapter is a mapping, not a
/// reimplementation.
pub struct AppServices {
    /// Pick a workbook and answer asynchronously with its bytes (GridCraft: `open_async`/`inbox`).
    pub open_async: Option<Box<dyn FnMut(Box<dyn FnOnce()>)>>,
    /// Pick a path to open right now (used when the platform can answer synchronously).
    pub pick_open: Option<fn() -> Option<String>>,
    /// Pick a path to save into right now (used when the platform can answer synchronously).
    pub pick_save: Option<fn(&str) -> Option<String>>,
    /// Hand bytes to the host: save, export, print a finished PDF (GridCraft: `download`).
    pub download: Option<Box<dyn FnMut(&str, &[u8])>>,
    /// Open a link in the system browser.
    pub open_url: Option<fn(&str)>,
}

/// The runtime side of the app: the two calls every host-agnostic UI crate exposes.
pub trait AppHost {
    fn logic(&mut self, ctx: &egui::Context);
    fn draw(&mut self, ui: &mut egui::Ui);
}
```

An app is an adapter of a few hundred lines: build the upstream UI, implement `AppHost`, fill
`AppServices`. Nothing else in the port is app-specific except identity (bundle name, icon) and
the upstream patches.

### Boundary 2 — the platform

Everything HarmonyOS-specific, behind one trait. The runtime above it never sees NAPI, EGL, or
`XComponent`; the platform below it never sees egui.

```rust
/// Everything the runtime may ask of a platform.
pub trait Platform {
    fn surface(&mut self) -> &mut dyn Surface;      // size, scale, present
    fn wake(&mut self, frames: u8);                 // request N frames
    fn take_events(&mut self) -> Vec<PlatformEvent>;
    fn clipboard_read(&mut self) -> Option<String>;
    fn clipboard_write(&mut self, text: &str);
    fn set_ime(&mut self, caret: Option<ImeCaret>); // show/hide the IME field
    fn window(&mut self, command: WindowCommand);   // minimize/maximize/close/title
    fn begin_file(&mut self, request: FileRequest); // open/save/print, answered later
    fn prefs(&mut self) -> Option<&Path>;
    fn system_theme(&mut self) -> Option<Theme>;
    fn language(&mut self) -> Option<String>;
}

pub enum PlatformEvent {
    Pointer { pos: Pos2, button: Option<ButtonState> },
    Touch { id: u64, phase: TouchPhase, pos: Pos2 },
    Key { key: Key, down: bool, modifiers: Modifiers, text: Option<String> },
    Wheel { delta: Vec2, modifiers: Modifiers },
    Ime { kind: ImeKind },           // preedit / commit
    Resize { size: Size, scale: f32 },
    Window { event: WindowEvent },   // shown, hidden, close requested
    FilesDropped(Vec<PathBuf>),      // when an app needs drag and drop
}
```

`shell-ohos` implements this over the C ABI/NAPI the ArkTS side already speaks. A future
`shell-linux` or a test double implements the same trait, which is how the runtime gets tested
without a device.

### Boundary 3 — the wire

The NAPI module and the ArkTS page are app-agnostic: a fixed set of calls (`frame`,
`needs_repaint`, `pointer`, `key`, `ime_*`, `take_file_request`, `save_finish`, …). They carry
data, never app decisions. The ArkTS side has **no app-specific code**; it is a template that
reads the bundle identity from the project.

## Crates and directories

```
ports/shell/
  crates/shell-core/       boundary 1 types + frame driver + input/texture translation
  crates/shell-platform/   the Platform trait and its data types (no platform code)
  crates/shell-ohos/       the HarmonyOS implementation: C ABI, renderer, NAPI glue
  hap/                     shared ArkTS page + EntryAbility + bridge.cpp + hvigor template
  scripts/                 build.ps1 / device.ps1 parameterised by app
ports/gridcraft/           identity, icon, patches, native/rust adapter (~300 lines)
ports/craft-launcher/      same, for `LauncherUi`
```

A port's Rust crate keeps only: `main`-like construction, `AppHost`, `AppServices`, and anything
that reads app state for a platform service (e.g. the workbook title for the window title).

## Where the current code goes

| Today | Moves to |
| --- | --- |
| `lib.rs`: `Shell` struct, `frame()`, event queue, `RawInput`, texture/mesh lists, repaint policy | `shell-core` |
| `lib.rs`: NAPI C ABI (`craft_ui_*`), pickers, print, prefs, language, clipboard, window commands | `shell-ohos` (impl of `Platform`) |
| `bridge.cpp`: EGL/GLES renderer, NAPI module | `shell-ohos` |
| `Index.ets`, `EntryAbility.ets` | `shell/hap` (template) |
| `lib.rs`: `SheetApp` construction, `Services` callbacks, title, close dialog | GridCraft adapter |
| `Host.ets` (launcher) | `shell/hap` generic host + launcher adapter where it differs |
| `build.ps1`, `device.ps1` | `shell/scripts`, parameterised (bundle, ability, patches) |

## Why this stops "fill the gap as it comes"

Every future request lands in exactly one bucket, and the bucket is a named boundary:

| Request | Where it is implemented | Who benefits |
| --- | --- | --- |
| New app feature (ribbon, command) | upstream, or a patch | that app |
| New egui capability (viewports, drag and drop, cursor, storage) | `shell-core` (+ events in `shell-platform`) | every app |
| New OS capability (printer, notification, filesystem) | `shell-platform` + `shell-ohos` | every app |
| Identity, icon, language | the port | that app |

Multi-window is the proof: `ViewportHost` in `shell-core` + `Platform::create_window`, then every
app has it.

## The runtime decision stays open — on purpose

The seam at boundary 1 means the runtime can be ours or eframe:

- **ours** (`shell-core` + `shell-ohos`): small, exact, no dependency on unstable forks;
- **eframe**: if `winit` + an OHOS backend (`tgui-winit-ohos`, or winit PR #4117, or the Star\*
  `eframe-ohos`) works, an `eframe-driver` crate can wrap the same `AppHost` and the same
  `AppServices`, and the app adapters do not change. Viewports, storage, drag and drop and cursor
  then come from eframe.

Deciding this after the split costs days; deciding it now would block the split. The split is what
makes the decision reversible.

## Migration, smallest steps first

1. ~~**Write the traits** (`AppHost`, `AppServices`, `Platform`, `PlatformEvent`, `RenderList`) in
   `ports/shell/crates/shell-core` and `shell-platform`, with a mock platform that draws nothing.~~
   **Done.** `ports/shell` holds `shell-platform` (the `Platform` trait and its data) and
   `shell-core` (`AppHost`, `Runtime`: input translation, tessellation into `RenderList`, request
   collection, repaint policy). Five tests in `crates/shell-core/tests/frame.rs` are the contract,
   run on the host with a mock platform. `cargo test` and `cargo clippy -D warnings` are clean.
2. **Move GridCraft's generic half** into `shell-core`/`shell-ohos` behind the traits. Acceptance:
   GridCraft still builds, runs on the device, and its adapter is under ~400 lines.
3. **Move the launcher onto the same crates.** Acceptance: both ports build from one `shell`, the
   C++ and ArkTS exist once, and the launcher's `Host` differences are adapter code.
4. **Add one feature to prove the seam** — viewports/multi-window, or drag and drop — touching only
   `shell-core` and `shell-ohos`.

Everything in `STATUS.md` that is a platform service (save handle, IME, print) moves with step 2
and is fixed once for every app.

## The three families of adaptation, and where each lives

A port of an app to HarmonyOS has to absorb three kinds of work. They are a useful checklist
because they are closed sets: each is bounded by what the platform offers and by what the app's
`Host`/`Services` trait asks for, not by imagination.

**1. Display.** A surface to draw on, at the right size and scale, with the app's fonts available,
and a presentation rule that does not burn the machine.
Window and surface creation, EGL/GLES context, resize and scale, mesh/texture upload, present,
CJK fonts, and the repaint policy (draw on demand, not 60 times a second). Lives in
`shell-ohos` (renderer) and `shell-core` (tessellation, repaint scheduling).

**2. System calls.** The capabilities the app used to get from the desktop: files, clipboard,
printing, preferences, links, notifications.
The file picker and save dialog, the print framework and the PDF it consumes, the pasteboard,
the app's private folder (`ui.json`), the system browser, and later notifications and the updater.
Lives in `shell-ohos` (the NAPI surface the ArkTS side implements) and is requested by the app
through `AppServices`/`Requests`.

**3. System behaviour.** The part that is neither pixels nor calls: who owns the loop, when a frame
happens, and what an input event means.
Ability and window lifecycle (`onCreate`, `onWindowStageCreate`, destroy), window events (shown,
hidden, focused, close requested), the input model (mouse vs touch vs pen, per-finger touch ids,
key events with modifiers and text, IME composition and commit, wheel with modifiers), the timer /
event-loop model, and platform conventions such as the frameless title bar and the close guard.
Lives in the ArkTS ability/page (event sources), `shell-core` (translation and policy) and the
platform's `Platform` implementation.

**Not a fourth family, but worth naming: platform shape.** Some desktop behaviour exists but in a
different shape than the desktop backend assumes: a close arrives at the ability
(`onPrepareToTerminate`) rather than at the window, and resizing is the system's job
(`setResizeByDragEnabled`). Those are not gaps but translations, and they belong in the platform
implementation, not in the runtime.

This mapping is what keeps "missing" from meaning "unknown": a new request is classified into one
of the three families, and the family says where it is implemented and who benefits.
