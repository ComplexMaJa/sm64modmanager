#![allow(dead_code)]

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::future::Future;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use chrono::Utc;
use futures_util::StreamExt;
use reqwest::header::{ACCEPT_RANGES, CONTENT_DISPOSITION, CONTENT_RANGE, CONTENT_TYPE, RANGE};
use reqwest::{Client, StatusCode};
use tokio::io::AsyncWriteExt;
use tokio::sync::{mpsc, watch, Semaphore};
use tracing::{debug, info, warn};
use url::Url;
use zip::ZipArchive;

use crate::models::{
    category_name, sanitize_folder_name, strip_sm64_color_codes, AppEvent, AppNotification,
    DownloadJob, DownloadJobState, DownloadOption, GameStatus, InstallSource, InstallTargetKind,
    InstalledMod, NotificationKind, USER_AGENT,
};
use crate::storage;

const MIN_CONCURRENCY: usize = 1;
const MAX_CONCURRENCY: usize = 4;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const CHUNK_TIMEOUT: Duration = Duration::from_secs(120);
const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(100);
const SPEED_EMA_ALPHA: f64 = 0.25;

const MAX_ZIP_ENTRIES: usize = 5_000;
const MAX_ZIP_UNCOMPRESSED_BYTES: u64 = 1_536 * 1024 * 1024; // 1.5 GiB
const LUA_HEADER_READ_LIMIT: u64 = 64 * 1024;
const DOWNLOAD_BUF_SIZE: usize = 256 * 1024;
const EXTRACT_BUF_SIZE: usize = 256 * 1024;
const EXTRACT_FILE_WRITER_BUF: usize = 64 * 1024;
const MAX_CONCURRENT_EXTRACTIONS: usize = 2;

static MANIFEST_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn manifest_mutex() -> &'static Mutex<()> {
    MANIFEST_LOCK.get_or_init(|| Mutex::new(()))
}

#[derive(Debug, Clone)]
pub struct InstallRequest {
    pub job_id: u64,
    pub resource_id: Option<u32>,
    pub title: String,
    pub version: Option<String>,
    pub icon_url: Option<String>,
    pub catalogue_url: Option<String>,
    pub selected_option: DownloadOption,
    pub is_update: bool,
    pub is_dependency: bool,
    pub parent_job_id: Option<u64>,
    pub category_id: Option<u32>,
    pub game_status: GameStatus,
    pub existing_local_key: Option<String>,
    pub target_dir_override: Option<PathBuf>,
}

#[derive(Clone)]
pub struct InstallerEngine {
    inner: Arc<EngineInner>,
}

enum RuntimeHandle {
    Ambient(tokio::runtime::Handle),
    Owned(Arc<tokio::runtime::Runtime>),
}

impl RuntimeHandle {
    fn detect_or_create() -> Result<Self> {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            Ok(Self::Ambient(handle))
        } else {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("sm64mm-installer")
                .enable_all()
                .build()
                .context("Failed to initialize installer async runtime")?;
            Ok(Self::Owned(Arc::new(rt)))
        }
    }

    fn spawn<F>(&self, fut: F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        match self {
            Self::Ambient(handle) => {
                handle.spawn(fut);
            }
            Self::Owned(rt) => {
                rt.spawn(fut);
            }
        }
    }
}

struct ConcurrencyState {
    limit: usize,
    excess_to_forget: usize,
}

struct ConcurrencyController {
    semaphore: Arc<Semaphore>,
    limit_atomic: AtomicUsize,
    state: Mutex<ConcurrencyState>,
}

impl ConcurrencyController {
    fn new(initial: usize) -> Self {
        let clamped = initial.clamp(MIN_CONCURRENCY, MAX_CONCURRENCY);
        Self {
            semaphore: Arc::new(Semaphore::new(clamped)),
            limit_atomic: AtomicUsize::new(clamped),
            state: Mutex::new(ConcurrencyState {
                limit: clamped,
                excess_to_forget: 0,
            }),
        }
    }

    fn set_limit(&self, new_limit: usize) {
        let clamped = new_limit.clamp(MIN_CONCURRENCY, MAX_CONCURRENCY);
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if clamped == st.limit {
            return;
        }
        if clamped > st.limit {
            let add = clamped - st.limit;
            if st.excess_to_forget >= add {
                st.excess_to_forget -= add;
            } else {
                let real_add = add - st.excess_to_forget;
                st.excess_to_forget = 0;
                self.semaphore.add_permits(real_add);
            }
        } else {
            let mut remove = st.limit - clamped;
            while remove > 0 {
                match self.semaphore.try_acquire() {
                    Ok(permit) => {
                        permit.forget();
                        remove -= 1;
                    }
                    Err(_) => break,
                }
            }
            st.excess_to_forget += remove;
        }
        st.limit = clamped;
        self.limit_atomic.store(clamped, Ordering::Release);
    }

    async fn acquire(self: &Arc<Self>) -> Result<DynamicPermit> {
        let permit = Arc::clone(&self.semaphore)
            .acquire_owned()
            .await
            .map_err(|_| anyhow!("Download queue semaphore closed"))?;
        Ok(DynamicPermit {
            controller: Arc::clone(self),
            permit: Some(permit),
        })
    }
}

struct DynamicPermit {
    controller: Arc<ConcurrencyController>,
    permit: Option<tokio::sync::OwnedSemaphorePermit>,
}

impl Drop for DynamicPermit {
    fn drop(&mut self) {
        if let Some(permit) = self.permit.take() {
            let mut st = self.controller.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.excess_to_forget > 0 {
                st.excess_to_forget -= 1;
                permit.forget();
            } else {
                drop(permit);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ControlSignal {
    Run,
    Pause,
    Cancel,
}

struct JobSlot {
    req: InstallRequest,
    part_path: PathBuf,
    snapshot: Mutex<DownloadJob>,
    control_tx: Mutex<watch::Sender<ControlSignal>>,
    generation: AtomicU64,
    run_lock: Arc<tokio::sync::Mutex<()>>,
}

impl JobSlot {
    fn current_signal(&self) -> ControlSignal {
        *self.control_tx.lock().unwrap_or_else(|e| e.into_inner()).borrow()
    }

    fn subscribe(&self) -> watch::Receiver<ControlSignal> {
        self.control_tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .subscribe()
    }

    fn set_signal(&self, signal: ControlSignal) {
        let guard = self.control_tx.lock().unwrap_or_else(|e| e.into_inner());
        let _ = guard.send(signal);
    }

    fn reset_signal_to_run(&self) -> watch::Receiver<ControlSignal> {
        let mut guard = self.control_tx.lock().unwrap_or_else(|e| e.into_inner());
        let (tx, rx) = watch::channel(ControlSignal::Run);
        *guard = tx;
        rx
    }

    fn clone_snapshot(&self) -> DownloadJob {
        self.snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn update_snapshot<F>(&self, f: F) -> DownloadJob
    where
        F: FnOnce(&mut DownloadJob),
    {
        let mut guard = self.snapshot.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut guard);
        guard.clone()
    }
}

struct EngineInner {
    temp_dir: PathBuf,
    client: Client,
    concurrency: Arc<ConcurrencyController>,
    extract_sem: Arc<Semaphore>,
    tx: mpsc::UnboundedSender<AppEvent>,
    jobs: Mutex<HashMap<u64, Arc<JobSlot>>>,
    runtime: RuntimeHandle,
    persist_manifest: bool,
}

impl EngineInner {
    fn emit_progress(&self, job: DownloadJob) {
        let _ = self.tx.send(AppEvent::DownloadProgress(job));
    }

    fn emit_toast(&self, kind: NotificationKind, message: impl Into<String>) {
        let _ = self.tx.send(AppEvent::Toast {
            kind,
            message: message.into(),
        });
    }

    fn emit_notification(
        &self,
        id: u64,
        kind: NotificationKind,
        title: impl Into<String>,
        body: impl Into<String>,
        action_resource_id: Option<u32>,
        action_folder: Option<PathBuf>,
    ) {
        let _ = self.tx.send(AppEvent::Notification(AppNotification {
            id,
            kind,
            title: title.into(),
            body: body.into(),
            created_at: Utc::now().timestamp(),
            read: false,
            action_resource_id,
            action_folder,
        }));
    }
}

impl InstallerEngine {
    pub fn new(
        temp_dir: PathBuf,
        concurrency: usize,
        tx: mpsc::UnboundedSender<AppEvent>,
    ) -> Result<Self> {
        Self::new_inner(temp_dir, concurrency, tx, true)
    }

    fn new_inner(
        temp_dir: PathBuf,
        concurrency: usize,
        tx: mpsc::UnboundedSender<AppEvent>,
        persist_manifest: bool,
    ) -> Result<Self> {
        fs::create_dir_all(&temp_dir)
            .with_context(|| format!("Failed to create temp directory {}", temp_dir.display()))?;

        let client = Client::builder()
            .user_agent(USER_AGENT)
            .connect_timeout(CONNECT_TIMEOUT)
            .tcp_nodelay(true)
            .tcp_keepalive(Some(Duration::from_secs(30)))
            .pool_max_idle_per_host(8)
            .pool_idle_timeout(Some(Duration::from_secs(90)))
            .no_gzip()
            .redirect(reqwest::redirect::Policy::limited(10))
            .build()
            .context("Failed to build HTTP client for installer")?;

        let runtime = RuntimeHandle::detect_or_create()?;

        Ok(Self {
            inner: Arc::new(EngineInner {
                temp_dir,
                client,
                concurrency: Arc::new(ConcurrencyController::new(concurrency)),
                extract_sem: Arc::new(Semaphore::new(MAX_CONCURRENT_EXTRACTIONS)),
                tx,
                jobs: Mutex::new(HashMap::new()),
                runtime,
                persist_manifest,
            }),
        })
    }

    pub fn set_concurrency(&self, concurrency: usize) {
        self.inner.concurrency.set_limit(concurrency);
    }

    pub fn enqueue(&self, req: InstallRequest) {
        let job_id = req.job_id;
        let part_path = self.inner.temp_dir.join(format!("job_{job_id}.part"));
        let initial_job = DownloadJob {
            job_id,
            resource_id: req.resource_id,
            title: req.title.clone(),
            version: req.version.clone(),
            icon_url: req.icon_url.clone(),
            url: req.selected_option.url.clone(),
            selected_option: Some(req.selected_option.clone()),
            is_update: req.is_update,
            is_dependency: req.is_dependency,
            parent_job_id: req.parent_job_id,
            target_dir_override: req.target_dir_override.clone(),
            category_id: req.category_id,
            state: DownloadJobState::Queued,
            downloaded_bytes: 0,
            total_bytes: req.selected_option.size_bytes,
            speed_bps: 0.0,
            eta_seconds: None,
            supports_range: false,
        };

        let (control_tx, control_rx) = watch::channel(ControlSignal::Run);
        let slot = Arc::new(JobSlot {
            req,
            part_path,
            snapshot: Mutex::new(initial_job.clone()),
            control_tx: Mutex::new(control_tx),
            generation: AtomicU64::new(1),
            run_lock: Arc::new(tokio::sync::Mutex::new(())),
        });

        {
            let mut jobs = self.inner.jobs.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(prev) = jobs.insert(job_id, Arc::clone(&slot)) {
                prev.generation.fetch_add(1, Ordering::AcqRel);
                prev.set_signal(ControlSignal::Cancel);
            }
        }

        self.inner.emit_progress(initial_job);
        let inner = Arc::clone(&self.inner);
        self.inner.runtime.spawn(async move {
            run_job(inner, slot, 1, false, control_rx).await;
        });
    }

    pub fn cancel_job(&self, job_id: u64) {
        let slot = {
            self.inner
                .jobs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&job_id)
                .cloned()
        };
        let Some(slot) = slot else { return };

        let mut should_cleanup_immediately = false;
        let updated = {
            let mut snap = slot.snapshot.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(
                snap.state,
                DownloadJobState::Completed | DownloadJobState::Cancelled
            ) {
                return;
            }
            if matches!(
                snap.state,
                DownloadJobState::Paused | DownloadJobState::Queued | DownloadJobState::Failed(_)
            ) {
                should_cleanup_immediately = true;
            }
            slot.set_signal(ControlSignal::Cancel);
            snap.state = DownloadJobState::Cancelled;
            snap.speed_bps = 0.0;
            snap.eta_seconds = None;
            snap.clone()
        };

        if should_cleanup_immediately {
            let _ = fs::remove_file(&slot.part_path);
        }
        self.inner.emit_progress(updated);
    }

    pub fn pause_job(&self, job_id: u64) {
        let slot = {
            self.inner
                .jobs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&job_id)
                .cloned()
        };
        let Some(slot) = slot else { return };

        let emit = {
            let mut snap = slot.snapshot.lock().unwrap_or_else(|e| e.into_inner());
            match snap.state {
                DownloadJobState::Queued => {
                    slot.set_signal(ControlSignal::Pause);
                    snap.state = DownloadJobState::Paused;
                    snap.speed_bps = 0.0;
                    snap.eta_seconds = None;
                    Some(snap.clone())
                }
                DownloadJobState::Resolving | DownloadJobState::Downloading => {
                    slot.set_signal(ControlSignal::Pause);
                    None // Active worker flushes .part and emits Paused immediately.
                }
                _ => None,
            }
        };

        if let Some(job) = emit {
            self.inner.emit_progress(job);
        }
    }

    pub fn resume_job(&self, job_id: u64) {
        let slot = {
            self.inner
                .jobs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&job_id)
                .cloned()
        };
        let Some(slot) = slot else { return };

        let (new_gen, control_rx, updated) = {
            let mut snap = slot.snapshot.lock().unwrap_or_else(|e| e.into_inner());
            if snap.state != DownloadJobState::Paused {
                return;
            }
            let new_gen = slot.generation.fetch_add(1, Ordering::AcqRel) + 1;
            let rx = slot.reset_signal_to_run();
            snap.state = DownloadJobState::Queued;
            snap.speed_bps = 0.0;
            snap.eta_seconds = None;
            (new_gen, rx, snap.clone())
        };

        self.inner.emit_progress(updated);
        let inner = Arc::clone(&self.inner);
        self.inner.runtime.spawn(async move {
            run_job(inner, slot, new_gen, true, control_rx).await;
        });
    }

    pub fn retry_job(&self, job_id: u64) {
        let slot = {
            self.inner
                .jobs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&job_id)
                .cloned()
        };
        let Some(slot) = slot else { return };

        let (new_gen, control_rx, updated) = {
            let mut snap = slot.snapshot.lock().unwrap_or_else(|e| e.into_inner());
            if snap.state.is_active() || snap.state == DownloadJobState::Completed {
                return;
            }
            let new_gen = slot.generation.fetch_add(1, Ordering::AcqRel) + 1;
            let rx = slot.reset_signal_to_run();
            snap.state = DownloadJobState::Queued;
            snap.downloaded_bytes = 0;
            snap.total_bytes = slot.req.selected_option.size_bytes;
            snap.speed_bps = 0.0;
            snap.eta_seconds = None;
            snap.supports_range = false;
            (new_gen, rx, snap.clone())
        };

        let _ = fs::remove_file(&slot.part_path);
        self.inner.emit_progress(updated);
        let inner = Arc::clone(&self.inner);
        self.inner.runtime.spawn(async move {
            run_job(inner, slot, new_gen, false, control_rx).await;
        });
    }

