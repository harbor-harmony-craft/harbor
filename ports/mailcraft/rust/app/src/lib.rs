//! MailCraft (`UCS-Care-Group/mailcraft`) on the shared HarmonyOS shell (`ports/shell`):
//! zero patches to `upstream/mailcraft/` and zero changes to `ports/shell/`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use eframe::egui;
use eframe_ohos_host as host;
use mailcraft_engine::Session;
use mailcraft_engine::io::{BackgroundSave, OpenProgress};
use mailcraft_host::{SecretError, SecretStore};
use mailcraft_model::Mailbox;
use mailcraft_ui_egui::files::FileDialogRequest;
use mailcraft_ui_egui::opening::{Arrival, Opening, Trouble};
use mailcraft_ui_egui::printing;
use mailcraft_ui_egui::{
    CalendarCheckRequest, FreeBusyRequest, GraphRequest, IdleWatch, MailApp, RichClipboard,
    Services, SignInRequest, SubscriptionDone, SubscriptionJob, UiState, clipboard_picture_png,
};
use openharmony_ability_derive::ability;

/// Bridges HarmonyOS `/system/fonts` into MailCraft's XDG font discovery (`system_fonts.rs`)
/// without patching `upstream/mailcraft`.
///
/// Upstream looks for Linux CJK/emoji font filenames in `$XDG_DATA_HOME/fonts` and
/// `$XDG_DATA_DIRS/fonts` and follows symlinks to regular files. Creating symlinks inside the
/// ability's private `pref_dir/fonts` lets both the egui UI and PDF printing pick up HarmonyOS
/// CJK + color emoji fonts automatically.
fn setup_ohos_fonts_env(pref_dir: Option<&Path>) {
    // Always point XDG_DATA_DIRS at /system so `mailcraft_engine::system_fonts::font_dirs()`
    // scans `/system/fonts` even if no private writable directory is available yet.
    // SAFETY: called once on the main thread during ability startup before spawning workers.
    unsafe {
        std::env::set_var("XDG_DATA_DIRS", "/system");
    }
    #[cfg(unix)]
    if let Some(dir) = pref_dir {
        let fonts_dir = dir.join("fonts");
        if std::fs::create_dir_all(&fonts_dir).is_ok() {
            let link_first = |dest_name: &str, candidates: &[&str]| {
                let dest = fonts_dir.join(dest_name);
                if dest.exists() || dest.symlink_metadata().is_ok() {
                    return;
                }
                for src in candidates {
                    let src_path = Path::new(src);
                    if src_path.is_file() {
                        let _ = std::os::unix::fs::symlink(src_path, &dest);
                        break;
                    }
                }
            };
            link_first(
                "NotoSansCJK-Regular.ttc",
                &[
                    "/system/fonts/HarmonyOS_Sans_SC.ttf",
                    "/system/fonts/HarmonyOS_Sans_SC_Regular.ttf",
                    "/system/fonts/HarmonyOS_Sans_TC.ttf",
                    "/system/fonts/NotoSansCJK-Regular.ttc",
                ],
            );
            link_first(
                "NotoColorEmoji.ttf",
                &[
                    "/system/fonts/HMOSColorEmojiCompat.ttf",
                    "/system/fonts/NotoColorEmoji.ttf",
                ],
            );
        }
        // SAFETY: called once on the main thread during ability startup before spawning workers.
        unsafe {
            std::env::set_var("XDG_DATA_HOME", dir);
        }
    }
}

/// Credential store persisted to a mode-0600 JSON file inside the ability's private sandbox.
struct OhosSecretStore {
    path: Option<PathBuf>,
    map: Mutex<HashMap<String, String>>,
}

impl OhosSecretStore {
    fn open(dir: Option<&Path>) -> Self {
        let path = dir.map(|d| d.join("secrets.json"));
        let map = path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str::<HashMap<String, String>>(&s).ok())
            .unwrap_or_default();
        Self {
            path,
            map: Mutex::new(map),
        }
    }

    fn persist(&self, map: &HashMap<String, String>) -> Result<(), SecretError> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let json = serde_json::to_string(map).map_err(|_| SecretError::Refused)?;
        std::fs::write(path, json).map_err(|_| SecretError::Refused)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }
}

