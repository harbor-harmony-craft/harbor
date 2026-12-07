//! VectorCraft on the shared HarmonyOS shell (`ports/shell`): zero patches to `upstream/vectorcraft/`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use craft::host::target::ShellInfo;
use craft::host::{
    AppInfo, FileError, Files, Host, PendingPick, PickId, PickKind, PickRequest, Picked,
    WriteIntent,
};
use craft::platform::clipboard::{
    Clipboard, ClipboardBackend, ClipboardError, ClipboardImage, Flavor, HTML, TEXT,
};
use craft::ui::runtime::InstallSpec;
use craft::ui::runtime::env::SystemReader;
use craft::ui::shell::embed;
use craft::window::policy::{Decision, Desktop, DesktopKind, Frame, MacInset};
use craft::window::system::NoWindows;
use eframe::egui;
use eframe_ohos_host as host;
use openharmony_ability_derive::ability;
use vectorcraft_engine::Session;
use vectorcraft_ui_egui::{Services, VectorcraftApp, configure_ui_fonts};

const ICON_128: &[u8] = include_bytes!(
    "../../../../../upstream/vectorcraft/assets/app-icon/hicolor/128x128/apps/ai.storyteller.vectorcraft.png"
);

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
    docs_root: PathBuf,
    unsolicited_drops: Vec<egui::DroppedFileHandle>,
}

impl OhosFiles {
    fn new(docs_root: PathBuf) -> Self {
        Self {
            next_id: AtomicU64::new(1),
            state: Mutex::new(OhosFilesState {
                docs_root,
                ..OhosFilesState::default()
            }),
        }
    }

    fn take_unsolicited_drops(&self) -> Vec<egui::DroppedFileHandle> {
        self.state
            .lock()
            .ok()
            .map(|mut st| std::mem::take(&mut st.unsolicited_drops))
            .unwrap_or_default()
    }

    fn alloc(&self) -> PickId {
        PickId(self.next_id.fetch_add(1, Ordering::Relaxed))
    }

    fn poll_deliveries(&self, ctx: &egui::Context) {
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
                ctx.request_repaint();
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
                    ctx.request_repaint();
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
                    ctx.request_repaint();
                }
            }
            if let Some((handle, bytes)) = pending_write {
                host::write_handle(handle, &bytes);
            }
        }
        let deliveries = host::take_open_deliveries();
        if !deliveries.is_empty() {
            let mut batch: Vec<(String, Vec<u8>)> = Vec::new();
            let mut drops: Vec<egui::DroppedFileHandle> = Vec::new();
            let (pending_id, docs_root) = self
                .state
                .lock()
                .ok()
                .map(|mut st| (st.pending_open.take(), st.docs_root.clone()))
                .unwrap_or_default();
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
                        } else if let Some(drop_handle) =
                            host::stage_dropped_file(&docs_root, handle, &name, &bytes)
                        {
                            drops.push(drop_handle);
                        }
                    }
                }
            }
            if let Some(id) = pending_id {
                let picked = if !batch.is_empty() {
                    Picked::Contents(batch)
                } else if cancelled {
                    Picked::Cancelled
                } else {
                    Picked::Failed("empty selection".to_owned())
                };
                if let Ok(mut st) = self.state.lock() {
                    st.answers.insert(id.0, picked);
                }
                ctx.request_repaint();
            } else if !drops.is_empty()
                && let Ok(mut st) = self.state.lock()
            {
                st.unsolicited_drops.extend(drops);
                ctx.request_repaint();
            }
        }
    }
}

