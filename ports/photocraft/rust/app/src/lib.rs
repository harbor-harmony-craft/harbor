//! PhotoCraft on the shared HarmonyOS shell (`ports/shell`): zero patches to `upstream/photocraft/`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use craft::host::{FileError, Files, PendingPick, PickId, PickKind, PickRequest, Picked, WriteIntent};
use craft::i18n::Han;
use craft::settings::SettingsStore;
use craft::ui::fonts::{FontCandidates, OnDemandFonts, SystemCandidates, han_for_locale};
use craft::ui::shell::{Frame, MacInset};
use craft::window::policy::{Decision, Desktop, DesktopKind};
use eframe::egui;
use eframe_ohos_host as host;
use openharmony_ability_derive::ability;
use photocraft_doc::Document;
use photocraft_engine::Session;
use photocraft_ui_egui::theme::AppTheme;
use photocraft_ui_egui::{ExportSettings, PhotocraftApp, Services};

/// Bridges `craft::host::Files` to the shared HarmonyOS ArkTS picker/URI bridge in
/// `eframe-ohos-host` with desktop Save / in-place `Ctrl+S` overwrite / Save As / Cancel.
struct OhosFiles {
    next_id: AtomicU64,
    state: Mutex<OhosFilesState>,
}

#[derive(Default)]
struct OhosFilesState {
    pending_open: Option<PickId>,
    pending_save_pick: Option<PickId>,
    pending_save_bytes: Option<(PickId, String)>,
    answers: HashMap<u64, Picked>,
}

impl OhosFiles {
    fn new() -> Self {
        Self {
            next_id: AtomicU64::new(1),
            state: Mutex::new(OhosFilesState::default()),
        }
    }

    fn alloc(&self) -> PickId {
        PickId(self.next_id.fetch_add(1, Ordering::Relaxed))
    }

    fn poll_deliveries(&self, drop_inbox: &Arc<Mutex<Vec<(String, Vec<u8>)>>>) {
        while let Some(delivery) = host::take_save_pick() {
            if let Ok(mut st) = self.state.lock()
                && let Some(id) = st.pending_save_pick.take()
            {
                let picked = match delivery {
                    host::SavePickDelivery::Saved { handle, name } => Picked::Saved {
                        path: host::doc_store::uri_path(handle, &name),
                        file_type: Some(0),
                    },
                    host::SavePickDelivery::Cancelled => Picked::Cancelled,
                };
                st.answers.insert(id.0, picked);
            }
        }
        let deliveries = host::take_open_deliveries();
        if !deliveries.is_empty() {
            let pending_id = self
                .state
                .lock()
                .ok()
                .and_then(|mut st| st.pending_open.take());
            let mut batch: Vec<(String, Vec<u8>)> = Vec::new();
            let mut inbox_items: Vec<(String, Vec<u8>)> = Vec::new();
            let mut cancelled = false;
            for delivery in deliveries {
                match delivery {
                    host::OpenDelivery::Cancelled => cancelled = true,
                    host::OpenDelivery::File { name, bytes, .. } => {
                        if pending_id.is_some() {
                            batch.push((name, bytes));
                        } else {
                            inbox_items.push((name, bytes));
                        }
                    }
                }
            }
            if let Some(id) = pending_id
                && let Ok(mut st) = self.state.lock()
            {
                if !batch.is_empty() {
                    st.answers.insert(id.0, Picked::Contents(batch));
                } else if cancelled {
                    st.answers.insert(id.0, Picked::Cancelled);
                }
            }
            if !inbox_items.is_empty()
                && let Ok(mut inbox) = drop_inbox.lock()
            {
                inbox.extend(inbox_items);
            }
        }
        if let Ok(mut q) = host::inbox().lock() {
            q.clear();
        }
    }

    fn on_save_finished(&self, saved_name: &str) {
        if let Ok(mut st) = self.state.lock()
            && let Some((id, fallback_name)) = st.pending_save_bytes.take()
        {
            let name = if saved_name.is_empty() {
                fallback_name
            } else {
                saved_name.to_owned()
            };
            st.answers.insert(
                id.0,
                Picked::Saved {
                    path: PathBuf::from(name),
                    file_type: None,
                },
            );
        }
    }
}

impl Files for OhosFiles {
    fn pick(&self, request: PickRequest) -> PickId {
        let id = self.alloc();
        if request.kind == PickKind::Save {
            let default_ext = request.suggested_extension.as_deref().or_else(|| {
                request
                    .filters
                    .first()
                    .and_then(|f| f.extensions.first())
                    .map(String::as_str)
            });
            let suggested = host::doc_store::ensure_extension(
                request.file_name.as_deref().unwrap_or("Untitled.psd"),
                default_ext.or(Some("psd")),
            );
            let exts = host::doc_store::format_suffix_choices(
                request
                    .filters
                    .iter()
                    .flat_map(|f| f.extensions.iter().map(String::as_str)),
            );
            if let Ok(mut st) = self.state.lock() {
                st.pending_save_pick = Some(id);
            }
            host::request_save_pick(&suggested, &exts);
            return id;
        }
        let filters = format_pick_filters(&request.filters);
        if let Ok(mut st) = self.state.lock() {
            st.pending_open = Some(id);
        }
        host::request_open_with(&filters, request.kind == PickKind::OpenMany);
        id
    }