impl SecretStore for OhosSecretStore {
    fn get(&self, key: &str) -> Option<String> {
        self.map.lock().ok()?.get(key).cloned()
    }

    fn set(&self, key: &str, secret: &str) -> Result<(), SecretError> {
        let mut guard = self.map.lock().map_err(|_| SecretError::Refused)?;
        guard.insert(key.to_owned(), secret.to_owned());
        self.persist(&guard)
    }

    fn delete(&self, key: &str) {
        if let Ok(mut guard) = self.map.lock()
            && guard.remove(key).is_some()
        {
            let _ = self.persist(&guard);
        }
    }
}

/// Bridges `mailcraft_ui_egui::RichClipboard` onto `eframe_ohos_host::clipboard`.
struct OhosClipboard;

impl RichClipboard for OhosClipboard {
    fn put(&self, html: &str, text: &str) -> Result<(), String> {
        host::clipboard::set_html(html, text)
    }

    fn put_text(&self, text: &str) -> Result<(), String> {
        host::clipboard::set_text(text);
        Ok(())
    }

    fn put_image(&self, bytes: &[u8]) -> Result<(), String> {
        let img = image::load_from_memory(bytes)
            .map_err(|e| format!("cannot decode clipboard image: {e}"))?
            .to_rgba8();
        let (w, h) = img.dimensions();
        host::clipboard::set_image(w, h, img.as_raw())
    }

    fn html(&self) -> Option<String> {
        host::clipboard::get_html()
    }

    fn text(&self) -> Option<String> {
        host::clipboard::get_text()
    }

    fn image(&self) -> Option<Vec<u8>> {
        let img = host::clipboard::get_image()?;
        clipboard_picture_png(img.width as usize, img.height as usize, &img.rgba)
    }
}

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

fn prepare_mirror_path(docs_root: &Path, handle: u32, name: &str) -> std::io::Result<PathBuf> {
    let dir = docs_root.join(handle.to_string());
    std::fs::create_dir_all(&dir)?;
    let raw = Path::new(name)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file.bin");
    let safe: String = raw
        .chars()
        .map(|c| match c {
            '/' | '\\' | '\0' => '_',
            other => other,
        })
        .collect();
    let final_name = if safe.is_empty() || safe == "." || safe == ".." {
        "file.bin".to_owned()
    } else {
        safe
    };
    Ok(dir.join(final_name))
}

/// Non-blocking desktop file-dialog bridge between `Services::file_dialog` and `ShellHost.ets`.
struct DialogBridge {
    docs_root: PathBuf,
    pending_open: Option<Sender<Option<Vec<String>>>>,
    pending_save: Option<(Sender<Option<Vec<String>>>, Option<String>)>,
    unsolicited_opens: Vec<String>,
    mirrors: HashMap<PathBuf, MirrorEntry>,
    next_ephemeral: u32,
}

impl DialogBridge {
    fn new(docs_root: PathBuf) -> Self {
        Self {
            docs_root,
            pending_open: None,
            pending_save: None,
            unsolicited_opens: Vec::new(),
            mirrors: HashMap::new(),
            next_ephemeral: 100_000,
        }
    }

    fn request(&mut self, req: FileDialogRequest) -> Receiver<Option<Vec<String>>> {
        let (tx, rx) = channel();
        match req {
            FileDialogRequest::Open { ref purpose } => {
                let multiple = req.picks_many();
                let filters = match purpose.as_str() {
                    "mailbox" => "MailCraft Mailbox (*.mailcraft)|.mailcraft",
                    "import" => {
                        "Mail & Data (*.eml,*.mbox,*.ics,*.vcf,*.pst)|.eml,.mbox,.ics,.vcf,.pst"
                    }
                    "pst" => "Outlook Data File (*.pst)|.pst",
                    "signature" => "Signature Files (*.htm,*.html,*.txt)|.htm,.html,.txt",
                    "picture" | "image" => "Images (*.png,*.jpg,*.jpeg,*.gif,*.webp)|.png,.jpg,.jpeg,.gif,.webp",
                    _ => "*",
                };
                self.pending_open = Some(tx);
                host::request_open_with(filters, multiple);
            }
            FileDialogRequest::Save { name } => {
                let ext = Path::new(&name)
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(str::to_ascii_lowercase);
                let suffix_choices = ext
                    .as_deref()
                    .map(|e| host::doc_store::format_suffix_choices([e]))
                    .unwrap_or_default();
                self.pending_save = Some((tx, ext));
                host::request_save_pick(&name, &suffix_choices);
            }
            FileDialogRequest::Folder => {
                // DocumentViewPicker folder selection is not yet wired in ShellHost; cancel cleanly.
                let _ = tx.send(None);
            }
        }
        rx
    }