    pub fn remove_mod(mod_info: &InstalledMod) -> Result<()> {
        if crate::game::is_game_running().is_some() {
            bail!("Close SM64CoopDX before removing mods.");
        }
        remove_mod_unchecked(mod_info, true)
    }
}

fn is_valid_http_url(raw: &str) -> Result<Url> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("Download URL is empty.");
    }
    let parsed = Url::parse(trimmed).with_context(|| format!("Invalid download URL '{trimmed}'"))?;
    match parsed.scheme() {
        "http" | "https" => Ok(parsed),
        other => bail!("Unsupported URL scheme '{other}' (expected http or https)."),
    }
}

async fn wait_for_non_run(rx: &mut watch::Receiver<ControlSignal>) -> ControlSignal {
    loop {
        let cur = *rx.borrow();
        if cur != ControlSignal::Run {
            return cur;
        }
        if rx.changed().await.is_err() {
            return ControlSignal::Cancel;
        }
    }
}

async fn wait_for_cancel(rx: &mut watch::Receiver<ControlSignal>) -> ControlSignal {
    loop {
        if *rx.borrow() == ControlSignal::Cancel {
            return ControlSignal::Cancel;
        }
        if rx.changed().await.is_err() {
            return ControlSignal::Cancel;
        }
    }
}

async fn run_job(
    inner: Arc<EngineInner>,
    slot: Arc<JobSlot>,
    my_gen: u64,
    is_resume: bool,
    mut control_rx: watch::Receiver<ControlSignal>,
) {
    let _run_guard = slot.run_lock.lock().await;
    if slot.generation.load(Ordering::Acquire) != my_gen {
        return;
    }

    match *control_rx.borrow() {
        ControlSignal::Pause => {
            let job = slot.update_snapshot(|j| {
                j.state = DownloadJobState::Paused;
                j.speed_bps = 0.0;
                j.eta_seconds = None;
            });
            inner.emit_progress(job);
            return;
        }
        ControlSignal::Cancel => {
            let _ = fs::remove_file(&slot.part_path);
            let job = slot.update_snapshot(|j| {
                j.state = DownloadJobState::Cancelled;
                j.speed_bps = 0.0;
                j.eta_seconds = None;
            });
            inner.emit_progress(job);
            return;
        }
        ControlSignal::Run => {}
    }

    if !is_resume {
        let _ = tokio::fs::remove_file(&slot.part_path).await;
    }

    // Acquire dynamic semaphore slot while still reacting promptly to Pause/Cancel.
    let download_permit = tokio::select! {
        res = inner.concurrency.acquire() => {
            match res {
                Ok(p) => p,
                Err(e) => {
                    fail_job(&inner, &slot, my_gen, e.to_string(), false);
                    return;
                }
            }
        }
        sig = wait_for_non_run(&mut control_rx) => {
            handle_stop_signal(&inner, &slot, my_gen, sig);
            return;
        }
    };

    if slot.generation.load(Ordering::Acquire) != my_gen {
        return;
    }
    let cur_sig = *control_rx.borrow();
    if cur_sig != ControlSignal::Run {
        handle_stop_signal(&inner, &slot, my_gen, cur_sig);
        return;
    }

    let url = match is_valid_http_url(&slot.req.selected_option.url) {
        Ok(u) => u,
        Err(e) => {
            fail_job(&inner, &slot, my_gen, e.to_string(), true);
            return;
        }
    };

    let resolving_job = slot.update_snapshot(|j| {
        j.state = DownloadJobState::Resolving;
        j.speed_bps = 0.0;
        j.eta_seconds = None;
    });
    inner.emit_progress(resolving_job);

    let download_result = download_to_part(
        &inner,
        &slot,
        my_gen,
        &url,
        is_resume,
        &mut control_rx,
    )
    .await;

    // Release the network download slot immediately so the next queued download
    // can stream in parallel while this job extracts to disk.
    drop(download_permit);

    let effective_filename = match download_result {
        Ok(DownloadOutcome::Completed { filename }) => filename,
        Ok(DownloadOutcome::Paused) => {
            handle_stop_signal(&inner, &slot, my_gen, ControlSignal::Pause);
            return;
        }
        Ok(DownloadOutcome::Cancelled) => {
            handle_stop_signal(&inner, &slot, my_gen, ControlSignal::Cancel);
            return;
        }
        Err(err) => {
            if slot.generation.load(Ordering::Acquire) == my_gen {
                let sig = slot.current_signal();
                if sig != ControlSignal::Run {
                    handle_stop_signal(&inner, &slot, my_gen, sig);
                    return;
                }
                fail_job(&inner, &slot, my_gen, format!("{err:#}"), err.clear_part());
            }
            return;
        }
    };

    if slot.generation.load(Ordering::Acquire) != my_gen {
        return;
    }
    if *control_rx.borrow() == ControlSignal::Cancel {
        handle_stop_signal(&inner, &slot, my_gen, ControlSignal::Cancel);
        return;
    }

    // Limit concurrent disk extractions separately from download concurrency.
    let _extract_permit = tokio::select! {
        res = Arc::clone(&inner.extract_sem).acquire_owned() => {
            match res {
                Ok(p) => p,
                Err(_) => {
                    fail_job(&inner, &slot, my_gen, "Extraction semaphore closed".to_string(), false);
                    return;
                }
            }
        }
        sig = wait_for_cancel(&mut control_rx) => {
            handle_stop_signal(&inner, &slot, my_gen, sig);
            return;
        }
    };

    if slot.generation.load(Ordering::Acquire) != my_gen {
        return;
    }
    if *control_rx.borrow() == ControlSignal::Cancel {
        handle_stop_signal(&inner, &slot, my_gen, ControlSignal::Cancel);
        return;
    }

    // Enter Extracting phase (we do not pause mid-atomic-swap; cancel aborts between entries).
    let extracting_job = slot.update_snapshot(|j| {
        j.state = DownloadJobState::Extracting;
        j.speed_bps = 0.0;
        j.eta_seconds = None;
    });
    inner.emit_progress(extracting_job);

    let part_path = slot.part_path.clone();
    let req = slot.req.clone();
    let cancel_rx_for_extract = control_rx.clone();
    let persist_manifest = inner.persist_manifest;

    let extract_result = tokio::task::spawn_blocking(move || {
        install_downloaded_file(&req, &part_path, &effective_filename, persist_manifest, || {
            *cancel_rx_for_extract.borrow() == ControlSignal::Cancel
        })
    })
    .await;

    match extract_result {
        Ok(Ok((installed, warning))) => {
            let _ = tokio::fs::remove_file(&slot.part_path).await;
            let final_size = installed.size_bytes;
            let completed_job = slot.update_snapshot(|j| {
                j.state = DownloadJobState::Completed;
                if j.total_bytes.is_none() && final_size > 0 {
                    j.total_bytes = Some(j.downloaded_bytes);
                }
                j.speed_bps = 0.0;
                j.eta_seconds = None;
            });
            inner.emit_progress(completed_job);

            let action_folder = installed.path.parent().map(Path::to_path_buf);
            let verb = if slot.req.is_update {
                "Updated"
            } else {
                "Installed"
            };
            let msg = format!("{verb} {}", installed.display_name);
            let _ = inner.tx.send(AppEvent::ModInstalled {
                job_id: slot.req.job_id,
                mod_info: installed.clone(),
                is_update: slot.req.is_update,
            });
            inner.emit_toast(NotificationKind::Success, &msg);
            inner.emit_notification(
                slot.req.job_id,
                NotificationKind::Success,
                msg,
                format!(
                    "{} ({}) is ready in {}",
                    installed.display_name,
                    installed.target_kind.label(),
                    installed.target_kind.dir_rel()
                ),
                installed.resource_id,
                action_folder.clone(),
            );
            if let Some(warn_msg) = warning {
                warn!(job_id = slot.req.job_id, warning = %warn_msg, "Post-install config warning");
                inner.emit_toast(NotificationKind::Warning, &warn_msg);
                inner.emit_notification(
                    slot.req.job_id.saturating_add(1_000_000_000),
                    NotificationKind::Warning,
                    format!("Re-enable {}", installed.display_name),
                    warn_msg,
                    installed.resource_id,
                    action_folder,
                );
            }
            info!(job_id = slot.req.job_id, mod_name = %installed.display_name, "Mod install completed");
        }
        Ok(Err(err)) => {
            if *control_rx.borrow() == ControlSignal::Cancel {
                handle_stop_signal(&inner, &slot, my_gen, ControlSignal::Cancel);
                return;
            }
            fail_job(&inner, &slot, my_gen, format!("{err:#}"), true);
        }
        Err(join_err) => {
            fail_job(
                &inner,
                &slot,
                my_gen,
                format!("Installer worker failed unexpectedly: {join_err}"),
                true,
            );
        }
    }
}

fn handle_stop_signal(inner: &EngineInner, slot: &JobSlot, my_gen: u64, sig: ControlSignal) {
    if slot.generation.load(Ordering::Acquire) != my_gen {
        return;
    }
    match sig {
        ControlSignal::Pause => {
            let job = slot.update_snapshot(|j| {
                if !j.state.is_terminal() {
                    j.state = DownloadJobState::Paused;
                    j.speed_bps = 0.0;
                    j.eta_seconds = None;
                }
            });
            inner.emit_progress(job);
        }
        ControlSignal::Cancel => {
            let _ = fs::remove_file(&slot.part_path);
            let mut emit = None;
            {
                let mut j = slot.snapshot.lock().unwrap_or_else(|e| e.into_inner());
                if j.state != DownloadJobState::Completed && j.state != DownloadJobState::Cancelled {
                    j.state = DownloadJobState::Cancelled;
                    j.speed_bps = 0.0;
                    j.eta_seconds = None;
                    emit = Some(j.clone());
                }
            }
            if let Some(job) = emit {
                inner.emit_progress(job);
            }
        }
        ControlSignal::Run => {}
    }
}

fn fail_job(inner: &EngineInner, slot: &JobSlot, my_gen: u64, message: String, clear_part: bool) {
    if slot.generation.load(Ordering::Acquire) != my_gen {
        return;
    }
    if clear_part {
        let _ = fs::remove_file(&slot.part_path);
    }
    warn!(job_id = slot.req.job_id, error = %message, "Download/install failed");
    let job = slot.update_snapshot(|j| {
        j.state = DownloadJobState::Failed(message.clone());
        j.speed_bps = 0.0;
        j.eta_seconds = None;
    });
    inner.emit_progress(job);
    inner.emit_toast(
        NotificationKind::Error,
        format!("Failed to install {}: {message}", slot.req.title),
    );
    inner.emit_notification(
        slot.req.job_id,
        NotificationKind::Error,
        format!("Install failed: {}", slot.req.title),
        message,
        slot.req.resource_id,
        None,
    );
}

enum DownloadOutcome {
    Completed { filename: String },
    Paused,
    Cancelled,
}

struct DownloadError {
    err: anyhow::Error,
    clear_part: bool,
}

impl DownloadError {
    fn fatal(err: impl Into<anyhow::Error>) -> Self {
        Self {
            err: err.into(),
            clear_part: true,
        }
    }

    fn transient(err: impl Into<anyhow::Error>) -> Self {
        Self {
            err: err.into(),
            clear_part: false,
        }
    }

    fn clear_part(&self) -> bool {
        self.clear_part
    }
}

impl std::fmt::Display for DownloadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.err)
    }
}

impl From<anyhow::Error> for DownloadError {
    fn from(err: anyhow::Error) -> Self {
        Self::transient(err)
    }
}