    fn take_answer(&self, id: PickId) -> Option<Picked> {
        self.state.lock().ok()?.answers.remove(&id.0)
    }

    fn forget(&self, id: PickId) {
        if let Ok(mut st) = self.state.lock() {
            st.answers.remove(&id.0);
            if st.pending_open == Some(id) {
                st.pending_open = None;
            }
            if st.pending_save_pick == Some(id) {
                st.pending_save_pick = None;
            }
            if st.pending_save_bytes.as_ref().is_some_and(|(p, _)| *p == id) {
                st.pending_save_bytes = None;
            }
        }
    }

    fn pending_pick(&self) -> Option<PendingPick> {
        None
    }

    fn read(&self, path: &Path) -> Result<Vec<u8>, FileError> {
        host::read_path(path).map_err(FileError::from)
    }

    fn write(&self, path: &Path, bytes: &[u8], _intent: WriteIntent) -> Result<bool, FileError> {
        host::write_path(path, bytes)
            .map(|()| true)
            .map_err(FileError::from)
    }

    fn last_folder(&self, _purpose: &str) -> Option<PathBuf> {
        None
    }

    fn save(&self, request: PickRequest, bytes: Vec<u8>) -> PickId {
        let id = self.alloc();
        let name = request.file_name.unwrap_or_else(|| "Untitled.psd".to_owned());
        if let Ok(mut st) = self.state.lock() {
            st.pending_save_bytes = Some((id, name.clone()));
        }
        host::queue_save(&name, &bytes);
        id
    }

    fn can_pick(&self) -> bool {
        true
    }

    fn browser_saves(&self) -> bool {
        false
    }
}

/// Supplies HarmonyOS `/system/fonts` to `craft::ui::fonts::OnDemandFonts` so CJK, emoji,
/// and other non-Latin UI scripts render crisply without patching `upstream/photocraft`.
struct OhosFontCandidates;

const OHOS_CJK_FONTS: &[&str] = &[
    "/system/fonts/HarmonyOS_Sans_SC.ttf",
    "/system/fonts/HarmonyOS_Sans_SC_Regular.ttf",
    "/system/fonts/HarmonyOS_Sans_TC.ttf",
    "/system/fonts/NotoSansCJK-Regular.ttc",
    "/system/fonts/DroidSansFallback.ttf",
];

impl FontCandidates for OhosFontCandidates {
    fn files(&self, script: &str, han: Option<Han>) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let preferred: &[&str] = match script {
            "Zsym" | "Zsye" => &[
                "/system/fonts/HMOSColorEmojiCompat.ttf",
                "/system/fonts/NotoColorEmoji.ttf",
                "/system/fonts/HarmonyOS_Sans_SC.ttf",
            ],
            _ if matches!(han, Some(Han::Traditional)) => &[
                "/system/fonts/HarmonyOS_Sans_TC.ttf",
                "/system/fonts/HarmonyOS_Sans_SC.ttf",
                "/system/fonts/HarmonyOS_Sans_SC_Regular.ttf",
            ],
            _ => OHOS_CJK_FONTS,
        };
        for path in preferred {
            let p = PathBuf::from(path);
            if p.is_file() {
                out.push(p);
            }
        }
        if let Ok(entries) = std::fs::read_dir("/system/fonts") {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_file()
                    && p.extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "ttf" | "otf" | "ttc"))
                    && !out.contains(&p)
                {
                    out.push(p);
                }
            }
        }
        out
    }

    fn covers(&self, data: &[u8], c: char) -> Option<u32> {
        SystemCandidates.covers(data, c)
    }
}

struct PhotoCraftHostApp {
    app: Box<PhotocraftApp>,
    files: Arc<OhosFiles>,
    drop_inbox: Arc<Mutex<Vec<(String, Vec<u8>)>>>,
    language: Option<String>,
    applied_ui_lang: String,
    last_dark: Option<bool>,
}