    fn poll(&mut self, ctx: &egui::Context) {
        // 1. Save picker results.
        while let Some(delivery) = host::take_save_pick() {
            let Some((tx, ext)) = self.pending_save.take() else {
                continue;
            };
            match delivery {
                host::SavePickDelivery::Cancelled => {
                    let _ = tx.send(None);
                }
                host::SavePickDelivery::Saved { handle, name } => {
                    let target_name = host::doc_store::ensure_extension(&name, ext.as_deref());
                    if let Ok(mirror) = prepare_mirror_path(&self.docs_root, handle, &target_name) {
                        self.mirrors.insert(
                            mirror.clone(),
                            MirrorEntry {
                                handle,
                                last_stamp: None,
                            },
                        );
                        let _ = tx.send(Some(vec![mirror.to_string_lossy().into_owned()]));
                    } else {
                        let _ = tx.send(None);
                    }
                }
            }
            ctx.request_repaint();
        }

        // 2. Open picker results (may deliver multiple files for attachments).
        let deliveries = host::take_open_deliveries();
        if !deliveries.is_empty() {
            let mut paths = Vec::new();
            let mut cancelled = false;
            for delivery in deliveries {
                match delivery {
                    host::OpenDelivery::Cancelled => cancelled = true,
                    host::OpenDelivery::File {
                        handle,
                        name,
                        bytes,
                    } => {
                        let slot = if handle > 0 {
                            handle
                        } else {
                            self.next_ephemeral = self.next_ephemeral.wrapping_add(1);
                            self.next_ephemeral
                        };
                        if let Ok(mirror) = prepare_mirror_path(&self.docs_root, slot, &name)
                            && std::fs::write(&mirror, &bytes).is_ok()
                        {
                            if handle > 0 {
                                let stamp = read_stamp(&mirror);
                                self.mirrors.insert(
                                    mirror.clone(),
                                    MirrorEntry {
                                        handle,
                                        last_stamp: stamp,
                                    },
                                );
                            }
                            paths.push(mirror.to_string_lossy().into_owned());
                        }
                    }
                }
            }
            if let Some(tx) = self.pending_open.take() {
                if !paths.is_empty() {
                    let _ = tx.send(Some(paths));
                } else if cancelled {
                    let _ = tx.send(None);
                } else {
                    let _ = tx.send(None);
                }
            } else if !paths.is_empty() {
                self.unsolicited_opens.extend(paths);
            }
            ctx.request_repaint();
        }
        if let Ok(mut q) = host::inbox().lock() {
            q.clear();
        }
    }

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
}

fn background<T: Send + 'static>(
    ctx: &egui::Context,
    name: &str,
    work: impl FnOnce() -> T + Send + 'static,
) -> Receiver<T> {
    let (tx, rx) = channel();
    let wake = ctx.clone();
    let spawned = std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            let out = work();
            let _ = tx.send(out);
            wake.request_repaint();
        });
    if let Err(e) = spawned {
        log::error!("couldn't start {name}: {e}");
    }
    rx
}

fn background_saver(ctx: &egui::Context, path: &Path) -> Option<Box<dyn BackgroundSave>> {
    let wake = ctx.clone();
    match mailcraft_engine::store::Saver::spawn(move || wake.request_repaint()) {
        Ok(saver) => {
            saver.follow(path);
            if path.exists() {
                saver.sweep_later(path);
            }
            Some(Box::new(saver))
        }
        Err(e) => {
            log::error!("couldn't start mailbox saver: {e}");
            None
        }
    }
}