async fn download_to_part(
    inner: &EngineInner,
    slot: &JobSlot,
    my_gen: u64,
    url: &Url,
    mut use_range: bool,
    control_rx: &mut watch::Receiver<ControlSignal>,
) -> std::result::Result<DownloadOutcome, DownloadError> {
    if let Some(parent) = slot.part_path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .with_context(|| format!("Failed to create temp directory {}", parent.display()))
            .map_err(DownloadError::fatal)?;
    }

    let mut restarted_after_416 = false;

    loop {
        let existing_len = if use_range {
            tokio::fs::metadata(&slot.part_path)
                .await
                .map(|m| m.len())
                .unwrap_or(0)
        } else {
            0
        };

        let mut req_builder = inner.client.get(url.clone());
        if use_range && existing_len > 0 {
            req_builder = req_builder.header(RANGE, format!("bytes={existing_len}-"));
        }

        let response = tokio::select! {
            res = tokio::time::timeout(REQUEST_TIMEOUT, req_builder.send()) => {
                match res {
                    Ok(Ok(resp)) => resp,
                    Ok(Err(e)) => return Err(DownloadError::transient(anyhow!("Network error while requesting mod: {e}"))),
                    Err(_) => return Err(DownloadError::transient(anyhow!("Timed out waiting for server response"))),
                }
            }
            sig = wait_for_non_run(control_rx) => {
                return Ok(match sig {
                    ControlSignal::Pause => DownloadOutcome::Paused,
                    ControlSignal::Cancel => DownloadOutcome::Cancelled,
                    ControlSignal::Run => DownloadOutcome::Paused,
                });
            }
        };

        let status = response.status();
        let content_length = response.content_length();
        let (is_html, accept_ranges_bytes, content_range_total, filename) = {
            let headers = response.headers();
            (
                is_html_content_type(headers),
                headers
                    .get(ACCEPT_RANGES)
                    .and_then(|v| v.to_str().ok())
                    .map(|val| val.split(',').any(|tok| tok.trim().eq_ignore_ascii_case("bytes")))
                    .unwrap_or(false),
                parse_content_range_total(headers),
                pick_effective_filename(headers, url, &slot.req.selected_option),
            )
        };

        if status == StatusCode::RANGE_NOT_SATISFIABLE {
            if let Some(total) = content_range_total {
                if existing_len > 0 && existing_len == total {
                    let job = slot.update_snapshot(|j| {
                        j.downloaded_bytes = existing_len;
                        j.total_bytes = Some(total);
                        j.supports_range = true;
                        j.speed_bps = 0.0;
                        j.eta_seconds = Some(0);
                    });
                    inner.emit_progress(job);
                    return Ok(DownloadOutcome::Completed { filename });
                }
            }
            if !restarted_after_416 {
                restarted_after_416 = true;
                use_range = false;
                let _ = tokio::fs::remove_file(&slot.part_path).await;
                continue;
            }
            return Err(DownloadError::fatal(anyhow!(
                "Server rejected resume range request (HTTP 416)"
            )));
        }

        if !status.is_success() {
            let clear = status.is_client_error() && status != StatusCode::REQUEST_TIMEOUT;
            let err = anyhow!("Server returned HTTP {} for {}", status, url.host_str().unwrap_or("host"));
            return Err(if clear {
                DownloadError::fatal(err)
            } else {
                DownloadError::transient(err)
            });
        }

        if is_html {
            return Err(DownloadError::fatal(anyhow!(
                "Server returned an HTML page instead of a mod file. Open the mod page in your browser to download manually."
            )));
        }

        let (mut downloaded_bytes, total_bytes, supports_range, append) =
            if status == StatusCode::PARTIAL_CONTENT && use_range && existing_len > 0 {
                let total = content_range_total
                    .or_else(|| content_length.map(|len| existing_len + len));
                (existing_len, total, true, true)
            } else {
                let total = content_length.or(slot.req.selected_option.size_bytes);
                (0u64, total, accept_ranges_bytes, false)
            };

        let http_content_length = if append {
            content_length.map(|len| existing_len + len)
        } else {
            content_length
        };

        let raw_file = if append {
            tokio::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&slot.part_path)
                .await
                .with_context(|| format!("Failed to open {} for resume", slot.part_path.display()))
                .map_err(DownloadError::fatal)?
        } else {
            tokio::fs::OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .open(&slot.part_path)
                .await
                .with_context(|| format!("Failed to create {}", slot.part_path.display()))
                .map_err(DownloadError::fatal)?
        };
        let mut file = tokio::io::BufWriter::with_capacity(DOWNLOAD_BUF_SIZE, raw_file);

        let start_job = slot.update_snapshot(|j| {
            j.state = DownloadJobState::Downloading;
            j.downloaded_bytes = downloaded_bytes;
            j.total_bytes = total_bytes;
            j.supports_range = supports_range;
            j.speed_bps = 0.0;
            j.eta_seconds = None;
        });
        inner.emit_progress(start_job);

        let mut stream = response.bytes_stream();
        let mut last_emit = Instant::now();
        let mut bytes_since_emit: u64 = 0;
        let mut ema_speed: f64 = 0.0;
        let mut sniff_buf: Vec<u8> = Vec::with_capacity(64);
        let mut sniff_done = downloaded_bytes > 0;

        loop {
            let next_item = tokio::select! {
                item = tokio::time::timeout(CHUNK_TIMEOUT, stream.next()) => item,
                sig = wait_for_non_run(control_rx) => {
                    let _ = file.flush().await;
                    drop(file);
                    slot.update_snapshot(|j| {
                        j.downloaded_bytes = downloaded_bytes;
                        j.total_bytes = total_bytes;
                        j.supports_range = supports_range;
                    });
                    return Ok(match sig {
                        ControlSignal::Pause => DownloadOutcome::Paused,
                        ControlSignal::Cancel => DownloadOutcome::Cancelled,
                        ControlSignal::Run => DownloadOutcome::Paused,
                    });
                }
            };

            let chunk = match next_item {
                Ok(Some(Ok(bytes))) => bytes,
                Ok(Some(Err(e))) => {
                    let _ = file.flush().await;
                    return Err(DownloadError::transient(anyhow!(
                        "Connection interrupted while downloading: {e}"
                    )));
                }
                Ok(None) => break,
                Err(_) => {
                    let _ = file.flush().await;
                    return Err(DownloadError::transient(anyhow!(
                        "Download stalled (timed out waiting for data)"
                    )));
                }
            };

            if slot.generation.load(Ordering::Acquire) != my_gen {
                let _ = file.flush().await;
                return Ok(DownloadOutcome::Cancelled);
            }

            if !sniff_done {
                let take = (64 - sniff_buf.len()).min(chunk.len());
                sniff_buf.extend_from_slice(&chunk[..take]);
                if looks_like_html_bytes(&sniff_buf) {
                    drop(file);
                    return Err(DownloadError::fatal(anyhow!(
                        "Server returned an HTML page instead of a mod file. Open the mod page in your browser to download manually."
                    )));
                }
                if sniff_buf.len() >= 64 || !chunk.is_empty() && trim_ascii_start(&sniff_buf).len() >= 10 {
                    sniff_done = true;
                }
            }

            file.write_all(&chunk)
                .await
                .with_context(|| format!("Failed writing to {}", slot.part_path.display()))
                .map_err(DownloadError::fatal)?;

            let chunk_len = chunk.len() as u64;
            downloaded_bytes = downloaded_bytes.saturating_add(chunk_len);
            bytes_since_emit = bytes_since_emit.saturating_add(chunk_len);

            let elapsed = last_emit.elapsed();
            if elapsed >= PROGRESS_EMIT_INTERVAL {
                let dt = elapsed.as_secs_f64().max(0.001);
                let inst_speed = bytes_since_emit as f64 / dt;
                ema_speed = if ema_speed <= 0.0 {
                    inst_speed
                } else {
                    SPEED_EMA_ALPHA * inst_speed + (1.0 - SPEED_EMA_ALPHA) * ema_speed
                };
                let eta = compute_eta(downloaded_bytes, total_bytes, ema_speed);
                let job = slot.update_snapshot(|j| {
                    j.downloaded_bytes = downloaded_bytes;
                    j.total_bytes = total_bytes;
                    j.speed_bps = ema_speed;
                    j.eta_seconds = eta;
                    j.supports_range = supports_range;
                });
                inner.emit_progress(job);
                last_emit = Instant::now();
                bytes_since_emit = 0;
            }
        }

        file.flush()
            .await
            .with_context(|| format!("Failed flushing {}", slot.part_path.display()))
            .map_err(DownloadError::fatal)?;
        drop(file);

        let post_sig = *control_rx.borrow();
        if post_sig != ControlSignal::Run {
            return Ok(match post_sig {
                ControlSignal::Pause => DownloadOutcome::Paused,
                ControlSignal::Cancel => DownloadOutcome::Cancelled,
                ControlSignal::Run => DownloadOutcome::Paused,
            });
        }

        if let Some(expected_len) = http_content_length {
            if downloaded_bytes < expected_len {
                return Err(DownloadError::transient(anyhow!(
                    "Connection closed early ({downloaded_bytes} of {expected_len} bytes received)"
                )));
            }
        }

        if downloaded_bytes == 0 {
            return Err(DownloadError::fatal(anyhow!("Downloaded file is empty (0 bytes).")));
        }

        let final_job = slot.update_snapshot(|j| {
            j.downloaded_bytes = downloaded_bytes;
            j.total_bytes = total_bytes.or(Some(downloaded_bytes));
            j.speed_bps = ema_speed;
            j.eta_seconds = Some(0);
            j.supports_range = supports_range;
        });
        inner.emit_progress(final_job);

        return Ok(DownloadOutcome::Completed { filename });
    }
}

fn compute_eta(downloaded: u64, total: Option<u64>, speed_bps: f64) -> Option<u64> {
    let total = total?;
    if total <= downloaded || speed_bps < 1.0 {
        return None;
    }
    Some(((total - downloaded) as f64 / speed_bps).ceil() as u64)
}

fn is_html_content_type(headers: &reqwest::header::HeaderMap) -> bool {
    let Some(val) = headers.get(CONTENT_TYPE).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let media = val
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    media == "text/html" || media == "application/xhtml+xml"
}

fn parse_content_range_total(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    let val = headers.get(CONTENT_RANGE)?.to_str().ok()?;
    let slash_idx = val.rfind('/')?;
    let total_str = val[slash_idx + 1..].trim();
    if total_str == "*" {
        return None;
    }
    total_str.parse::<u64>().ok()
}

fn pick_effective_filename(
    headers: &reqwest::header::HeaderMap,
    url: &Url,
    option: &DownloadOption,
) -> String {
    if let Some(cd) = headers.get(CONTENT_DISPOSITION).and_then(|v| v.to_str().ok()) {
        if let Some(parsed) = parse_content_disposition_filename(cd) {
            let base = basename_only(&parsed);
            if !base.is_empty() {
                return base;
            }
        }
    }
    let opt_base = basename_only(&option.filename);
    if !opt_base.is_empty() {
        return opt_base;
    }
    if let Some(seg) = url.path_segments().and_then(|mut s| s.rfind(|p| !p.is_empty())) {
        let decoded = percent_decode(seg);
        let base = basename_only(&decoded);
        if !base.is_empty() && !base.eq_ignore_ascii_case("download") {
            return base;
        }
    }
    "mod.zip".to_string()
}

