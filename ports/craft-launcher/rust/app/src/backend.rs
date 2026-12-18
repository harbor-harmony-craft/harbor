//! The HarmonyOS launcher backend: everything the shared UI asks a backend to do, done through
//! the HarmonyOS shell over [`crate::host`]'s request channel.
//!
//! The catalog, version display and layout are the upstream ones. What the port supplies is the
//! HarmonyOS-specific half:
//!
//! * the newest HarmonyOS build of each app, read from the port's own feed (or, when that feed
//!   cannot be had, from each app's GitHub release, where a port may also publish its HAP);
//! * download with the published SHA-256 checked before anything is handed on;
//! * signing and installation through HDAssistant, which owns the developer account and the
//!   device-bound debug Profile — the launcher never keeps a key or a shared signature;
//! * the installed version, read from the system bundle manager.
//!
//! The desktop launcher's install machinery (MSI, DMG, AppImage, deb, Flatpak) does not apply
//! here, so this backend implements the same contract instead of wrapping it.

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::Read;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use artcraft_launcher_core::catalog::CraftApp;
use artcraft_launcher_core::hosted_catalog;
use artcraft_launcher_core::platform::{PackageKind, Platform, pick_asset};
use artcraft_launcher_core::protocol::{
    Backend, BackendOptions, CANCELLED, Capabilities, Command, Event, JobPhase, LatestRelease, Origin, PAUSED, PausedDownload, Source,
};
use artcraft_launcher_core::release::{Asset, Release, parse_github_release, parse_github_release_list, parse_sha256sums};
use artcraft_launcher_core::status::{InstallSource, Installed};
use artcraft_launcher_core::{details, version};
use sha2::{Digest, Sha256};

use crate::feed;
use crate::host::{self, HostProgress, HostResult, InstallAnswer, Request, Status};

/// Where the port publishes its release manifest. A build of the port can point it at a test
/// server with `HARBOR_FEED_URL` (the build script passes the variable through).
pub(crate) const DEFAULT_FEED_URL: &str = "https://github.com/harbor-harmony-craft/harbor/releases/download/harbor-feed/harbor-feed.json";
const FEED_URL: &str = match option_env!("HARBOR_FEED_URL") {
    Some(url) => url,
    None => DEFAULT_FEED_URL,
};

/// A feed this fresh answers a check without a request (the UI checks at startup and on a timer).
const CHECK_FRESH_SECONDS: i64 = 300;
/// How long to wait after a refused (403/429) feed request before asking GitHub again.
const RATE_LIMITED_SECONDS: i64 = 900;
/// How often a handed-off install is looked for in the bundle manager.
const INSTALL_POLL_SECONDS: i64 = 2;
/// How long a handed-off install may take before the launcher stops waiting for it. Signing asks
/// for a Huawei account login the first time, so this is generous.
const INSTALL_TIMEOUT_SECONDS: i64 = 600;
/// Requests waiting for the shell; beyond this a new one is refused rather than queued forever.
const MAX_REQUESTS: usize = 128;
/// A checksum is computed this many bytes per frame, so verifying never freezes the window.
const VERIFY_CHUNK_BYTES: usize = 4 << 20;
const MAX_TEXT_FIELD: usize = 4096;

/// The queues the shell and the backend share across the UI and ArkTS threads.
#[derive(Default)]
pub(crate) struct Shared {
    /// Encoded requests, oldest first, for [`crate::take_host_request`].
    pub(crate) requests: Mutex<VecDeque<String>>,
    /// Answers the shell brought back.
    pub(crate) results: Mutex<VecDeque<HostResult>>,
    /// Download progress reports.
    pub(crate) progress: Mutex<VecDeque<HostProgress>>,
    /// Cancel (1) or pause (2) asked for a running request.
    pub(crate) control: Mutex<HashMap<u32, u8>>,
    pub(crate) next_id: Mutex<u32>,
}

impl Shared {
    pub(crate) fn new() -> Self {
        Self { next_id: Mutex::new(1), ..Self::default() }
    }

    /// The next request for the shell, or `None` while there is nothing to do.
    pub(crate) fn take_request(&self) -> Option<String> {
        self.requests.lock().unwrap_or_else(|e| e.into_inner()).pop_front()
    }

    /// An answer arrived: `status` is the shell's number (1 ok, 2 cancelled, 3 paused).
    pub(crate) fn answer(&self, id: u32, status: u32, text: String) {
        self.results.lock().unwrap_or_else(|e| e.into_inner()).push_back(HostResult { id, status: Status::from_raw(status), text });
    }

    pub(crate) fn report_progress(&self, id: u32, done: u64, total: u64) {
        self.progress.lock().unwrap_or_else(|e| e.into_inner()).push_back(HostProgress { id, done, total });
    }

    /// Whether the UI asked a running request to stop: 0 no, 1 cancel, 2 pause.
    pub(crate) fn control_for(&self, id: u32) -> u32 {
        u32::from(self.control.lock().unwrap_or_else(|e| e.into_inner()).get(&id).copied().unwrap_or(0))
    }
}

/// A details picture ArkTS was asked to download.
#[derive(Clone)]
pub(crate) struct PendingShot {
    pub(crate) app: String,
    pub(crate) key: String,
    pub(crate) url: String,
}

/// What the feed (or a GitHub release) says about one app.
struct Target {
    release: Release,
    bundle: String,
    /// The HAP the launcher would download, when this app has a HarmonyOS build.
    hap: Option<Asset>,
}

struct Verify {
    file: File,
    hasher: Sha256,
}

struct Job {
    asset: Asset,
    name: String,
    bundle: String,
    step: Step,
    done: u64,
    total: u64,
    path: Option<String>,
    /// When the next install poll is due, and when waiting gives up.
    next_poll: i64,
    deadline: i64,
    /// The UI asked to cancel while the step could not be stopped in place.
    cancelled: bool,
}

enum Step {
    Download(u32),
    Verify(Verify),
    Stage,
    Install,
    /// HDAssistant has the file and signs/installs it in its own window; the bundle manager is
    /// asked for the installed version until it appears.
    HandedOff,
}

/// Why a request was made, so its answer can be routed.
enum Pending {
    Feed,
    GitHub {
        app: String,
    },
    Sums {
        app: String,
        release: Release,
    },
    Download {
        app: String,
    },
    Stage {
        app: String,
    },
    Install {
        app: String,
    },
    Query {
        app: String,
        after_install: bool,
    },
    Installed {
        generation: u32,
    },
    Uninstall {
        app: String,
    },
    Launch {
        app: String,
    },
    Open {
        app: String,
    },
    /// A bookkeeping request whose answer the backend doesn't need.
    Quiet,
}

