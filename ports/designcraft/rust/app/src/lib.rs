//! DesignCraft on the shared HarmonyOS shell (`ports/shell`): zero patches to `upstream/designcraft/`.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex};

use designcraft_engine::Session;
use designcraft_ui_egui::{ClipboardImage, DesignApp, ImportRequest, ImportedFile, Services};
use eframe::egui;
use eframe_ohos_host as host;
use openharmony_ability_derive::ability;

struct DesignCraftHost {
    app: DesignApp,
    inbox: Arc<Mutex<Vec<ImportedFile>>>,
    pending_opens: Arc<Mutex<VecDeque<ImportRequest>>>,
    docs_root: std::path::PathBuf,
    ohos_font_injected: bool,
}

impl DesignCraftHost {
    fn poll_deliveries(&self, ctx: &egui::Context) {
        let deliveries = host::take_open_deliveries();
        if deliveries.is_empty() {
            return;
        }
        let req = self
            .pending_opens
            .lock()
            .ok()
            .and_then(|mut q| q.pop_front());
        if let Some(req) = req {
            let mut batch = Vec::new();
            for d in deliveries {
                if let host::OpenDelivery::File { name, bytes, .. } = d {
                    batch.push(ImportedFile {
                        request: ImportRequest {
                            purpose: req.purpose.clone(),
                            target: req.target,
                            wanted: req.wanted.clone(),
                            batch: req.batch,
                        },
                        name,
                        bytes,
                    });
                }
            }
            if !batch.is_empty()
                && let Ok(mut inbox) = self.inbox.lock()
            {
                inbox.extend(batch);
                ctx.request_repaint();
            }
        }
    }
}

impl host::HostApp for DesignCraftHost {
    fn host_tick(&mut self, ctx: &egui::Context, _state: &host::HostState) {
        self.poll_deliveries(ctx);
        if !self.ohos_font_injected {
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

impl eframe::App for DesignCraftHost {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.app.logic(ctx);
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        if self.pending_opens.lock().is_ok_and(|q| q.is_empty()) {
            host::feed_dropped_files(raw, &self.docs_root);
        }
        self.app.raw_input_hook(ctx, raw);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.app.ui(ui);

        let ctx = ui.ctx();
        let screen = ctx.input(|i| i.content_rect());
        let fill = host::sample_title_bar_fill(ctx, ui.layer_id())
            .unwrap_or_else(|| ui.style().visuals.panel_fill);
        let cover = egui::Rect::from_min_max(
            egui::pos2(screen.right() - 108.0, screen.top()),
            egui::pos2(screen.right(), screen.top() + 36.5),
        );
        ctx.layer_painter(egui::LayerId::new(
            egui::Order::Middle,
            ui.scope_id().with("ohos_designcraft_caption_cover"),
        ))
        .rect_filled(cover, 0.0, fill);
    }
}

#[ability]
pub fn openharmony_app(ability: openharmony_ability::OpenHarmonyApp) {
    designcraft_ui_egui::set_harbor_update_hook(host::harbor_feed::check_app_update_tuple);
    let pref_dir = host::app_data_dir(&ability);
    let docs_root = pref_dir
        .as_ref()
        .map(|d| d.join("opened"))
        .unwrap_or_else(|| std::env::temp_dir().join("designcraft-ohos-opened"));
    let result = host::run("DesignCraft", ability, move |cc| {
        let mut session = Session::new();
        if let Some(dir) = &pref_dir {
            session.recovery_dir = Some(dir.join("recovery"));
        }
        let inbox = Arc::new(Mutex::new(Vec::new()));
        let pending_opens = Arc::new(Mutex::new(VecDeque::new()));
        let pending_opens_cb = pending_opens.clone();

        let services = Services {
            read: Some(Box::new(|p: &str| {
                host::read_path(Path::new(p)).map_err(|e| e.to_string())
            })),
            write: Some(Box::new(|p: &str, bytes: &[u8]| {
                host::write_path(Path::new(p), bytes).map_err(|e| e.to_string())
            })),
            open_async: Some(Box::new(move |req: ImportRequest| {
                if let Ok(mut q) = pending_opens_cb.lock() {
                    q.push_back(req);
                }
                host::request_open_with("", false);
            })),
            download: Some(Box::new(|name: &str, bytes: &[u8]| {
                host::queue_save(name, bytes);
                Ok(())
            })),
            inbox: Some(inbox.clone()),
            clipboard_text: Some(Box::new(host::clipboard::get_text)),
            clipboard_image: Some(Box::new(|| {
                host::clipboard::get_image().map(|img| ClipboardImage::Pixels {
                    width: img.width,
                    height: img.height,
                    rgba: img.rgba,
                })
            })),
            open_in_background: true,
            ..Services::default()
        };

        let mut app = DesignApp::new(session, services);
        app.custom_titlebar = true;
        app.integrated_titlebar = false;
        app.install_framework(&cc.egui_ctx);
        app.set_updates_managed(Some("Harbor"));

        Box::new(DesignCraftHost {
            app,
            inbox,
            pending_opens,
            docs_root,
            ohos_font_injected: false,
        })
    });
    ohos_hilog_binding::hilog_info!(format!("DesignCraft run_native returned {result:?}").as_str());
    host::set_last_result(format!("{result:?}"));
}

host::export_napi_bridge!();
