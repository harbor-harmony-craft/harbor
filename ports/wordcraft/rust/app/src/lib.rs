//! WordCraft on the shared HarmonyOS shell (`ports/shell`): zero patches to `upstream/wordcraft/`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use craft::host::target::ShellInfo;
use craft::host::{
    FileError, Files, Host, PendingPick, PickId, PickKind, PickRequest, Picked, Wake, WriteIntent,
};
use craft::i18n::Han;
use craft::platform::appearance::SystemReader;
use craft::platform::clipboard::{
    Clipboard, ClipboardBackend, ClipboardError, ClipboardImage, Flavor, HTML, TEXT,
};
use craft::platform::open::{DroppedFile, FileIntake, IntakeSender};
use craft::print::spool::{Pending as PrintPending, Spool, SpoolBackend};
use craft::settings::{Location, SettingsStore, SharedSettings};
use craft::ui::InstallSpec;
use craft::ui::fonts::{FontCandidates, SystemCandidates};
use craft::ui::runtime::windows::{WindowAction, WindowHost};
use craft::ui::shell::{Frame, MacInset, embed};
use craft::window::policy::{Decision, Desktop, DesktopKind};
use craft::window::system::NoWindows;
use eframe::egui;
use eframe_ohos_host as host;
use openharmony_ability_derive::ability;
use wordcraft_engine::Session;
use wordcraft_ui_egui::prefs::Prefs;
use wordcraft_ui_egui::{Services, WordApp};

/// Bridges `craft::host::Files` to the shared HarmonyOS ArkTS picker/URI bridge in
/// `eframe-ohos-host` with full desktop Save / in-place `Ctrl+S` overwrite / Save As / Cancel.
struct OhosFiles {
    next_id: AtomicU64,
    state: Mutex<OhosFilesState>,
}