fn open_first_mailbox(path: Option<PathBuf>, progress: &OpenProgress) -> Arrival {
    let Some(path) = path else {
        return Arrival::opened(Mailbox::with_local_account("", ""), None);
    };
    match path.try_exists() {
        Ok(true) => {}
        Ok(false) => {
            if let Some(dir) = path.parent() {
                let _ = mailcraft_engine::store::create_private_dir_all(dir);
            }
            return Arrival::opened(Mailbox::with_local_account("", ""), Some(path));
        }
        Err(e) => {
            let why = format!("{}: couldn't inspect mailbox file ({e})", path.display());
            log::error!("{why}");
            return Arrival::unreadable(Trouble::Unreadable(why));
        }
    }
    match mailcraft_engine::store::open_for_window(&path, progress) {
        Ok(opened) => {
            let damaged =
                opened.lost_saves > 0 || opened.unfinished > 0 || opened.lost_records > 0;
            let trouble = if damaged {
                Some(Trouble::Damaged)
            } else if opened.repaired > 0 {
                Some(Trouble::Repaired(opened.repaired))
            } else {
                None
            };
            Arrival {
                unavailable: opened.unavailable,
                unchecked: opened.unchecked,
                damaged,
                trouble,
                ..Arrival::opened(opened.mailbox, Some(path))
            }
        }
        Err(e) => {
            log::error!("{e}");
            Arrival::unreadable(Trouble::Unreadable(e))
        }
    }
}

fn open_in_browser(url: &str) -> bool {
    host::request_url(url);
    true
}

fn ohos_print_host() -> printing::Host {
    printing::Host {
        printers: Arc::new(|| {
            vec![printing::Printer {
                name: "HarmonyOS System Print".to_owned(),
                label: "HarmonyOS System Print".to_owned(),
                default: true,
            }]
        }),
        submit: Arc::new(|job| {
            host::queue_print(&job.pdf);
            Ok(())
        }),
    }
}

fn host_job<T: Send + 'static>(
    host: Option<&Arc<mailcraft_host::Host>>,
    ctx: &egui::Context,
    name: &str,
    work: impl FnOnce() -> T + Send + 'static,
) -> Receiver<T> {
    match host {
        Some(h) => {
            let wake = ctx.clone();
            h.run_job(name, move |_platform| work(), move || wake.request_repaint())
        }
        None => background(ctx, name, work),
    }
}

