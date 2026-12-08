//! GridCraft on the OpenHarmony host: the upstream, host-agnostic `SheetApp` adapted to eframe,
//! the desktop `Services` the host's bridge feeds, and the ability entry that starts it.
//!
//! Everything platform-specific (the ability's window, input, the close handshake, printing, the
//! clipboard, the file dialogs, the system theme and language) lives in `eframe-ohos-host`; this
//! crate runs GridCraft in genuine **desktop mode** (`pick_save: Some`, `download: None`) using a
//! writable sandbox mirror backed by HarmonyOS's authorized URI handles (`host::write_handle`), so:
//! - Backstage `File > Save As` shows desktop **Browse…** (never web **Download**),
//! - `File > Save`, `Ctrl+S`, and the title-bar Save icon overwrite previously saved/opened files
//!   in place without jumping back to Save As, and
//! - `File > Save As` / `File > Export` (PDF/CSV/HTML) open HarmonyOS's native `DocumentViewPicker`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use openharmony_ability_derive::ability;

use eframe_ohos_host as host;
use gridcraft_engine::Session;
use gridcraft_ui_egui::{Services, SheetApp};

#[derive(Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
}

fn read_stamp(path: &Path) -> Option<FileStamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some(FileStamp {
        len: meta.len(),
        modified: meta.modified().ok(),
    })
}

struct MirrorEntry {
    handle: u32,
    last_stamp: Option<FileStamp>,
}

/// Follow-up close/quit action deferred while waiting for an asynchronous `DocumentViewPicker.save`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingSaveAfter {
    close: bool,
    quit: bool,
}

/// Updates the deferred close/quit state after `SheetApp::ui` completes a frame.
///
/// A non-`saveChanges` save pick (e.g. `Ctrl+S` / `Save As` / `Export`) clears any stale deferred
/// close, while a pick launched while `saveChanges` was asking records `close = true` + `quit`.
fn reconcile_after_save(
    current: Option<PendingSaveAfter>,
    save_changes_quitting: Option<bool>,
    pick_started: bool,
) -> Option<PendingSaveAfter> {
    if !pick_started {
        return current;
    }
    save_changes_quitting.map(|quit| PendingSaveAfter { close: true, quit })
}

/// Shared non-blocking state between `Services::pick_save` and `GridCraft::host_tick`.
#[derive(Default)]
struct DesktopSaveBridge {
    /// Extension requested by the in-flight `pick_save` call (`"xlsx"`, `"pdf"`, `"csv"`, `"html"`).
    pending_ext: Option<String>,
    /// Monotonically incremented each time `services::pick_save` initiates a native save picker.
    pick_seq: u64,
}

/// Prepares a writable sandbox mirror path `<docs_root>/<handle>/<safe_name>` so upstream
/// GridCraft's desktop file commands (`file.open`, `file.save`, `file.export*`) operate on real
/// POSIX paths while `GridCraft::flush_modified_mirrors` mirrors every write back to the user's
/// HarmonyOS document URI handle.
fn prepare_mirror_path(docs_root: &Path, handle: u32, name: &str) -> std::io::Result<PathBuf> {
    let dir = docs_root.join(handle.to_string());
    std::fs::create_dir_all(&dir)?;
    let raw = Path::new(name)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("Book1.xlsx");
    let safe: String = raw
        .chars()
        .map(|c| match c {
            '/' | '\\' | '\0' => '_',
            other => other,
        })
        .collect();
    let final_name = if safe.is_empty() || safe == "." || safe == ".." {
        "Book1.xlsx".to_owned()
    } else {
        safe
    };
    Ok(dir.join(final_name))
}

/// The interface language last applied; the system tag arrives from ArkTS at ability creation,
/// which can be after eframe built the UI, so it is applied when it changes.
struct GridCraft {
    app: SheetApp,
    /// Whether the font catalog has been reported (diagnostics).
    fonts_reported: bool,
    language: gridcraft_ui_egui::i18n::Language,
    docs_root: PathBuf,
    save_bridge: Arc<Mutex<DesktopSaveBridge>>,
    mirrors: HashMap<PathBuf, MirrorEntry>,
    pending_after_save: Option<PendingSaveAfter>,
}