pub(crate) struct HarmonyBackend {
    shared: Arc<Shared>,
    events: Arc<Mutex<Vec<Event>>>,
    fetches: Arc<Mutex<Vec<PendingShot>>>,
    pending: HashMap<u32, Pending>,
    targets: HashMap<String, Target>,
    bundles: HashMap<String, String>,
    answers: HashMap<String, LatestRelease>,
    jobs: HashMap<String, Job>,
    /// Downloaded bytes of a paused app, to resume its download instead of starting over.
    paused: HashMap<String, u64>,
    feed_at: Option<i64>,
    /// When a failed feed check may be tried again. Without it every UI check re-fetched the feed
    /// and then fanned out one GitHub request per app, all of them answered 403 on a rate-limited
    /// or blocked network, every minute forever.
    feed_retry_at: Option<i64>,
    checking: bool,
    github_left: usize,
    detecting: usize,
    /// When the last detection started, so a lost answer cannot leave cards stuck on "Checking…".
    detect_at: i64,
    options: BackendOptions,
    /// The UI expects the backend to have looked at what's installed before its first frame; the
    /// first poll does that.
    started: bool,
    /// Which detection pass is current; answers for older passes are ignored.
    detect_gen: u32,
}

impl HarmonyBackend {
    pub(crate) fn new(shared: Arc<Shared>, events: Arc<Mutex<Vec<Event>>>, fetches: Arc<Mutex<Vec<PendingShot>>>) -> Self {
        Self {
            shared,
            events,
            fetches,
            pending: HashMap::new(),
            targets: HashMap::new(),
            bundles: HashMap::new(),
            answers: HashMap::new(),
            jobs: HashMap::new(),
            paused: HashMap::new(),
            feed_at: None,
            feed_retry_at: None,
            checking: false,
            github_left: 0,
            detecting: 0,
            detect_at: 0,
            options: BackendOptions::default(),
            started: false,
            detect_gen: 0,
        }
    }