impl Files for OhosFiles {
    fn pick(&self, request: PickRequest) -> PickId {
        let id = self.alloc();
        let filters = format_pick_filters(&request.filters);
        match request.kind {
            PickKind::Open | PickKind::OpenMany => {
                if request.filters.iter().any(|f| {
                    f.extensions.iter().any(|e| {
                        let e = e.trim().trim_start_matches('.').to_ascii_lowercase();
                        matches!(e.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif")
                    })
                }) {
                    if let Ok(mut st) = self.state.lock() {
                        st.pending_picture = Some(id);
                    }
                    host::request_picture_dialog();
                } else {
                    if let Ok(mut st) = self.state.lock() {
                        st.pending_open = Some(id);
                    }
                    host::request_open_with(&filters, matches!(request.kind, PickKind::OpenMany));
                }
                id
            }
            PickKind::Save => {
                let suggested = host::doc_store::ensure_extension(
                    request.file_name.as_deref().unwrap_or("Untitled.vcraft"),
                    Some("vcraft"),
                );
                let exts = host::doc_store::format_suffix_choices(["vcraft", "pdf", "svg", "png"]);
                if let Ok(mut st) = self.state.lock() {
                    st.pending_save_pick = Some(id);
                }
                host::request_save_pick(&suggested, &exts);
                id
            }
            PickKind::Folder => {
                if let Ok(mut st) = self.state.lock() {
                    st.answers.insert(id.0, Picked::Cancelled);
                }
                id
            }
        }
    }

    fn take_answer(&self, id: PickId) -> Option<Picked> {
        self.state.lock().ok()?.answers.remove(&id.0)
    }

    fn forget(&self, id: PickId) {
        if let Ok(mut st) = self.state.lock() {
            if st.pending_open == Some(id) {
                st.pending_open = None;
            }
            if st.pending_save_pick == Some(id) {
                st.pending_save_pick = None;
            }
            if st.pending_picture == Some(id) {
                st.pending_picture = None;
            }
            if st.pending_save_bytes.as_ref().is_some_and(|(p, _, _, _)| *p == id) {
                st.pending_save_bytes = None;
            }
            st.answers.remove(&id.0);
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
            .unwrap_or_else(|| "Untitled.vcraft".to_owned());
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
            .unwrap_or("vcraft");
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

struct VectorCraftHost {
    app: VectorcraftApp,
    files: Arc<OhosFiles>,
    ohos_font_injected: bool,
}

impl host::HostApp for VectorCraftHost {
    fn host_tick(&mut self, ctx: &egui::Context, _state: &host::HostState) {
        self.files.poll_deliveries(ctx);
        if !self.ohos_font_injected {
            let font_path = ["/system/fonts/HarmonyOS_Sans_SC.ttf", "/system/fonts/HarmonyOS_Sans_SC_Regular.ttf"]
                .into_iter()
                .find(|p| Path::new(p).is_file());
            if let Some(path) = font_path
                && let Ok(bytes) = std::fs::read(path)
            {
                ctx.add_font(egui::epaint::text::FontInsert::new(
                    "HarmonyOS_Sans_SC",
                    egui::FontData::from_owned(bytes),
                    vec![
                        egui::epaint::text::InsertFontFamily {
                            family: egui::FontFamily::Proportional,
                            priority: egui::epaint::text::FontPriority::Lowest,
                        },
                        egui::epaint::text::InsertFontFamily {
                            family: egui::FontFamily::Monospace,
                            priority: egui::epaint::text::FontPriority::Lowest,
                        },
                    ],
                ));
                self.ohos_font_injected = true;
            }
        }
    }

    fn save_finished(&mut self, _name: &str) {}
}

impl eframe::App for VectorCraftHost {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.app.tick(ctx);
        embed::logic(ctx, || self.app.close_decision());
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        raw.dropped_files.extend(self.files.take_unsolicited_drops());
        self.app.raw_input(ctx, raw);
        embed::before_input(ctx, |out| self.app.frame_input(out));
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        embed::before_ui(ui.ctx(), frame);
        self.app.ui(ui);
    }
}

#[ability]
pub fn openharmony_app(ability: openharmony_ability::OpenHarmonyApp) {
    vectorcraft_ui_egui::set_harbor_update_hook(host::harbor_feed::check_app_update_tuple);
    let pref_dir = host::app_data_dir(&ability);
    let docs_root = pref_dir
        .map(|d| d.join("opened"))
        .unwrap_or_else(|| std::env::temp_dir().join("vectorcraft-ohos-opened"));
    if let Some(tag) = host::system_language_tag() {
        vectorcraft_ui_egui::i18n::set_system_locales(&[tag]);
    }
    let result = host::run("VectorCraft", ability, move |cc| {
        let ctx = cc.egui_ctx.clone();
        let files = Arc::new(OhosFiles::new(docs_root));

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
            frame: frame.clone(),
            overridden: None,
            desktop,
        };
        let spec = InstallSpec::new(ShellInfo::default(), Arc::new(NoWindows))
            .app_id(vectorcraft_ui_egui::os_window::APP_ID)
            .system(SystemReader::unwatched())
            .frame(decision)
            .clipboard(Clipboard::new(OhosClipboard));

        let host_obj = Host::builder(AppInfo {
            id: vectorcraft_ui_egui::os_window::SETTINGS_APP_ID,
            name: vectorcraft_ui_egui::os_window::name(),
            version: vectorcraft_ui_egui::os_window::version(),
        })
        .icon_png(ICON_128)
        .files(files.clone())
        .i18n(vectorcraft_ui_egui::i18n::shared())
        .build();

        let session = Session::new();
        let services = Services {
            clipboard: Some(Box::new(OhosClipboard)),
            read: Some(Box::new(|p: &str| {
                host::read_path(Path::new(p)).map_err(|e| e.to_string())
            })),
            write: Some(Box::new(|p: &str, bytes: &[u8]| {
                host::write_path(Path::new(p), bytes).map_err(|e| e.to_string())
            })),
            exists: Some(Arc::new(|p: &str| Path::new(p).exists())),
            open_file_url: Some(Box::new(|url: &str| {
                host::request_url(url);
                Ok(())
            })),
            ..Services::default()
        };

        let mut app = VectorcraftApp::new(session, services);
        let fonts = configure_ui_fonts(&ctx, app.ui_language(), None);
        if let Err(err) = embed::install(&ctx, spec, &fonts) {
            host::log_info(&format!("vectorcraft embed::install failed: {err}"));
        }
        egui_extras::install_image_loaders(&ctx);
        let host_arc = Arc::new(host_obj);
        (*host_arc).clone().install(&ctx);
        app.host = host_arc;
        app.adopt_context(&ctx);

        Box::new(VectorCraftHost {
            app,
            files,
            ohos_font_injected: false,
        })
    });
    ohos_hilog_binding::hilog_info!(format!("VectorCraft run_native returned {result:?}").as_str());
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