impl GridCraft {
    /// Flushes any sandbox mirror file rewritten by upstream `file.save` / `file.export*` back to
    /// its authorized HarmonyOS document URI handle via `host::write_handle`.
    fn flush_modified_mirrors(&mut self) {
        for (path, entry) in &mut self.mirrors {
            let Some(stamp) = read_stamp(path) else {
                continue;
            };
            if entry.last_stamp != Some(stamp)
                && let Ok(bytes) = std::fs::read(path)
            {
                entry.last_stamp = Some(stamp);
                host::write_handle(entry.handle, &bytes);
            }
        }
    }

    fn poll_file_deliveries(&mut self, ctx: &eframe::egui::Context) {
        // 1. Desktop `DocumentViewPicker.save` destination picks (Save As & Export PDF/CSV/HTML).
        while let Some(delivery) = host::take_save_pick() {
            let ext = self
                .save_bridge
                .lock()
                .ok()
                .and_then(|mut s| s.pending_ext.take())
                .unwrap_or_else(|| "xlsx".to_owned());
            let after_save = self.pending_after_save.take();
            match delivery {
                host::SavePickDelivery::Cancelled => {}
                host::SavePickDelivery::Saved { handle, name } => {
                    let target_name = host::doc_store::ensure_extension(&name, Some(&ext));
                    let Ok(mirror) = prepare_mirror_path(&self.docs_root, handle, &target_name)
                    else {
                        continue;
                    };
                    self.mirrors.insert(
                        mirror.clone(),
                        MirrorEntry {
                            handle,
                            last_stamp: None,
                        },
                    );
                    let path_str = mirror.to_string_lossy().into_owned();
                    let cmd = match ext.as_str() {
                        "pdf" => "file.exportPdf",
                        "csv" => "file.exportCsv",
                        "html" => "file.exportHtml",
                        _ => "file.save",
                    };
                    let ok = self
                        .app
                        .run(cmd, serde_json::json!({ "path": path_str }))
                        .is_ok();
                    if ok {
                        self.app.backstage = None;
                    } else {
                        self.app
                            .run_or_alert(cmd, serde_json::json!({ "path": path_str }));
                    }
                    self.flush_modified_mirrors();
                    if ok
                        && cmd == "file.save"
                        && let Some(after) = after_save
                        && after.close
                    {
                        self.app.run_or_alert(
                            "file.close",
                            serde_json::json!({ "force": true, "document": true }),
                        );
                        if after.quit {
                            self.app.request_quit(ctx);
                        }
                    }
                }
            }
        }

        // 2. Desktop `DocumentViewPicker.select` opens & drag-and-drop deliveries.
        for delivery in host::take_open_deliveries() {
            let host::OpenDelivery::File {
                handle,
                name,
                bytes,
            } = delivery
            else {
                continue;
            };
            if handle > 0
                && let Ok(mirror) = prepare_mirror_path(&self.docs_root, handle, &name)
                && std::fs::write(&mirror, &bytes).is_ok()
            {
                let stamp = read_stamp(&mirror);
                self.mirrors.insert(
                    mirror.clone(),
                    MirrorEntry {
                        handle,
                        last_stamp: stamp,
                    },
                );
                let path_str = mirror.to_string_lossy().into_owned();
                self.app.open_path(&path_str);
            } else {
                let b64 = host::base64_encode(&bytes);
                self.app.run_or_alert(
                    "file.open",
                    serde_json::json!({ "name": name, "base64": b64 }),
                );
            }
        }
        // Keep legacy inbox drained so deliveries are never processed twice.
        if let Ok(mut q) = host::inbox().lock() {
            q.clear();
        }
    }
}

impl eframe::App for GridCraft {
    fn raw_input_hook(&mut self, ctx: &eframe::egui::Context, raw: &mut eframe::egui::RawInput) {
        self.app.raw_input_hook(ctx, raw);
        self.app.before_input(ctx);
    }

    fn logic(&mut self, ctx: &eframe::egui::Context, _frame: &mut eframe::Frame) {
        self.app.logic(ctx);
        self.app.close_path(ctx);
        self.flush_modified_mirrors();
    }