impl eframe::App for PhotoCraftHostApp {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        if let Some(is_dark) = host::system_dark()
            && self.last_dark != Some(is_dark)
        {
            self.last_dark = Some(is_dark);
            raw.events.push(egui::Event::SystemTheme(if is_dark {
                egui::Theme::Dark
            } else {
                egui::Theme::Light
            }));
        }
        self.app.raw_input_hook(ctx, raw);
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.app.logic(ctx, frame);
        let ui_lang = self.app.session.prefs().interface.language.clone();
        if ui_lang != self.applied_ui_lang {
            self.applied_ui_lang = ui_lang.clone();
            let resolved = photocraft_ui_egui::i18n::Lang::from_pref(&ui_lang);
            OnDemandFonts::new(
                Arc::new(OhosFontCandidates),
                han_for_locale(resolved.code(), self.language.as_deref()),
            )
            .install(ctx);
            ctx.request_repaint();
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.app.ui(ui, frame);
    }

    fn on_exit(&mut self) {
        self.app.on_exit();
    }
}

impl host::HostApp for PhotoCraftHostApp {
    fn host_tick(&mut self, ctx: &egui::Context, state: &host::HostState) {
        self.files.poll_deliveries(&self.drop_inbox);
        if state.language != self.language {
            self.language = state.language.clone();
            if let Some(tag) = state.language.as_deref()
                && self.app.session.prefs().interface.language == "auto"
            {
                let lang = photocraft_ui_egui::i18n::Lang::from_pref(tag);
                if lang != photocraft_ui_egui::i18n::Lang::EN {
                    self.app.session.edit_prefs(|p| p.interface.language = lang.code().to_owned());
                }
            }
            ctx.request_repaint();
        }
    }

    fn save_finished(&mut self, name: &str) {
        self.files.on_save_finished(name);
    }
}