    fn unix_now(&self) -> i64 {
        SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |duration| i64::try_from(duration.as_secs()).unwrap_or(i64::MAX))
    }

    fn emit(&self, event: Event) {
        self.events.lock().unwrap_or_else(|e| e.into_inner()).push(event);
    }

    /// The platform this port runs on. The launcher only ships as a HarmonyOS HAP, so the host
    /// target a test build happens to use never decides which package is picked.
    fn platform(&self) -> Option<Platform> {
        let arch = Platform::current().map_or(artcraft_launcher_core::Arch::Arm64, |platform| platform.arch);
        Some(Platform { os: artcraft_launcher_core::Os::HarmonyOs, arch })
    }

    /// Queues one request for the shell, remembering what its answer means.
    fn enqueue(&mut self, request: Request, pending: Pending) -> Option<u32> {
        let mut requests = self.shared.requests.lock().unwrap_or_else(|e| e.into_inner());
        if requests.len() >= MAX_REQUESTS {
            return None;
        }
        let mut next = self.shared.next_id.lock().unwrap_or_else(|e| e.into_inner());
        let id = *next;
        *next = id.wrapping_add(1).max(1);
        drop(next);
        let line = host::encode(id, &request)?;
        requests.push_back(line);
        self.pending.insert(id, pending);
        Some(id)
    }

    fn app_name(app: &str) -> String {
        CraftApp::by_id(app).map_or_else(|| app.to_string(), |app| app.name.to_string())
    }

    fn bundle_for(&self, app: &str) -> String {
        self.bundles.get(app).cloned().or_else(|| CraftApp::by_id(app).map(CraftApp::bundle_id)).unwrap_or_else(|| app.to_string())
    }

    fn remember(&mut self, app: &str, bundle: String, answer: LatestRelease) {
        self.bundles.insert(app.to_string(), bundle);
        self.answers.insert(app.to_string(), answer);
    }

    // ---- update checks -------------------------------------------------------------------

    fn check(&mut self, force: bool) {
        if self.checking {
            return;
        }
        let now = self.unix_now();
        if !force && self.feed_retry_at.is_some_and(|at| at > now) {
            // The last check failed; answer from what is already known instead of asking a network
            // that just refused us, and keep the UI's "next check" clock moving.
            for app in hosted_catalog::apps() {
                if let Some(answer) = self.answers.get(app.id).cloned() {
                    self.emit(Event::Latest { app: app.id.to_string(), latest: answer, from: Origin::GitHub });
                }
            }
            self.emit(Event::CheckFinished { at: now, source: Source::Feed, rate_limited_until: self.feed_retry_at });
            return;
        }
        if !force && self.feed_at.is_some_and(|at| now.saturating_sub(at) < CHECK_FRESH_SECONDS) && !self.answers.is_empty() {
            for app in hosted_catalog::apps() {
                if let Some(answer) = self.answers.get(app.id).cloned() {
                    self.emit(Event::Latest { app: app.id.to_string(), latest: answer, from: Origin::GitHub });
                }
            }
            self.emit(Event::CheckFinished { at: now, source: Source::Feed, rate_limited_until: None });
            return;
        }
        self.checking = true;
        self.emit(Event::CheckStarted);
        if self.enqueue(Request::Release { url: FEED_URL.to_string() }, Pending::Feed).is_none() {
            self.start_github_check();
        }
    }

    /// The port's feed could not be read: fall back to each app's own GitHub release, where a
    /// HarmonyOS build may be published beside the desktop packages.
    fn start_github_check(&mut self) {
        let mut apps: Vec<&'static CraftApp> = hosted_catalog::apps().iter().collect();
        if let Some(platform) = self.platform() {
            apps.retain(|app| app.runs_on(platform.os));
        }
        self.github_left = apps.len();
        if apps.is_empty() {
            self.finish_check(Source::GitHubApi);
            return;
        }
        for app in apps {
            let url = if self.options.prereleases {
                format!("https://api.github.com/repos/{}/releases?per_page=30", app.repo)
            } else {
                format!("https://api.github.com/repos/{}/releases/latest", app.repo)
            };
            if self.enqueue(Request::Release { url }, Pending::GitHub { app: app.id.to_string() }).is_none() {
                self.github_left = self.github_left.saturating_sub(1);
                self.emit(Event::Latest {
                    app: app.id.to_string(),
                    latest: LatestRelease::Failed("couldn't reach GitHub".into()),
                    from: Origin::GitHub,
                });
            }
        }
        if self.github_left == 0 {
            self.finish_check(Source::GitHubApi);
        }
    }

    fn finish_check(&mut self, source: Source) {
        self.checking = false;
        let at = self.unix_now();
        self.emit(Event::CheckFinished { at, source, rate_limited_until: None });
    }

    fn apply_feed(&mut self, entries: Vec<feed::Entry>) {
        let mut by_id: HashMap<&'static str, feed::Entry> = entries.into_iter().map(|entry| (entry.id, entry)).collect();
        let apps: Vec<&'static CraftApp> = match self.platform() {
            Some(platform) => hosted_catalog::apps().iter().filter(|app| app.runs_on(platform.os)).collect(),
            None => hosted_catalog::apps().iter().collect(),
        };
        for app in apps {
            let Some(entry) = by_id.remove(app.id) else {
                self.remember(app.id, app.bundle_id(), LatestRelease::None);
                self.emit(Event::Latest { app: app.id.to_string(), latest: LatestRelease::None, from: Origin::GitHub });
                continue;
            };
            let feed::Entry { release, bundle, hap, .. } = entry;
            let answer = match (hap, release.version.is_some()) {
                (Some(hap), _) => {
                    self.targets.insert(app.id.to_string(), Target { release: release.clone(), bundle: bundle.clone(), hap: Some(hap) });
                    LatestRelease::Found(release)
                }
                (None, true) => LatestRelease::Found(release),
                // No build and no release to show yet: a port may still come, so the card says
                // "Coming soon" rather than "Offline".
                (None, false) => LatestRelease::None,
            };
            self.remember(app.id, bundle, answer.clone());
            self.emit(Event::Latest { app: app.id.to_string(), latest: answer, from: Origin::GitHub });
        }
        // A port build may live under a different bundle than the desktop app; now that the feed
        // said which, look again at what's installed (the older pass's answer is ignored).
        self.detecting = 0;
        self.detect();
    }

    fn apply_github(&mut self, app: &str, json: &str) {
        let Some(craft) = CraftApp::by_id(app) else { return };
        if json.trim().is_empty() {
            self.remember(app, craft.bundle_id(), LatestRelease::None);
            self.emit(Event::Latest { app: app.to_string(), latest: LatestRelease::None, from: Origin::GitHub });
            return;
        }
        let release = if self.options.prereleases {
            match parse_github_release_list(json, craft.repo, true) {
                Ok(Some(release)) => release,
                Ok(None) => {
                    self.remember(app, craft.bundle_id(), LatestRelease::None);
                    self.emit(Event::Latest { app: app.to_string(), latest: LatestRelease::None, from: Origin::GitHub });
                    return;
                }
                Err(_) => {
                    let bundle = craft.bundle_id();
                    self.remember(app, bundle, LatestRelease::Failed("couldn't reach GitHub".into()));
                    self.emit(Event::Latest {
                        app: app.to_string(),
                        latest: LatestRelease::Failed("couldn't reach GitHub".into()),
                        from: Origin::GitHub,
                    });
                    return;
                }
            }
        } else {
            match parse_github_release(json, craft.repo) {
                Ok(release) => release,
                Err(_) => {
                    let bundle = craft.bundle_id();
                    self.remember(app, bundle, LatestRelease::Failed("couldn't reach GitHub".into()));
                    self.emit(Event::Latest {
                        app: app.to_string(),
                        latest: LatestRelease::Failed("couldn't reach GitHub".into()),
                        from: Origin::GitHub,
                    });
                    return;
                }
            }
        };
        let platform = self.platform();
        let Some(platform) = platform else {
            self.remember(app, craft.bundle_id(), LatestRelease::Failed("this platform is unknown".into()));
            return;
        };
        let stems: Vec<&str> = craft.stems().collect();
        let Some((asset, _)) = pick_asset(&release, &stems, platform, &[PackageKind::Hap]) else {
            self.remember(app, craft.bundle_id(), LatestRelease::Found(release.clone()));
            self.emit(Event::Latest { app: app.to_string(), latest: LatestRelease::Found(release), from: Origin::GitHub });
            return;
        };
        // A release asset's digest is not always in the API answer; the release's own sums list is.
        if asset.sha256.is_none()
            && let Some(sums) = release.sums_asset()
        {
            let url = sums.url.clone();
            if self.enqueue(Request::Release { url }, Pending::Sums { app: app.to_string(), release: release.clone() }).is_some() {
                return;
            }
        }
        let bundle = craft.bundle_id();
        self.remember(app, bundle.clone(), LatestRelease::Found(release.clone()));
        self.targets.insert(app.to_string(), Target { release: release.clone(), bundle, hap: Some(asset.clone()) });
        self.emit(Event::Latest { app: app.to_string(), latest: LatestRelease::Found(release), from: Origin::GitHub });
    }

    // ---- detection -----------------------------------------------------------------------

    fn detect(&mut self) {
        if self.detecting > 0 {
            return;
        }
        let apps: Vec<&'static CraftApp> = self.catalog_apps();
        let bundles: Vec<String> = apps.iter().map(|app| self.bundle_for(app.id)).collect();
        self.detecting = 1;
        self.detect_at = self.unix_now();
        self.detect_gen = self.detect_gen.wrapping_add(1);
        let generation = self.detect_gen;
        if self.enqueue(Request::Installed { bundles }, Pending::Installed { generation }).is_none() {
            self.detecting = 0;
            for app in apps {
                self.emit(Event::Detected { app: app.id.to_string(), installed: None });
            }
        }
    }

    fn catalog_apps(&self) -> Vec<&'static CraftApp> {
        match self.platform() {
            Some(platform) => hosted_catalog::apps().iter().filter(|app| app.runs_on(platform.os)).collect(),
            None => hosted_catalog::apps().iter().collect(),
        }
    }

    // ---- install -------------------------------------------------------------------------

    fn install(&mut self, app: &str) {
        if self.jobs.contains_key(app) {
            return;
        }
        let now = self.unix_now();
        let Some(target) = self.targets.get(app) else {
            self.fail(app, format!("there is no HarmonyOS build of {} to install", Self::app_name(app)));
            return;
        };
        let Some(hap) = target.hap.clone() else {
            self.fail(app, format!("{} has no HarmonyOS build yet", Self::app_name(app)));
            return;
        };
        if hap.sha256.is_none() {
            self.fail(app, format!("the published {} build has no checksum, so it isn't installed", Self::app_name(app)));
            return;
        }
        let offset = self.paused.remove(app).unwrap_or(0);
        let total = hap.size;
        let bundle = target.bundle.clone();
        let label = target.release.version_label();
        self.emit(Event::Paused { app: app.to_string(), download: None });
        self.emit(Event::Progress { app: app.to_string(), phase: JobPhase::Downloading { done: offset, total } });
        let request = Request::Download { url: hap.url.clone(), offset, max: host::MAX_HAP_BYTES, key: app.to_string() };
        let Some(id) = self.enqueue(request, Pending::Download { app: app.to_string() }) else {
            self.fail(app, "the launcher is too busy with other downloads".into());
            return;
        };
        self.jobs.insert(
            app.to_string(),
            Job {
                asset: hap,
                name: label,
                bundle,
                step: Step::Download(id),
                done: offset,
                total,
                path: None,
                next_poll: now,
                deadline: now.saturating_add(INSTALL_TIMEOUT_SECONDS),
                cancelled: false,
            },
        );
    }

    fn pause(&mut self, app: &str) {
        if let Some(job) = self.jobs.get(app)
            && let Step::Download(id) = job.step
        {
            self.shared.control.lock().unwrap_or_else(|e| e.into_inner()).insert(id, 2);
        }
    }

    fn cancel(&mut self, app: &str) {
        self.paused.remove(app);
        let Some(mut job) = self.jobs.remove(app) else { return };
        job.cancelled = true;
        match job.step {
            Step::Download(id) => {
                self.shared.control.lock().unwrap_or_else(|e| e.into_inner()).insert(id, 1);
                self.jobs.insert(app.to_string(), job);
            }
            Step::Verify(_) | Step::Stage | Step::Install => {
                // The request cannot be stopped in place; the answer is ignored when it arrives.
                self.jobs.insert(app.to_string(), job);
            }
            Step::HandedOff => {
                self.emit(Event::JobFinished { app: app.to_string(), result: Err(CANCELLED.into()) });
            }
        }
    }

    fn fail(&mut self, app: &str, message: String) {
        self.jobs.remove(app);
        self.paused.remove(app);
        self.emit(Event::JobFinished { app: app.to_string(), result: Err(message) });
    }

    fn report_progress(&mut self, app: &str, done: u64, total: u64) {
        let Some(job) = self.jobs.get_mut(app) else { return };
        if !matches!(job.step, Step::Download(_)) || job.cancelled {
            return;
        }
        job.done = done;
        if total > 0 {
            job.total = total;
        }
        let total = job.total;
        self.emit(Event::Progress { app: app.to_string(), phase: JobPhase::Downloading { done, total } });
    }

    fn uninstall(&mut self, app: &str) {
        if self.jobs.contains_key(app) {
            return;
        }
        let bundle = self.bundle_for(app);
        self.emit(Event::Progress { app: app.to_string(), phase: JobPhase::Removing });
        if self.enqueue(Request::Uninstall { bundle }, Pending::Uninstall { app: app.to_string() }).is_none() {
            self.fail(app, "the launcher is too busy with other jobs".into());
        }
    }

    fn launch(&mut self, app: &str) {
        let bundle = self.bundle_for(app);
        if self.enqueue(Request::Launch { bundle }, Pending::Launch { app: app.to_string() }).is_none() {
            self.emit(Event::Notice { app: app.to_string(), result: Err("the launcher is too busy to open it".into()) });
        }
    }

    fn open(&mut self, app: &str) {
        let path = self.jobs.get(app).and_then(|job| job.path.clone()).unwrap_or_default();
        if self.enqueue(Request::Open { path }, Pending::Open { app: app.to_string() }).is_none() {
            self.emit(Event::Notice { app: app.to_string(), result: Err("the launcher is too busy to show it".into()) });
        }
    }

    // ---- answers -------------------------------------------------------------------------

    fn answer(&mut self, result: HostResult) {
        let Some(pending) = self.pending.remove(&result.id) else { return };
        self.shared.control.lock().unwrap_or_else(|e| e.into_inner()).remove(&result.id);
        match pending {
            Pending::Feed => self.on_feed(result),
            Pending::GitHub { app } => self.on_github(&app, &result),
            Pending::Sums { app, release } => self.on_sums(&app, release, &result),
            Pending::Download { app } => self.on_download(&app, result),
            Pending::Stage { app } => self.on_stage(&app, &result),
            Pending::Install { app } => self.on_install(&app, &result),
            Pending::Query { app, after_install } => self.on_query(&app, after_install, &result),
            Pending::Installed { generation } => self.on_installed(&result, generation),
            Pending::Uninstall { app } => self.on_uninstall(&app, &result),
            Pending::Launch { app } => self.on_launch(&app, &result),
            Pending::Open { app } => {
                if result.status == Status::Failed {
                    self.emit(Event::Notice { app, result: Err("couldn't open the download folder".into()) });
                }
            }
            Pending::Quiet => {}
        }
    }

    fn on_feed(&mut self, result: HostResult) {
        let entries = if result.status == Status::Ok {
            match self.platform() {
                Some(platform) => feed::parse(result.text.as_bytes(), platform),
                None => Err("this platform is unknown".to_string()),
            }
        } else {
            Err("the Harbor feed could not be fetched".to_string())
        };
        match entries {
            Ok(entries) => {
                self.feed_at = Some(self.unix_now());
                self.feed_retry_at = None;
                self.apply_feed(entries);
                self.finish_check(Source::Feed);
            }
            Err(_) => {
                // A refused feed (403/429) means a rate limit or a blocked network: back off for
                // longer than an ordinary failure so the launcher does not hammer it.
                let limited = result.text.contains("403") || result.text.contains("429");
                let seconds = if limited { RATE_LIMITED_SECONDS } else { CHECK_FRESH_SECONDS };
                self.feed_retry_at = Some(self.unix_now().saturating_add(seconds));
                self.start_github_check();
            }
        }
    }

    fn on_github(&mut self, app: &str, result: &HostResult) {
        self.github_left = self.github_left.saturating_sub(1);
        if result.status == Status::Ok {
            self.apply_github(app, &result.text);
        } else {
            let bundle = self.bundle_for(app);
            self.remember(app, bundle, LatestRelease::Failed("couldn't reach GitHub".into()));
            self.emit(Event::Latest { app: app.to_string(), latest: LatestRelease::Failed("couldn't reach GitHub".into()), from: Origin::GitHub });
        }
        if self.github_left == 0 {
            self.finish_check(Source::GitHubApi);
        }
    }

    fn on_sums(&mut self, app: &str, mut release: Release, result: &HostResult) {
        if result.status == Status::Ok {
            release.apply_sums(&parse_sha256sums(&result.text));
        }
        let bundle = self.bundle_for(app);
        let stems: Vec<&str> = CraftApp::by_id(app).map(|craft| craft.stems().collect()).unwrap_or_default();
        let hap = self.platform().and_then(|platform| pick_asset(&release, &stems, platform, &[PackageKind::Hap]).map(|(asset, _)| asset.clone()));
        if let Some(asset) = hap.clone() {
            self.targets.insert(app.to_string(), Target { release: release.clone(), bundle: bundle.clone(), hap: Some(asset) });
        }
        self.remember(app, bundle, LatestRelease::Found(release.clone()));
        self.emit(Event::Latest { app: app.to_string(), latest: LatestRelease::Found(release), from: Origin::GitHub });
    }

    fn on_download(&mut self, app: &str, result: HostResult) {
        let Some(mut job) = self.jobs.remove(app) else { return };
        if job.cancelled {
            self.emit(Event::JobFinished { app: app.to_string(), result: Err(CANCELLED.into()) });
            return;
        }
        match result.status {
            Status::Ok => {
                let Some((path, bytes)) = host::download_answer(&result.text) else {
                    self.fail(app, "the download didn't come back as a file".into());
                    return;
                };
                if bytes == 0 || bytes > host::MAX_HAP_BYTES {
                    self.fail(app, "the downloaded file is empty or far too large".into());
                    return;
                }
                if job.asset.size > 0 && bytes != job.asset.size {
                    let _ = std::fs::remove_file(&path);
                    self.fail(app, "the downloaded file isn't the size the release published".into());
                    return;
                }
                let Ok(file) = File::open(&path) else {
                    self.fail(app, "couldn't read the downloaded file".into());
                    return;
                };
                let Ok(metadata) = file.metadata() else {
                    self.fail(app, "couldn't read the downloaded file".into());
                    return;
                };
                if metadata.len() != bytes {
                    self.fail(app, "the downloaded file changed after it was saved".into());
                    return;
                }
                job.done = bytes;
                job.path = Some(path);
                job.step = Step::Verify(Verify { file, hasher: Sha256::new() });
                self.emit(Event::Progress { app: app.to_string(), phase: JobPhase::Verifying });
                self.jobs.insert(app.to_string(), job);
            }
            Status::Paused => {
                let done = result.text.trim().parse().unwrap_or(job.done);
                self.paused.insert(app.to_string(), done.min(job.total.max(done)));
                self.emit(Event::Paused { app: app.to_string(), download: Some(PausedDownload { done, total: job.total }) });
                self.emit(Event::JobFinished { app: app.to_string(), result: Err(PAUSED.into()) });
            }
            Status::Cancelled => self.emit(Event::JobFinished { app: app.to_string(), result: Err(CANCELLED.into()) }),
            Status::Failed => {
                let reason = host::last_line(&result.text);
                self.fail(app, if reason.is_empty() { format!("couldn't download {}", job.name) } else { reason });
            }
        }
    }

    fn on_stage(&mut self, app: &str, result: &HostResult) {
        let Some(mut job) = self.jobs.remove(app) else { return };
        if job.cancelled {
            self.emit(Event::JobFinished { app: app.to_string(), result: Err(CANCELLED.into()) });
            return;
        }
        if result.status != Status::Ok {
            let reason = host::last_line(&result.text);
            self.fail(app, if reason.is_empty() { "couldn't put the download where the installer can read it".into() } else { reason });
            return;
        }
        let path = result.text.trim().to_string();
        if path.is_empty() || path.len() > MAX_TEXT_FIELD {
            self.fail(app, "the download folder answered with no usable path".into());
            return;
        }
        let bundle = job.bundle.clone();
        if self.enqueue(Request::Install { path, bundle }, Pending::Install { app: app.to_string() }).is_none() {
            self.fail(app, "the launcher is too busy to install".into());
            return;
        }
        self.emit(Event::Progress { app: app.to_string(), phase: JobPhase::Installing });
        job.step = Step::Install;
        self.jobs.insert(app.to_string(), job);
    }

    fn on_install(&mut self, app: &str, result: &HostResult) {
        let Some(mut job) = self.jobs.remove(app) else { return };
        if job.cancelled {
            self.emit(Event::JobFinished { app: app.to_string(), result: Err(CANCELLED.into()) });
            return;
        }
        if result.status != Status::Ok {
            let reason = host::last_line(&result.text);
            self.fail(
                app,
                if reason.is_empty() { "HDAssistant is needed to sign and install this build, and it isn't available".into() } else { reason },
            );
            return;
        }
        match host::install_answer(&result.text) {
            Some(InstallAnswer::HandedOff) => {
                self.emit(Event::Progress { app: app.to_string(), phase: JobPhase::Installing });
                job.step = Step::HandedOff;
                job.next_poll = self.unix_now();
                job.deadline = self.unix_now().saturating_add(INSTALL_TIMEOUT_SECONDS);
                self.jobs.insert(app.to_string(), job);
            }
            Some(InstallAnswer::PackageManager { code: 0, .. }) => {
                // The package manager installed the staged HAP itself: what it installed is the
                // version the release named, and its exit code is the proof.
                let version = version::parse(&job.name);
                let installed = Installed {
                    version,
                    source: InstallSource::Launcher,
                    location: job.bundle.clone(),
                    package: None,
                    externally_managed: false,
                    origin: None,
                    installation: None,
                };
                self.emit(Event::Detected { app: app.to_string(), installed: Some(installed) });
                self.emit(Event::JobFinished { app: app.to_string(), result: Ok(format!("{} {} installed", Self::app_name(app), job.name)) });
                let _ = self.enqueue(Request::Remember { bundle: job.bundle.clone(), version: job.name.clone() }, Pending::Quiet);
            }
            Some(InstallAnswer::PackageManager { output, .. }) => {
                let reason = host::last_line(&output);
                self.fail(
                    app,
                    if reason.is_empty() {
                        format!("the package manager refused to install {}", job.name)
                    } else {
                        format!("the package manager refused it: {reason}")
                    },
                );
            }
            None => self.fail(app, "the installer answered with something the launcher doesn't understand".into()),
        }
    }

    fn on_query(&mut self, app: &str, after_install: bool, result: &HostResult) {
        let version = if result.status == Status::Ok { result.text.trim().to_string() } else { String::new() };
        if after_install {
            let Some(mut job) = self.jobs.remove(app) else { return };
            if !version.is_empty() {
                let installed = Installed {
                    version: version::parse(&version),
                    source: InstallSource::Launcher,
                    location: job.bundle.clone(),
                    package: None,
                    externally_managed: false,
                    origin: None,
                    installation: None,
                };
                self.emit(Event::Detected { app: app.to_string(), installed: Some(installed) });
                self.emit(Event::JobFinished { app: app.to_string(), result: Ok(format!("{} {version} installed", Self::app_name(app))) });
                let _ = self.enqueue(Request::Remember { bundle: job.bundle.clone(), version: version.clone() }, Pending::Quiet);
                return;
            }
            let now = self.unix_now();
            if now >= job.deadline {
                self.fail(app, format!("HDAssistant hasn't finished installing {} yet; check it, then refresh", Self::app_name(app)));
                return;
            }
            job.step = Step::HandedOff;
            job.next_poll = now.saturating_add(INSTALL_POLL_SECONDS);
            self.jobs.insert(app.to_string(), job);
        } else {
            self.detecting = self.detecting.saturating_sub(1);
            let installed = if version.is_empty() {
                None
            } else {
                Some(Installed {
                    version: version::parse(&version),
                    source: InstallSource::Launcher,
                    location: self.bundle_for(app),
                    package: None,
                    externally_managed: false,
                    origin: None,
                    installation: None,
                })
            };
            self.emit(Event::Detected { app: app.to_string(), installed });
        }
    }

    /// The installed versions of every catalog app, from the one package-manager answer. Apps the
    /// answer does not name are not installed.
    fn on_installed(&mut self, result: &HostResult, generation: u32) {
        if generation != self.detect_gen {
            return;
        }
        self.detecting = 0;
        let mut versions: HashMap<String, String> = HashMap::new();
        if result.status == Status::Ok {
            for line in result.text.lines() {
                let Some((bundle, version)) = line.split_once('\t') else { continue };
                let (bundle, version) = (bundle.trim(), version.trim());
                if !bundle.is_empty() && !version.is_empty() && bundle.len() <= 128 {
                    versions.insert(bundle.to_string(), version.to_string());
                }
            }
        }
        for app in self.catalog_apps() {
            let bundle = self.bundle_for(app.id);
            let installed = versions.get(&bundle).map(|version| Installed {
                version: version::parse(version),
                source: InstallSource::Launcher,
                location: bundle,
                package: None,
                externally_managed: false,
                origin: None,
                installation: None,
            });
            self.emit(Event::Detected { app: app.id.to_string(), installed });
        }
    }

    fn on_uninstall(&mut self, app: &str, result: &HostResult) {
        if result.status != Status::Ok {
            let reason = host::last_line(&result.text);
            self.fail(app, if reason.is_empty() { format!("couldn't remove {}", Self::app_name(app)) } else { reason });
            return;
        }
        match host::install_answer(&result.text) {
            Some(InstallAnswer::PackageManager { code: 0, .. }) => {
                self.emit(Event::Detected { app: app.to_string(), installed: None });
                self.emit(Event::JobFinished { app: app.to_string(), result: Ok(format!("{} removed", Self::app_name(app))) });
                let _ = self.enqueue(Request::Forget { bundle: self.bundle_for(app) }, Pending::Quiet);
            }
            Some(InstallAnswer::PackageManager { output, .. }) => {
                let reason = host::last_line(&output);
                self.fail(app, if reason.is_empty() { format!("couldn't remove {}", Self::app_name(app)) } else { reason });
            }
            _ => self.fail(app, "the package manager answered with something the launcher doesn't understand".into()),
        }
    }

    fn on_launch(&mut self, app: &str, result: &HostResult) {
        if result.status != Status::Ok {
            let reason = host::last_line(&result.text);
            self.emit(Event::Notice {
                app: app.to_string(),
                result: Err(if reason.is_empty() { format!("couldn't open {}", Self::app_name(app)) } else { reason }),
            });
        }
    }

    // ---- frame work ----------------------------------------------------------------------

    fn tick(&mut self) {
        let now = self.unix_now();
        // A detection pass whose answer never came must not keep every card on "Checking…".
        if self.detecting > 0 && now.saturating_sub(self.detect_at) > 60 {
            self.detecting = 0;
            for app in self.catalog_apps() {
                self.emit(Event::Detected { app: app.id.to_string(), installed: None });
            }
        }
        // A handed-off install: ask the bundle manager until its version appears.
        let mut queries = Vec::new();
        let mut timeouts = Vec::new();
        for (app, job) in &mut self.jobs {
            if !matches!(job.step, Step::HandedOff) || job.cancelled {
                continue;
            }
            if now >= job.deadline {
                timeouts.push(app.clone());
            } else if now >= job.next_poll {
                queries.push((app.clone(), job.bundle.clone()));
                job.next_poll = now.saturating_add(INSTALL_POLL_SECONDS);
            }
        }
        for (app, bundle) in queries {
            if self.enqueue(Request::Query { bundle }, Pending::Query { app: app.clone(), after_install: true }).is_none()
                && let Some(job) = self.jobs.get_mut(&app)
            {
                job.next_poll = now.saturating_add(INSTALL_POLL_SECONDS);
            }
        }
        for app in timeouts {
            self.fail(&app, format!("HDAssistant hasn't finished installing {} yet; check it, then refresh", Self::app_name(&app)));
        }

        // Checksums are computed a chunk per frame: a large HAP never freezes the window.
        let mut verified = Vec::new();
        for (app, job) in &mut self.jobs {
            let Step::Verify(verify) = &mut job.step else { continue };
            let mut buffer = vec![0_u8; VERIFY_CHUNK_BYTES];
            match verify.file.read(&mut buffer) {
                Ok(0) => {
                    let hasher = std::mem::replace(&mut verify.hasher, Sha256::new());
                    verified.push((app.clone(), format!("{:x}", hasher.finalize())));
                }
                Ok(read) => verify.hasher.update(&buffer[..read]),
                Err(_) => verified.push((app.clone(), String::new())),
            }
        }
        for (app, digest) in verified {
            self.finish_verify(&app, &digest);
        }
    }

    fn finish_verify(&mut self, app: &str, digest: &str) {
        let Some(job) = self.jobs.get(app) else { return };
        if job.cancelled {
            self.emit(Event::JobFinished { app: app.to_string(), result: Err(CANCELLED.into()) });
            self.jobs.remove(app);
            return;
        }
        if digest.is_empty() {
            self.fail(app, "couldn't read the downloaded file".into());
            return;
        }
        let expected = job.asset.sha256.clone().unwrap_or_default();
        if digest != expected {
            if let Some(ref p) = job.path {
                let _ = std::fs::remove_file(p);
            }
            self.fail(app, "the download didn't match its published checksum, so it was thrown away".into());
            return;
        }
        let path = job.path.clone().unwrap_or_default();
        let name = job.asset.name.clone();
        if self.enqueue(Request::Stage { source: path, name }, Pending::Stage { app: app.to_string() }).is_none() {
            self.fail(app, "the launcher is too busy to install".into());
            return;
        }
        if let Some(job) = self.jobs.get_mut(app) {
            job.step = Step::Stage;
        }
    }

    fn versions(&mut self, app: &str) {
        let result = match self.answers.get(app) {
            Some(LatestRelease::Found(release)) => Ok(vec![release.clone()]),
            Some(LatestRelease::None) => Err(format!("{} has no published release yet", Self::app_name(app))),
            Some(LatestRelease::Failed(reason)) => Err(reason.clone()),
            None => Err("the launcher hasn't checked for releases yet".into()),
        };
        self.emit(Event::Versions { app: app.to_string(), result });
    }

    fn fetch_screenshots(&mut self, app: &str) {
        let Some(page) = details::AppDetails::by_id(app) else { return };
        let mut fetches = self.fetches.lock().unwrap_or_else(|e| e.into_inner());
        for shot in page.shots {
            if let Some(url) = page.screenshot_url(shot.key) {
                fetches.push(PendingShot { app: app.to_string(), key: shot.key.to_string(), url });
            }
        }
    }
}

