//! DeckCraft on the shared HarmonyOS shell (`ports/shell`): zero patches to `upstream/deckcraft/`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use craft::host::target::ShellInfo;
use craft::host::{
    AppInfo, FileError, Files, Host, PendingPick, PickId, PickKind, PickRequest, Picked, Wake,
    WriteIntent,
};
use craft::platform::clipboard::{
    Clipboard, ClipboardBackend, ClipboardError, ClipboardImage, Flavor, HTML, TEXT,
};
use craft::platform::open::{DroppedFile, FileIntake, IntakeSender};
use craft::settings::Location;
use craft::ui::runtime::InstallSpec;
use craft::ui::runtime::env::SystemReader;
use craft::ui::shell::embed;
use craft::window::policy::{Decision, Desktop, DesktopKind, Frame, MacInset};
use craft::window::system::NoWindows;
use deckcraft_ui_egui::{Platform, SlideApp};
use eframe::egui;
use eframe_ohos_host as host;
use openharmony_ability_derive::ability;

const ICON_128: &[u8] = include_bytes!(
    "../../../../../upstream/deckcraft/assets/app-icon/hicolor/128x128/apps/ai.storyteller.deckcraft.png"
);

/// Bridges `craft::host::Files` to the shared HarmonyOS ArkTS picker/URI bridge in
/// `eframe-ohos-host` with full desktop Save / in-place `Ctrl+S` overwrite / Save As / Cancel.
struct OhosFiles {
    next_id: AtomicU64,
    state: Mutex<OhosFilesState>,
}

#[derive(Default)]
struct OhosFilesState {
    pending_open: Option<PickId>,
    pending_save_pick: Option<PickId>,
    pending_save_bytes: Option<(PickId, String, Vec<u8>, bool)>,
    pending_picture: Option<PickId>,
    open_handles: HashMap<String, u32>,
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