fn build_services(
    ctx: egui::Context,
    dialogs: Arc<Mutex<DialogBridge>>,
    secrets: Arc<dyn SecretStore>,
    opened_dir: PathBuf,
) -> Services {
    let platform_calls = mailcraft_ui_egui::platform::PlatformCalls::default();
    let wake_ctx = ctx.clone();
    let platform = platform_calls.platform(
        Some(Arc::clone(&secrets)),
        Arc::new(move || wake_ctx.request_repaint()),
    );
    let host_handle = mailcraft_host::init(Arc::new(platform)).ok().map(Arc::new);

    let sync_cancel = Arc::new(AtomicBool::new(false));
    let cancel = Arc::clone(&sync_cancel);

    let (sync_ctx, idle_ctx, discover_ctx, autodiscover_ctx, test_ctx) = (
        ctx.clone(),
        ctx.clone(),
        ctx.clone(),
        ctx.clone(),
        ctx.clone(),
    );
    let (graph_ctx, fetch_ctx, search_ctx, tasks_ctx, busy_ctx, check_ctx) = (
        ctx.clone(),
        ctx.clone(),
        ctx.clone(),
        ctx.clone(),
        ctx.clone(),
        ctx.clone(),
    );
    let (pictures_ctx, unsub_ctx, sub_ctx, dav_ctx, copy_ctx, tree_ctx, pst_ctx, ahead_ctx) = (
        ctx.clone(),
        ctx.clone(),
        ctx.clone(),
        ctx.clone(),
        ctx.clone(),
        ctx.clone(),
        ctx.clone(),
        ctx.clone(),
    );
    let sign_in_ctx = ctx.clone();
    let revoke_ctx = ctx.clone();
    let update_ctx = ctx.clone();

    Services {
        platform_calls,
        file_dialog: Some(Box::new(move |req| {
            if let Ok(mut guard) = dialogs.lock() {
                guard.request(req)
            } else {
                let (tx, rx) = channel();
                let _ = tx.send(None);
                rx
            }
        })),
        open_file: Some(Box::new(move |name: &str, bytes: &[u8]| {
            std::fs::create_dir_all(&opened_dir).map_err(|e| e.to_string())?;
            let safe: String = Path::new(name)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("attachment.bin")
                .chars()
                .map(|c| match c {
                    '/' | '\\' | '\0' => '_',
                    other => other,
                })
                .collect();
            let path = opened_dir.join(safe);
            std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
            let path_str = path.to_string_lossy().into_owned();
            host::request_url(&path_str);
            Ok(())
        })),
        print: Some(ohos_print_host()),
        clipboard: Some(Box::new(OhosClipboard)),
        secrets: Some(secrets),
        open_page: Some(Box::new(open_in_browser)),
        open_page_waiting: Some(Arc::new(open_in_browser)),
        system_locale: host::system_language_tag(),
        sync: Some(Box::new(move |request| {
            let (tx, rx) = sync_channel(8);
            let (wake, cancel) = (sync_ctx.clone(), Arc::clone(&cancel));
            cancel.store(false, Ordering::Relaxed);
            let spawned = std::thread::Builder::new()
                .name("send/receive".into())
                .spawn(move || {
                    mailcraft_net::sync_with_password_retry(&request, &cancel, &mut |piece| {
                        if tx.send(piece).is_err() {
                            cancel.store(true, Ordering::Relaxed);
                        }
                        wake.request_repaint();
                    });
                });
            if let Err(e) = spawned {
                log::error!("couldn't start Send/Receive: {e}");
            }
            rx
        })),
        sync_cancel,
        idle: Some(Box::new(move |request| {
            let (tx, notes) = sync_channel(16);
            let stop = Arc::new(AtomicBool::new(false));
            let (flag, wake) = (Arc::clone(&stop), idle_ctx.clone());
            let spawned = std::thread::Builder::new()
                .name("idle".into())
                .spawn(move || {
                    mailcraft_net::idle::watch(&request, &flag, &mut |note| {
                        use mailcraft_model::sync::IdleNote;
                        match note {
                            IdleNote::Arrived => {
                                let _ = tx.try_send(note);
                            }
                            IdleNote::Ended(_) => {
                                let _ = tx.send(note);
                            }
                        }
                        wake.request_repaint();
                    });
                });
            if let Err(e) = spawned {
                log::error!("couldn't start IDLE watch: {e}");
            }
            IdleWatch { stop, notes }
        })),
        sign_in: Some(Box::new(move |request: SignInRequest| {
            let ctx = sign_in_ctx.clone();
            background(&sign_in_ctx, "sign-in", move || {
                let open = |url: &str| {
                    open_in_browser(url);
                    ctx.request_repaint();
                };
                if !request.refresh.is_empty()
                    && let Ok(tokens) = mailcraft_net::oauth::refresh(&request.oauth, &request.refresh)
                {
                    return Ok(tokens);
                }
                mailcraft_net::oauth::sign_in(
                    &request.oauth,
                    &request.email,
                    &open,
                    &request.cancel,
                )
                .map_err(|e| format!("{e:?}"))
            })
        })),
        revoke_google: Some(Box::new(move |token: String| {
            background(&revoke_ctx, "google-revoke", move || {
                mailcraft_net::oauth::revoke_google(&token).is_ok()
            })
        })),
        graph: Some(Box::new({
            let h = host_handle.clone();
            move |request: GraphRequest| {
                host_job(h.as_ref(), &graph_ctx, "microsoft graph", move || {
                    mailcraft_host::graph::graph(request)
                })
            }
        })),
        graph_fetch: Some(Box::new({
            let h = host_handle.clone();
            move |job| {
                host_job(h.as_ref(), &fetch_ctx, "message download", move || {
                    mailcraft_host::fetch::run(job)
                })
            }
        })),
        graph_search: Some(Box::new(move |job| {
            background(&search_ctx, "server search", move || {
                mailcraft_net::graph::search_messages(&job.access, &job.request)
            })
        })),
        graph_tasks: Some(Box::new({
            let h = host_handle.clone();
            move |job| {
                host_job(h.as_ref(), &tasks_ctx, "microsoft to do", move || {
                    mailcraft_host::tasks::run(job)
                })
            }
        })),
        free_busy: Some(Box::new({
            let h = host_handle.clone();
            move |request: FreeBusyRequest| {
                host_job(h.as_ref(), &busy_ctx, "free and busy times", move || {
                    mailcraft_host::calendar::free_busy(request)
                })
            }
        })),
        check_calendar: Some(Box::new(move |request: CalendarCheckRequest| {
            host_job(host_handle.as_ref(), &check_ctx, "calendar check", move || {
                mailcraft_host::calendar::check_calendar(request)
            })
        })),
        discover: Some(Box::new(move |domain| {
            background(&discover_ctx, "server discovery", move || {
                mailcraft_net::discover(&domain).map_err(|e| e.to_string())
            })
        })),
        lookup_autodiscover: Some(Box::new(move |domain| {
            background(&autodiscover_ctx, "autodiscover records", move || {
                mailcraft_net::autodiscover_hosts(&domain).map_err(|e| e.to_string())
            })
        })),
        test_account: Some(Box::new(move |account, secret, outgoing| {
            background(&test_ctx, "account check", move || {
                mailcraft_net::test_account_with(&account, &secret, outgoing.as_deref()).map_err(|e| e.said())
            })
        })),
        write_copy: Some(Box::new(move |path, mailbox| {
            background(&copy_ctx, "mailbox copy", move || {
                mailcraft_engine::store::save_single(&path, &mailbox).map(|_| ())
            })
        })),
        import_tree: Some(Box::new(move |job| {
            background(&tree_ctx, "folder import", move || {
                mailcraft_engine::import_tree::load_path(
                    &job.path,
                    None,
                    job.count_only,
                    &job.progress,
                )
                .map_err(|e| e.to_string())
            })
        })),
        import_pst: Some(Box::new(move |job| {
            let (tx, rx) = sync_channel(2);
            let wake = pst_ctx.clone();
            let _ = std::thread::Builder::new().name("pst import".into()).spawn(move || {
                mailcraft_engine::import_pst::read_path(
                    &job.path,
                    &job.job,
                    &job.progress,
                    &mut |event| {
                        let sent = tx.send(event).is_ok();
                        wake.request_repaint();
                        sent
                    },
                );
            });
            rx
        })),
        read_ahead: Some(Box::new(move |path, progress| {
            background(&ahead_ctx, "opening a mailbox", move || {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    mailcraft_engine::store::open_ahead(&path, &progress)
                }))
                .unwrap_or_else(|_| {
                    Err("MailCraft stopped reading the mailbox before it was done.".to_owned())
                })
            })
        })),
        pictures: Some(Box::new(move |url, _keep| {
            background(&pictures_ctx, "picture", move || {
                mailcraft_net::pictures::fetch(&url).map_err(|e| e.to_string())
            })
        })),
        unsubscribe: Some(Box::new(move |url| {
            background(&unsub_ctx, "unsubscribe", move || {
                mailcraft_net::pictures::unsubscribe(&url)
            })
        })),
        subscription: Some(Box::new(move |job: SubscriptionJob| {
            background(&sub_ctx, "subscribed calendar", move || SubscriptionDone {
                calendar: job.calendar,
                outcome: mailcraft_net::subscription::look(
                    &job.address,
                    &job.etag,
                    &job.last_modified,
                ),
            })
        })),
        dav: Some(Box::new(move |job| {
            background(&dav_ctx, "calendar server", move || {
                let passwords = job.passwords;
                let (download, _cert) = mailcraft_net::dav::look(&job.ask, &|origin: &str| {
                    passwords.get(origin).cloned()
                });
                mailcraft_ui_egui::DavDone { download }
            })
        })),
        update_check: Some(Box::new(move |_pre_releases| {
            background(&update_ctx, "update check", move || {
                match host::harbor_feed::check_app_update_tuple("mailcraft", "0.16.0") {
                    Ok(Some((_, ver, _, html_url, _))) => {
                        let version = mailcraft_model::update::Version::parse(&ver)
                            .ok_or_else(|| format!("invalid MailCraft version in Harbor feed: {ver}"))?;
                        Ok(mailcraft_model::update::Release {
                            version,
                            page: html_url,
                            security: false,
                            assets: Vec::new(),
                        })
                    }
                    Ok(None) => Ok(mailcraft_model::update::Release {
                        version: mailcraft_model::update::Version {
                            major: 0,
                            minor: 0,
                            patch: 0,
                            suffix: String::new(),
                        },
                        page: host::harbor_feed::DEFAULT_RELEASE_PAGE.to_owned(),
                        security: false,
                        assets: Vec::new(),
                    }),
                    Err(e) => Err(e),
                }
            })
        })),
        development_build: true,
        ..Services::default()
    }
}