fn parse_content_disposition_filename(header: &str) -> Option<String> {
    let mut plain: Option<String> = None;
    for part in header.split(';') {
        let trimmed = part.trim();
        let Some((key, raw_val)) = trimmed.split_once('=') else {
            continue;
        };
        let key_lc = key.trim().to_ascii_lowercase();
        let val = raw_val.trim();
        if key_lc == "filename*" {
            let cleaned = val.trim_matches('"');
            let encoded = if let Some((_, rest)) = cleaned.split_once("''") {
                rest
            } else {
                cleaned
            };
            let decoded = percent_decode(encoded);
            if !decoded.trim().is_empty() {
                return Some(decoded.trim().to_string());
            }
        } else if key_lc == "filename" {
            let unquoted = val.trim_matches('"').trim();
            if !unquoted.is_empty() {
                plain = Some(unquoted.to_string());
            }
        }
    }
    plain
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn basename_only(raw: &str) -> String {
    raw.split(['/', '\\'])
        .rfind(|s| !s.is_empty())
        .unwrap_or("")
        .trim()
        .to_string()
}

fn trim_ascii_start(bytes: &[u8]) -> &[u8] {
    let mut s = bytes;
    if s.starts_with(&[0xEF, 0xBB, 0xBF]) {
        s = &s[3..];
    }
    let idx = s
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(s.len());
    &s[idx..]
}

fn looks_like_html_bytes(bytes: &[u8]) -> bool {
    let trimmed = trim_ascii_start(bytes);
    if trimmed.len() < 4 {
        return false;
    }
    let prefix_len = trimmed.len().min(16);
    let prefix_lc = trimmed[..prefix_len].to_ascii_lowercase();
    prefix_lc.starts_with(b"<!doctype")
        || prefix_lc.starts_with(b"<html")
        || prefix_lc.starts_with(b"<!--")
        || prefix_lc.starts_with(b"<head")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DetectedFileKind {
    Zip,
    SingleLua,
    SingleIni,
}

fn detect_file_kind(path: &Path, filename: &str) -> Result<DetectedFileKind> {
    let mut file = File::open(path)
        .with_context(|| format!("Failed to open downloaded file {}", path.display()))?;
    let mut header = [0u8; 64];
    let n = file.read(&mut header).context("Failed reading file header")?;
    let head = &header[..n];

    if n == 0 {
        bail!("Downloaded file is empty (0 bytes).");
    }
    if looks_like_html_bytes(head) {
        bail!(
            "Downloaded content is an HTML page instead of a mod file. Open the mod page in your browser to download manually."
        );
    }

    let ext = Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    // Check magic bytes first for archives.
    if head.starts_with(b"Rar!\x1a\x07") || ext == "rar" {
        bail!(
            "Unsupported .rar archive format ('{filename}'). Please open the mod page manually to download or extract it."
        );
    }
    if head.starts_with(&[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C]) || ext == "7z" {
        bail!(
            "Unsupported .7z archive format ('{filename}'). Please open the mod page manually to download or extract it."
        );
    }
    if head.starts_with(b"PK\x03\x04")
        || head.starts_with(b"PK\x05\x06")
        || head.starts_with(b"PK\x07\x08")
    {
        return Ok(DetectedFileKind::Zip);
    }
    if ext == "lua" {
        return Ok(DetectedFileKind::SingleLua);
    }
    if ext == "ini" {
        return Ok(DetectedFileKind::SingleIni);
    }
    if ext == "zip" {
        bail!("Downloaded file '{filename}' has a .zip extension but is not a valid zip archive.");
    }

    bail!("Unrecognized mod file format ('{filename}'). Expected a .zip archive or .lua file.");
}

#[derive(Debug, Clone)]
struct ValidatedZipEntry {
    index: usize,
    parts: Vec<String>,
    is_dir: bool,
    uncompressed_size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ZipInstallPlan {
    Folder {
        target_kind: InstallTargetKind,
        parent_dir: PathBuf,
        folder_name: String,
        strip_prefix_len: usize,
    },
    PaletteFiles {
        parent_dir: PathBuf,
    },
}

struct TargetDirs {
    mods_dir: PathBuf,
    dynos_packs_dir: PathBuf,
    palettes_dir: PathBuf,
}

fn derive_target_dirs(game_status: &GameStatus) -> TargetDirs {
    let mods_dir = game_status.effective_install_mods_dir.clone();
    let base_root = if mods_dir
        .file_name()
        .and_then(|n| n.to_str())
        .map(|s| s.eq_ignore_ascii_case("mods"))
        .unwrap_or(false)
    {
        mods_dir
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| game_status.install_dir.clone())
    } else {
        game_status.install_dir.clone()
    };
    TargetDirs {
        mods_dir,
        dynos_packs_dir: base_root.join("dynos").join("packs"),
        palettes_dir: base_root.join("palettes"),
    }
}

fn is_junk_parts(parts: &[String]) -> bool {
    if parts
        .iter()
        .any(|p| p.eq_ignore_ascii_case("__MACOSX"))
    {
        return true;
    }
    if let Some(last) = parts.last() {
        let lc = last.to_ascii_lowercase();
        if lc == "desktop.ini" || lc == ".ds_store" || lc == "thumbs.db" {
            return true;
        }
    }
    false
}

/// Validates a single zip entry name strictly against zip-slip, drive prefixes,
/// UNC paths, null bytes, and Windows alternate data streams.
fn validate_zip_entry_name(raw_name: &str) -> Result<Vec<String>> {
    if raw_name.contains('\0') {
        bail!("Unsafe zip entry rejected (contains null byte).");
    }
    if raw_name.starts_with('/') || raw_name.starts_with('\\') {
        bail!("Unsafe zip entry rejected (absolute or UNC path): '{raw_name}'");
    }
    let bytes = raw_name.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        bail!("Unsafe zip entry rejected (drive letter path): '{raw_name}'");
    }

    let mut parts = Vec::new();
    for seg in raw_name.split(['/', '\\']) {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            bail!("Unsafe zip entry rejected (path traversal '..'): '{raw_name}'");
        }
        if seg.contains(':') {
            bail!("Unsafe zip entry rejected (colon in segment): '{raw_name}'");
        }
        parts.push(seg.to_string());
    }
    Ok(parts)
}

fn validate_zip_entries<R: Read + io::Seek>(
    archive: &mut ZipArchive<R>,
) -> Result<Vec<ValidatedZipEntry>> {
    if archive.len() > MAX_ZIP_ENTRIES {
        bail!(
            "Zip archive exceeds safety limit of {MAX_ZIP_ENTRIES} entries (found {}).",
            archive.len()
        );
    }

    let mut total_bytes: u64 = 0;
    let mut entries = Vec::with_capacity(archive.len());

    for index in 0..archive.len() {
        let entry = archive
            .by_index_raw(index)
            .with_context(|| format!("Failed reading zip entry #{index}"))?;

        let raw_name = entry.name().to_string();
        let parts = validate_zip_entry_name(&raw_name)?;

        if let Some(mode) = entry.unix_mode() {
            if (mode & 0o170000) == 0o120000 {
                bail!("Unsafe zip entry rejected (symlink): '{raw_name}'");
            }
        }

        if parts.is_empty() || is_junk_parts(&parts) {
            continue;
        }

        let is_dir = entry.is_dir() || raw_name.ends_with('/') || raw_name.ends_with('\\');
        let size = entry.size();
        total_bytes = total_bytes
            .checked_add(size)
            .ok_or_else(|| anyhow!("Zip archive uncompressed size overflows u64 limit."))?;
        if total_bytes > MAX_ZIP_UNCOMPRESSED_BYTES {
            bail!("Zip archive exceeds safety limit of 1.5 GiB total uncompressed size.");
        }

        entries.push(ValidatedZipEntry {
            index,
            parts,
            is_dir,
            uncompressed_size: size,
        });
    }

    Ok(entries)
}

fn pick_fallback_folder_name(title: &str, filename: &str) -> String {
    let stem = Path::new(filename)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .trim();
    let stem_lc = stem.to_ascii_lowercase();
    let stem_is_generic = stem.is_empty()
        || matches!(stem_lc.as_str(), "download" | "archive" | "file" | "mod" | "release");
    if !stem_is_generic {
        sanitize_folder_name(stem)
    } else if !title.trim().is_empty() {
        sanitize_folder_name(title)
    } else {
        "mod".to_string()
    }
}

fn has_ext(name: &str, expected: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.eq_ignore_ascii_case(expected))
        .unwrap_or(false)
}

fn classify_zip_layout(
    entries: &[ValidatedZipEntry],
    title: &str,
    filename: &str,
    dirs: &TargetDirs,
    target_dir_override: Option<&Path>,
) -> Result<ZipInstallPlan> {
    let files: Vec<&ValidatedZipEntry> = entries.iter().filter(|e| !e.is_dir).collect();
    if files.is_empty() {
        bail!("Archive contains no usable mod files.");
    }

    // Iteratively unwrap single wrapper directories while none of the files sit at the current top level.
    let mut strip_len = 0usize;
    let mut last_wrapper: Option<String> = None;
    loop {
        let can_unwrap = files.iter().all(|f| f.parts.len() > strip_len + 1);
        if !can_unwrap {
            break;
        }
        let first = &files[0].parts[strip_len];
        if files
            .iter()
            .all(|f| f.parts[strip_len].eq_ignore_ascii_case(first))
        {
            last_wrapper = Some(first.clone());
            strip_len += 1;
        } else {
            break;
        }
    }

    let has_main_lua_at_level = files.iter().any(|f| {
        f.parts.len() == strip_len + 1 && f.parts[strip_len].eq_ignore_ascii_case("main.lua")
    });

    // Handle wrapper archives like `repo-main/{README.md, my-mod/main.lua}` where exactly one
    // subdirectory contains a `main.lua`.
    if !has_main_lua_at_level {
        let mut main_lua_dirs: Vec<String> = Vec::new();
        for f in &files {
            if f.parts.len() == strip_len + 2
                && f.parts[strip_len + 1].eq_ignore_ascii_case("main.lua")
            {
                let dir_name = &f.parts[strip_len];
                if !main_lua_dirs
                    .iter()
                    .any(|d| d.eq_ignore_ascii_case(dir_name))
                {
                    main_lua_dirs.push(dir_name.clone());
                }
            }
        }
        if main_lua_dirs.len() == 1 {
            let target_sub = &main_lua_dirs[0];
            let outside_are_docs_only = files.iter().all(|f| {
                if f.parts.len() > strip_len && f.parts[strip_len].eq_ignore_ascii_case(target_sub) {
                    return true;
                }
                if f.parts.len() == strip_len + 1 {
                    let name_lc = f.parts[strip_len].to_ascii_lowercase();
                    return name_lc.starts_with("readme")
                        || name_lc.starts_with("license")
                        || name_lc.starts_with("changelog")
                        || name_lc == ".gitignore"
                        || name_lc == ".gitattributes"
                        || name_lc.ends_with(".md")
                        || name_lc.ends_with(".txt");
                }
                false
            });
            if outside_are_docs_only {
                last_wrapper = Some(main_lua_dirs.remove(0));
                strip_len += 1;
            }
        }
    }

    let has_any_main_lua = files.iter().any(|f| {
        f.parts
            .last()
            .map(|n| n.eq_ignore_ascii_case("main.lua"))
            .unwrap_or(false)
    });
    let has_any_lua = files
        .iter()
        .any(|f| f.parts.last().map(|n| has_ext(n, "lua")).unwrap_or(false));
    let has_bin_or_tex = files.iter().any(|f| {
        f.parts
            .last()
            .map(|n| has_ext(n, "bin") || has_ext(n, "tex"))
            .unwrap_or(false)
    });
    let has_ini = files
        .iter()
        .any(|f| f.parts.last().map(|n| has_ext(n, "ini")).unwrap_or(false));

    let folder_name = last_wrapper
        .as_deref()
        .map(sanitize_folder_name)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| pick_fallback_folder_name(title, filename));

    if let Some(override_dir) = target_dir_override {
        let dir_name_lc = override_dir
            .file_name()
            .and_then(|n| n.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        if dir_name_lc == "palettes" && !has_any_main_lua && !has_bin_or_tex && has_ini {
            return Ok(ZipInstallPlan::PaletteFiles {
                parent_dir: override_dir.to_path_buf(),
            });
        }
        let target_kind = if dir_name_lc == "packs" {
            InstallTargetKind::DynosPack
        } else if dir_name_lc == "palettes" {
            InstallTargetKind::Palettes
        } else {
            InstallTargetKind::Mods
        };
        return Ok(ZipInstallPlan::Folder {
            target_kind,
            parent_dir: override_dir.to_path_buf(),
            folder_name,
            strip_prefix_len: strip_len,
        });
    }

    if has_any_main_lua {
        return Ok(ZipInstallPlan::Folder {
            target_kind: InstallTargetKind::Mods,
            parent_dir: dirs.mods_dir.clone(),
            folder_name,
            strip_prefix_len: strip_len,
        });
    }

    if has_bin_or_tex {
        return Ok(ZipInstallPlan::Folder {
            target_kind: InstallTargetKind::DynosPack,
            parent_dir: dirs.dynos_packs_dir.clone(),
            folder_name,
            strip_prefix_len: strip_len,
        });
    }

    if has_ini && !has_any_lua {
        return Ok(ZipInstallPlan::PaletteFiles {
            parent_dir: dirs.palettes_dir.clone(),
        });
    }

    Ok(ZipInstallPlan::Folder {
        target_kind: InstallTargetKind::Mods,
        parent_dir: dirs.mods_dir.clone(),
        folder_name,
        strip_prefix_len: strip_len,
    })
}

fn sanitize_relative_filename(name: &str) -> String {
    let p = Path::new(name);
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("mod");
    let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("");
    let safe_stem = sanitize_folder_name(stem);
    if ext.is_empty() {
        safe_stem
    } else {
        let safe_ext: String = ext.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        if safe_ext.is_empty() {
            safe_stem
        } else {
            format!("{safe_stem}.{safe_ext}")
        }
    }
}

fn sanitize_rel_parts_path(parts: &[String]) -> Result<PathBuf> {
    let mut rel = PathBuf::new();
    for (idx, seg) in parts.iter().enumerate() {
        if seg.is_empty() || seg == "." || seg == ".." || seg.contains('\0') || seg.contains(':') {
            bail!("Unsafe relative path segment '{seg}'");
        }
        let safe = if idx + 1 == parts.len() {
            let trimmed = seg.trim_end_matches([' ', '.']);
            if trimmed.is_empty() {
                bail!("Invalid trailing filename segment '{seg}'");
            }
            trimmed.to_string()
        } else {
            sanitize_folder_name(seg)
        };
        rel.push(safe);
    }
    Ok(rel)
}

fn copy_bounded<R: Read, W: Write>(
    mut reader: R,
    mut writer: W,
    remaining_budget: &mut u64,
    buf: &mut [u8],
) -> Result<u64> {
    let mut written = 0u64;
    loop {
        let n = reader.read(buf)?;
        if n == 0 {
            break;
        }
        let n_u64 = n as u64;
        if n_u64 > *remaining_budget {
            bail!("Zip archive exceeded safety limit of 1.5 GiB uncompressed data while extracting.");
        }
        writer.write_all(&buf[..n])?;
        *remaining_budget -= n_u64;
        written += n_u64;
    }
    Ok(written)
}

fn verify_rel_path_normal(rel_path: &Path) -> Result<()> {
    if rel_path.is_absolute()
        || rel_path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        bail!("Unsafe relative extraction path rejected: '{}'", rel_path.display());
    }
    Ok(())
}

