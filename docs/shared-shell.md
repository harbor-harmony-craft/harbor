# The shared HarmonyOS shell

Every Craft app should get its HarmonyOS build from one shell we maintain here, so an upstream app
is never edited to be ported and the platform work happens once. This page records what that shell
has to absorb and the one decision that shapes it: how an app's UI is hosted.

## What the apps look like today

The launcher was the easy case: `artcraft-launcher-ui-egui` exposes `LauncherUi` plus a small `Host`
trait, and the desktop shell owns eframe separately. The launcher port could therefore drive egui
itself and implement `Host` with HarmonyOS services.

The other apps are not shaped that way. In every app surveyed — PhotoCraft, GridCraft, DeckCraft,
WordCraft, SoundCraft, FigCraft, TextureCraft, MaterialCraft — the UI crate depends on eframe
directly:

- the UI type implements `eframe::App` (`logic`, `ui(&mut egui::Ui, &mut eframe::Frame)`);
- the frame is used for real work (native window handle through
  `craft::ui::shell::embed::before_ui`, storage, viewports);
- their canvases are wgpu surfaces (`photocraft-gpu`, `gpu_canvas`), with panels, dialogs, tablet
  input and clipboard supplied by `craft`/`craft-host`.

Their web builds do not help: `photocraft-web` also runs through eframe's web runner and WebGPU.
There is no existing "raw egui" entry point to plug a custom renderer into.

The survey is not uniform, though. Four apps already separate the UI from the shell:

| App | `crates/ui-egui` depends on eframe? | Fits shell v1 |
|---|---|---|
| ArtCraft Launcher | no (`LauncherUi` + `Host`) | yes |
| GridCraft | no (`SheetApp` + `Services` callbacks) | yes |
| DeckCraft | no | yes |
| SoundCraft | no | yes |
| FigCraft | no | yes |
| PhotoCraft | yes (`eframe::App`, wgpu canvas) | needs the eframe runtime |
| WordCraft | yes | needs the eframe runtime |
| TextureCraft | yes | needs the eframe runtime |
| MaterialCraft | yes | needs the eframe runtime |

Existing OpenHarmony infrastructure, found while looking for a ported eframe instead of building one:

- **`winit-ohos`** (`github.com/ohos-rs/winit-ohos`): a winit OpenHarmony backend driven by
  `openharmony-ability` lifecycle callbacks, using a pinned winit fork
  (`richerfu/winit`). eframe is built on winit, so this is the missing platform layer rather than a
  fork of eframe itself.
- **`openharmony-ability`** (and its plugin crates: window, files, menu, notification, url,
  account, updater, …): the Rust binding for HarmonyOS Ability, i.e. the HAP shell side.
- **`cargo-ohos-app`**: a Cargo subcommand for packaging Rust GUI apps as OHOS applications.
- **`ohos_filmcraft`** (`gitcode.com/OpenHarmonyPCDeveloper/ohos_filmcraft`): a FilmCraft port using
  an in-house `eframe-ohos` backend, with an `eframe-stub/` adapter and adaptation patches; it is
  on the AppGallery as StarCut. A worked reference for the same problem.
- **winit PR #4117** adds OpenHarmony support upstream; depending on its state, the pinned
  `winit-ohos` fork may be replaceable by a released winit.

The plan therefore is to adopt this stack (pinned git revisions, as the suite already does for its
egui fork) for the eframe track, instead of writing the backend from nothing.

**Verified:** `gridcraft-ui-egui` compiles for `x86_64-unknown-linux-ohos`
(`cargo check -p gridcraft-ui-egui --target x86_64-unknown-linux-ohos`, with the OHOS clang in
`CC_x86_64_unknown_linux_ohos`, a workspace `TMP`, and `gridcraft-engine`'s dependencies). The
zbus dependency its `cfg(target_os = "linux")` block pulls in compiles too (it is never used on
HarmonyOS). So the first real app's UI can be built for the device before any shell work is done;
the next step is the HAP adapter around `SheetApp::new` + `setup_context`.

Two probes, run with the OHOS target (`x86_64-unknown-linux-ohos`):

- **eframe / winit do not compile for OHOS.** winit's platform dispatch is a hard
  `compile_error!("The platform you're compiling for is not supported by winit")`; an eframe app
  cannot be built as it stands.
- **wgpu 30 with its GLES backend does compile for OHOS.** The GPU canvases are therefore not
  blocked on wgpu; the missing part is the window/surface/event shell around it.

So shell v1 does not need the eframe fork: it can run the host-agnostic UI crates directly, the way
the launcher port already runs `LauncherUi`. GridCraft is the natural first real app: `SheetApp`
takes an `egui::Context` and a `Services` struct of optional host callbacks, with no eframe in
sight. The eframe runtime remains a second track for the four eframe-bound apps.

## The decision

**A. Eframe-compatible runtime, later (recommended as a second track).** Fork eframe (MIT/Apache-2.0,
the same fork model as the egui fork the suite already pins) and give it a HarmonyOS backend: a
window/surface provider backed by our XComponent + EGL/GLES renderer, input from ArkTS,
clipboard/files/dialogs through host traits, and a wgpu/GLES canvas path. This is the only option
that keeps the four eframe-bound apps untouched, and the wgpu probe says the canvas side can work.
It is a large project (window events, run loop, storage, viewports, surfaces, dialogs), so it
follows shell v1 rather than blocks it.

**B. Web-build shell.** Run each app's existing wasm build inside an ArkWeb view. Fast to try and
reuses the web shell, but a webview app is against the suite's native-only rule, and a photo
editor's WebGPU canvas on a phone-class GPU is unlikely to be acceptable.

**C. Refactor each app's UI crate** to a host-agnostic entry (like the launcher's `Host`). Cleanest
long term and the smallest runtime, but it edits every upstream app, which contradicts "only the
shell changes".