struct MailCraftHostApp {
    app: MailApp,
    dialogs: Arc<Mutex<DialogBridge>>,
    prefs_path: Option<PathBuf>,
    last_saved_prefs: Vec<u8>,
    last_save_check: Instant,
    last_dark: Option<bool>,
    language: Option<String>,
}

impl MailCraftHostApp {
    fn maybe_save_prefs(&mut self, force: bool) {
        if self.app.is_opening() {
            return;
        }
        if !force && self.last_save_check.elapsed() < Duration::from_secs(3) {
            return;
        }
        self.last_save_check = Instant::now();
        if let Some(path) = &self.prefs_path
            && let Ok(bytes) = serde_json::to_vec(&self.app.prefs())
            && bytes != self.last_saved_prefs
            && std::fs::write(path, &bytes).is_ok()
        {
            self.last_saved_prefs = bytes;
        }
    }

    fn handle_close_handshake(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested()) && !self.app.close_requested() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            if ctx.input(|i| i.viewport().minimized == Some(true)) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        if self.app.quit_requested {
            self.app.quit_requested = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            ctx.request_repaint();
        }
    }
}

impl eframe::App for MailCraftHostApp {
    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        if visuals.dark_mode {
            egui::Color32::from_rgb(0x1E, 0x1E, 0x1E).to_normalized_gamma_f32()
        } else {
            egui::Color32::from_rgb(0xF3, 0xF3, 0xF3).to_normalized_gamma_f32()
        }
    }

    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw: &mut egui::RawInput) {
        if let Some(is_dark) = host::system_dark() {
            self.last_dark = Some(is_dark);
            raw.system_theme = Some(if is_dark {
                egui::Theme::Dark
            } else {
                egui::Theme::Light
            });
        }
        self.app.raw_input_hook(raw);
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.app.logic(ctx);
        self.handle_close_handshake(ctx);
        if let Ok(mut dialogs) = self.dialogs.lock() {
            dialogs.flush_modified_mirrors();
        }
        self.maybe_save_prefs(false);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.app.ui(ui);
        if let Ok(mut dialogs) = self.dialogs.lock() {
            dialogs.flush_modified_mirrors();
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if !self.app.is_opening() {
            self.maybe_save_prefs(true);
            if let Err(e) = self.app.save_on_exit() {
                log::error!("saving mailbox on exit failed: {e}");
            }
        }
    }
}