#[derive(Default)]
struct OhosFilesState {
    pending_open: Option<PickId>,
    pending_open_is_font: bool,
    pending_save_pick: Option<PickId>,
    /// `(pick_id, suggested_name, bytes, record_file)`:
    /// `record_file == true` for Save / Save As (updates `session.path` and stores the URI handle
    /// for silent in-place `Ctrl+S`); `false` for Export PDF/PNG copies.
    pending_save_bytes: Option<(PickId, String, Vec<u8>, bool)>,
    pending_picture: Option<PickId>,
    /// Maps a document's session filename (e.g. `"hij.docx"`) to its live HarmonyOS URI handle so
    /// subsequent plain `Ctrl+S` overwrites in place via `writeHandle` without opening a picker.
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
        // Picture picker deliveries (including explicit Cancel).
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
        // Save-target picker deliveries (for both `Files::save` bytes and `Files::pick(Save)`).
        while let Some(delivery) = host::take_save_pick() {
            let mut pending_write: Option<(PickId, Vec<u8>, bool)> = None;
            if let Ok(mut st) = self.state.lock() {
                if let Some((id, _fallback, bytes, record_file)) = st.pending_save_bytes.take() {
                    match delivery {
                        host::SavePickDelivery::Saved { handle, name } => {
                            if record_file {
                                st.open_handles.insert(name.clone(), handle);
                                st.answers.insert(
                                    id.0,
                                    Picked::Saved {
                                        path: PathBuf::from(&name),
                                        file_type: None,
                                    },
                                );
                            } else {
                                st.answers.insert(id.0, Picked::Downloaded(name));
                            }
                            pending_write = Some((PickId(u64::from(handle)), bytes, record_file));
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
            if let Some((handle_id, bytes, _)) = pending_write {
                host::write_handle(handle_id.0 as u32, &bytes);
            }
        }
        // Document / font / recipient open picker deliveries (supports multi-select & font .zip).
        let deliveries = host::take_open_deliveries();
        if !deliveries.is_empty() {
            let mut batch: Vec<(String, Vec<u8>)> = Vec::new();
            let mut dropped: Vec<DroppedFile> = Vec::new();
            let (pending_id, is_font) = if let Ok(mut st) = self.state.lock() {
                let id = st.pending_open.take();
                let font = st.pending_open_is_font;
                st.pending_open_is_font = false;
                (id, font)
            } else {
                (None, false)
            };

            let mut cancelled = false;
            for delivery in deliveries {
                match delivery {
                    host::OpenDelivery::Cancelled => {
                        cancelled = true;
                    }
                    host::OpenDelivery::File {
                        handle,
                        name,
                        bytes,
                    } => {
                        if let Some(_) = pending_id {
                            if is_font && name.to_ascii_lowercase().ends_with(".zip") {
                                let extracted = extract_fonts_from_zip(&bytes);
                                if !extracted.is_empty() {
                                    batch.extend(extracted);
                                } else {
                                    batch.push((name, bytes));
                                }
                            } else {
                                if handle > 0
                                    && let Ok(mut st) = self.state.lock()
                                {
                                    st.open_handles.insert(name.clone(), handle);
                                }
                                batch.push((name, bytes));
                            }
                        } else {
                            if handle > 0
                                && let Ok(mut st) = self.state.lock()
                            {
                                st.open_handles.insert(name.clone(), handle);
                            }
                            dropped.push(DroppedFile {
                                path: Some(PathBuf::from(&name)),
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
        // Keep legacy inbox drained so it never accumulates duplicate copies.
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
                request.file_name.as_deref().unwrap_or("Document.docx"),
                default_ext.or(Some("docx")),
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
        let wants_font = request.purpose == "font"
            || request.filters.iter().any(|f| {
                f.extensions
                    .iter()
                    .any(|e| matches!(e.as_str(), "ttf" | "otf" | "ttc" | "woff2"))
            });
        if wants_image {
            if let Ok(mut st) = self.state.lock() {
                st.pending_picture = Some(id);
            }
            host::request_picture_dialog();
        } else {
            let filters = if wants_font {
                // Allow direct font files AND downloaded font .zip archives (auto-extracted on arrival).
                "Fonts (.ttf, .otf, .ttc, .otc, .woff, .woff2, .zip)|.ttf,.otf,.ttc,.otc,.woff,.woff2,.zip"
                    .to_owned()
            } else {
                format_pick_filters(&request.filters)
            };
            if let Ok(mut st) = self.state.lock() {
                st.pending_open = Some(id);
                st.pending_open_is_font = wants_font;
            }
            host::request_open_with(&filters, request.kind == PickKind::OpenMany || wants_font);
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
            .unwrap_or_else(|| "Document.docx".to_owned());
        // Upstream WordCraft's hosted-save protocol (S-L159):
        // - `request.save_as == false` on `file.save` for a document already bound to `name`
        //   (either opened via File > Open or previously saved in this session): overwrite the
        //   remembered HarmonyOS URI handle directly with zero dialog popup.
        // - `request.save_as == true` for first save of an untitled document or explicit Save As,
        //   or when exporting a copy (`pdf`/`png` not in `open_handles`): open `DocumentViewPicker`.
        if !request.save_as
            && let Ok(mut st) = self.state.lock()
            && let Some(handle) = st.open_handles.get(&name).copied()
        {
            st.answers.insert(
                id.0,
                Picked::Saved {
                    path: PathBuf::from(&name),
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
            .unwrap_or("docx");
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

/// Bridges `craft::platform::clipboard::ClipboardBackend` directly to HarmonyOS's native
/// pasteboard via `eframe-ohos-host::clipboard`, enabling rich HTML + plain text copy/paste
/// from both keyboard shortcuts (`Ctrl+C`/`Ctrl+V`) and ribbon/menu buttons.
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

/// Bridges `craft::print::spool::Spool` to HarmonyOS's native `@kit.BasicServicesKit` print
/// dialog (`host::queue_print`). The system print dialog handles printer selection.
struct OhosPrintBackend;

impl SpoolBackend for OhosPrintBackend {
    fn printers(&self) -> Option<Vec<craft::print::Printer>> {
        None
    }

    fn chooses_printer(&self) -> bool {
        false
    }

    fn prepare(&self, pdf: Vec<u8>, _job: craft::print::Job) -> PrintPending {
        PrintPending {
            cancel: Box::new(|| false),
            run: Box::new(move || {
                host::queue_print(&pdf);
                Ok(String::new())
            }),
            waits_after_cancel: false,
        }
    }
}

/// Supplies HarmonyOS `/system/fonts` to `craft::ui::fonts::OnDemandFonts` so CJK, emoji,
/// and other non-Latin UI scripts load cleanly without patching `upstream/wordcraft`.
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

/// Registers HarmonyOS system fonts into both `craft::font_manager::Catalog::global()` (which
/// drives WordCraft's Ribbon font dropdown) and `wordcraft_fonts::FontDb::global()` (which shapes
/// document text). Primary CJK font loads synchronously so frame 1 renders crisply; remaining
/// `/system/fonts` files index in the background so startup stays fast.
fn register_ohos_document_fonts() {
    let catalog = craft::font_manager::Catalog::global();
    catalog.set_app_dirs(vec![PathBuf::from("/system/fonts")]);
    catalog.scan_in_background();

    let db = wordcraft_fonts::FontDb::global();
    let mut primary_loaded: Option<PathBuf> = None;
    for path in OHOS_CJK_FONTS {
        if let Ok(bytes) = std::fs::read(path) {
            let name = Path::new(path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("HarmonyOS_Sans_SC.ttf");
            match db.install_font(name, &bytes) {
                Ok(installed) => {
                    host::log_info(&format!(
                        "wordcraft primary document font loaded: {} ({:?})",
                        name,
                        installed.font.families()
                    ));
                    primary_loaded = Some(PathBuf::from(path));
                    break;
                }
                Err(e) => {
                    host::log_info(&format!("wordcraft document font skip {name}: {e}"));
                }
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
            let Ok(meta) = std::fs::metadata(&p) else {
                continue;
            };
            // Skip oversized mega-TTC fallbacks (> 25 MB) so RAM stays bounded.
            if meta.len() > 25 * 1024 * 1024 {
                continue;
            }
            if let Ok(bytes) = std::fs::read(&p)
                && let Some(name) = p.file_name().and_then(|n| n.to_str())
                && db.install_font(name, &bytes).is_ok()
            {
                count += 1;
            }
        }
        host::log_info(&format!(
            "wordcraft background /system/fonts load finished: +{count} font files"
        ));
    });
}

struct WordCraftApp {
    app: WordApp,
    files: Arc<OhosFiles>,
    intake: IntakeSender,
    language: Option<String>,
    last_dark: Option<bool>,
}

impl eframe::App for WordCraftApp {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        let dark = host::system_dark();
        if let Some(is_dark) = dark
            && self.last_dark != Some(is_dark)
        {
            self.last_dark = Some(is_dark);
            raw.events.push(egui::Event::SystemTheme(if is_dark {
                egui::Theme::Dark
            } else {
                egui::Theme::Light
            }));
        }
        embed::before_input(ctx, |out| self.app.frame_input(out));
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.app.logic(ctx);
        if self.app.quit_requested && !self.app.printing.busy() {
            WindowHost::of(ctx).act(egui::ViewportId::ROOT, WindowAction::Close);
        }
        embed::logic(ctx, || self.app.close_decision());
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        embed::before_ui(ui.ctx(), frame);
        self.app.ui(ui);
    }
}

impl host::HostApp for WordCraftApp {
    fn host_tick(&mut self, ctx: &egui::Context, state: &host::HostState) {
        self.files.poll_deliveries(&self.intake);
        if state.language != self.language {
            self.language = state.language.clone();
            if let Some(tag) = state.language.as_deref()
                && let Some(lang) = wordcraft_ui_egui::i18n::lang_from_tag(tag)
                && self.app.ui.language == wordcraft_ui_egui::i18n::AUTO
            {
                self.app.ui.language = lang.code().to_owned();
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
    ohos_hilog_binding::hilog_info!("WordCraft ability entry reached");
    wordcraft_ui_egui::set_harbor_update_hook(host::harbor_feed::check_app_update_tuple);
    host::ENTRY_RAN.store(true, Ordering::Relaxed);
    host::log_info("wordcraft ability entry reached");
    let pref_dir = host::app_data_dir(&app);
    let result = host::run("WordCraft", app, move |cc| {
        host::log_info("wordcraft app creator");
        register_ohos_document_fonts();

        let ctx = cc.egui_ctx.clone();
        let wake = {
            let ctx = ctx.clone();
            move || ctx.request_repaint()
        };
        let files = Arc::new(OhosFiles::new());
        let location = pref_dir.map(Location::Dir).unwrap_or(Location::Memory);
        let (store, _report) = SettingsStore::<Prefs>::open(location);
        let settings = SharedSettings::new(store);
        let lang = host::system_language_tag()
            .as_deref()
            .and_then(wordcraft_ui_egui::i18n::lang_from_tag)
            .unwrap_or(wordcraft_ui_egui::i18n::Lang::EN);

        let reader = SystemReader::unwatched();
        let initial_dark = host::system_dark();
        if let Some(is_dark) = initial_dark {
            reader.report_theme(if is_dark {
                craft::platform::appearance::Theme::Dark
            } else {
                craft::platform::appearance::Theme::Light
            });
        }

        // Reserve the top-right band for HarmonyOS PC's native minimize/maximize/close buttons
        // (scaled proportionally with `DEFAULT_OHOS_UI_SCALE * fontSizeScale` -> ~102 pt).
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
        let spec = InstallSpec::new(ShellInfo::current(), Arc::new(NoWindows))
            .app_id("wordcraft")
            .frame(Decision {
                frame,
                overridden: None,
                desktop,
            })
            .system(reader)
            .clipboard(Clipboard::new(OhosClipboard));
        let fonts = wordcraft_ui_egui::ui_fonts(lang).on_demand(Arc::new(OhosFontCandidates));
        if let Err(e) = embed::install(&ctx, spec, &fonts) {
            host::log_info(&format!("wordcraft embed::install failed: {e:?}"));
        }

        let host_obj = Arc::new(
            Host::builder(wordcraft_ui_egui::APP)
                .i18n(wordcraft_ui_egui::i18n::catalogs())
                .files(files.clone())
                .settings(Arc::new(settings.clone()))
                .lang(lang.craft_lang())
                .build(),
        );
        let (intake, sender) = FileIntake::new(Wake::new(wake));
        let region = wordcraft_ui_egui::i18n::system_region();
        let doc = wordcraft_engine::doc::Document::new();
        let mut session = Session::new(doc);
        session.system_region = region;
        let spool = Spool::with_backend(host_obj.jobs_shared().clone(), Arc::new(OhosPrintBackend));
        let services = Services {
            intake: Some(intake),
            print: Some(spool),
            ..Services::default()
        };
        let mut word_app = WordApp::new(session, services)
            .with_host(host_obj)
            .with_settings(settings);
        word_app.autosave = false;
        if word_app.ui.language == wordcraft_ui_egui::i18n::AUTO && lang != wordcraft_ui_egui::i18n::Lang::EN {
            word_app.ui.language = lang.code().to_owned();
        }
        Box::new(WordCraftApp {
            app: word_app,
            files,
            intake: sender,
            language: host::system_language_tag(),
            last_dark: initial_dark,
        })
    });
    ohos_hilog_binding::hilog_info!(format!("WordCraft run_native returned {result:?}").as_str());
    host::set_last_result(format!("{result:?}"));
}

/// Converts `craft::host::FileFilter` entries into semicolon-separated HarmonyOS
/// `DocumentSelectOptions.fileSuffixFilters` (`"Label|.ext1,.ext2"`), or `"*"` if a wildcard
/// filter is present.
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

/// Extracts `.ttf`, `.otf`, `.ttc`, `.otc`, `.woff`, `.woff2` entries from a downloaded font `.zip`
/// archive (ignoring macOS `__MACOSX/` metadata) so picking a font pack installs all faces at once.
fn extract_fonts_from_zip(zip_bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
    use std::io::Read as _;
    let cursor = std::io::Cursor::new(zip_bytes);
    let Ok(mut archive) = zip::ZipArchive::new(cursor) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for i in 0..archive.len() {
        let Ok(mut file) = archive.by_index(i) else {
            continue;
        };
        if file.is_dir() {
            continue;
        }
        let Ok(raw_name) = file.name() else {
            continue;
        };
        let raw_name = raw_name.into_owned();
        if raw_name.contains("__MACOSX/") {
            continue;
        }
        let Some(base_name) = Path::new(&raw_name)
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_owned)
        else {
            continue;
        };
        if !wordcraft_fonts::is_font_file_name(&base_name) {
            continue;
        }
        if file.size() > wordcraft_fonts::MAX_FONT_FILE_BYTES as u64 {
            continue;
        }
        let mut buf = Vec::with_capacity(file.size() as usize);
        if file.read_to_end(&mut buf).is_ok() && !buf.is_empty() {
            out.push((base_name, buf));
        }
    }
    out
}

host::export_napi_bridge!();
