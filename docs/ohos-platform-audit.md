# HarmonyOS PC OS-Boundary Audit (`craft-libs` + 4 Craft Apps)

> Generated via static OS-boundary scan ([scripts/audit-os-boundaries.py](../scripts/audit-os-boundaries.py)) against `craft-libs` and all four clean upstream submodules (`wordcraft`, `gridcraft`, `mailcraft`, `photocraft`).

## Why This Audit Matters

Rust's HarmonyOS target (`aarch64-unknown-linux-ohos` / `x86_64-unknown-linux-ohos`) evaluates:
- `cfg!(target_os = "linux") == true`
- `cfg!(unix) == true`
- `cfg!(target_env = "ohos") == true`

As a result, **every `#[cfg(target_os = "linux")]` or `#[cfg(unix)]` branch in upstream compiles cleanly on HarmonyOS, yet fails silently at runtime** whenever it assumes Linux desktop infrastructure that does not exist on HarmonyOS PC:
- `/usr/share/fonts` & `libfontconfig.so.1` (`fc-match`)
- D-Bus (`zbus`), XDG Desktop Portals (`org.freedesktop.portal.*`), `xdg-open`, `zenity`/`kdialog`
- CUPS (`libcups` / `lpstat` / `lpr`), Speech Dispatcher (`ssip`)
- FreeDesktop Secret Service (`keyring`), `notify-rust`, `ksni` / StatusNotifierItem tray
- X11 / Wayland (`libX11`, `wl-copy`/`xclip`, `DISPLAY`/`WAYLAND_DISPLAY`)

## Scan Summary

| Repository | OS-bound crates (`Cargo.toml`) | Non-WASM OS `#[cfg]` files | Runtime Linux/Unix assumption files |
| --- | --- | ---: | ---: |
| `craft-libs` (shared foundation) | `accesskit`, `arboard`, `clipboard`, `core-graphics`, `dirs`, `fontique`, `ipp`, `keyring`, `moxcms`, `objc2`, `rfd`, `rustybuzz`, `sys-locale`, `wayland`, `windows`, `zbus` (16) | 147 | 1060 |
| `upstream/wordcraft` | `arboard`, `rfd`, `sys-locale`, `x11`, `zbus` (5) | 42 | 201 |
| `upstream/gridcraft` | `arboard`, `objc2`, `rfd`, `sys-locale`, `zbus` (5) | 18 | 148 |
| `upstream/mailcraft` | `arboard`, `clipboard`, `core-foundation`, `dirs`, `keyring`, `ksni`, `notify-rust`, `objc2`, `open`, `rfd`, `rustls-native-certs`, `sys-locale`, `tray-icon`, `windows`, `x11`, `zbus` (16) | 63 | 160 |
| `upstream/photocraft` | `arboard`, `core-graphics`, `objc2`, `open`, `rfd`, `sys-locale`, `windows`, `zbus` (8) | 85 | 321 |

---

## Master OS Capability Matrix

Status legend:
- **Done**: Implemented in `ports/shell/` (or app adapter) and verified on HarmonyOS PC.
- **Partial**: Core path works; edge cases or secondary apps need wiring.
- **Gap (Silent Risk)**: Compiles via `target_os = "linux"` but fails/no-ops at runtime on HarmonyOS.
- **N/A**: Desktop-only feature intentionally omitted on HarmonyOS (handled by OS / AppGallery / sandbox).