#[ability]
fn openharmony_app(app: openharmony_ability::OpenHarmonyApp) {
    ohos_hilog_binding::hilog_info!("PhotoCraft ability entry reached");
    photocraft_ui_egui::set_harbor_update_hook(host::harbor_feed::check_app_update_tuple);
    host::ENTRY_RAN.store(true, Ordering::Relaxed);
    host::log_info("photocraft ability entry reached");
    let pref_dir = host::app_data_dir(&app);
    let mut wgpu_setup = photocraft_ui_egui::gpu_canvas::wgpu_setup();
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(ref mut create) = wgpu_setup {
        // wgpu-hal 30.0 supports RawWindowHandle::OhosNdk natively on the EGL/GLES 3.x backend.
        create.instance_descriptor.backends = eframe::wgpu::Backends::GL;
    }
    let mut options = eframe::NativeOptions::default();
    options.renderer = eframe::Renderer::Wgpu;
    options.wgpu_options = eframe::egui_wgpu::WgpuConfiguration {
        wgpu_setup,
        ..Default::default()
    };
    let result = host::run_with_options("PhotoCraft", app, options, move |cc| {
        host::log_info("photocraft app creator");
        let ctx = cc.egui_ctx.clone();

        // Reserve the top-right band for HarmonyOS PC's native minimize/maximize/close buttons
        // (`setWindowDecorVisible(false)` + `setWindowTitleButtonVisible(true, true, true)`).
        let frame = Frame::Inset(MacInset {
            leading: 148.0,
            centre_from_top: 19.0,
            lights_right: true,
        });
        let desktop = Desktop {
            kind: DesktopKind::Other,
            ssd: None,
            gtk_theme: None,
            icon_theme: None,
        };
        let decision = Decision {
            frame,
            overridden: None,
            desktop,
        };
        PhotocraftApp::setup_window(&ctx, AppTheme::default(), decision, pref_dir.as_deref());

        let lang_tag = host::system_language_tag();
        let resolved_lang = lang_tag
            .as_deref()
            .map(photocraft_ui_egui::i18n::Lang::from_pref)
            .unwrap_or(photocraft_ui_egui::i18n::Lang::EN);
        OnDemandFonts::new(
            Arc::new(OhosFontCandidates),
            han_for_locale(resolved_lang.code(), lang_tag.as_deref()),
        )
        .install(&ctx);

        let catalog = craft::font_manager::Catalog::global();
        catalog.set_app_dirs(vec![PathBuf::from("/system/fonts")]);
        catalog.scan_in_background();

        let files = Arc::new(OhosFiles::new());
        let drop_inbox: Arc<Mutex<Vec<(String, Vec<u8>)>>> = Arc::new(Mutex::new(Vec::new()));
        let settings = SettingsStore::open_with(photocraft_engine::prefs::store_options(
            pref_dir.as_deref(),
        ));
        let memo_path_load = pref_dir.as_ref().map(|d| d.join("gpu-memo.json"));
        let memo_path_save = memo_path_load.clone();
        let services = Services {
            import: Some(Box::new(
                |name: &str, bytes: &[u8], opts: &photocraft_io::ImportOptions| {
                    photocraft_io::import_with_options(name, bytes, opts)
                        .map(|r| (r.document, r.warnings))
                        .map_err(|e| e.to_string())
                },
            )),
            export: Some(Box::new(
                |doc: &Document, path: &str, settings: &ExportSettings| {
                    let opts = settings.io_options();
                    photocraft_io::export(doc, path, &opts)
                        .map(|r| (r.bytes, r.warnings))
                        .map_err(|e| e.to_string())
                },
            )),
            files: Some(files.clone()),
            inbox: Some(drop_inbox.clone()),
            settings: Some(settings),
            write: Some(Box::new(|path: &str, bytes: &[u8]| {
                host::write_path(Path::new(path), bytes).map_err(|e| e.to_string())
            })),
            write_new: Some(Box::new(|path: &str, bytes: &[u8]| {
                host::write_path(Path::new(path), bytes).map_err(|e| e.to_string())
            })),
            open_url: Some(Box::new(|url: &str| {
                host::request_url(url);
                Ok(())
            })),
            clipboard_get_image: Some(Box::new(|| {
                Ok(host::clipboard::get_image().map(|img| (img.width, img.height, img.rgba)))
            })),
            clipboard_set_image: Some(Box::new(|w: u32, h: u32, rgba: &[u8]| {
                host::clipboard::set_image(w, h, rgba)
            })),
            load_gpu_memo: Some(Box::new(move || {
                memo_path_load
                    .as_ref()
                    .and_then(|p| std::fs::read_to_string(p).ok())
            })),
            save_gpu_memo: Some(Box::new(move |text: &str| {
                if let Some(p) = &memo_path_save {
                    std::fs::write(p, text).map_err(|e| e.to_string())?;
                }
                Ok(())
            })),
            ..Services::default()
        };

        let session = Session::new();
        let mut photo_app = PhotocraftApp::with_context(ctx.clone(), session, services);
        photo_app.open_suite(&ctx, pref_dir.as_deref());
        photo_app.background_jobs = true;

        // Wire PhotoCraft's wgpu GPU canvas & compositor so HarmonyOS renders on the hardware GPU
        // and Help > System Info reports the real adapter, driver, backend, and GPU compositor.
        photo_app.perf.gpu_info.preference = "auto".into();
        photo_app.perf.gpu_info.selected = "gl".into();
        photo_app.perf.gpu_info.present = "AutoVsync".into();
        photo_app.perf.gpu_info.canvas = "cpu".into();
        if let Some(rs) = cc.wgpu_render_state.clone() {
            let adapter_info = rs.adapter.get_info();
            host::log_info(&format!(
                "photocraft wgpu adapter: {} ({:?}, {:?}, {})",
                adapter_info.name, adapter_info.device_type, adapter_info.backend, adapter_info.driver
            ));
            photo_app.perf.gpu_info.set_adapter(&adapter_info);
            photo_app.perf.gpu_info.set_available(&rs.available_adapters);
            photocraft_ui_egui::texel_guard::install(&ctx, &adapter_info);
            let software_window = adapter_info.device_type == eframe::wgpu::DeviceType::Cpu;
            if !software_window
                && photo_app.session.prefs().performance.effective_rendering_mode()
                    != photocraft_engine::prefs::RenderingMode::Cpu
            {
                photo_app.set_wgpu(rs);
                photo_app.start_compositor(&ctx);
            } else {
                photo_app.watch_window_device(&rs.device);
            }
        } else {
            host::log_info("photocraft wgpu_render_state unavailable; falling back to CPU compositor");
        }
        if photo_app.session.prefs().interface.language == "auto"
            && resolved_lang != photocraft_ui_egui::i18n::Lang::EN
        {
            photo_app
                .session
                .edit_prefs(|p| p.interface.language = resolved_lang.code().to_owned());
        }

        Box::new(PhotoCraftHostApp {
            app: photo_app,
            files,
            drop_inbox,
            language: lang_tag,
            applied_ui_lang: String::new(),
            last_dark: None,
        })
    });
    ohos_hilog_binding::hilog_info!(format!("PhotoCraft run_native returned {result:?}").as_str());
    host::set_last_result(format!("{result:?}"));
}

fn format_pick_filters(filters: &[craft::host::FileFilter]) -> String {
    if filters.is_empty() {
        return String::new();
    }
    if filters
        .iter()
        .any(|f| f.extensions.iter().any(|e| e == "*" || e == ".*"))
    {
        return "*".to_owned();
    }
    let mut entries = Vec::new();
    for f in filters {
        let exts: Vec<String> = f
            .extensions
            .iter()
            .map(|e| e.trim().trim_start_matches('.').to_ascii_lowercase())
            .filter(|e| !e.is_empty())
            .map(|e| format!(".{e}"))
            .collect();
        if !exts.is_empty() {
            entries.push(format!("{}|{}", f.name, exts.join(",")));
        }
    }
    entries.join(";")
}

host::export_napi_bridge!();
