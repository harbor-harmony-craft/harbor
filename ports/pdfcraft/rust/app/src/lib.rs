//! PdfCraft on the shared HarmonyOS shell (`ports/shell`): zero patches to `upstream/pdfcraft/`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use craft::host::target::ShellInfo;
use craft::host::{
    FileError, Files, Host, PendingPick, PickId, PickKind, PickRequest, Picked, Wake, WriteIntent,
};
use craft::i18n::Han;
use craft::platform::clipboard::{
    Clipboard, ClipboardBackend, ClipboardError, ClipboardImage, Flavor, HTML, TEXT,
};
use craft::platform::open::{DroppedFile, FileIntake, IntakeSender};
use craft::ui::InstallSpec;
use craft::ui::fonts::{FontCandidates, SystemCandidates};
use craft::ui::runtime::env::SystemReader;
use craft::ui::shell::embed;
use craft::window::Layout;
use craft::window::policy::{CaptionFamily, Captions, Decision, Desktop, DesktopKind, Frame};
use craft::window::system::NoWindows;
use eframe::egui;
use eframe_ohos_host as host;
use openharmony_ability_derive::ability;
use pdfcraft_ui_egui::{APP_INFO, AppServices, PdfCraftApp};

/// Bridges `craft::host::Files` to the shared HarmonyOS ArkTS picker/URI bridge in
/// `eframe-ohos-host` with desktop Open / Save / Save As / in-place `Ctrl+S` overwrite / Cancel.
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
                                    Picked::Paths(vec![host::doc_store::uri_path(handle, &name)]),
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
                            Picked::Paths(vec![host::doc_store::uri_path(handle, &name)])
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
            let mut contents: Vec<(String, Vec<u8>)> = Vec::new();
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
                            contents.push((name, bytes));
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
                                handle: None,
                            });
                        }
                    }
                }
            }
            if let Some(id) = pending_id
                && let Ok(mut st) = self.state.lock()
            {
                if !contents.is_empty() {
                    st.answers.insert(id.0, Picked::Contents(contents));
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
                request.file_name.as_deref().unwrap_or("Document.pdf"),
                default_ext.or(Some("pdf")),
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
            || (!request.filters.is_empty()
                && request.filters.iter().all(|f| {
                    !f.extensions.is_empty()
                        && f.extensions.iter().all(|e| {
                            matches!(
                                e.trim_start_matches('.').to_ascii_lowercase().as_str(),
                                "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "tif" | "tiff"
                            )
                        })
                }));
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
            .unwrap_or_else(|| "Document.pdf".to_owned());
        if !request.save_as
            && let Ok(mut st) = self.state.lock()
            && let Some(handle) = st.open_handles.get(&name).copied()
        {
            st.answers.insert(
                id.0,
                Picked::Paths(vec![host::doc_store::uri_path(handle, &name)]),
            );
            drop(st);
            host::write_handle(handle, &bytes);
            return id;
        }
        let ext = Path::new(&name)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("pdf");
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

struct PdfCraftHost {
    app: PdfCraftApp,
    files: Arc<OhosFiles>,
    intake: IntakeSender,
    last_dark: Option<bool>,
}

impl eframe::App for PdfCraftHost {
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
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.app.ui(ui, frame);
        if !self.app.screen_mode.body_only() {
            // Paint over the software caption glyphs (`Frame::Integrated(Windows)`, 3 * 46 = 138 pt)
            // using 132 pt width so the Settings icon immediately to the left of `- ▢ ×` stays
            // completely visible, and sample the actual painted chrome fill so Dark/Light match.
            let screen = ui.ctx().content_rect();
            let cover = egui::Rect::from_min_max(
                egui::pos2((screen.right() - 132.0).max(screen.left()), screen.top()),
                egui::pos2(screen.right(), screen.top() + 36.5),
            );
            let fill = host::sample_title_bar_fill(ui.ctx(), ui.layer_id())
                .unwrap_or_else(|| ui.ctx().global_style().visuals.panel_fill);
            ui.ctx()
                .layer_painter(egui::LayerId::new(
                    egui::Order::Middle,
                    egui::Id::new("pdfcraft_ohos_caption_cover"),
                ))
                .rect_filled(cover, 0.0, fill);
        }
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        self.app.on_exit(gl);
    }
}

impl host::HostApp for PdfCraftHost {
    fn host_tick(&mut self, _ctx: &egui::Context, _state: &host::HostState) {
        self.files.poll_deliveries(&self.intake);
    }

    fn save_finished(&mut self, name: &str) {
        self.files.on_save_finished(name);
    }
}

#[ability]
fn openharmony_app(app: openharmony_ability::OpenHarmonyApp) {
    ohos_hilog_binding::hilog_info!("PdfCraft ability entry reached");
    host::ENTRY_RAN.store(true, Ordering::Relaxed);
    host::log_info("pdfcraft ability entry reached");
    let pref_dir = host::app_data_dir(&app);
    if let Some(dir) = &pref_dir {
        unsafe {
            if std::env::var_os("XDG_CONFIG_HOME").is_none() {
                std::env::set_var("XDG_CONFIG_HOME", dir);
            }
            if std::env::var_os("XDG_DATA_HOME").is_none() {
                std::env::set_var("XDG_DATA_HOME", dir);
            }
        }
    }
    let result = host::run("PdfCraft", app, move |cc| {
        host::log_info("pdfcraft app creator");
        let ctx = cc.egui_ctx.clone();
        let wake = Wake::new({
            let ctx = ctx.clone();
            move || ctx.request_repaint()
        });
        let lang_tag = host::system_language_tag();
        let lang = lang_tag
            .as_deref()
            .and_then(pdfcraft_ui_egui::i18n::lang_from_tag)
            .unwrap_or_else(|| pdfcraft_ui_egui::i18n::Lang::from_pref(pdfcraft_ui_egui::i18n::AUTO));
        let initial_dark = host::system_dark();

        let frame = Frame::Integrated(Captions {
            family: CaptionFamily::Windows,
            layout: Layout::default(),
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
        let spec = InstallSpec::new(ShellInfo::default(), Arc::new(NoWindows))
            .app_id("ai.storyteller.pdfcraft")
            .system(SystemReader::unwatched())
            .frame(decision)
            .clipboard(Clipboard::new(OhosClipboard));
        let fonts = pdfcraft_ui_egui::fonts::ui_fonts(lang).on_demand(Arc::new(OhosFontCandidates));
        if let Err(e) = embed::install(&ctx, spec, &fonts) {
            host::log_info(&format!("pdfcraft embed::install failed: {e:?}"));
        }

        let files = Arc::new(OhosFiles::new());
        let host_obj = Arc::new(
            Host::builder(APP_INFO)
                .files(files.clone())
                .i18n(pdfcraft_ui_egui::i18n::host_catalogs())
                .build(),
        );
        let (intake, sender) = FileIntake::new(wake.clone());
        let watch = craft::platform::watch::FileWatch::new(wake.clone()).inline();
        let update_source: pdfcraft_ui_egui::UpdateSource = Arc::new(move || {
            let current = pdfcraft_engine::build_info::version().to_string();
            match host::harbor_feed::check_app_update_tuple("pdfcraft", &current) {
                Ok(Some((tag, version, name, html_url, notes))) => {
                    Ok(Some(craft::update::Release {
                        tag,
                        version: craft::update::parse_version(&version),
                        name,
                        html_url,
                        notes,
                        ..Default::default()
                    }))
                }
                Ok(None) => Ok(None),
                Err(e) => Err(e.into()),
            }
        });
        let services = AppServices::new(
            wake,
            Clipboard::new(OhosClipboard),
            None,
            Some(update_source),
            intake,
            watch,
        );
        let mut pdf_app = PdfCraftApp::with_host(host_obj, services);
        pdf_app.units = pdfcraft_ui_egui::units::Unit::system();
        let settings = pdfcraft_ui_egui::settings::open();
        pdf_app.apply_settings(settings.get());
        pdf_app.attach_settings(settings);
        pdf_app.set_startup_update_check(false);
        pdf_app.spooler = Some(Arc::new(|pdf_bytes, _job| {
            host::queue_print(pdf_bytes);
            Ok(String::new())
        }));

        Box::new(PdfCraftHost {
            app: pdf_app,
            files,
            intake: sender,
            last_dark: initial_dark,
        })
    });
    ohos_hilog_binding::hilog_info!(format!("PdfCraft run_native returned {result:?}").as_str());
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