| Domain | Upstream OS Mechanism (`craft-libs` / Apps) | HarmonyOS Replacement | Layer | Status | Notes / Gaps |
| --- | --- | --- | --- | --- | --- |
| **Windowing & Chrome** | `winit` + `craft-window` custom titlebar / maximize / drag / close guard | `winit` OHOS backend + `ShellHost.ets` (`window.Window`) + `onPrepareToTerminate` + `MINIMIZED` guard | Shell | **Done** | Verified across all 4 apps on `MOR-M1`; maximized window stays maximized when Close triggers Save prompt. |
| **Touch / Trackpad / Wheel** | `winit` `Touch`, `PanGesture`, `PinchGesture`, `MouseWheel` | `OH_ArkUI_UIInputEvent_GetToolType` (`Mouse` vs `Touchpad`) + per-finger `Touch` + `OH_NativeXComponent_GetTouchEventSourceType` mouse/touchpad dedup | Shell | **Done** | Verified on `MOR-M1`: duplicate mouse+touch click fixed (`Trigger::Click` popups like `⚠ 1 font not installed` stay open). |
| **Focus, Caret & IME** | `winit` `Focused`, `Ime::Preedit/Commit`, `set_ime_cursor_area`, `set_cursor` | `NativeIme` (`OH_InputMethodProxy_NotifyCursorUpdate`) + `setWindowGeometry` + `pointer.setPointerStyle` + `clear_modifiers` | Shell | **Done** | Verified on `MOR-M1`: live caret + pixel-accurate `OnCursorUpdate` + no stuck `Ctrl`. |
| **Theme & Locale** | `craft-platform/appearance`, `sys-locale`, `i18n` | `ApplicationContext.on('environment')` → `setSystemDark` / `setSystemLanguage` + `LANG` / `PHOTOCRAFT_LOCALE` env propagation | Shell | **Done** | Live light/dark switching + startup `LANG` / `PHOTOCRAFT_LOCALE` propagation verified across all 4 apps. |
| **File Open / Save / In-Place `Ctrl+S`** | `craft::host::Files`, `rfd` / XDG Portal, `std::fs` atomic rename | `DocumentViewPicker` + URI handle table (`writeHandle` / `doc_store`) + Cancel callbacks | Shell + Adapters | **Done** | Verified on `MOR-M1` for WordCraft & GridCraft; PhotoCraft wired to `write_path`; MailCraft open/save wired. |
| **Drag & Drop Files** | `winit` `DroppedFile` / `craft::platform::open::FileIntake` | ArkUI `Column.allowDrop` + `onDrop` (`@kit.ArkData` `unifiedDataChannel` → `ShellBridge.handleDrop` → `deliverFile`) | Shell | **Done** | Wired in `ShellHost.ets` + all 4 app pages (`WordCraft`, `GridCraft`, `MailCraft`, `PhotoCraft`), including URI handle registration for in-place `Ctrl+S`. |
| **Clipboard (Text + HTML)** | `arboard` / `craft::platform::clipboard` | `pasteboard` (`OH_Pasteboard` + `ohos-udmf-binding`) + `Ctrl+V` single-snapshot bridge | Shell | **Done** | Plain text & HTML wired for WordCraft, GridCraft, MailCraft. |
| **Clipboard (Image)** | `ClipboardBackend::read_image`, `Services::clipboard_picture`, `paste_image`, `clipboard_get/set_image`, `Event::PasteImage`, `OutputCommand::CopyImage` | Native `OH_UdmfRecord_GetPixelMap` / `AddPixelMap` + `libpixelmap.so` (`OH_PixelmapNative_*`) + pure-Rust RGBA8/PNG encoder | Shell + Adapters | **Done** | Single-token snapshot reads text+HTML+image together; bidirectional image clipboard wired in all 4 apps + unit-tested in `ohos-shell-tests`. |
| **System Fonts (UI + Docs)** | `craft-font-catalog` (`/usr/share/fonts` + `libfontconfig`), `wordcraft-fonts`, `photocraft-text` | `Catalog::set_app_dirs(["/system/fonts"])` + `OhosFontCandidates` + `FontDb` background scan | Shell + Adapters | **Done** | WordCraft (+256 fonts), GridCraft, MailCraft, and PhotoCraft (`Catalog` + `PHOTOCRAFT_LOCALE` + `OhosFontCandidates`) all load `/system/fonts`. |
| **Printing** | `craft-print` (CUPS/IPP), `Services::print_pdf`, `SpoolBackend` | ArkTS `@kit.BasicServicesKit` `print.print()` (`host::queue_print`) | Shell + Adapters | **Done** | Wired in GridCraft, MailCraft, and WordCraft (`OhosPrintBackend` via `craft::print::spool::Spool::with_backend` + `ohos.permission.PRINT`). |
| **Open External URL / File** | `open` / `xdg-open` (`OutputCommand::OpenUrl`, `Services::open_url`, `open_path`) | Universal `OutputCommand::OpenUrl` interception in `eframe-ohos-host` + `ShellHost.ets` (`startAbility` + `fileUri.getUriFromPath`) | Shell + Adapters | **Done** | Works universally across all 4 apps (including WordCraft hyperlinks & `"Get the Missing Fonts…"`), plus MailCraft `open_path` for local attachments. |
| **MailCraft Credentials & OAuth** | `keyring` (Linux SecretService D-Bus) + `platform/sign_in.rs` (browser OAuth + `127.0.0.1` loopback) | Mode-0600 sandbox store (current) → HarmonyOS `HUKS` / `@kit.AssetStoreKit` (upgrade); `open_url` + loopback listener | MailCraft | **Partial (P0/P1)** | Sandbox JSON secret store works offline (avoids `zbus` SecretService crash), **needs real-device verification of IMAP/SMTP TLS + OAuth sign-in flow** (`internet` permission in `module.json5`!). |
| **MailCraft Permissions & TLS Roots** | `rustls-native-certs` + bundled Mozilla roots (`crates/net/src/stream/trust.rs`) | Bundled Mozilla roots + `ohos.permission.INTERNET` (already declared in `module.json5`) | MailCraft | **Done (Verify Live)** | `ohos.permission.INTERNET` & `PRINT` confirmed in `module.json5`; live IMAP/SMTP/OAuth login test pending on `MOR-M1`. |
| **MailCraft Notifications & Tray** | `notify-rust` (`org.freedesktop.Notifications`), `ksni`/`tray-icon` | `@kit.NotificationKit` (`notificationManager.publish`) | Shell / MailCraft | **Gap (P2)** | `Services::notify` / `notify_reminder` currently no-op; desktop notifications for new mail & calendar reminders can be bridged cleanly in `ShellHost.ets`. |
| **MailCraft Async Pickers (`.pst`/`.eml`/`.p12`/folder)** | `Services::pick_data_file`, `pick_mail_file`, `pick_certificate`, `pick_folder` | `DocumentViewPicker.select` (file & directory mode) | MailCraft | **Gap (P1)** | Currently `pick_data_file` ("打开 Outlook 数据文件…") returns `None` because MailCraft's sync `Services` trait expects synchronous return unless routed via `pick_later`. |
| **PhotoCraft Stylus / Pen Input** | `crates/tablet` (`apps/photocraft/src/tablet.rs`) | HarmonyOS `OH_NativeXComponent_GetTouchEvent` (`force` / `tiltX` / `tiltY` / `OH_NATIVEXCOMPONENT_TOOL_TYPE_PEN`) | Shell + PhotoCraft | **Gap (P2)** | MateBook Pro / 2-in-1 stylus pressure & tilt can be bridged directly from XComponent touch tool type into `winit` `Force::Normalized` + PhotoCraft tablet input. |
| **PhotoCraft Color Profile / Screen Picker / Sound** | `monitor_profile.rs`, `screen_capture`, `Services::beep`, `caps_lock.rs` | HarmonyOS display color space, `screenshot` / `soundPool`, `winit` caps lock state | PhotoCraft | **Gap (P2)** | Non-blocking for core editing; `caps_lock` cursor toggle & `beep` are small nice-to-haves. |
| **WordCraft Speech / Dictation / Hunspell** | `crates/engine/src/speech.rs` (`speech-dispatcher`), `craft-proof/hunspell` | HarmonyOS `textToSpeech` / `speechRecognizer` (optional) | WordCraft | **N/A / P3** | Gracefully disabled when `ssip` absent; no crash. |
| **Self-Update / Single-Instance / Control MCP** | `craft-update`, `craft-ipc`, `zbus`, local socket | Managed by HarmonyOS Ability lifecycle (`singleton` launchType) & AppGallery/Launcher | Shell | **N/A** | Correctly bypassed on HarmonyOS. |

