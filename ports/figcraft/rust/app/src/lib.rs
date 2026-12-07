//! FigCraft on the shared HarmonyOS shell (`ports/shell`): zero patches to `upstream/figcraft/`.

use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use craft_window::Layout as CaptionLayout;
use craft_window::policy::{CaptionFamily, Captions};
use eframe::egui;
use eframe_ohos_host as host;
use figcraft_engine::Session;
use figcraft_ui_egui::{FigApp, Services, TitleBar, framework};
use openharmony_ability_derive::ability;

struct PendingOpen {
    result: Option<Result<(String, Vec<u8>), String>>,
    waker: Option<Waker>,
}

struct PendingOpenFuture {
    slot: Arc<Mutex<PendingOpen>>,
}

impl std::future::Future for PendingOpenFuture {
    type Output = Option<Result<(String, Vec<u8>), String>>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let Ok(mut guard) = self.slot.lock() else {
            return Poll::Ready(None);
        };
        if let Some(res) = guard.result.take() {
            return Poll::Ready(Some(res));
        }
        guard.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

struct OhosFigServices {
    pending_open: Arc<Mutex<Option<Arc<Mutex<PendingOpen>>>>>,
    prefs_path: Option<PathBuf>,
}

impl OhosFigServices {
    fn new(prefs_path: Option<PathBuf>) -> Self {
        Self {
            pending_open: Arc::new(Mutex::new(None)),
            prefs_path,
        }
    }

    fn poll_deliveries(pending_open: &Mutex<Option<Arc<Mutex<PendingOpen>>>>) {
        let deliveries = host::take_open_deliveries();
        if deliveries.is_empty() {
            return;
        }
        let slot = pending_open.lock().ok().and_then(|mut g| g.take());
        if let Some(slot) = slot
            && let Ok(mut guard) = slot.lock()
        {
            for d in deliveries {
                match d {
                    host::OpenDelivery::File { name, bytes, .. } => {
                        guard.result = Some(Ok((name, bytes)));
                        break;
                    }
                    host::OpenDelivery::Cancelled => {
                        if guard.result.is_none() {
                            guard.result = Some(Err("cancelled".to_owned()));
                        }
                    }
                }
            }
            if let Some(waker) = guard.waker.take() {
                waker.wake();
            }
        }
    }
}

impl Services for OhosFigServices {
    fn pick_open_contents(
        &mut self,
        _title: &str,
        exts: &[&str],
    ) -> Option<Pin<Box<dyn std::future::Future<Output = Option<Result<(String, Vec<u8>), String>>>>>> {
        let slot = Arc::new(Mutex::new(PendingOpen {
            result: None,
            waker: None,
        }));
        if let Ok(mut pending) = self.pending_open.lock() {
            *pending = Some(slot.clone());
        }
        let filter = if exts.is_empty() {
            "*".to_owned()
        } else {
            let dot_exts: Vec<String> = exts
                .iter()
                .map(|e| format!(".{}", e.trim().trim_start_matches('.')))
                .collect();
            format!("Files|{}", dot_exts.join(","))
        };
        host::request_open_with(&filter, false);
        Some(Box::pin(async move {
            let fut = PendingOpenFuture { slot };
            match fut.await {
                Some(Ok(file)) => Some(Ok(file)),
                Some(Err(why)) if why == "cancelled" => None,
                Some(Err(why)) => Some(Err(why)),
                None => None,
            }
        }))
    }

    fn downloads(&self) -> bool {
        true
    }

    fn download(&mut self, name: &str, bytes: &[u8]) -> bool {
        host::queue_save(name, bytes);
        true
    }

    fn clipboard_set_text(&mut self, s: &str) {
        host::clipboard::set_text(s);
    }

    fn clipboard_get_text(&mut self) -> Option<String> {
        host::clipboard::get_text()
    }

    fn clipboard_get_html(&mut self) -> Option<String> {
        host::clipboard::get_html()
    }

    fn clipboard_set_png(&mut self, w: u32, h: u32, rgba: &[u8]) {
        host::clipboard::set_image(w, h, rgba);
    }

    fn clipboard_get_image(&mut self) -> Option<(u32, u32, Vec<u8>)> {
        host::clipboard::get_image().map(|img| (img.width, img.height, img.rgba))
    }