fn stage_file_move_or_copy(source_path: &Path, staging_path: &Path) -> Result<()> {
    if fs::rename(source_path, staging_path).is_ok() {
        return Ok(());
    }
    fs::copy(source_path, staging_path).with_context(|| {
        format!(
            "Failed staging file from {} to {}",
            source_path.display(),
            staging_path.display()
        )
    })?;
    Ok(())
}

fn atomic_swap_path(staging: &Path, final_target: &Path, job_id: u64) -> Result<()> {
    let parent = final_target
        .parent()
        .ok_or_else(|| anyhow!("Target path has no parent directory: {}", final_target.display()))?;
    let backup = parent.join(format!(".bak-{job_id}"));
    cleanup_path(&backup);

    let had_existing = fs::symlink_metadata(final_target).is_ok();
    if had_existing {
        fs::rename(final_target, &backup).with_context(|| {
            format!(
                "Failed moving existing '{}' aside for atomic update",
                final_target.display()
            )
        })?;
        if let Err(err) = fs::rename(staging, final_target) {
            let rollback_res = fs::rename(&backup, final_target);
            cleanup_path(staging);
            match rollback_res {
                Ok(()) => {
                    return Err(err).with_context(|| {
                        format!(
                            "Failed swapping '{}' into place (rolled back previous version)",
                            final_target.display()
                        )
                    });
                }
                Err(rb_err) => {
                    return Err(err).with_context(|| {
                        format!(
                            "Failed swapping '{}' into place AND rollback failed: {rb_err}",
                            final_target.display()
                        )
                    });
                }
            }
        }
        cleanup_path(&backup);
    } else if let Err(err) = fs::rename(staging, final_target) {
        cleanup_path(staging);
        return Err(err).with_context(|| {
            format!("Failed moving staging install to '{}'", final_target.display())
        });
    }
    Ok(())
}

fn cleanup_path(path: &Path) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.is_dir() && !meta.file_type().is_symlink() {
        let _ = fs::remove_dir_all(path);
    } else {
        let _ = fs::remove_file(path);
    }
}

fn paths_equal_ci(a: &Path, b: &Path) -> bool {
    normalize_path_key(a) == normalize_path_key(b)
}

fn normalize_path_key(p: &Path) -> String {
    let resolved = canonicalize_with_missing_tail(p);
    let mut s = resolved.to_string_lossy().replace('/', "\\");
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        s = stripped.to_string();
    }
    s.trim_end_matches('\\').to_ascii_lowercase()
}

/// Canonicalizes the deepest existing ancestor of `p` (so Windows 8.3 short paths like
/// `RUNNER~1` and symlinks resolve consistently even when the target file does not exist yet),
/// then lexically appends any remaining components.
fn canonicalize_with_missing_tail(p: &Path) -> PathBuf {
    if let Ok(canon) = fs::canonicalize(p) {
        return canon;
    }

    let mut tail: Vec<Component<'_>> = Vec::new();
    let mut cur = p;
    loop {
        if let Ok(canon) = fs::canonicalize(cur) {
            let mut out = canon;
            for comp in tail.into_iter().rev() {
                match comp {
                    Component::Normal(seg) => out.push(seg),
                    Component::CurDir => {}
                    Component::ParentDir => {
                        out.pop();
                    }
                    Component::RootDir | Component::Prefix(_) => {}
                }
            }
            return out;
        }
        let Some(parent) = cur.parent() else {
            break;
        };
        if parent == cur {
            break;
        }
        if let Some(last) = cur.components().next_back() {
            tail.push(last);
        }
        cur = parent;
    }
    p.to_path_buf()
}

fn is_path_inside_dir(path: &Path, base: &Path) -> bool {
    let pk = normalize_path_key(path);
    let bk = normalize_path_key(base);
    if pk == bk {
        return true;
    }
    let prefix = format!("{bk}\\");
    pk.starts_with(&prefix)
}

fn is_safe_managed_target(path: &Path) -> bool {
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return false;
    }
    let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if file_name.is_empty() || file_name == "." || file_name == ".." {
        return false;
    }
    let Some(parent) = path.parent() else {
        return false;
    };
    let Some(parent_name) = parent.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if parent_name.eq_ignore_ascii_case("mods") || parent_name.eq_ignore_ascii_case("palettes") {
        return true;
    }
    if parent_name.eq_ignore_ascii_case("packs") {
        if let Some(grandparent) = parent.parent() {
            if grandparent
                .file_name()
                .and_then(|n| n.to_str())
                .map(|s| s.eq_ignore_ascii_case("dynos"))
                .unwrap_or(false)
            {
                return true;
            }
        }
    }
    false
}

#[derive(Debug, Default)]
struct QuickLuaMeta {
    display_name: Option<String>,
    raw_lua_name: Option<String>,
    description: Option<String>,
    incompatible: Vec<String>,
    category_tag: Option<String>,
}

fn read_quick_lua_meta(target_path: &Path, is_dir: bool) -> QuickLuaMeta {
    let lua_path = if is_dir {
        target_path.join("main.lua")
    } else if target_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.eq_ignore_ascii_case("lua"))
        .unwrap_or(false)
    {
        target_path.to_path_buf()
    } else {
        return QuickLuaMeta::default();
    };

    let Ok(file) = File::open(&lua_path) else {
        return QuickLuaMeta::default();
    };
    let mut buf = Vec::new();
    if file.take(LUA_HEADER_READ_LIMIT).read_to_end(&mut buf).is_err() {
        return QuickLuaMeta::default();
    }
    let content = String::from_utf8_lossy(&buf);
    parse_quick_lua_meta(&content)
}