Recommendation: **shell v1 hosts the host-agnostic UI crates directly** (launcher, GridCraft,
DeckCraft, SoundCraft, FigCraft) through the same frame/host bridge the launcher port already
proves. **A** follows as the second track for the four eframe-bound apps; B is a throwaway
prototype at best; C is a series of upstream refactors, not a shell.

## Shape of the shell

```text
ports/shell/
  native/rust/      the frame ABI and input/texture bridge (taken from the launcher port)
  host/             host services: files, dialogs, clipboard, wake, notifications, metrics,
                    web links, downloads, and the installer
  hap/              the shared HAP project: AppScope, entry module, XComponent, C++ EGL bridge,
                    ArkTS window/input/URL handling, and the installer ability
  scripts/          scaffold a port, build, sign, install, test
  eframe-ohos/      (second track) the eframe runtime for HarmonyOS
ports/<app>/        one app: its bundle identity, icon, the upstream UI crate and a thin adapter
```

A port supplies its `AppScope` identity, icon, the upstream UI crate, and a small adapter that
constructs the app and drives `logic`/`ui` each frame (the launcher's `LauncherUi` pattern). The HAP
project is the shared one, copied or included by the scaffold with the app's identity substituted.

The shell also owns the parts that every app needs on HarmonyOS and no upstream app has: the window
controls, the system language and colour mode, the file picker, the download/signing/install path,
and the self-update feed.

## Milestones

1. **Shell v1, one HAP for host-agnostic apps.** Extract the launcher port's frame/input/texture
   bridge and window services into `ports/shell`, and make the launcher port its first consumer
   (same behaviour, no duplicate bridge).
2. **The first real app: GridCraft.** `SheetApp` on the shell: its ribbon, grid and formula bar
   render, typing and selection work, a workbook opens and saves through the shell's file picker.
3. **SoundCraft / DeckCraft / FigCraft** on the same shell, reusing the services; fix what differs.
4. **eframe runtime (second track).** Window/input/run loop for eframe, then the wgpu canvas, for
   PhotoCraft, WordCraft, TextureCraft and MaterialCraft.
5. **Installer and updates** shared by every app (see `docs/installer.md`).
6. **CI** builds every port, runs its checks and publishes unsigned HAPs plus the Harbor feed.

## Open questions

- Does the eframe fork ship as a `[patch]` for the workspace, or does each port depend on
  `eframe-ohos` directly and adapt the one or two `eframe::Frame` uses? (The `Frame` type is the
  sticking point; a thin compatibility crate that re-exports the app-facing surface is the plan.)
- wgpu on HarmonyOS: GLES backend first, Vulkan later; which apps need a GPU canvas on day one.

## What changed since this survey (checked 2026-11-24)

The landscape moved; these are the pieces a future shell should look at before writing more of the
runtime by hand.

- **`tgui-winit-ohos`** (`crates.io`, by `taoyuan11`, 0.4.x, 2026): an OpenHarmony backend for the
  split `winit-core` (0.31.0-beta.2) built on ArkUI `NativeXComponent` — surface lifecycle,
  `raw-window-handle`, pointer/keyboard input, density/font scale, DevEco logging. Published and
  maintained, but explicitly a **single-window** backend aimed at wgpu-style renderers. Same author
  publishes `cargo-ohos-app` (packaging Rust GUI apps as OHOS applications) and `tgui` (a
  wgpu/MVVM GUI framework). <https://docs.rs/crate/tgui-winit-ohos/latest>
- **The Star\* ports of the same suite** (`gitcode.com/OpenHarmonyPCDeveloper/ohos_filmcraft`,
  `ohos_photocraft`, `ohos_figcraft`, `ohos_effectcraft`, `ohos_soundcraft`, `ohos_deckcraft`,
  published 2026-10): each is "ArkTS shell + eframe/egui through an in-house **`eframe-ohos`**
  backend rendering into an XComponent", shipped to AppGallery (StarCut, StarPixel, StarFig,
  StarMotion, StarSound, StarDeck). The repositories carry the upstream tree, an `app/` native side,
  an `eframe-stub/` adaptation layer and patches; **the ArkTS shell itself is not published**.
  <https://gitcode.com/OpenHarmonyPCDeveloper/ohos_filmcraft>