impl host::HostApp for MailCraftHostApp {
    fn host_tick(&mut self, ctx: &egui::Context, state: &host::HostState) {
        let mut opened_external: Vec<String> = Vec::new();
        if let Ok(mut dialogs) = self.dialogs.lock() {
            dialogs.poll(ctx);
            dialogs.flush_modified_mirrors();
            opened_external.extend(dialogs.unsolicited_opens.drain(..));
        }
        for path in opened_external {
            self.app.open_path(&path);
        }
        if state.language != self.language {
            self.language = state.language.clone();
            self.app.services.system_locale = state.language.clone();
            ctx.request_repaint();
        }
    }

    fn save_finished(&mut self, _name: &str) {}
}

#[ability]
fn openharmony_app(app: openharmony_ability::OpenHarmonyApp) {
    ohos_hilog_binding::hilog_info!("MailCraft (UCS-Care-Group) ability entry reached");
    host::ENTRY_RAN.store(true, Ordering::Relaxed);
    host::log_info("mailcraft ability entry reached");

    let pref_dir = host::app_data_dir(&app);
    if let Some(dir) = &pref_dir {
        let _ = std::fs::create_dir_all(dir);
    }
    setup_ohos_fonts_env(pref_dir.as_deref());
    let sys_font = mailcraft_ui_egui::theme::SystemFont::load();
    ohos_hilog_binding::hilog_info!(
        format!(
            "MailCraft data_dir={:?} SystemFont fallbacks={} emoji={}",
            pref_dir,
            sys_font.fallback_count(),
            sys_font.has_emoji()
        )
        .as_str()
    );

    let result = host::run("MailCraft", app, move |cc| {
        host::log_info("mailcraft app creator");
        let ctx = cc.egui_ctx.clone();
        let docs_root = pref_dir
            .as_ref()
            .map(|d| d.join("ohos-docs"))
            .unwrap_or_else(|| std::env::temp_dir().join("mailcraft-ohos-docs"));
        let opened_dir = pref_dir
            .as_ref()
            .map(|d| d.join("opened"))
            .unwrap_or_else(|| std::env::temp_dir().join("mailcraft-ohos-opened"));
        let prefs_path = pref_dir.as_ref().map(|d| d.join("ui.json"));
        let mailbox_path = pref_dir.as_ref().map(|d| d.join("mailbox.mailcraft"));

        let saved_prefs: Option<UiState> = prefs_path
            .as_ref()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok());
        let last_saved_prefs = saved_prefs
            .as_ref()
            .and_then(|p| serde_json::to_vec(p).ok())
            .unwrap_or_default();

        let dialogs = Arc::new(Mutex::new(DialogBridge::new(docs_root)));
        let secrets: Arc<dyn SecretStore> = Arc::new(OhosSecretStore::open(pref_dir.as_deref()));

        let progress = Arc::new(OpenProgress::default());
        let reading = Arc::clone(&progress);
        let wake = ctx.clone();
        let (tx, arriving) = channel();
        let _ = std::thread::Builder::new()
            .name("opening mailbox".into())
            .spawn(move || {
                let arrival = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    open_first_mailbox(mailbox_path, &reading)
                }))
                .unwrap_or_else(|_| Arrival::unreadable(Trouble::Stopped));
                let _ = tx.send(arrival);
                wake.request_repaint();
            });

        let first_prefs = saved_prefs.clone();
        let build_dialogs = Arc::clone(&dialogs);
        let build_ctx = ctx.clone();
        let build: mailcraft_ui_egui::opening::Build = Box::new(move |arrival| {
            let mut session = Session::new(arrival.mailbox);
            let kept = arrival.path.is_some();
            session.path = arrival.path;
            session.index_words = true;

            let services = build_services(
                build_ctx.clone(),
                Arc::clone(&build_dialogs),
                Arc::clone(&secrets),
                opened_dir,
            );
            let mut mail_app = MailApp::new(session, services);
            mail_app.autosave = kept;
            if let Some(path) = &mail_app.session.path {
                mail_app.services.saver = background_saver(&build_ctx, path);
            }
            mail_app.index_words_later();
            let _ = mailcraft_engine::cmd::file::after_opening(&mut mail_app.session);
            mail_app.offer_setup = kept;
            match saved_prefs {
                Some(ui) => mail_app.apply_prefs(ui),
                None => mail_app.fresh_prefs(),
            }
            mail_app.integrated_titlebar = false;
            mail_app
        });

        let mut mail_app = MailApp::opening(
            Opening::new(arriving, progress, build),
            first_prefs,
            host::system_language_tag(),
        );
        mail_app.integrated_titlebar = false;

        Box::new(MailCraftHostApp {
            app: mail_app,
            dialogs,
            prefs_path,
            last_saved_prefs,
            last_save_check: Instant::now(),
            last_dark: None,
            language: host::system_language_tag(),
        })
    });
    ohos_hilog_binding::hilog_info!(format!("MailCraft run_native returned {result:?}").as_str());
    host::set_last_result(format!("{result:?}"));
}

host::export_napi_bridge!();