fn parse_quick_lua_meta(content: &str) -> QuickLuaMeta {
    let mut meta = QuickLuaMeta::default();
    for line in content.lines().take(60) {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("---@") {
            continue;
        }
        let Some(rest) = trimmed.strip_prefix("--") else {
            break;
        };
        let rest = rest.trim();
        let Some((key, val)) = rest.split_once(':') else {
            continue;
        };
        let val = val.trim();
        if val.is_empty() {
            continue;
        }
        match key.trim().to_ascii_lowercase().as_str() {
            "name" if meta.raw_lua_name.is_none() => {
                meta.raw_lua_name = Some(val.to_string());
                let clean = strip_sm64_color_codes(val).trim().to_string();
                if !clean.is_empty() {
                    meta.display_name = Some(clean);
                }
            }
            "description" if meta.description.is_none() => {
                let stripped = strip_sm64_color_codes(val);
                let unescaped = stripped.replace("\\n", "\n");
                let clean = unescaped.trim().to_string();
                if !clean.is_empty() {
                    meta.description = Some(clean);
                }
            }
            "incompatible" if meta.incompatible.is_empty() => {
                meta.incompatible = val
                    .split(|c: char| c.is_whitespace() || c == ',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
            }
            "category" if meta.category_tag.is_none() => {
                meta.category_tag = Some(val.to_string());
            }
            _ => {}
        }
    }
    meta
}

fn extract_catalogue_slug(catalogue_url: Option<&str>) -> Option<String> {
    let url = catalogue_url?;
    let parsed = Url::parse(url).ok()?;
    let segments: Vec<&str> = parsed.path_segments()?.filter(|s| !s.is_empty()).collect();
    // Expect `/mods/{slug}.{id}/...`
    for win in segments.windows(2) {
        if win[0].eq_ignore_ascii_case("mods") {
            let slug_id = win[1];
            if let Some((slug, _id)) = slug_id.rsplit_once('.') {
                if !slug.is_empty() {
                    return Some(slug.to_string());
                }
            }
        }
    }
    None
}

fn make_local_key(is_in_game_dir: bool, target_kind: InstallTargetKind, enable_token: &str) -> String {
    let scope = if is_in_game_dir { "game" } else { "user" };
    format!("{scope}:{}:{}", target_kind.dir_rel(), enable_token.to_ascii_lowercase())
}

fn compute_target_size(path: &Path, is_dir: bool) -> u64 {
    if is_dir {
        storage::dir_size_bytes(path)
    } else {
        fs::metadata(path).map(|m| m.len()).unwrap_or(0)
    }
}

fn install_downloaded_file<F>(
    req: &InstallRequest,
    source_path: &Path,
    effective_filename: &str,
    persist_manifest: bool,
    is_cancelled: F,
) -> Result<(InstalledMod, Option<String>)>
where
    F: Fn() -> bool,
{
    let file_kind = detect_file_kind(source_path, effective_filename)?;
    let dirs = derive_target_dirs(&req.game_status);

    let (target_kind, final_target, is_dir, total_size_override) = match file_kind {
        DetectedFileKind::SingleLua => {
            let parent = req
                .target_dir_override
                .clone()
                .unwrap_or_else(|| dirs.mods_dir.clone());
            fs::create_dir_all(&parent)
                .with_context(|| format!("Failed creating target directory {}", parent.display()))?;
            let safe_file = sanitize_relative_filename(effective_filename);
            let target_name = if has_ext(&safe_file, "lua") {
                safe_file
            } else {
                format!("{safe_file}.lua")
            };
            let staging = parent.join(format!(".staging-{}.lua", req.job_id));
            let final_path = parent.join(&target_name);
            cleanup_path(&staging);
            if is_cancelled() {
                bail!("Install cancelled");
            }
            let src_len = fs::metadata(source_path).ok().map(|m| m.len());
            stage_file_move_or_copy(source_path, &staging)?;
            if is_cancelled() {
                cleanup_path(&staging);
                bail!("Install cancelled");
            }
            atomic_swap_path(&staging, &final_path, req.job_id)?;
            (InstallTargetKind::Mods, final_path, false, src_len)
        }
        DetectedFileKind::SingleIni => {
            let parent = req
                .target_dir_override
                .clone()
                .unwrap_or_else(|| dirs.palettes_dir.clone());
            fs::create_dir_all(&parent)
                .with_context(|| format!("Failed creating palettes directory {}", parent.display()))?;
            let safe_file = sanitize_relative_filename(effective_filename);
            let target_name = if has_ext(&safe_file, "ini") {
                safe_file
            } else {
                format!("{safe_file}.ini")
            };
            let final_path = parent.join(&target_name);
            if final_path.exists() && !can_overwrite_palette(&final_path, req, persist_manifest) {
                bail!(
                    "Palette '{}' already exists and belongs to another mod or user preset.",
                    target_name
                );
            }
            let staging = parent.join(format!(".staging-{}.ini", req.job_id));
            cleanup_path(&staging);
            if is_cancelled() {
                bail!("Install cancelled");
            }
            let src_len = fs::metadata(source_path).ok().map(|m| m.len());
            stage_file_move_or_copy(source_path, &staging)?;
            if is_cancelled() {
                cleanup_path(&staging);
                bail!("Install cancelled");
            }
            atomic_swap_path(&staging, &final_path, req.job_id)?;
            (InstallTargetKind::Palettes, final_path, false, src_len)
        }
        DetectedFileKind::Zip => {
            let zip_file = File::open(source_path)
                .with_context(|| format!("Failed opening archive {}", source_path.display()))?;
            let buffered_zip = BufReader::with_capacity(EXTRACT_BUF_SIZE, zip_file);
            let mut archive =
                ZipArchive::new(buffered_zip).context("Downloaded file is not a valid zip archive")?;
            let entries = validate_zip_entries(&mut archive)?;
            let plan = classify_zip_layout(
                &entries,
                &req.title,
                effective_filename,
                &dirs,
                req.target_dir_override.as_deref(),
            )?;

            match plan {
                ZipInstallPlan::Folder {
                    target_kind,
                    parent_dir,
                    folder_name,
                    strip_prefix_len,
                } => {
                    fs::create_dir_all(&parent_dir).with_context(|| {
                        format!("Failed creating target directory {}", parent_dir.display())
                    })?;
                    let safe_folder = sanitize_folder_name(&folder_name);
                    let staging_dir = parent_dir.join(format!(".staging-{}", req.job_id));
                    let final_path = parent_dir.join(&safe_folder);
                    cleanup_path(&staging_dir);
                    fs::create_dir_all(&staging_dir).with_context(|| {
                        format!("Failed creating staging directory {}", staging_dir.display())
                    })?;

                    // Canonicalize staging_dir once instead of per zip entry.
                    // Every entry is strictly pre-validated to contain only Component::Normal
                    // segments inside this freshly created empty directory.
                    let staging_key = normalize_path_key(&staging_dir);
                    let staging_prefix = format!("{staging_key}\\");
                    let mut created_dirs: HashSet<PathBuf> = HashSet::new();
                    created_dirs.insert(staging_dir.clone());
                    let mut copy_buf = vec![0u8; EXTRACT_BUF_SIZE];

                    let mut remaining_budget = MAX_ZIP_UNCOMPRESSED_BYTES;
                    let mut extracted_files = 0usize;
                    let mut total_extracted_bytes = 0u64;

                    for entry_meta in &entries {
                        if is_cancelled() {
                            cleanup_path(&staging_dir);
                            bail!("Install cancelled");
                        }
                        if entry_meta.parts.len() <= strip_prefix_len {
                            continue;
                        }
                        let rel_parts = &entry_meta.parts[strip_prefix_len..];
                        if rel_parts.is_empty() {
                            continue;
                        }
                        let rel_path = match sanitize_rel_parts_path(rel_parts) {
                            Ok(p) => p,
                            Err(e) => {
                                cleanup_path(&staging_dir);
                                return Err(e);
                            }
                        };
                        if let Err(e) = verify_rel_path_normal(&rel_path) {
                            cleanup_path(&staging_dir);
                            return Err(e);
                        }
                        let dest_path = staging_dir.join(&rel_path);
                        let lexical_key = format!(
                            "{staging_prefix}{}",
                            rel_path.to_string_lossy().replace('/', "\\").to_ascii_lowercase()
                        );
                        if !lexical_key.starts_with(&staging_prefix) {
                            cleanup_path(&staging_dir);
                            bail!("Zip entry escaped staging directory: '{}'", dest_path.display());
                        }

                        if entry_meta.is_dir {
                            if !created_dirs.contains(&dest_path) {
                                if let Err(e) = fs::create_dir_all(&dest_path) {
                                    cleanup_path(&staging_dir);
                                    return Err(e.into());
                                }
                                created_dirs.insert(dest_path);
                            }
                            continue;
                        }

                        if let Some(parent) = dest_path.parent() {
                            if !created_dirs.contains(parent) {
                                if let Err(e) = fs::create_dir_all(parent) {
                                    cleanup_path(&staging_dir);
                                    return Err(e.into());
                                }
                                // Memoize and verify symlink safety once per unique directory chain.
                                let mut cur = parent;
                                while cur != staging_dir && !created_dirs.contains(cur) {
                                    if fs::symlink_metadata(cur)
                                        .map(|m| m.file_type().is_symlink())
                                        .unwrap_or(false)
                                    {
                                        cleanup_path(&staging_dir);
                                        bail!("Unsafe symlink directory encountered in staging: '{}'", cur.display());
                                    }
                                    created_dirs.insert(cur.to_path_buf());
                                    match cur.parent() {
                                        Some(p) => cur = p,
                                        None => break,
                                    }
                                }
                            }
                        }

                        let extract_res = (|| -> Result<u64> {
                            let zip_entry = archive.by_index(entry_meta.index)?;
                            let raw_out = File::create(&dest_path).with_context(|| {
                                format!("Failed creating extracted file {}", dest_path.display())
                            })?;
                            let mut out = BufWriter::with_capacity(EXTRACT_FILE_WRITER_BUF, raw_out);
                            let written = copy_bounded(
                                zip_entry,
                                &mut out,
                                &mut remaining_budget,
                                &mut copy_buf,
                            )?;
                            out.flush()?;
                            Ok(written)
                        })();
                        match extract_res {
                            Ok(written) => {
                                total_extracted_bytes = total_extracted_bytes.saturating_add(written);
                                extracted_files += 1;
                            }
                            Err(e) => {
                                cleanup_path(&staging_dir);
                                return Err(e);
                            }
                        }
                    }

                    if extracted_files == 0 {
                        cleanup_path(&staging_dir);
                        bail!("Archive contained no extractable files.");
                    }

                    atomic_swap_path(&staging_dir, &final_path, req.job_id)?;
                    crate::game::invalidate_mod_size_cache();
                    (target_kind, final_path, true, Some(total_extracted_bytes))
                }
                ZipInstallPlan::PaletteFiles { parent_dir } => {
                    fs::create_dir_all(&parent_dir).with_context(|| {
                        format!("Failed creating palettes directory {}", parent_dir.display())
                    })?;

                    let existing_manifest = if persist_manifest {
                        storage::load_manifest()
                    } else {
                        Vec::new()
                    };
                    let owned_paths: HashSet<String> = existing_manifest
                        .iter()
                        .filter(|m| {
                            (req.resource_id.is_some() && m.resource_id == req.resource_id)
                                || (req.existing_local_key.is_some()
                                    && Some(&m.local_key) == req.existing_local_key.as_ref())
                        })
                        .map(|m| normalize_path_key(&m.path))
                        .collect();

                    let mut copy_buf = vec![0u8; EXTRACT_BUF_SIZE];
                    let mut remaining_budget = MAX_ZIP_UNCOMPRESSED_BYTES;
                    let mut installed_paths: Vec<PathBuf> = Vec::new();
                    let mut skipped_existing = 0usize;
                    let mut total_bytes = 0u64;

                    for (seq, entry_meta) in entries.iter().enumerate() {
                        if is_cancelled() {
                            bail!("Install cancelled");
                        }
                        if entry_meta.is_dir {
                            continue;
                        }
                        let Some(raw_file_name) = entry_meta.parts.last() else {
                            continue;
                        };
                        if !has_ext(raw_file_name, "ini") {
                            continue;
                        }
                        let safe_name = sanitize_relative_filename(raw_file_name);
                        let final_path = parent_dir.join(&safe_name);
                        let is_owned = owned_paths.contains(&normalize_path_key(&final_path));
                        if final_path.exists() && !is_owned {
                            skipped_existing += 1;
                            continue;
                        }

                        let staging_file = parent_dir.join(format!(".staging-{}-{seq}.ini", req.job_id));
                        cleanup_path(&staging_file);

                        let copy_res = (|| -> Result<u64> {
                            let zip_entry = archive.by_index(entry_meta.index)?;
                            let raw_out = File::create(&staging_file)?;
                            let mut out = BufWriter::with_capacity(EXTRACT_FILE_WRITER_BUF, raw_out);
                            let written = copy_bounded(
                                zip_entry,
                                &mut out,
                                &mut remaining_budget,
                                &mut copy_buf,
                            )?;
                            out.flush()?;
                            Ok(written)
                        })();
                        let written = match copy_res {
                            Ok(n) => n,
                            Err(e) => {
                                cleanup_path(&staging_file);
                                return Err(e);
                            }
                        };
                        atomic_swap_path(&staging_file, &final_path, req.job_id)?;
                        total_bytes = total_bytes.saturating_add(written);
                        installed_paths.push(final_path);
                    }

                    if installed_paths.is_empty() {
                        if skipped_existing > 0 {
                            bail!("All palette .ini files already exist and were left untouched.");
                        }
                        bail!("Palette archive contained no .ini files.");
                    }
                    if skipped_existing > 0 {
                        debug!(
                            skipped = skipped_existing,
                            "Skipped existing unrelated palette files"
                        );
                    }
                    (
                        InstallTargetKind::Palettes,
                        installed_paths.remove(0),
                        false,
                        Some(total_bytes),
                    )
                }
            }
        }
    };

    let meta = read_quick_lua_meta(&final_target, is_dir);
    let enable_token = final_target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("mod")
        .to_string();
    let is_in_game_dir = is_path_inside_dir(&final_target, &req.game_status.install_dir);
    let size_bytes = total_size_override.unwrap_or_else(|| compute_target_size(&final_target, is_dir));
    let slug = extract_catalogue_slug(req.catalogue_url.as_deref());
    let category_tag = meta
        .category_tag
        .or_else(|| req.category_id.and_then(category_name).map(str::to_string));

    let mut installed = InstalledMod {
        local_key: make_local_key(is_in_game_dir, target_kind, &enable_token),
        display_name: meta
            .display_name
            .unwrap_or_else(|| strip_sm64_color_codes(&req.title).trim().to_string()),
        raw_lua_name: meta.raw_lua_name,
        description: meta.description,
        author: None,
        version: req.version.clone(),
        installed_version: req.version.clone(),
        latest_version: req.version.clone(),
        update_available: false,
        target_kind,
        path: final_target.clone(),
        is_dir,
        is_in_game_dir,
        is_builtin: false,
        enabled: false,
        enable_token,
        size_bytes,
        installed_at: Some(Utc::now().timestamp()),
        resource_id: req.resource_id,
        catalogue_slug: slug.clone(),
        catalogue_url: req.catalogue_url.clone(),
        icon_url: req.icon_url.clone(),
        selected_filename: Some(effective_filename.to_string()),
        incompatible: meta.incompatible,
        category_tag,
        source: match req.resource_id {
            Some(rid) => InstallSource::Catalogue {
                resource_id: rid,
                slug: slug.unwrap_or_default(),
                url: req.catalogue_url.clone().unwrap_or_default(),
                icon_url: req.icon_url.clone(),
                selected_file: Some(effective_filename.to_string()),
            },
            None => InstallSource::LocalUnmanaged,
        },
        skipped_update_version: None,
    };

    let mut config_warning: Option<String> = None;
    if persist_manifest {
        let final_target_key = normalize_path_key(&final_target);
        let _guard = manifest_mutex().lock().unwrap_or_else(|e| e.into_inner());
        let mut manifest = storage::load_manifest();
        let old_entry = find_matching_manifest_entry(&manifest, req, &final_target_key);

        if let Some(old) = old_entry {
            let path_changed = normalize_path_key(&old.path) != final_target_key;
            let token_changed = !old.enable_token.eq_ignore_ascii_case(&installed.enable_token)
                || old.target_kind != installed.target_kind;
            if !path_changed {
                installed.local_key = old.local_key.clone();
            }
            if installed.author.is_none() {
                installed.author = old.author.clone();
            }
            if installed.icon_url.is_none() {
                installed.icon_url = old.icon_url.clone();
            }
            if installed.catalogue_url.is_none() {
                installed.catalogue_url = old.catalogue_url.clone();
            }
            if installed.catalogue_slug.is_none() {
                installed.catalogue_slug = old.catalogue_slug.clone();
            }
            installed.enabled = old.enabled;

            // If updating and the target path changed (e.g. new version folder name),
            // remove the old tracked mod safely after the new one is verified in place,
            // and migrate enable-mod: / dynos-pack: inside sm64config.txt if enabled.
            if req.is_update && !old.is_builtin && path_changed {
                if is_safe_managed_target(&old.path) && old.path.exists() {
                    cleanup_path(&old.path);
                }
                if old.enabled && token_changed {
                    let (new_enabled, warn_msg) = migrate_enabled_token_if_renamed(
                        req.game_status.config_path.as_deref(),
                        &old,
                        &installed,
                    );
                    installed.enabled = new_enabled;
                    config_warning = warn_msg;
                }
            }
        }

        manifest.retain(|entry| {
            let same_path = normalize_path_key(&entry.path) == final_target_key;
            let same_key = entry.local_key == installed.local_key
                || (req.existing_local_key.as_deref() == Some(entry.local_key.as_str())
                    && req.is_update);
            !(same_path || same_key)
        });
        manifest.push(installed.clone());
        storage::save_manifest(&manifest).context("Failed saving updated mod manifest")?;
    }

    Ok((installed, config_warning))
}

fn migrate_enabled_token_if_renamed(
    config_path: Option<&Path>,
    old: &InstalledMod,
    new_mod: &InstalledMod,
) -> (bool, Option<String>) {
    if old.target_kind == InstallTargetKind::Palettes
        || new_mod.target_kind == InstallTargetKind::Palettes
    {
        return (old.enabled, None);
    }
    let Some(cfg_path) = config_path else {
        return (
            false,
            Some(format!(
                "{} was renamed from '{}' to '{}'. Re-enable it in SM64CoopDX.",
                new_mod.display_name, old.enable_token, new_mod.enable_token
            )),
        );
    };
    if crate::game::is_game_running().is_some() {
        return (
            false,
            Some(format!(
                "{} was renamed from '{}' to '{}'. Re-enable it after closing SM64CoopDX.",
                new_mod.display_name, old.enable_token, new_mod.enable_token
            )),
        );
    }
    if let Err(err) = crate::game::set_mod_enabled_in_config(
        cfg_path,
        old.target_kind,
        &old.enable_token,
        false,
    ) {
        return (
            false,
            Some(format!(
                "{} was renamed to '{}', but updating sm64config.txt failed ({err}). Please re-enable it manually.",
                new_mod.display_name, new_mod.enable_token
            )),
        );
    }
    match crate::game::set_mod_enabled_in_config(
        cfg_path,
        new_mod.target_kind,
        &new_mod.enable_token,
        true,
    ) {
        Ok(()) => (true, None),
        Err(err) => (
            false,
            Some(format!(
                "{} was renamed to '{}', but re-enabling it in sm64config.txt failed ({err}). Please re-enable it manually.",
                new_mod.display_name, new_mod.enable_token
            )),
        ),
    }
}

fn can_overwrite_palette(path: &Path, req: &InstallRequest, persist_manifest: bool) -> bool {
    if !persist_manifest {
        return req.is_update;
    }
    let manifest = storage::load_manifest();
    manifest.iter().any(|m| {
        paths_equal_ci(&m.path, path)
            && ((req.resource_id.is_some() && m.resource_id == req.resource_id)
                || (req.existing_local_key.is_some()
                    && Some(&m.local_key) == req.existing_local_key.as_ref()))
    })
}

fn find_matching_manifest_entry(
    manifest: &[InstalledMod],
    req: &InstallRequest,
    final_target_key: &str,
) -> Option<InstalledMod> {
    if let Some(ref key) = req.existing_local_key {
        if let Some(found) = manifest.iter().find(|m| &m.local_key == key) {
            return Some(found.clone());
        }
    }
    if let Some(found) = manifest
        .iter()
        .find(|m| normalize_path_key(&m.path) == final_target_key)
    {
        return Some(found.clone());
    }
    if req.is_update {
        if let Some(rid) = req.resource_id {
            if let Some(found) = manifest.iter().find(|m| m.resource_id == Some(rid)) {
                return Some(found.clone());
            }
        }
    }
    None
}

fn remove_mod_unchecked(mod_info: &InstalledMod, update_manifest: bool) -> Result<()> {
    if mod_info.is_builtin {
        bail!("Refusing to remove built-in mod '{}'.", mod_info.display_name);
    }

    let meta = fs::symlink_metadata(&mod_info.path).with_context(|| {
        format!(
            "Mod path does not exist or cannot be accessed: {}",
            mod_info.path.display()
        )
    })?;

    if !is_safe_managed_target(&mod_info.path) {
        bail!(
            "Refusing to remove path outside managed mod directories (mods, dynos/packs, palettes): {}",
            mod_info.path.display()
        );
    }

    if meta.file_type().is_symlink() {
        bail!(
            "Refusing to delete symlink target for safety: {}",
            mod_info.path.display()
        );
    }

    if meta.is_dir() {
        fs::remove_dir_all(&mod_info.path)
            .with_context(|| format!("Failed removing mod folder {}", mod_info.path.display()))?;
        crate::game::invalidate_mod_size_cache();
    } else {
        fs::remove_file(&mod_info.path)
            .with_context(|| format!("Failed removing mod file {}", mod_info.path.display()))?;
    }

    if update_manifest {
        let target_key = normalize_path_key(&mod_info.path);
        let _guard = manifest_mutex().lock().unwrap_or_else(|e| e.into_inner());
        let mut manifest = storage::load_manifest();
        let before = manifest.len();
        manifest.retain(|entry| {
            entry.local_key != mod_info.local_key && normalize_path_key(&entry.path) != target_key
        });
        if manifest.len() != before {
            storage::save_manifest(&manifest).context("Failed saving manifest after removal")?;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(1);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "sm64mm_installer_test_{label}_{}_{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut writer = ZipWriter::new(&mut buf);
            let opts = SimpleFileOptions::default();
            for &(name, data) in entries {
                if name.ends_with('/') {
                    writer.add_directory(name, opts).unwrap();
                } else {
                    writer.start_file(name, opts).unwrap();
                    writer.write_all(data).unwrap();
                }
            }
            writer.finish().unwrap();
        }
        buf.into_inner()
    }

    fn sample_game_status(root: &Path) -> GameStatus {
        let game_dir = root.join("game");
        let user_dir = root.join("user");
        let game_mods = game_dir.join("mods");
        let user_mods = user_dir.join("mods");
        fs::create_dir_all(&game_mods).unwrap();
        fs::create_dir_all(&user_mods).unwrap();
        GameStatus {
            install_dir: game_dir.clone(),
            exe_path: game_dir.join("sm64coopdx.exe"),
            is_valid: true,
            validation_error: None,
            detected_version: Some("v1.5.1".to_string()),
            latest_upstream_version: None,
            is_latest_version: None,
            max_players: Some(16),
            game_mods_dir: game_mods,
            user_save_dir: Some(user_dir),
            user_mods_dir: Some(user_mods.clone()),
            config_path: None,
            is_running: false,
            running_pid: None,
            has_baserom: true,
            effective_install_mods_dir: user_mods,
        }
    }

    fn sample_req(job_id: u64, title: &str, filename: &str, status: GameStatus) -> InstallRequest {
        InstallRequest {
            job_id,
            resource_id: Some(42),
            title: title.to_string(),
            version: Some("1.0.0".to_string()),
            icon_url: None,
            catalogue_url: Some("https://mods.sm64coopdx.com/mods/cool-mod.42/".to_string()),
            selected_option: DownloadOption {
                id: "opt1".to_string(),
                filename: filename.to_string(),
                size_bytes: None,
                url: "https://mods.sm64coopdx.com/mods/cool-mod.42/download".to_string(),
                is_github_asset: false,
            },
            is_update: false,
            is_dependency: false,
            parent_job_id: None,
            category_id: None,
            game_status: status,
            existing_local_key: None,
            target_dir_override: None,
        }
    }

    #[test]
    fn rejects_zip_slip_paths() {
        let tmp = TempDir::new("zipslip");
        let status = sample_game_status(&tmp.path);
        let cases = [
            "../escape.lua",
            "folder/../../escape.lua",
            r"C:\evil.lua",
            "/abs/file.lua",
            r"\\server\share\evil.lua",
            "foo/bar\0baz.lua",
        ];

        for (i, bad_path) in cases.iter().enumerate() {
            let zip_bytes = build_zip(&[(bad_path, b"print('boom')")]);
            let zip_file = tmp.path.join(format!("bad_{i}.zip"));
            fs::write(&zip_file, zip_bytes).unwrap();
            let req = sample_req(i as u64 + 1, "Bad Zip", "bad.zip", status.clone());
            let res = install_downloaded_file(&req, &zip_file, "bad.zip", false, || false);
            assert!(res.is_err(), "Expected error for malicious entry: {bad_path}");
        }
        assert!(fs::read_dir(&status.effective_install_mods_dir)
            .unwrap()
            .next()
            .is_none());
    }

    #[test]
    fn installs_wrapper_folder_mod_and_strips_junk() {
        let tmp = TempDir::new("wrapper");
        let status = sample_game_status(&tmp.path);
        let lua = b"---@diagnostic disable\n-- name: \\\\#00ff88\\\\Cool Mod\\\\#\\\\\n-- description: First line\\nSecond line\n-- incompatible: light day-night-cycle\n-- category: cs\n";
        let zip_bytes = build_zip(&[
            ("cool-mod/main.lua", lua),
            ("cool-mod/data/helper.lua", b"return {}"),
            ("cool-mod/desktop.ini", b"[Shell]"),
            ("__MACOSX/._main.lua", b"junk"),
        ]);
        let zip_file = tmp.path.join("cool-mod.zip");
        fs::write(&zip_file, zip_bytes).unwrap();

        let req = sample_req(10, "Cool Mod", "cool-mod.zip", status.clone());
        let (installed, _) =
            install_downloaded_file(&req, &zip_file, "cool-mod.zip", false, || false).unwrap();

        let expected = status.effective_install_mods_dir.join("cool-mod");
        assert_eq!(installed.path, expected);
        assert_eq!(installed.target_kind, InstallTargetKind::Mods);
        assert!(installed.is_dir);
        assert!(!installed.is_in_game_dir);
        assert_eq!(installed.display_name, "Cool Mod");
        assert_eq!(installed.description.as_deref(), Some("First line\nSecond line"));
        assert_eq!(installed.incompatible, vec!["light", "day-night-cycle"]);
        assert_eq!(installed.category_tag.as_deref(), Some("cs"));
        assert_eq!(installed.catalogue_slug.as_deref(), Some("cool-mod"));
        assert!(expected.join("main.lua").exists());
        assert!(expected.join("data/helper.lua").exists());
        assert!(!expected.join("desktop.ini").exists());
    }

    #[test]
    fn installs_root_main_lua_zip_into_slug_folder() {
        let tmp = TempDir::new("rootlua");
        let status = sample_game_status(&tmp.path);
        let zip_bytes = build_zip(&[
            ("main.lua", b"-- name: Root Pack\n"),
            ("utils.lua", b"return 1\n"),
        ]);
        let zip_file = tmp.path.join("my_root_pack.zip");
        fs::write(&zip_file, zip_bytes).unwrap();

        let req = sample_req(11, "Root Pack Title", "my_root_pack.zip", status.clone());
        let (installed, _) =
            install_downloaded_file(&req, &zip_file, "my_root_pack.zip", false, || false).unwrap();

        let expected = status.effective_install_mods_dir.join("my_root_pack");
        assert_eq!(installed.path, expected);
        assert_eq!(installed.target_kind, InstallTargetKind::Mods);
        assert_eq!(installed.display_name, "Root Pack");
        assert!(expected.join("main.lua").exists());
        assert!(expected.join("utils.lua").exists());
    }

    #[test]
    fn installs_dynos_pack_into_dynos_packs_dir() {
        let tmp = TempDir::new("dynos");
        let status = sample_game_status(&tmp.path);
        let zip_bytes = build_zip(&[
            ("Peppino/wario_geo.bin", b"\x01\x02\x03"),
            ("Peppino/texture_hud_char_wario_head.tex", b"\x04\x05"),
        ]);
        let zip_file = tmp.path.join("peppino.zip");
        fs::write(&zip_file, zip_bytes).unwrap();

        let req = sample_req(12, "Peppino", "peppino.zip", status.clone());
        let (installed, _) =
            install_downloaded_file(&req, &zip_file, "peppino.zip", false, || false).unwrap();

        let expected = status
            .user_save_dir
            .as_ref()
            .unwrap()
            .join("dynos")
            .join("packs")
            .join("Peppino");
        assert_eq!(installed.path, expected);
        assert_eq!(installed.target_kind, InstallTargetKind::DynosPack);
        assert!(expected.join("wario_geo.bin").exists());
        assert!(expected.join("texture_hud_char_wario_head.tex").exists());
        assert!(!status.effective_install_mods_dir.join("Peppino").exists());
    }

    #[test]
    fn installs_single_lua_file() {
        let tmp = TempDir::new("singlelua");
        let status = sample_game_status(&tmp.path);
        let src = tmp.path.join("job_13.part");
        fs::write(&src, b"-- name: NoClip\n-- description: Fly freely\n").unwrap();

        let req = sample_req(13, "NoClip", "noclip.lua", status.clone());
        let (installed, _) =
            install_downloaded_file(&req, &src, "noclip.lua", false, || false).unwrap();

        let expected = status.effective_install_mods_dir.join("noclip.lua");
        assert_eq!(installed.path, expected);
        assert!(!installed.is_dir);
        assert_eq!(installed.display_name, "NoClip");
        assert_eq!(installed.enable_token, "noclip.lua");
        assert!(expected.exists());
    }

    #[test]
    fn installs_palette_zip_without_clobbering_unrelated_palette() {
        let tmp = TempDir::new("palette");
        let status = sample_game_status(&tmp.path);
        let pal_dir = status.user_save_dir.as_ref().unwrap().join("palettes");
        fs::create_dir_all(&pal_dir).unwrap();
        let existing_mario = pal_dir.join("Mario.ini");
        fs::write(&existing_mario, b"[user mario]").unwrap();

        let zip_bytes = build_zip(&[
            ("Mario.ini", b"[overwrite attempt]"),
            ("Peppino.ini", b"[peppino palette]"),
        ]);
        let zip_file = tmp.path.join("palettes.zip");
        fs::write(&zip_file, zip_bytes).unwrap();

        let req = sample_req(14, "Palettes", "palettes.zip", status.clone());
        let (installed, _) =
            install_downloaded_file(&req, &zip_file, "palettes.zip", false, || false).unwrap();

        assert_eq!(installed.target_kind, InstallTargetKind::Palettes);
        assert_eq!(fs::read_to_string(&existing_mario).unwrap(), "[user mario]");
        assert_eq!(
            fs::read_to_string(pal_dir.join("Peppino.ini")).unwrap(),
            "[peppino palette]"
        );
    }

    #[test]
    fn atomic_update_replaces_old_mod_and_preserves_sibling_mod() {
        let tmp = TempDir::new("atomic");
        let status = sample_game_status(&tmp.path);
        let sibling = status.effective_install_mods_dir.join("user-mod");
        fs::create_dir_all(&sibling).unwrap();
        fs::write(sibling.join("main.lua"), b"-- name: Keep Me\n").unwrap();

        let v1_bytes = build_zip(&[
            ("cool-mod/main.lua", b"-- name: Cool v1\n"),
            ("cool-mod/old_only.lua", b"old"),
        ]);
        let v1_file = tmp.path.join("v1.zip");
        fs::write(&v1_file, v1_bytes).unwrap();
        let req1 = sample_req(20, "Cool Mod", "cool-mod.zip", status.clone());
        let (m1, _) =
            install_downloaded_file(&req1, &v1_file, "cool-mod.zip", false, || false).unwrap();
        assert!(m1.path.join("old_only.lua").exists());

        let v2_bytes = build_zip(&[
            ("cool-mod/main.lua", b"-- name: Cool v2\n"),
            ("cool-mod/new_only.lua", b"new"),
        ]);
        let v2_file = tmp.path.join("v2.zip");
        fs::write(&v2_file, v2_bytes).unwrap();
        let mut req2 = sample_req(21, "Cool Mod", "cool-mod.zip", status.clone());
        req2.is_update = true;
        req2.version = Some("2.0.0".to_string());
        let (m2, _) =
            install_downloaded_file(&req2, &v2_file, "cool-mod.zip", false, || false).unwrap();

        assert_eq!(m2.display_name, "Cool v2");
        assert!(m2.path.join("new_only.lua").exists());
        assert!(!m2.path.join("old_only.lua").exists());
        assert!(sibling.join("main.lua").exists());
        assert!(!status.effective_install_mods_dir.join(".staging-21").exists());
        assert!(!status.effective_install_mods_dir.join(".bak-21").exists());
    }

    #[test]
    fn remove_mod_refuses_builtin_and_unsafe_paths_and_removes_managed() {
        let tmp = TempDir::new("remove");
        let status = sample_game_status(&tmp.path);
        let mod_dir = status.effective_install_mods_dir.join("to-remove");
        fs::create_dir_all(&mod_dir).unwrap();
        fs::write(mod_dir.join("main.lua"), b"-- name: Temp\n").unwrap();

        let mut info = InstalledMod {
            local_key: "user:mods:to-remove".to_string(),
            display_name: "Temp".to_string(),
            raw_lua_name: Some("Temp".to_string()),
            description: None,
            author: None,
            version: None,
            installed_version: None,
            latest_version: None,
            update_available: false,
            target_kind: InstallTargetKind::Mods,
            path: mod_dir.clone(),
            is_dir: true,
            is_in_game_dir: false,
            is_builtin: true,
            enabled: false,
            enable_token: "to-remove".to_string(),
            size_bytes: 12,
            installed_at: None,
            resource_id: None,
            catalogue_slug: None,
            catalogue_url: None,
            icon_url: None,
            selected_filename: None,
            incompatible: vec![],
            category_tag: None,
            source: InstallSource::BuiltIn,
            skipped_update_version: None,
        };

        assert!(remove_mod_unchecked(&info, false).is_err());
        assert!(mod_dir.exists());

        info.is_builtin = false;
        info.path = tmp.path.join("not-a-mods-dir");
        fs::create_dir_all(&info.path).unwrap();
        assert!(remove_mod_unchecked(&info, false).is_err());
        assert!(info.path.exists());

        info.path = mod_dir.clone();
        remove_mod_unchecked(&info, false).unwrap();
        assert!(!mod_dir.exists());
    }

    #[test]
    fn rejects_html_and_unsupported_archives() {
        let tmp = TempDir::new("badtypes");
        let html_file = tmp.path.join("page.zip");
        fs::write(&html_file, b"  <!DOCTYPE html><html><body>Login</body></html>").unwrap();
        assert!(detect_file_kind(&html_file, "page.zip").is_err());

        let html_comment = tmp.path.join("comment.zip");
        fs::write(&html_comment, b"  <!-- proxy error --><html><body>Err</body></html>").unwrap();
        assert!(detect_file_kind(&html_comment, "comment.zip").is_err());

        let html_head = tmp.path.join("head.zip");
        fs::write(&html_head, b"<HEAD><title>Blocked</title></HEAD>").unwrap();
        assert!(detect_file_kind(&html_head, "head.zip").is_err());

        let rar_file = tmp.path.join("mod.rar");
        fs::write(&rar_file, b"Rar!\x1a\x07\x01\x00").unwrap();
        let err = detect_file_kind(&rar_file, "mod.rar").unwrap_err().to_string();
        assert!(err.contains(".rar"));

        let sz_file = tmp.path.join("mod.7z");
        fs::write(&sz_file, [0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C, 0x00, 0x04]).unwrap();
        let err = detect_file_kind(&sz_file, "mod.7z").unwrap_err().to_string();
        assert!(err.contains(".7z"));
    }

    #[test]
    fn migrates_enabled_config_token_when_mod_renamed() {
        let tmp = TempDir::new("migrate_cfg");
        let cfg = tmp.path.join("sm64config.txt");
        fs::write(&cfg, "amount_of_players 16\r\nenable-mod: cool-v1\r\n").unwrap();

        let status = sample_game_status(&tmp.path);
        let mk_mod = |tok: &str, enabled: bool| InstalledMod {
            local_key: make_local_key(false, InstallTargetKind::Mods, tok),
            display_name: "Cool".to_string(),
            raw_lua_name: None,
            description: None,
            author: None,
            version: None,
            installed_version: None,
            latest_version: None,
            update_available: false,
            target_kind: InstallTargetKind::Mods,
            path: status.effective_install_mods_dir.join(tok),
            is_dir: true,
            is_in_game_dir: false,
            is_builtin: false,
            enabled,
            enable_token: tok.to_string(),
            size_bytes: 0,
            installed_at: None,
            resource_id: Some(42),
            catalogue_slug: None,
            catalogue_url: None,
            icon_url: None,
            selected_filename: None,
            incompatible: vec![],
            category_tag: None,
            source: InstallSource::LocalUnmanaged,
            skipped_update_version: None,
        };
        let old_m = mk_mod("cool-v1", true);
        let new_m = mk_mod("cool-v2", false);
        let (now_enabled, warn_msg) = migrate_enabled_token_if_renamed(Some(&cfg), &old_m, &new_m);
        if crate::game::is_game_running().is_none() {
            assert!(now_enabled);
            assert!(warn_msg.is_none());
            let updated = fs::read_to_string(&cfg).unwrap();
            assert!(!updated.contains("enable-mod: cool-v1"));
            assert!(updated.contains("enable-mod: cool-v2"));
        } else {
            assert!(!now_enabled);
            assert!(warn_msg.is_some());
        }
    }

    #[test]
    fn parses_content_disposition_plain_and_rfc5987() {
        assert_eq!(
            parse_content_disposition_filename("attachment; filename=\"MarioHunt.zip\""),
            Some("MarioHunt.zip".to_string())
        );
        assert_eq!(
            parse_content_disposition_filename(
                "attachment; filename=\"fallback.zip\"; filename*=UTF-8''Cool%20Mod%20v1.zip"
            ),
            Some("Cool Mod v1.zip".to_string())
        );
    }

    #[test]
    fn concurrency_controller_clamps_and_reconfigures() {
        let ctrl = ConcurrencyController::new(99);
        assert_eq!(ctrl.limit_atomic.load(Ordering::Acquire), MAX_CONCURRENCY);
        assert_eq!(ctrl.semaphore.available_permits(), MAX_CONCURRENCY);

        ctrl.set_limit(0);
        assert_eq!(ctrl.limit_atomic.load(Ordering::Acquire), MIN_CONCURRENCY);
        assert_eq!(ctrl.semaphore.available_permits(), MIN_CONCURRENCY);

        ctrl.set_limit(3);
        assert_eq!(ctrl.limit_atomic.load(Ordering::Acquire), 3);
        assert_eq!(ctrl.semaphore.available_permits(), 3);
    }

    #[test]
    fn engine_streams_pauses_resumes_via_http_range_and_installs() {
        use std::io::{BufRead, BufReader};
        use std::net::TcpListener;
        use std::sync::atomic::AtomicBool;

        let tmp = TempDir::new("http_range");
        let status = sample_game_status(&tmp.path);
        let payload = build_zip(&[
            ("stream-mod/main.lua", b"-- name: Streamed Mod\n"),
            ("stream-mod/data.bin", &vec![0x42u8; 64 * 1024]),
        ]);
        let payload_len = payload.len();
        let pause_gate = Arc::new(AtomicBool::new(false));
        let saw_range = Arc::new(AtomicBool::new(false));

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let srv_payload = payload.clone();
        let srv_pause_gate = Arc::clone(&pause_gate);
        let srv_saw_range = Arc::clone(&saw_range);
        let server_thread = std::thread::spawn(move || {
            for conn_idx in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut range_start: Option<usize> = None;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap() == 0 {
                        break;
                    }
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        break;
                    }
                    if let Some(val) = trimmed
                        .to_ascii_lowercase()
                        .strip_prefix("range: bytes=")
                    {
                        if let Some(start_str) = val.split('-').next() {
                            range_start = start_str.trim().parse::<usize>().ok();
                        }
                    }
                }

                if conn_idx == 0 {
                    let first_chunk_len = (srv_payload.len() / 2).max(1);
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {payload_len}\r\nAccept-Ranges: bytes\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"stream-mod.zip\"\r\nConnection: close\r\n\r\n"
                    );
                    stream.write_all(header.as_bytes()).unwrap();
                    stream.write_all(&srv_payload[..first_chunk_len]).unwrap();
                    stream.flush().unwrap();
                    // Hold socket open until the client pauses so partial bytes are guaranteed flushed.
                    while !srv_pause_gate.load(Ordering::Acquire) {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    let _ = stream.shutdown(std::net::Shutdown::Both);
                } else {
                    let start = range_start.unwrap_or(0);
                    if start > 0 {
                        srv_saw_range.store(true, Ordering::Release);
                    }
                    let end = srv_payload.len() - 1;
                    let remaining = &srv_payload[start..];
                    let status_line = if start > 0 {
                        format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{payload_len}\r\n"
                        )
                    } else {
                        "HTTP/1.1 200 OK\r\n".to_string()
                    };
                    let header = format!(
                        "{status_line}Content-Length: {}\r\nAccept-Ranges: bytes\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"stream-mod.zip\"\r\nConnection: close\r\n\r\n",
                        remaining.len()
                    );
                    stream.write_all(header.as_bytes()).unwrap();
                    stream.write_all(remaining).unwrap();
                    stream.flush().unwrap();
                }
            }
        });

        let (tx, mut rx) = mpsc::unbounded_channel();
        let engine = InstallerEngine::new_inner(tmp.path.join("tmp"), 2, tx, false).unwrap();
        let mut req = sample_req(9001, "Streamed Mod", "stream-mod.zip", status.clone());
        req.selected_option.url = format!("http://{addr}/stream-mod.zip");
        let part_path = tmp.path.join("tmp").join("job_9001.part");
        engine.enqueue(req);

        // Wait until Downloading starts, then allow the first 32 KB chunk to arrive before pausing.
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut saw_downloading = false;
        while Instant::now() < deadline {
            if let Ok(AppEvent::DownloadProgress(job)) = rx.try_recv() {
                if job.state == DownloadJobState::Downloading && job.supports_range {
                    saw_downloading = true;
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(saw_downloading, "Expected Downloading state with supports_range=true");
        std::thread::sleep(Duration::from_millis(150));

        engine.pause_job(9001);

        let mut paused_bytes = 0u64;
        let pause_deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < pause_deadline {
            if let Ok(evt) = rx.try_recv() {
                match evt {
                    AppEvent::DownloadProgress(job) if job.state == DownloadJobState::Paused => {
                        paused_bytes = fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0);
                        break;
                    }
                    AppEvent::DownloadProgress(job) => {
                        if let DownloadJobState::Failed(e) = job.state {
                            pause_gate.store(true, Ordering::Release);
                            panic!("Pause unexpectedly failed: {e}");
                        }
                    }
                    _ => {}
                }
            } else {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        pause_gate.store(true, Ordering::Release);
        assert!(paused_bytes > 0 && paused_bytes < payload_len as u64, "paused_bytes={paused_bytes}, payload_len={payload_len}");

        // Now verify resume sends Range: bytes=<paused_bytes>- and completes cleanly!
        engine.resume_job(9001);
        let mut saw_completed = false;
        let mut installed_path = None;
        let resume_deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < resume_deadline {
            if let Ok(evt) = rx.try_recv() {
                match evt {
                    AppEvent::DownloadProgress(job) if job.state == DownloadJobState::Completed => {
                        saw_completed = true;
                    }
                    AppEvent::ModInstalled { mod_info, .. } => {
                        installed_path = Some(mod_info.path);
                    }
                    AppEvent::DownloadProgress(job) => {
                        if let DownloadJobState::Failed(e) = job.state {
                            panic!("Resume unexpectedly failed: {e}");
                        }
                    }
                    _ => {}
                }
            }
            if saw_completed && installed_path.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        server_thread.join().unwrap();
        assert!(saw_completed, "Expected Completed event after resume");
        assert!(saw_range.load(Ordering::Acquire), "Expected server to receive Range header on resume");

        assert!(installed_path.expect("Expected ModInstalled path").join("main.lua").exists());
    }

    #[test]
    fn engine_rejects_html_response_and_cleans_part() {
        use std::io::{BufRead, BufReader};
        use std::net::TcpListener;

        let tmp = TempDir::new("http_html");
        let status = sample_game_status(&tmp.path);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 || line.trim().is_empty() {
                    break;
                }
            }
            let body = "<!DOCTYPE html><html><body>Challenge</body></html>";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(resp.as_bytes()).unwrap();
        });

        let (tx, mut rx) = mpsc::unbounded_channel();
        let engine = InstallerEngine::new_inner(tmp.path.join("tmp"), 1, tx, false).unwrap();
        let mut req = sample_req(9002, "HTML Mod", "mod.zip", status);
        req.selected_option.url = format!("http://{addr}/mod.zip");
        engine.enqueue(req);

        let mut failed_msg = None;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(AppEvent::DownloadProgress(job)) = rx.try_recv() {
                if let DownloadJobState::Failed(msg) = job.state {
                    failed_msg = Some(msg);
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        server.join().unwrap();
        let msg = failed_msg.expect("Expected Failed state for HTML response");
        assert!(msg.to_ascii_lowercase().contains("html"), "Unexpected error: {msg}");
        assert!(!tmp.path.join("tmp").join("job_9002.part").exists());
    }

    #[test]
    fn is_path_inside_dir_handles_missing_tail_short_paths_and_escape() {
        let tmp = TempDir::new("path_inside");
        let long_dir = tmp.path.join("long_staging_directory_name").join(".staging-42");
        fs::create_dir_all(&long_dir).unwrap();

        assert!(is_path_inside_dir(&long_dir.join("sub").join("main.lua"), &long_dir));
        assert!(!is_path_inside_dir(&long_dir.join("..").join("escape.lua"), &long_dir));
        assert!(!is_path_inside_dir(&long_dir.join("sub").join("..").join("..").join("escape.lua"), &long_dir));

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // Ask Windows for the 8.3 short alias (if enabled on this volume, matching CI's RUNNER~1).
            if let Ok(out) = std::process::Command::new("cmd")
                .env("SM64MM_TEST_PATH", &long_dir)
                .raw_arg("/C for %I in (\"%SM64MM_TEST_PATH%\") do @echo %~sI")
                .output()
            {
                let short_str = String::from_utf8_lossy(&out.stdout).trim().to_string();
                let short_dir = PathBuf::from(&short_str);
                if !short_str.is_empty() && short_dir.exists() {
                    assert!(
                        is_path_inside_dir(&short_dir.join("sub").join("main.lua"), &long_dir),
                        "Expected short path '{}' child to be inside '{}'",
                        short_dir.display(),
                        long_dir.display()
                    );
                    assert!(
                        !is_path_inside_dir(&short_dir.join("..").join("escape.lua"), &long_dir),
                        "Expected short path escape to be rejected"
                    );
                }
            }
        }
    }
}
