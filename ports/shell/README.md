# Shared HarmonyOS Shell (`ports/shell`)

The single reusable HarmonyOS PC shell for all Craft apps — built on unmodified upstream
`eframe` + `egui`, with minimal `.patch` files for `winit` (OHOS backend) and
`openharmony-ability`.

## Layout

```text
ports/shell/
  deps/patches/                  Minimal upstream patches (3 files, 0 lines in egui/eframe)
    openharmony-ability.patch    Focusable XComponent + native ArkUI NODE_ON_AXIS
    winit-storytold-ohos.patch   Enable OHOS target in storytold/winit 0.30.13
    winit-ohos-backend.patch     Modifiers, on-demand redraw, axis wheel/pinch, window cmds, close
  crates/eframe-ohos-host/       Shared Rust host crate (`HostApp`, `clipboard`, `run`, `export_napi_bridge!`)
  arkts/                         Shared ArkTS shell (`ShellAbility`, `ShellBridge`, `Index.d.ts`)
  scripts/prepare-deps.ps1       Builds `target/deps/{winit-merged,ability-patched}` once for all ports
  examples/hello-eframe/         Minimal standalone `eframe::App` template (~100 lines)
```

## Capabilities Provided Out of the Box

- **Rendering**: Unmodified `eframe::create_native` + GLES (`glow`) with on-demand redraw (0 FPS idle).
- **Input**: Single-channel native XComponent touch, mouse, focusable hardware keyboard with full
  modifier tracking (`Ctrl`/`Shift`/`Alt`/`Super`), IME, and native `NODE_ON_AXIS` scroll wheel /
  touchpad pan / touchpad pinch zoom.
- **System Clipboard**: Native C NDK `libpasteboard.so` + `ohos-udmf-binding` supporting both
  universal `eframe` `Ctrl+C`/`Ctrl+X`/`Ctrl+V` and rich HTML + plain-text `Services` callbacks.
- **Desktop Window & Close Lifecycle**: Frameless custom title bar support (minimize, maximize,
  restore, drag-move, window title) and `EntryAbility.onPrepareToTerminate()` routed into standard
  `WindowEvent::CloseRequested`.
- **Platform Services Bridge**: System document Open/Save picker, image picker, `@ohos.print` PDF
  printing, browser URL launching, and live system dark mode / language tracking.

## Onboarding a New App

1. Run `.\ports\shell\scripts\prepare-deps.ps1` once to populate `target/deps/`.
2. In your app's `Cargo.toml`, depend on `eframe-ohos-host = { path = "../../shell/crates/eframe-ohos-host" }`
   and include the standard `[patch]` block pointing `winit` and `openharmony-ability` to `target/deps/`.
3. Implement `eframe::App` + `eframe_ohos_host::HostApp`, start it inside `#[ability]` with
   `eframe_ohos_host::run("AppName", app, |cc| ...)`, and invoke
   `eframe_ohos_host::export_napi_bridge!();`.
4. Copy `ports/shell/arkts/ShellHost.ets` and `Index.d.ts` into your HAP (automated in build scripts),
   subclass `ShellAbility` (~12 lines), and host `ContentSlot(this.bridge.rootSlot)` (~20 lines).