impl Backend for HarmonyBackend {
    fn send(&mut self, command: Command) {
        match command {
            Command::CheckForUpdates { force } => self.check(force),
            Command::Detect => self.detect(),
            Command::ListVersions { app } => self.versions(&app),
            Command::Install { app } => self.install(&app),
            Command::InstallAll { apps } => {
                for app in apps {
                    self.install(&app);
                }
            }
            Command::Pause { app } => self.pause(&app),
            Command::Cancel { app } => self.cancel(&app),
            Command::Uninstall { app } => self.uninstall(&app),
            Command::Launch { app, .. } => self.launch(&app),
            Command::Reveal { app } => self.open(&app),
            Command::FetchScreenshots { app } => self.fetch_screenshots(&app),
            Command::Configure(options) => self.options = options,
            // The launcher does not update itself here, and downloads run one at a time in the
            // order the UI listed them, so neither of these needs an answer.
            Command::UpdateLauncher
            | Command::DownloadOrder(_)
            | Command::Replace { .. }
            | Command::InstallOffer { .. }
            | Command::InstallChosen { .. }
            | Command::Move { .. }
            | Command::FetchDownloadCounts
            | Command::CreateDesktopShortcut { .. }
            | Command::McpState
            | Command::McpSetAgents { .. }
            | Command::McpSetClient { .. }
            | Command::McpSetAccess { .. }
            | Command::McpRestartClient { .. } => {}
        }
    }