- **winit PR #4117** adds OpenHarmony support upstream (draft, since 2025), which would eventually
  remove the need for a pinned fork. <https://github.com/rust-windowing/winit/pull/4117#1>
- The `ohos-rs` community also documents the same architecture this port uses — an `egui_ohos`
  runtime where an `XComponent({ type: SURFACE, libraryname: ... })` hands the native window to a
  Rust cdylib that registers `OH_NativeXComponent` callbacks and draws with EGL/GLES.

Implication: **instead of hand-writing an eframe replacement or maintaining two separate shells,
we converged on a single shared `eframe` + `winit` + `openharmony-ability` shell in `ports/shell/`.**

## Finalized architecture (`ports/shell/`)

Rather than splitting into a raw-egui v1 shell and a forked-eframe v2 shell, Harbor runs **unmodified
upstream `eframe` + `egui` (0 patched lines)** on top of `winit` (0.30.13 + OHOS backend) and
`openharmony-ability`. Both host-agnostic UI crates (such as GridCraft's `SheetApp`, wrapped in a
~145-line `eframe::App` adapter) and native `eframe::App` crates (PhotoCraft, WordCraft,
TextureCraft, MaterialCraft) run on this single shared shell.

```text
ports/shell/
  deps/patches/                    3 minimal upstream patches (0 lines in egui/eframe):
    openharmony-ability.patch        Focusable XComponent + ArkUI Stack/NODE_ON_AXIS
    winit-storytold-ohos.patch       Enable OHOS target in storytold/winit 0.30.13
    winit-ohos-backend.patch         Modifiers, on-demand redraw, axis wheel/pinch,
                                     window commands, close guard
  crates/eframe-ohos-host/         Shared Rust host crate (`HostApp`, `clipboard`, `run`,
                                   `export_napi_bridge!` macro)
  arkts/                           Shared ArkTS host (`ShellAbility`, `ShellBridge`, `Index.d.ts`)
  scripts/prepare-deps.ps1         Prepares `target/deps/{winit-merged,ability-patched}` once
  examples/hello-eframe/           Minimal standalone `eframe::App` template (~100 lines)
```

### Capabilities provided by the shared shell

- **Rendering & lifecycle**: Unmodified `eframe::create_native` + `glow` (GLES), with on-demand
  redraw (**0 FPS when idle**).
- **Single-channel native input**: Native `XComponent` touch/mouse, focusable hardware keyboard with
  full modifier tracking (`Ctrl`/`Shift`/`Alt`/`Super`), IME, and ArkUI `NODE_ON_AXIS` for mouse
  wheel scroll, touchpad pan, and touchpad pinch zoom (mounted inside a full-size ArkUI `Stack` so
  `ohos-arkui-binding` installs its `UserDataBox` event receiver).
- **Native system clipboard**: C NDK `libpasteboard.so` + `ohos-udmf-binding` (`api-13`) performing a
  single-call `read_snapshot()` (matching HarmonyOS PC's single-use `Ctrl+V` pasteboard token) to
  serve both universal `eframe` `Ctrl+C`/`Ctrl+X`/`Ctrl+V` and rich HTML + plain-text `Services`
  callbacks, including across app restarts.
- **Desktop window & system close guard**: Frameless custom title bar (`StartDrag`, minimize,
  maximize/restore, window title) and `ohos.permission.PREPARE_APP_TERMINATE` +
  `ShellAbility.onPrepareToTerminate()` routed into `winit::platform::ohos::request_close()` →
  standard `WindowEvent::CloseRequested` (supporting `ViewportCommand::CancelClose` for unsaved-work
  prompts).
- **Platform services bridge**: Shared `ShellBridge` in ArkTS for system Open/Save document pickers,
  image picker, `@ohos.print` PDF printing, browser URL launching, and live system dark mode /
  language updates.

### Status (verified on simulator & real hardware)

- `ports/eframe-ohos-spike` (GridCraft) is wired directly onto `ports/shell/`, reducing its Rust
  adapter to ~145 lines (`host::export_napi_bridge!()`) and its ArkTS shell to ~42 lines
  (`EntryAbility.ets` + `GridCraft.ets`).
- Verified end-to-end on the MateBook Pro simulator (`x86_64`) and real HarmonyOS PC hardware
  (MateBook Pro S `MOR-M1`, `arm64`, API 26): rendering, CJK fonts, dark theme, keyboard/IME,
  mouse wheel & `Ctrl+wheel` zoom, cross-restart clipboard, and clean/dirty `Alt+F4` close guard.
- See `ports/shell/README.md` for step-by-step instructions to onboard the next Craft app.