    fn poll_deliveries(&self, intake: &IntakeSender) {
        while let Some(delivery) = host::take_picture_delivery() {
            if let Ok(mut st) = self.state.lock()
                && let Some(id) = st.pending_picture.take()
            {
                let picked = match delivery {
                    host::PictureDelivery::Image { name, bytes } => {
                        Picked::Contents(vec![(name, bytes)])
                    }
                    host::PictureDelivery::Cancelled => Picked::Cancelled,
                };
                st.answers.insert(id.0, picked);
            }
        }
        while let Some(delivery) = host::take_save_pick() {
            let mut pending_write: Option<(u32, Vec<u8>)> = None;
            if let Ok(mut st) = self.state.lock() {
                if let Some((id, _fallback, bytes, record_file)) = st.pending_save_bytes.take() {
                    match delivery {
                        host::SavePickDelivery::Saved { handle, name } => {
                            if record_file {
                                st.open_handles.insert(name.clone(), handle);
                                st.answers.insert(
                                    id.0,
                                    Picked::Saved {
                                        path: host::doc_store::uri_path(handle, &name),
                                        file_type: None,
                                    },
                                );
                            } else {
                                st.answers.insert(id.0, Picked::Downloaded(name));
                            }
                            pending_write = Some((handle, bytes));
                        }
                        host::SavePickDelivery::Cancelled => {
                            st.answers.insert(id.0, Picked::Cancelled);
                        }
                    }
                } else if let Some(id) = st.pending_save_pick.take() {
                    let picked = match delivery {
                        host::SavePickDelivery::Saved { handle, name } => {
                            st.open_handles.insert(name.clone(), handle);
                            Picked::Saved {
                                path: host::doc_store::uri_path(handle, &name),
                                file_type: None,
                            }
                        }
                        host::SavePickDelivery::Cancelled => Picked::Cancelled,
                    };
                    st.answers.insert(id.0, picked);
                }
            }
            if let Some((handle, bytes)) = pending_write {
                host::write_handle(handle, &bytes);
            }
        }
        let deliveries = host::take_open_deliveries();
        if !deliveries.is_empty() {
            let mut batch: Vec<(String, Vec<u8>)> = Vec::new();
            let mut dropped: Vec<DroppedFile> = Vec::new();
            let pending_id = self
                .state
                .lock()
                .ok()
                .and_then(|mut st| st.pending_open.take());
            let mut cancelled = false;
            for delivery in deliveries {
                match delivery {
                    host::OpenDelivery::Cancelled => cancelled = true,
                    host::OpenDelivery::File {
                        handle,
                        name,
                        bytes,
                    } => {
                        if handle > 0
                            && let Ok(mut st) = self.state.lock()
                        {
                            st.open_handles.insert(name.clone(), handle);
                        }
                        if pending_id.is_some() {
                            batch.push((name, bytes));
                        } else {
                            let path = if handle > 0 {
                                host::doc_store::uri_path(handle, &name)
                            } else {
                                PathBuf::from(&name)
                            };
                            dropped.push(DroppedFile {
                                path: Some(path),
                                name,
                                bytes: Some(Arc::from(bytes)),
                            });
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
            if !dropped.is_empty() {
                intake.dropped(dropped);
            }
        }
        if let Ok(mut q) = host::inbox().lock() {
            q.clear();
        }
    }

    fn on_save_finished(&self, _saved_name: &str) {}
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
                request.file_name.as_deref().unwrap_or("Presentation.pptx"),
                default_ext.or(Some("pptx")),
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
        let wants_image = request.purpose == "picture"
            || request.filters.iter().any(|f| {
                f.extensions
                    .iter()
                    .any(|e| matches!(e.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif"))
            });
        if wants_image {
            if let Ok(mut st) = self.state.lock() {
                st.pending_picture = Some(id);
            }
            host::request_picture_dialog();
        } else {
            let filters = format_pick_filters(&request.filters);
            if let Ok(mut st) = self.state.lock() {
                st.pending_open = Some(id);
            }
            host::request_open_with(&filters, request.kind == PickKind::OpenMany);
        }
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
            if st
                .pending_save_bytes
                .as_ref()
                .is_some_and(|(p, _, _, _)| *p == id)
            {
                st.pending_save_bytes = None;
            }
            if st.pending_picture == Some(id) {
                st.pending_picture = None;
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
        let name = request
            .file_name
            .unwrap_or_else(|| "Presentation.pptx".to_owned());
        if !request.save_as
            && let Ok(mut st) = self.state.lock()
            && let Some(handle) = st.open_handles.get(&name).copied()
        {
            st.answers.insert(
                id.0,
                Picked::Saved {
                    path: host::doc_store::uri_path(handle, &name),
                    file_type: None,
                },
            );
            drop(st);
            host::write_handle(handle, &bytes);
            return id;
        }
        let ext = Path::new(&name)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("pptx");
        let suggested = host::doc_store::ensure_extension(&name, Some(ext));
        let exts = host::doc_store::format_suffix_choices([ext]);
        if let Ok(mut st) = self.state.lock() {
            st.pending_save_bytes = Some((id, suggested.clone(), bytes, request.save_as));
        }
        host::request_save_pick(&suggested, &exts);
        id
    }

    fn can_pick(&self) -> bool {
        true
    }

    fn browser_saves(&self) -> bool {
        true
    }
}

struct OhosClipboard;

impl ClipboardBackend for OhosClipboard {
    fn write(&mut self, flavors: &[Flavor]) -> Result<usize, ClipboardError> {
        if flavors.is_empty() {
            host::clipboard::set_text("");
            return Ok(0);
        }
        let mut html: Option<(usize, String)> = None;
        let mut text: Option<(usize, String)> = None;
        for (idx, flavor) in flavors.iter().enumerate() {
            if flavor.mime == HTML && html.is_none() {
                if let Ok(s) = String::from_utf8(flavor.data.clone()) {
                    html = Some((idx, s));
                }
            } else if flavor.mime == TEXT && text.is_none() {
                if let Ok(s) = String::from_utf8(flavor.data.clone()) {
                    text = Some((idx, s));
                }
            }
        }
        if let Some((idx, html_str)) = html {
            let plain = text.map(|(_, s)| s).unwrap_or_default();
            host::clipboard::set_html(&html_str, &plain).map_err(|_| ClipboardError::Unavailable)?;
            Ok(idx)
        } else if let Some((idx, plain)) = text {
            host::clipboard::set_text(&plain);
            Ok(idx)
        } else {
            Ok(0)
        }
    }

    fn read(&mut self, mimes: &[&str], limit: u64) -> Result<Option<Flavor>, ClipboardError> {
        for &mime in mimes {
            if mime == HTML {
                if let Some(html) = host::clipboard::get_html() {
                    let bytes = html.into_bytes();
                    if bytes.len() as u64 > limit {
                        return Err(ClipboardError::TooLarge { limit });
                    }
                    return Ok(Some(Flavor::new(HTML, bytes)));
                }
            } else if mime == TEXT {
                if let Some(text) = host::clipboard::get_text() {
                    let bytes = text.replace("\r\n", "\n").into_bytes();
                    if bytes.len() as u64 > limit {
                        return Err(ClipboardError::TooLarge { limit });
                    }
                    return Ok(Some(Flavor::new(TEXT, bytes)));
                }
            }
        }
        Ok(None)
    }

    fn read_image(&mut self, limit: u64) -> Result<Option<ClipboardImage>, ClipboardError> {
        let Some(img) = host::clipboard::get_image() else {
            return Ok(None);
        };
        if img.rgba.len() as u64 > limit {
            return Err(ClipboardError::TooLarge { limit });
        }
        Ok(Some(ClipboardImage {
            width: img.width,
            height: img.height,
            rgba: img.rgba,
        }))
    }

    fn read_files(&mut self, _limit: usize) -> Result<Option<Vec<PathBuf>>, ClipboardError> {
        Ok(None)
    }

    fn has(&mut self, mimes: &[&str]) -> bool {
        mimes
            .iter()
            .any(|&m| m == TEXT || m == HTML || m.starts_with("image/"))
    }
}

const OHOS_CJK_FONTS: &[&str] = &[
    "/system/fonts/HarmonyOS_Sans_SC.ttf",
    "/system/fonts/HarmonyOS_Sans_SC_Regular.ttf",
    "/system/fonts/HarmonyOS_Sans_TC.ttf",
    "/system/fonts/NotoSansCJK-Regular.ttc",
    "/system/fonts/DroidSansFallback.ttf",
];

fn register_ohos_slide_fonts() {
    let db = deckcraft_fonts::FontDb::global();
    let mut primary_loaded: Option<PathBuf> = None;
    for path in OHOS_CJK_FONTS {
        if let Ok(bytes) = std::fs::read(path) {
            let added = db.add_font(bytes);
            if added > 0 {
                host::log_info(&format!("deckcraft primary slide font loaded: {path} (+{added})"));
                primary_loaded = Some(PathBuf::from(path));
                break;
            }
        }
    }
    std::thread::spawn(move || {
        let Ok(entries) = std::fs::read_dir("/system/fonts") else {
            return;
        };
        let mut count = 0usize;
        for entry in entries.flatten() {
            let p = entry.path();
            if primary_loaded.as_ref() == Some(&p) || !p.is_file() {
                continue;
            }
            let is_font = p
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "ttf" | "otf" | "ttc"));
            if !is_font {
                continue;
            }
            if let Ok(meta) = std::fs::metadata(&p)
                && meta.len() <= 25 * 1024 * 1024
                && let Ok(bytes) = std::fs::read(&p)
                && db.add_font(bytes) > 0
            {
                count += 1;
            }
        }
        host::log_info(&format!(
            "deckcraft background /system/fonts load finished: +{count} font files"
        ));
    });
}

struct DeckCraftApp {
    app: SlideApp,
    files: Arc<OhosFiles>,
    intake: IntakeSender,
    last_dark: Option<bool>,
}

impl eframe::App for DeckCraftApp {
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

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.app.logic(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        embed::before_ui(ui.ctx(), frame);
        self.app.ui(ui);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.app.leave();
    }
}

impl host::HostApp for DeckCraftApp {
    fn host_tick(&mut self, _ctx: &egui::Context, _state: &host::HostState) {
        self.files.poll_deliveries(&self.intake);
    }

    fn save_finished(&mut self, name: &str) {
        self.files.on_save_finished(name);
    }
}

#[ability]
fn openharmony_app(app: openharmony_ability::OpenHarmonyApp) {
    ohos_hilog_binding::hilog_info!("DeckCraft ability entry reached");
    deckcraft_ui_egui::set_harbor_update_hook(host::harbor_feed::check_app_update_tuple);
    host::ENTRY_RAN.store(true, Ordering::Relaxed);
    host::log_info("deckcraft ability entry reached");
    let pref_dir = host::app_data_dir(&app);
    let result = host::run("DeckCraft", app, move |cc| {
        host::log_info("deckcraft app creator");
        register_ohos_slide_fonts();

        let ctx = cc.egui_ctx.clone();
        let wake = Wake::new({
            let ctx = ctx.clone();
            move || ctx.request_repaint()
        });
        let files = Arc::new(OhosFiles::new());
        let (intake, sender) = FileIntake::new(wake);
        let initial_dark = host::system_dark();

        let frame = Frame::Inset(MacInset {
            leading: 112.0,
            centre_from_top: 16.0,
            lights_right: true,
        });
        let desktop = Desktop {
            kind: DesktopKind::Other,
            ssd: None,
            gtk_theme: None,
            icon_theme: None,
        };
        let decision = Decision {
            frame: frame.clone(),
            overridden: None,
            desktop,
        };
        let install = InstallSpec::new(ShellInfo::default(), Arc::new(NoWindows))
            .app_id("ai.storyteller.deckcraft")
            .system(SystemReader::unwatched())
            .frame(decision)
            .clipboard(Clipboard::new(OhosClipboard));

        let host_obj = Host::builder(AppInfo {
            id: "deckcraft",
            name: "DeckCraft",
            version: env!("CARGO_PKG_VERSION"),
        })
        .icon_png(ICON_128)
        .files(files.clone())
        .i18n(deckcraft_ui_egui::i18n::host_i18n())
        .build();

        let settings = pref_dir.map(Location::Dir).unwrap_or(Location::Memory);
        let platform = Platform {
            install,
            host: host_obj,
            settings,
            intake: Some(intake),
            audio_out: None,
            control: None,
            frame,
            at_exit: None,
        };
        let slide_app = match SlideApp::new(&ctx, platform) {
            Ok(app) => app,
            Err(e) => {
                host::log_info(&format!("deckcraft SlideApp::new failed: {e}"));
                panic!("deckcraft SlideApp::new failed: {e}");
            }
        };
        Box::new(DeckCraftApp {
            app: slide_app,
            files,
            intake: sender,
            last_dark: initial_dark,
        })
    });
    ohos_hilog_binding::hilog_info!(format!("DeckCraft run_native returned {result:?}").as_str());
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