    fn poll(&mut self) -> Vec<Event> {
        if !self.started {
            self.started = true;
            self.detect();
        }
        let results: Vec<HostResult> = self.shared.results.lock().unwrap_or_else(|e| e.into_inner()).drain(..).collect();
        for result in results {
            self.answer(result);
        }

        let progress: Vec<HostProgress> = self.shared.progress.lock().unwrap_or_else(|e| e.into_inner()).drain(..).collect();
        for report in progress {
            let app = self.pending.get(&report.id).and_then(|pending| match pending {
                Pending::Download { app } => Some(app.clone()),
                _ => None,
            });
            if let Some(app) = app {
                self.report_progress(&app, report.done, report.total);
            }
        }
        self.tick();
        std::mem::take(&mut *self.events.lock().unwrap_or_else(|e| e.into_inner()))
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities { manage_apps: true, reveal_label: "Show in file manager", self_update: false, desktop_shortcuts: false }
    }

    /// The platform this port runs on. The launcher only ships as a HarmonyOS HAP, so the host
    /// target a test build happens to use never decides which package is picked.
    fn platform(&self) -> Option<Platform> {
        let arch = Platform::current().map_or(artcraft_launcher_core::Arch::Arm64, |platform| platform.arch);
        Some(Platform { os: artcraft_launcher_core::Os::HarmonyOs, arch })
    }