    fn ui(&mut self, ui: &mut eframe::egui::Ui, frame: &mut eframe::Frame) {
        let save_changes_quitting = self
            .app
            .dialog
            .as_ref()
            .filter(|d| d.name() == "saveChanges")
            .map(|d| d.values.get("quit").and_then(|v| v.as_bool()) == Some(true));
        let pick_seq_before = self.save_bridge.lock().map(|s| s.pick_seq).unwrap_or(0);
        gridcraft_ui_egui::framework::before_ui(ui.ctx(), frame);
        self.app.ui(ui);
        self.flush_modified_mirrors();
        let pick_seq_after = self
            .save_bridge
            .lock()
            .map(|s| s.pick_seq)
            .unwrap_or(pick_seq_before);
        self.pending_after_save = reconcile_after_save(
            self.pending_after_save,
            save_changes_quitting,
            pick_seq_after != pick_seq_before,
        );
    }
}

impl host::HostApp for GridCraft {
    fn host_tick(&mut self, ctx: &eframe::egui::Context, state: &host::HostState) {
        self.poll_file_deliveries(ctx);
        if !self.fonts_reported {
            if gridcraft_ui_egui::fonts::scan_done() {
                self.fonts_reported = true;
                let families = gridcraft_ui_egui::fonts::families();
                let cjk: Vec<&str> = families
                    .iter()
                    .filter(|name| {
                        name.chars().any(|c| !c.is_ascii())
                            || name.to_ascii_lowercase().contains("cjk")
                            || name.to_ascii_lowercase().contains("harmony")
                            || name.to_ascii_lowercase().contains("noto")
                            || name.to_ascii_lowercase().contains("hei")
                            || name.to_ascii_lowercase().contains("song")
                            || name.to_ascii_lowercase().contains("kai")
                            || name.to_ascii_lowercase().contains("ming")
                    })
                    .map(String::as_str)
                    .take(20)
                    .collect();
                ohos_hilog_binding::hilog_info!(
                    format!("fonts: {} families, cjk-ish {:?}", families.len(), cjk).as_str()
                );
            } else {
                // Keep waking lightly while the startup font scan runs so `rebind_workbook_fonts`
                // settles during launch rather than flashing a font-gate frame on the first mouse move.
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            }
        }
        let language = state
            .language
            .as_deref()
            .and_then(gridcraft_ui_egui::i18n::Language::parse)
            .unwrap_or_else(gridcraft_ui_egui::i18n::Language::system);
        if language != self.language {
            self.language = language;
            self.app.ui.language = language;
            let effective_dark = ctx.theme() == eframe::egui::Theme::Dark;
            SheetApp::setup_context_for_language(ctx, effective_dark, language);
            ctx.request_repaint();
        }
    }

    fn save_finished(&mut self, _name: &str) {}
}

/// Desktop host services: native save/open pickers, printing, links, pictures, and clipboard go
/// through `eframe-ohos-host` without enabling GridCraft's web `download` mode.
fn services(save_bridge: Arc<Mutex<DesktopSaveBridge>>) -> Services {
    Services {
        open_async: Some(Box::new(|| host::request_open())),
        pick_save: Some(Box::new(move |suggested: &str| {
            let ext = Path::new(suggested)
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase)
                .filter(|e| matches!(e.as_str(), "xlsx" | "json" | "csv" | "html" | "pdf"))
                .unwrap_or_else(|| "xlsx".to_owned());
            let file_name = host::doc_store::ensure_extension(suggested, Some(&ext));
            let suffix_choices = host::doc_store::format_suffix_choices([ext.as_str()]);
            if let Ok(mut bridge) = save_bridge.lock() {
                bridge.pending_ext = Some(ext);
                bridge.pick_seq = bridge.pick_seq.wrapping_add(1);
            }
            host::request_save_pick(&file_name, &suffix_choices);
            // Non-blocking: ArkTS delivers the chosen URI handle to `GridCraft::poll_file_deliveries`.
            None
        })),
        print: Some(Box::new(|pdf| host::queue_print(pdf))),
        pick_picture_async: Some(Box::new(|inbox| host::request_picture(inbox))),
        open_url: Some(Box::new(|url| host::request_url(url))),
        copy_html: Some(Box::new(|html, plain| host::clipboard::set_html(html, plain))),
        paste_text: Some(Box::new(|| host::clipboard::get_text())),
        paste_html: Some(Box::new(|| host::clipboard::get_html())),
        paste_image: Some(Box::new(|| {
            host::clipboard::get_image()
                .and_then(|img| image::RgbaImage::from_raw(img.width, img.height, img.rgba))
        })),
        ..Services::default()
    }
}