---

## Prioritized Fix Backlog

### P0 — Check & Fix Immediately (Functional Blockers)
1. **MailCraft real IMAP/OAuth test**:
   - `ohos.permission.INTERNET` is already declared in `ports/mailcraft/hap/entry/src/main/module.json5`; verify live IMAP/SMTP TLS and browser OAuth callback (`open_url` + loopback) on `MOR-M1`.
2. **PhotoCraft real-device end-to-end save/paint/CJK check**:
   - Verify New Document → paint stroke → Type tool with Chinese text → `Ctrl+S` → silent second `Ctrl+S` on `MOR-M1`.
3. ~~**Rebuild MailCraft & PhotoCraft `arm64-v8a` with `clear_modifiers()`**~~ — **Done** (all 4 signed arm64 HAPs rebuilt from `D:\harbor\cargo-target` and installed on `MOR-M1`).

### P1 — High-Value Shared Shell Capabilities (Benefit All 4 Apps)
4. ~~**Clipboard Image (`PixelMap` ↔ PNG/RGBA) in `ports/shell/`**~~ — **Done** (native `OH_UdsPixelMap` + `libpixelmap.so`, wired in all 4 apps).
5. ~~**Drag-and-Drop (`Column.allowDrop` / `onDrop`) in `ports/shell/`**~~ — **Done** (`ShellHost.ets` + all 4 app pages).
6. ~~**Wire WordCraft Printing to `host::queue_print`**~~ — **Done** (`OhosPrintBackend` via `craft::print::spool::Spool::with_backend`).
7. ~~**Wire Universal `OutputCommand::OpenUrl` + MailCraft `open_path`**~~ — **Done**; remaining MailCraft async pickers (`pick_data_file` `.pst`/`.ost`) tracked below.
8. ~~**Propagate `host::system_language_tag()` into `LANG` / `PHOTOCRAFT_LOCALE`**~~ — **Done** at startup in `eframe-ohos-host::run`.
9. **MailCraft async sync-API pickers (`pick_data_file`, `pick_mail_file`, `pick_folder`)**: bridge remaining Outlook data file / folder pickers when needed.

### P2 — Polish & Hardware Differentiation
9. **HarmonyOS Stylus / Pen Pressure & Tilt** (`OH_NativeXComponent` pen force/tilt → `winit` → PhotoCraft).
10. **MailCraft Desktop Notifications** (`@kit.NotificationKit` in `ShellHost.ets`).
11. **MailCraft Credential Storage Upgrade** (`@kit.AssetStoreKit` / HUKS instead of sandbox file).