    fn download_size(&self, app: &str) -> Option<(PackageKind, u64)> {
        let target = self.targets.get(app)?;
        let hap = target.hap.as_ref()?;
        Some((PackageKind::Hap, hap.size))
    }

    fn now(&self) -> i64 {
        self.unix_now()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SHA-256 of the three bytes the download tests save.
    const HASH: &str = "5038589b74f95666d74782cea99a54d39e540d63009d4755cefae536624d5708";

    fn shared() -> Arc<Shared> {
        Arc::new(Shared::new())
    }

    fn backend(shared: Arc<Shared>) -> HarmonyBackend {
        let events = Arc::new(Mutex::new(Vec::new()));
        let fetches = Arc::new(Mutex::new(Vec::new()));
        let mut backend = HarmonyBackend::new(shared.clone(), events, fetches);
        // The first poll looks at what's installed, as the UI expects; answer that probe so a
        // test's own requests are the next thing in the queue.
        let _ = backend.poll();
        if let Some(request) = shared.take_request() {
            let id: u32 = request.split('\t').next().and_then(|field| field.parse().ok()).unwrap_or(1);
            shared.answer(id, 1, String::new());
            let _ = backend.poll();
        }
        backend
    }

    fn next_request(shared: &Shared) -> String {
        shared.take_request().expect("a request")
    }

    /// Polls until the backend queues a request, since checksums take a frame per chunk.
    fn wait_request(shared: &Shared, backend: &mut HarmonyBackend) -> String {
        for _ in 0..8 {
            if let Some(request) = shared.take_request() {
                return request;
            }
            let _ = backend.poll();
        }
        panic!("no request arrived");
    }

    /// Polls until `done` says an event decided the test.
    fn poll_until(backend: &mut HarmonyBackend, done: impl Fn(&[Event]) -> bool) -> Vec<Event> {
        let mut events = Vec::new();
        for _ in 0..8 {
            events.extend(backend.poll());
            if done(&events) {
                break;
            }
        }
        events
    }

    /// A file inside the crate's own build folder, which the tests may write on every platform.
    fn test_file(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target").join("harbor-tests");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{name}-{}.hap", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        path
    }

    /// The feed answer for a PhotoCraft build, as the shell would bring it back.
    fn feed_text() -> String {
        format!(
            r#"{{"schema":1,"apps":[{{"id":"photocraft","status":"ok","version":"0.5.0","tag":"v0.5.0","name":"PhotoCraft v0.5.0","hap":{{"name":"photocraft-0.5.0-harmonyos-universal.hap","url":"https://github.com/storytold/craft-launcher/releases/download/harbor-feed/photocraft-0.5.0-harmonyos-universal.hap","sha256":"{HASH}","size":3}}}}]}}"#
        )
    }

    /// Runs a check answered by the feed and returns the events it produced.
    fn check_with_feed(shared: &Arc<Shared>, backend: &mut HarmonyBackend) -> Vec<Event> {
        backend.send(Command::CheckForUpdates { force: true });
        let request = next_request(shared);
        assert!(request.contains("\trelease\t"), "{request}");
        let id: u32 = request.split('\t').next().unwrap().parse().unwrap();
        shared.answer(id, 1, feed_text());
        let mut events = backend.poll();
        assert!(events.iter().any(|event| matches!(event, Event::CheckFinished { .. })));
        // A feed makes the backend look again at what's installed; answer that probe.
        while let Some(request) = shared.take_request() {
            let fields: Vec<&str> = request.split('\t').collect();
            assert_eq!(fields[1], "installed", "unexpected request after a check: {request}");
            let id: u32 = fields[0].parse().unwrap();
            shared.answer(id, 1, String::new());
            events.extend(backend.poll());
        }
        events
    }

    #[test]
    fn the_manifest_supplies_the_newest_harmonyos_build() {
        let shared = shared();
        let mut backend = backend(shared.clone());
        let events = check_with_feed(&shared, &mut backend);
        let latest = events.iter().find_map(|event| match event {
            Event::Latest { app, latest, .. } if app == "photocraft" => Some(latest.clone()),
            _ => None,
        });
        match latest {
            Some(LatestRelease::Found(release)) => assert_eq!(release.version, Some(artcraft_launcher_core::version::Version::new(0, 5, 0))),
            other => panic!("expected the PhotoCraft build, got {other:?}"),
        }
        assert_eq!(backend.download_size("photocraft"), Some((PackageKind::Hap, 3)));
    }

    #[test]
    fn install_downloads_verifies_stages_hands_off_and_reports_the_installed_version() {
        let shared = shared();
        let mut backend = backend(shared.clone());
        check_with_feed(&shared, &mut backend);
        let _ = backend.poll();

        backend.send(Command::Install { app: "photocraft".into() });
        let download = next_request(&shared);
        let fields: Vec<&str> = download.split('\t').collect();
        assert_eq!(fields[1], "download");
        let download_id: u32 = fields[0].parse().unwrap();
        assert_eq!(fields[2], "0");

        // The shell downloads "hap" into its cache and answers with the path.
        let path = test_file("download", b"hap");
        shared.answer(download_id, 1, format!("{}\t3", path.display()));

        // A frame per chunk verifies the checksum and then queues the copy into Downloads.
        let events = poll_until(&mut backend, |_| false);
        assert!(events.iter().any(|event| matches!(event, Event::Progress { phase: JobPhase::Verifying, .. })));
        let stage = wait_request(&shared, &mut backend);
        let fields: Vec<&str> = stage.split('\t').collect();
        assert_eq!(fields[1], "stage");
        assert_eq!(fields[2], path.to_string_lossy());
        let stage_id: u32 = fields[0].parse().unwrap();

        shared.answer(stage_id, 1, "/storage/Users/100/Download/harbor/photocraft-0.5.0-harmonyos-universal.hap".into());
        let install = wait_request(&shared, &mut backend);
        let fields: Vec<&str> = install.split('\t').collect();
        assert_eq!(fields[1], "install");
        let install_id: u32 = fields[0].parse().unwrap();

        // HDAssistant takes the file; the launcher then polls the bundle manager.
        shared.answer(install_id, 1, "hda".into());
        let query = wait_request(&shared, &mut backend);
        let fields: Vec<&str> = query.split('\t').collect();
        assert_eq!(fields[1], "query");
        assert_eq!(fields[2], "ai.storyteller.photocraft");
        let query_id: u32 = fields[0].parse().unwrap();

        shared.answer(query_id, 1, "0.5.0".into());
        let events = backend.poll();
        let detected = events.iter().any(|event| matches!(event, Event::Detected { app, installed: Some(installed) } if app == "photocraft" && installed.version == artcraft_launcher_core::version::parse("0.5.0")));
        assert!(detected, "{events:?}");
        assert!(events.iter().any(|event| matches!(event, Event::JobFinished { result: Ok(_), .. })));

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_download_that_does_not_match_its_checksum_is_thrown_away() {
        let shared = shared();
        let mut backend = backend(shared.clone());
        check_with_feed(&shared, &mut backend);
        let _ = backend.poll();
        backend.send(Command::Install { app: "photocraft".into() });
        let download = next_request(&shared);
        let id: u32 = download.split('\t').next().unwrap().parse().unwrap();
        let path = test_file("bad", b"bad");
        shared.answer(id, 1, format!("{}\t3", path.display()));
        let events = poll_until(&mut backend, |events| events.iter().any(|event| matches!(event, Event::JobFinished { .. })));
        assert!(events.iter().any(|event| matches!(event, Event::JobFinished { result: Err(reason), .. } if reason.contains("checksum"))));
        assert!(!events.iter().any(|event| matches!(event, Event::Progress { phase: JobPhase::Installing, .. })));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn detection_asks_the_package_manager_about_every_app_at_once() {
        let shared = shared();
        let mut backend = backend(shared.clone());
        backend.send(Command::Detect);
        let request = next_request(&shared);
        let fields: Vec<&str> = request.split('\t').collect();
        assert_eq!(fields[1], "installed");
        assert!(fields.contains(&"ai.storyteller.photocraft"));
        assert!(fields.len() > 5);
        let id: u32 = fields[0].parse().unwrap();
        shared.answer(id, 1, "ai.storyteller.photocraft\t0.5.0\norg.craftsuite.harbortest\t1.2.3\n".into());
        let events = backend.poll();
        assert!(events.iter().any(|event| matches!(event, Event::Detected { app, installed: Some(_) } if app == "photocraft")));
        assert!(events.iter().any(|event| matches!(event, Event::Detected { app, installed: None } if app == "lightcraft")));
    }

    #[test]
    fn progress_from_the_shell_reaches_the_card() {
        let shared = shared();
        let mut backend = backend(shared.clone());
        check_with_feed(&shared, &mut backend);
        let _ = backend.poll();
        backend.send(Command::Install { app: "photocraft".into() });
        let download = next_request(&shared);
        let id: u32 = download.split('\t').next().unwrap().parse().unwrap();
        shared.report_progress(id, 2, 3);
        let events = backend.poll();
        assert!(
            events
                .iter()
                .any(|event| matches!(event, Event::Progress { app, phase: JobPhase::Downloading { done: 2, total: 3 } } if app == "photocraft"))
        );
    }

    #[test]
    fn pausing_asks_the_shell_to_stop_and_keeps_what_arrived() {
        let shared = shared();
        let mut backend = backend(shared.clone());
        check_with_feed(&shared, &mut backend);
        let _ = backend.poll();
        backend.send(Command::Install { app: "photocraft".into() });
        let download = next_request(&shared);
        let id: u32 = download.split('\t').next().unwrap().parse().unwrap();
        backend.send(Command::Pause { app: "photocraft".into() });
        assert_eq!(shared.control_for(id), 2);
        shared.answer(id, 3, "2".into());
        let events = backend.poll();
        assert!(events.iter().any(|event| matches!(event, Event::Paused { download: Some(paused), .. } if paused.done == 2)));
        assert!(events.iter().any(|event| matches!(event, Event::JobFinished { result: Err(reason), .. } if reason == PAUSED)));
    }
}