#[ability]
fn openharmony_app(app: openharmony_ability::OpenHarmonyApp) {
    ohos_hilog_binding::hilog_info!("GridCraft ability entry reached");
    gridcraft_ui_egui::set_harbor_update_hook(host::harbor_feed::check_app_update_tuple);
    // Start scanning /system/fonts immediately while the ArkUI surface and EGL context initialize,
    // so the catalog is ready during startup instead of triggering a late rebind flash.
    gridcraft_ui_egui::fonts::start_scan();
    host::ENTRY_RAN.store(true, std::sync::atomic::Ordering::Relaxed);
    host::log_info("ability entry reached");
    let docs_root = host::app_data_dir(&app)
        .map(|p| p.join("ohos-docs"))
        .unwrap_or_else(|| std::env::temp_dir().join("gridcraft-ohos-docs"));
    let result = host::run("GridCraft", app, move |cc| {
        host::log_info("app creator");
        let dark = host::system_dark().unwrap_or(true);
        let language = host::system_language_tag()
            .as_deref()
            .and_then(gridcraft_ui_egui::i18n::Language::parse)
            .unwrap_or_else(gridcraft_ui_egui::i18n::Language::system);
        // Install the shared `craft_ui` framework runtime so close_path / unsaved-changes prompts
        // hold CloseRequested cleanly until the user answers Save / Don't Save / Cancel.
        gridcraft_ui_egui::framework::install_headless(&cc.egui_ctx);
        // The system fonts (including the CJK faces) come from `SheetApp`'s own setup (the font
        // scan was already started at ability entry).
        SheetApp::setup_context_for_language(&cc.egui_ctx, dark, language);
        let mut session = Session::new();
        if session.documents().is_empty() {
            session.new_workbook();
        }
        let save_bridge = Arc::new(Mutex::new(DesktopSaveBridge::default()));
        let mut app = SheetApp::new(session, services(Arc::clone(&save_bridge)));
        // Follow the system's light/dark setting dynamically (`view.theme: system`) so live OS
        // theme toggles switch immediately via `raw_input.system_theme`, while still respecting
        // manual overrides in View -> Display Theme.
        app.ui.dark = dark;
        let _ = app.run("view.theme", serde_json::json!({"mode": "system"}));
        app.ui.language = language;
        // GridCraft draws its own title bar and the window buttons at its right end (as the desktop
        // app does on Linux); eframe turns those clicks into viewport commands.
        app.window_controls = true;
        Box::new(GridCraft {
            app,
            language,
            fonts_reported: false,
            docs_root,
            save_bridge,
            mirrors: HashMap::new(),
            pending_after_save: None,
        })
    });
    ohos_hilog_binding::hilog_info!(format!("GridCraft run_native returned {result:?}").as_str());
    host::set_last_result(format!("{result:?}"));
    log::info!("GridCraft eframe entry returned: {result:?}");
}

// Export the shared HarmonyOS NAPI bridge surface from `eframe-ohos-host`.
host::export_napi_bridge!();

#[cfg(test)]
mod tests {
    use super::{PendingSaveAfter, reconcile_after_save};

    #[test]
    fn reconcile_after_save_tracks_async_quit_and_close_dialog() {
        // Normal Save As / Ctrl+S on an unsaved workbook must not queue close/quit.
        assert_eq!(reconcile_after_save(None, None, true), None);

        // Save Changes? (quit=true) launching DocumentViewPicker queues close + quit.
        let queued_quit = reconcile_after_save(None, Some(true), true);
        assert_eq!(
            queued_quit,
            Some(PendingSaveAfter {
                close: true,
                quit: true
            })
        );

        // Subsequent UI frames before picker delivery must preserve the queued follow-up.
        assert_eq!(reconcile_after_save(queued_quit, None, false), queued_quit);

        // File -> Close's Save Changes? (quit=false) queues closing the workbook only.
        let queued_doc_close = reconcile_after_save(None, Some(false), true);
        assert_eq!(
            queued_doc_close,
            Some(PendingSaveAfter {
                close: true,
                quit: false
            })
        );

        // Starting another non-saveChanges save picker clears any stale follow-up.
        assert_eq!(reconcile_after_save(queued_quit, None, true), None);
    }
}