    fn open_url(&mut self, url: &str) {
        host::request_url(url);
    }

    fn system_dark(&self) -> Option<bool> {
        host::system_dark()
    }

    fn system_language(&self) -> Option<String> {
        host::system_language_tag()
    }

    fn save_prefs(&mut self, prefs: &figcraft_engine::Prefs) {
        if let Some(path) = &self.prefs_path
            && let Ok(bytes) = serde_json::to_vec_pretty(prefs)
        {
            let _ = std::fs::write(path, bytes);
        }
    }
}

struct FigCraftHost {
    app: FigApp,
    pending_open: Arc<Mutex<Option<Arc<Mutex<PendingOpen>>>>>,
    docs_root: PathBuf,
    ohos_font_injected: bool,
}

impl host::HostApp for FigCraftHost {
    fn host_tick(&mut self, ctx: &egui::Context, _state: &host::HostState) {
        OhosFigServices::poll_deliveries(&self.pending_open);
        if !self.ohos_font_injected && self.app.ui.title_bar == TitleBar::Custom {
            let font_path = ["/system/fonts/HarmonyOS_Sans_SC.ttf", "/system/fonts/HarmonyOS_Sans_SC_Regular.ttf"]
                .into_iter()
                .find(|p| std::path::Path::new(p).is_file());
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

impl eframe::App for FigCraftHost {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.app.background_tick(ctx);
        self.app.close_path(ctx);
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        if self.pending_open.lock().is_ok_and(|g| g.is_none()) {
            host::feed_dropped_files(raw, &self.docs_root);
        }
        self.app.before_input(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        framework::before_ui(&ctx, frame);
        self.app.ui(ui);

        // Cover FigCraft's in-canvas Windows caption buttons (`132.0 x 38.5` pt top-right) so the
        // native HarmonyOS caption buttons sit on a clean solid backing matching the header fill.
        let screen = ctx.input(|i| i.content_rect());
        let fill = host::sample_title_bar_fill(&ctx, ui.layer_id())
            .unwrap_or_else(|| ui.style().visuals.panel_fill);
        let cover = egui::Rect::from_min_max(
            egui::pos2(screen.right() - 132.0, screen.top()),
            egui::pos2(screen.right(), screen.top() + 38.5),
        );
        ctx.layer_painter(egui::LayerId::new(
            egui::Order::Middle,
            ui.id().with("ohos_figcraft_caption_cover"),
        ))
        .rect_filled(cover, 0.0, fill);
    }
}

#[ability]
pub fn openharmony_app(ability: openharmony_ability::OpenHarmonyApp) {
    figcraft_ui_egui::set_harbor_update_hook(host::harbor_feed::check_app_update_tuple);
    let pref_dir = host::app_data_dir(&ability);
    let docs_root = pref_dir
        .as_ref()
        .map(|d| d.join("opened"))
        .unwrap_or_else(|| std::env::temp_dir().join("figcraft-ohos-opened"));
    let prefs_path = pref_dir.map(|d| d.join("prefs.json"));
    figcraft_ui_egui::i18n::set("system", host::system_language_tag().as_deref());

    let result = host::run("FigCraft", ability, move |cc| {
        let ctx = cc.egui_ctx.clone();
        let bg_ctx = ctx.clone();
        std::thread::spawn(move || {
            figcraft_text::scan_system_fonts();
            bg_ctx.request_repaint();
        });

        let svc = OhosFigServices::new(prefs_path);
        let pending_open = svc.pending_open.clone();
        let session = Session::empty();
        let mut fig = FigApp::new(session, Box::new(svc));
        fig.disable_updates();
        fig.ui.home = true;
        fig.ui.title_bar = TitleBar::Custom;
        fig.ui.captions = Captions {
            family: CaptionFamily::Windows,
            layout: CaptionLayout::default(),
        };
        framework::install_headless(&ctx);

        Box::new(FigCraftHost {
            app: fig,
            pending_open,
            docs_root,
            ohos_font_injected: false,
        })
    });
    ohos_hilog_binding::hilog_info!(format!("FigCraft run_native returned {result:?}").as_str());
    host::set_last_result(format!("{result:?}"));
}

host::export_napi_bridge!();
