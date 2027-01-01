#![allow(dead_code)]

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use futures_util::stream::{self, StreamExt};
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType as PngFilterType, PngEncoder};
use image::imageops::FilterType;
use image::ImageEncoder;
use regex::Regex;
use reqwest::header::{ACCEPT, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_TYPE, LOCATION};
use reqwest::redirect::Policy;
use reqwest::{Client, StatusCode};
use scraper::node::Node;
use scraper::{ElementRef, Html, Selector};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::{watch, Semaphore};
use tracing::{debug, warn};
use url::Url;

use crate::models::{
    category_name, is_newer_version, sanitize_folder_name, versions_differ, CataloguePage,
    CatalogueQuery, DependencyReason, DependencyStatus, DownloadModeHint, DownloadOption,
    InstalledMod, ModDependency, ModDetail, ModSummary, ModVersionEntry, SortOrder,
    UpdateCandidate, CATALOGUE_BASE_URL, CATALOGUE_CATEGORIES, GITHUB_LATEST_RELEASE_API,
    UPSTREAM_VERSION_URL, USER_AGENT,
};

const MAX_HTML_CONCURRENCY: usize = 4;
const MAX_THUMB_CONCURRENCY: usize = 10;
const MAX_GITHUB_CONCURRENCY: usize = 4;
const MAX_GALLERY_IMAGES: usize = 8;
const MAX_THUMBNAIL_DIM: u32 = 640;
const MAX_THUMBNAIL_BYTES: usize = 25 * 1024 * 1024;
const MAX_REDIRECT_HOPS: usize = 5;

const LISTING_CACHE_TTL: Duration = Duration::from_secs(3 * 60);
const LISTING_CACHE_MAX: usize = 32;
const FEATURED_CACHE_TTL: Duration = Duration::from_secs(5 * 60);
const DETAIL_CACHE_TTL: Duration = Duration::from_secs(5 * 60);
const DETAIL_CACHE_MAX: usize = 64;
const DOWNLOAD_OPTS_CACHE_TTL: Duration = Duration::from_secs(2 * 60);
const DOWNLOAD_OPTS_CACHE_MAX: usize = 64;
const UPSTREAM_VERSION_CACHE_TTL: Duration = Duration::from_secs(15 * 60);

const SWR_LIBRARY_FILE: &str = "library_page.json";
const SWR_FEATURED_FILE: &str = "featured.json";

const KNOWN_LIBRARIES: &[(u32, &str, &str)] = &[
    (149, "character-select", "Character Select"),
    (209, "widdlepets", "WiddlePets"),
    (604, "cmdlib", "CMDLib"),
    (1214, "pause-menu-engine", "Pause Menu Engine"),
    (1321, "cammy-camera-library", "Cammy Camera Library"),
    (914, "bmfont", "BmFont"),
    (912, "dbg", "Dbg"),
    (913, "uv-scroll", "uv-scroll"),
    (1408, "better-chat-commands-api", "Better Chat Commands [API]"),
];

const DEP_KEYWORDS: &[&str] = &[
    "requir",
    "depend",
    "need",
    "must have",
    "prerequisite",
    "uses ",
    "powered by",
];

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(1);

struct CacheEntry<V> {
    value: V,
    expires_at: Instant,
    last_used: u64,
}

struct TtlCache<V> {
    ttl: Duration,
    max_entries: usize,
    tick: u64,
    map: HashMap<String, CacheEntry<V>>,
}

impl<V> TtlCache<V> {
    fn new(ttl: Duration, max_entries: usize) -> Self {
        Self {
            ttl,
            max_entries: max_entries.max(1),
            tick: 0,
            map: HashMap::new(),
        }
    }

    fn get(&mut self, key: &str) -> Option<V>
    where
        V: Clone,
    {
        let now = Instant::now();
        let expired = self.map.get(key).is_some_and(|e| now >= e.expires_at);
        if expired {
            self.map.remove(key);
            return None;
        }
        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;
        let entry = self.map.get_mut(key)?;
        entry.last_used = tick;
        Some(entry.value.clone())
    }

    fn insert(&mut self, key: String, value: V) {
        let now = Instant::now();
        if self.map.len() >= self.max_entries && !self.map.contains_key(&key) {
            self.map.retain(|_, e| now < e.expires_at);
            while self.map.len() >= self.max_entries {
                let oldest_key = self
                    .map
                    .iter()
                    .min_by_key(|(_, e)| e.last_used)
                    .map(|(k, _)| k.clone());
                if let Some(k) = oldest_key {
                    self.map.remove(&k);
                } else {
                    break;
                }
            }
        }
        self.tick = self.tick.wrapping_add(1);
        self.map.insert(
            key,
            CacheEntry {
                value,
                expires_at: now + self.ttl,
                last_used: self.tick,
            },
        );
    }
}

type SharedResult<T> = std::result::Result<T, String>;
type InflightMap<T> = Mutex<HashMap<String, watch::Receiver<Option<SharedResult<T>>>>>;
type ThumbData = (u32, u32, Vec<u8>);

enum SingleflightRole<T> {
    Leader(watch::Sender<Option<SharedResult<T>>>),
    Waiter(watch::Receiver<Option<SharedResult<T>>>),
}

struct InflightGuard<'a, T> {
    map: &'a InflightMap<T>,
    key: String,
    active: bool,
}

impl<T> Drop for InflightGuard<'_, T> {
    fn drop(&mut self) {
        if self.active {
            let mut guard = self.map.lock().unwrap_or_else(|e| e.into_inner());
            guard.remove(&self.key);
        }
    }
}

fn acquire_singleflight<T>(map: &InflightMap<T>, key: &str) -> SingleflightRole<T> {
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(rx) = guard.get(key) {
        return SingleflightRole::Waiter(rx.clone());
    }
    let (tx, rx) = watch::channel(None);
    guard.insert(key.to_string(), rx);
    SingleflightRole::Leader(tx)
}

struct CatalogueInner {
    http: Client,
    no_redirect_http: Client,
    thumb_cache_dir: PathBuf,
    swr_cache_dir: Option<PathBuf>,
    html_sem: Arc<Semaphore>,
    thumb_sem: Arc<Semaphore>,
    github_sem: Arc<Semaphore>,
    listing_cache: Mutex<TtlCache<CataloguePage>>,
    featured_cache: Mutex<TtlCache<Vec<ModSummary>>>,
    detail_cache: Mutex<TtlCache<(ModDetail, bool)>>,
    download_options_cache: Mutex<TtlCache<Vec<DownloadOption>>>,
    upstream_version_cache: Mutex<TtlCache<String>>,
    thumb_inflight: InflightMap<Arc<ThumbData>>,
    detail_inflight: InflightMap<ModDetail>,
}

#[derive(Clone)]
pub struct CatalogueClient {
    inner: Arc<CatalogueInner>,
}

impl CatalogueClient {
    pub fn new(thumb_cache_dir: PathBuf) -> Result<Self> {
        if !thumb_cache_dir.as_os_str().is_empty() {
            std::fs::create_dir_all(&thumb_cache_dir).with_context(|| {
                format!(
                    "Failed to create thumbnail cache directory {}",
                    thumb_cache_dir.display()
                )
            })?;
        }

        let swr_cache_dir = if thumb_cache_dir.as_os_str().is_empty() {
            None
        } else {
            thumb_cache_dir
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map(|p| p.join("catalogue"))
        };

        let http = Client::builder()
            .user_agent(USER_AGENT)
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(20))
            .pool_idle_timeout(Duration::from_secs(90))
            .pool_max_idle_per_host(16)
            .tcp_nodelay(true)
            .tcp_keepalive(Duration::from_secs(30))
            .redirect(Policy::limited(10))
            .build()
            .context("Failed to build HTTP client")?;

        let no_redirect_http = Client::builder()
            .user_agent(USER_AGENT)
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(20))
            .pool_idle_timeout(Duration::from_secs(90))
            .pool_max_idle_per_host(8)
            .tcp_nodelay(true)
            .tcp_keepalive(Duration::from_secs(30))
            .redirect(Policy::none())
            .build()
            .context("Failed to build no-redirect HTTP client")?;

        Ok(Self {
            inner: Arc::new(CatalogueInner {
                http,
                no_redirect_http,
                thumb_cache_dir,
                swr_cache_dir,
                html_sem: Arc::new(Semaphore::new(MAX_HTML_CONCURRENCY)),
                thumb_sem: Arc::new(Semaphore::new(MAX_THUMB_CONCURRENCY)),
                github_sem: Arc::new(Semaphore::new(MAX_GITHUB_CONCURRENCY)),
                listing_cache: Mutex::new(TtlCache::new(LISTING_CACHE_TTL, LISTING_CACHE_MAX)),
                featured_cache: Mutex::new(TtlCache::new(FEATURED_CACHE_TTL, 4)),
                detail_cache: Mutex::new(TtlCache::new(DETAIL_CACHE_TTL, DETAIL_CACHE_MAX)),
                download_options_cache: Mutex::new(TtlCache::new(
                    DOWNLOAD_OPTS_CACHE_TTL,
                    DOWNLOAD_OPTS_CACHE_MAX,
                )),
                upstream_version_cache: Mutex::new(TtlCache::new(UPSTREAM_VERSION_CACHE_TTL, 1)),
                thumb_inflight: Mutex::new(HashMap::new()),
                detail_inflight: Mutex::new(HashMap::new()),
            }),
        })
    }

    pub fn cache_dir(&self) -> &Path {
        &self.inner.thumb_cache_dir
    }

    /// Loads the last persisted default Library page for instant stale-while-revalidate startup.
    pub fn load_cached_library_page(&self) -> Option<CataloguePage> {
        let dir = self.inner.swr_cache_dir.as_deref()?;
        read_swr_json(&dir.join(SWR_LIBRARY_FILE))
    }

    /// Loads the last persisted featured mods list for instant stale-while-revalidate startup.
    pub fn load_cached_featured(&self) -> Option<Vec<ModSummary>> {
        let dir = self.inner.swr_cache_dir.as_deref()?;
        read_swr_json(&dir.join(SWR_FEATURED_FILE))
    }

    pub async fn fetch_listing(&self, query: &CatalogueQuery) -> Result<CataloguePage> {
        let page = query.page.max(1);
        if !query.keywords.trim().is_empty() {
            return self.fetch_search(query, page).await;
        }

        let url = build_listing_url(query, page)?;
        let cache_key = format!("browse:{}:{url}", u8::from(query.featured_only));
        if let Some(cached) = self
            .inner
            .listing_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&cache_key)
        {
            return Ok(cached);
        }

        let html = self.get_text(&url).await?;
        let mut parsed = parse_listing_page(&html, page, query.featured_only);
        if page == 1 && parsed.total_pages == 1 {
            parsed.total_items = Some(parsed.items.len() as u32);
        }

        self.inner
            .listing_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(cache_key, parsed.clone());

        if is_default_library_query(query, page) {
            if let Some(dir) = self.inner.swr_cache_dir.clone() {
                spawn_persist_swr_json(dir, SWR_LIBRARY_FILE, parsed.clone());
            }
        }

        Ok(parsed)
    }

    async fn fetch_search(&self, query: &CatalogueQuery, page: u32) -> Result<CataloguePage> {
        let search_url = build_search_url(query)?;
        let cache_key = format!("search:{page}:{:?}:{search_url}", query.sort);
        if let Some(cached) = self
            .inner
            .listing_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&cache_key)
        {
            return Ok(cached);
        }

        let (final_url, first_html) = self.get_text_with_url(&search_url).await?;

        let html = if page > 1
            && final_url.path().starts_with("/search/")
            && final_url.path() != "/search/search"
        {
            let paged_url = set_page_param(&final_url, page);
            self.get_text(&paged_url).await?
        } else if page > 1 {
            return Ok(CataloguePage {
                items: Vec::new(),
                page,
                total_pages: 1,
                total_items: Some(0),
                is_search: true,
            });
        } else {
            first_html
        };

        let mut parsed = parse_search_page(&html, page);
        if page == 1 && parsed.total_pages == 1 {
            parsed.total_items = Some(parsed.items.len() as u32);
        }
        sort_search_items(&mut parsed.items, query.sort);

        self.inner
            .listing_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(cache_key, parsed.clone());

        Ok(parsed)
    }

    pub async fn fetch_featured(&self) -> Result<Vec<ModSummary>> {
        const FEATURED_KEY: &str = "featured";
        if let Some(cached) = self
            .inner
            .featured_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(FEATURED_KEY)
        {
            return Ok(cached);
        }

        let query = CatalogueQuery {
            featured_only: true,
            sort: SortOrder::LastUpdated,
            page: 1,
            ..Default::default()
        };
        let page = self.fetch_listing(&query).await?;
        let items = page.items;

        self.inner
            .featured_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(FEATURED_KEY.to_string(), items.clone());

        if let Some(dir) = self.inner.swr_cache_dir.clone() {
            spawn_persist_swr_json(dir, SWR_FEATURED_FILE, items.clone());
        }

        Ok(items)
    }

    pub async fn fetch_detail(
        &self,
        resource_id: u32,
        slug_hint: Option<&str>,
        url_hint: Option<&str>,
    ) -> Result<ModDetail> {
        self.fetch_detail_inner(resource_id, slug_hint, url_hint, true)
            .await
    }

    async fn fetch_detail_inner(
        &self,
        resource_id: u32,
        slug_hint: Option<&str>,
        url_hint: Option<&str>,
        include_history: bool,
    ) -> Result<ModDetail> {
        let cache_key = resource_id.to_string();
        let cached_entry = self
            .inner
            .detail_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&cache_key);

        if let Some((cached_detail, has_history)) = &cached_entry {
            if !include_history || *has_history {
                return Ok(cached_detail.clone());
            }
        }

        let inflight_key = format!("{resource_id}:{}", u8::from(include_history));
        let tx = match acquire_singleflight(&self.inner.detail_inflight, &inflight_key) {
            SingleflightRole::Leader(tx) => tx,
            SingleflightRole::Waiter(mut rx) => loop {
                if let Some(res) = rx.borrow().clone() {
                    return res.map_err(|msg| anyhow!("{msg}"));
                }
                if rx.changed().await.is_err() {
                    bail!("Coalesced detail request cancelled for mod {resource_id}");
                }
            },
        };
        let _guard = InflightGuard {
            map: &self.inner.detail_inflight,
            key: inflight_key,
            active: true,
        };

        let result = if let Some((mut cached_detail, _)) = cached_entry {
            // Light detail was already cached; only fetch /history to upgrade it.
            if let Some(hist_url) = build_history_url(&cached_detail.summary.url) {
                match self.get_text(&hist_url).await {
                    Ok(hist_html) => {
                        cached_detail.version_history = parse_history_page(&hist_html);
                    }
                    Err(err) => {
                        debug!("Version history unavailable for {}: {err:#}", cached_detail.summary.id);
                    }
                }
            }
            self.inner
                .detail_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(cache_key, (cached_detail.clone(), true));
            Ok(cached_detail)
        } else {
            self.fetch_detail_uncached(resource_id, slug_hint, url_hint, include_history, cache_key)
                .await
        };

        let _ = tx.send(Some(result.as_ref().map(Clone::clone).map_err(|e| format!("{e:#}"))));
        result
    }

    async fn fetch_detail_uncached(
        &self,
        resource_id: u32,
        slug_hint: Option<&str>,
        url_hint: Option<&str>,
        include_history: bool,
        cache_key: String,
    ) -> Result<ModDetail> {
        let url = resolve_detail_url(resource_id, slug_hint, url_hint);
        let can_parallel_history = include_history && has_canonical_slug(&url);

        let detail = if can_parallel_history {
            let hist_url = build_history_url(&url);
            let (detail_res, hist_res) = tokio::join!(self.get_text_with_url(&url), async {
                match hist_url {
                    Some(h) => Some(self.get_text(&h).await),
                    None => None,
                }
            });
            let (final_url, html) = detail_res?;
            let mut parsed = parse_detail_page(&html, resource_id, final_url.as_str())
                .with_context(|| format!("Failed to parse detail page for mod {resource_id}"))?;
            if let Some(res) = hist_res {
                match res {
                    Ok(hist_html) => parsed.version_history = parse_history_page(&hist_html),
                    Err(err) => {
                        debug!("Version history unavailable for {}: {err:#}", parsed.summary.id);
                    }
                }
            }
            parsed
        } else {
            let (final_url, html) = self.get_text_with_url(&url).await?;
            let mut parsed = parse_detail_page(&html, resource_id, final_url.as_str())
                .with_context(|| format!("Failed to parse detail page for mod {resource_id}"))?;
            if include_history {
                if let Some(hist_url) = build_history_url(&parsed.summary.url) {
                    match self.get_text(&hist_url).await {
                        Ok(hist_html) => parsed.version_history = parse_history_page(&hist_html),
                        Err(err) => {
                            debug!("Version history unavailable for {}: {err:#}", parsed.summary.id);
                        }
                    }
                }
            }
            parsed
        };

        self.inner
            .detail_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(cache_key, (detail.clone(), include_history));

        Ok(detail)
    }

    pub async fn resolve_dependencies_metadata(
        &self,
        deps: Vec<ModDependency>,
        installed: &[InstalledMod],
    ) -> Vec<ModDependency> {
        let installed_arc: Arc<[InstalledMod]> = Arc::from(installed.to_vec());
        let client = self.clone();

        stream::iter(deps.into_iter().enumerate())
            .map(|(idx, mut dep)| {
                let client = client.clone();
                let installed_ref = Arc::clone(&installed_arc);
                async move {
                    let mut external_only = false;
                    match client
                        .fetch_detail_inner(
                            dep.resource_id,
                            dep.slug.as_deref(),
                            Some(&dep.url),
                            false,
                        )
                        .await
                    {
                        Ok(detail) => {
                            if !detail.summary.title.trim().is_empty() {
                                dep.name = detail.summary.title;
                            }
                            if !detail.summary.slug.trim().is_empty() {
                                dep.slug = Some(detail.summary.slug);
                            }
                            if let Some(ver) = detail.summary.version {
                                dep.latest_version = Some(ver);
                            }
                            dep.url = detail.summary.url;
                            if detail.external_url.is_some()
                                && detail.summary.download_mode != DownloadModeHint::ExternalGitHub
                            {
                                external_only = true;
                            }
                        }
                        Err(err) => {
                            debug!(
                                "Failed to resolve dependency metadata for {}: {err:#}",
                                dep.resource_id
                            );
                        }
                    }

                    dep.status = match find_matching_installed(&dep, &installed_ref) {
                        Some(matched) => {
                            let inst_ver = matched
                                .installed_version
                                .as_deref()
                                .or(matched.version.as_deref());
                            if dep.required_version.is_some()
                                && is_newer_version(inst_ver, dep.required_version.as_deref())
                            {
                                DependencyStatus::VersionMismatch
                            } else {
                                DependencyStatus::Installed
                            }
                        }
                        None if external_only => DependencyStatus::ExternalOnly,
                        None => DependencyStatus::Missing,
                    };
                    (idx, dep)
                }
            })
            .buffer_unordered(MAX_HTML_CONCURRENCY)
            .collect::<Vec<_>>()
            .await
            .into_iter()
            .collect::<std::collections::BTreeMap<_, _>>()
            .into_values()
            .collect()
    }

    pub async fn resolve_download_options(
        &self,
        mod_url: &str,
        resource_id: Option<u32>,
        title_hint: &str,
    ) -> Result<Vec<DownloadOption>> {
        let initial_url = build_download_endpoint(mod_url, resource_id)?;
        if let Some(cached) = self
            .inner
            .download_options_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&initial_url)
        {
            return Ok(cached);
        }

        let cache_key = initial_url.clone();
        let mut current_url = initial_url;

        for _ in 0..MAX_REDIRECT_HOPS {
            let _permit = self
                .inner
                .html_sem
                .acquire()
                .await
                .context("Catalogue HTML semaphore closed")?;

            let resp = self
                .inner
                .no_redirect_http
                .get(&current_url)
                .send()
                .await
                .with_context(|| format!("Failed to reach {current_url}"))?;

            let status = resp.status();

            if status.is_redirection() {
                let raw_location = resp
                    .headers()
                    .get(LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        anyhow!("Redirect response ({status}) missing Location header for {current_url}")
                    })?;

                let target_url = Url::parse(&current_url)
                    .ok()
                    .and_then(|base| base.join(raw_location).ok())
                    .map(|u| u.to_string())
                    .unwrap_or_else(|| raw_location.to_string());

                drop(_permit);

                // Follow internal XenForo redirects (e.g. canonical slug redirects).
                if is_catalogue_host(&target_url) {
                    current_url = target_url;
                    continue;
                }

                let options = self.resolve_external_redirect(&target_url).await?;
                self.inner
                    .download_options_cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(cache_key, options.clone());
                return Ok(options);
            }

            if !status.is_success() {
                bail!("Download endpoint returned HTTP {status} for {current_url}");
            }

            let content_type = resp
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_ascii_lowercase();

            if content_type.contains("text/html") {
                let body = resp
                    .text()
                    .await
                    .with_context(|| format!("Failed to read HTML overlay from {current_url}"))?;
                let options = parse_download_overlay(&body, &current_url);
                if options.is_empty() {
                    bail!("Download page returned HTML without recognizable file links ({current_url})");
                }
                self.inner
                    .download_options_cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(cache_key, options.clone());
                return Ok(options);
            }

            let size_bytes = resp
                .headers()
                .get(CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<u64>().ok());

            let disposition = resp
                .headers()
                .get(CONTENT_DISPOSITION)
                .and_then(|v| v.to_str().ok());

            let filename = disposition
                .and_then(parse_content_disposition_filename)
                .or_else(|| filename_from_url(&current_url))
                .unwrap_or_else(|| format!("{}.zip", sanitize_folder_name(title_hint)));

            let id = resource_id
                .map(|rid| format!("direct-{rid}"))
                .unwrap_or_else(|| format!("direct-{}", short_hash(&current_url)));

            let options = vec![DownloadOption {
                id,
                filename,
                size_bytes,
                url: current_url,
                is_github_asset: false,
            }];
            self.inner
                .download_options_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(cache_key, options.clone());
            return Ok(options);
        }

        bail!("Too many redirects while resolving download for {mod_url}")
    }

    async fn resolve_external_redirect(&self, target_url: &str) -> Result<Vec<DownloadOption>> {
        match classify_github_url(target_url) {
            GitHubTarget::ReleaseApi { api_url, html_url } => {
                self.fetch_github_release_assets(&api_url, &html_url).await
            }
            GitHubTarget::DirectAsset { url, filename } => Ok(vec![DownloadOption {
                id: format!("gh-direct-{}", short_hash(&url)),
                filename,
                size_bytes: None,
                url,
                is_github_asset: true,
            }]),
            GitHubTarget::OtherGitHub => Err(anyhow!(
                "Mod redirects to an unsupported GitHub page ({target_url}). Open it in your browser to download."
            )),
            GitHubTarget::NonGitHub => Err(anyhow!(
                "Mod redirects to an external site ({target_url}). Open it in your browser to download."
            )),
        }
    }

    async fn fetch_github_release_assets(
        &self,
        api_url: &str,
        fallback_html_url: &str,
    ) -> Result<Vec<DownloadOption>> {
        let _permit = self
            .inner
            .github_sem
            .acquire()
            .await
            .context("Catalogue GitHub semaphore closed")?;

        let resp = self
            .inner
            .http
            .get(api_url)
            .header(ACCEPT, "application/vnd.github+json")
            .send()
            .await
            .with_context(|| format!("Failed to query GitHub release API: {api_url}"))?;

        let status = resp.status();
        if status == StatusCode::FORBIDDEN || status == StatusCode::TOO_MANY_REQUESTS {
            let remaining = resp
                .headers()
                .get("x-ratelimit-remaining")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("unknown");
            bail!(
                "GitHub API rate limited (HTTP {status}, remaining={remaining}). Try again later or open {fallback_html_url}."
            );
        }
        if !status.is_success() {
            bail!(
                "GitHub release API returned HTTP {status} for {api_url}. Open {fallback_html_url} in your browser."
            );
        }

        let text = resp
            .text()
            .await
            .context("Failed to read GitHub release response body")?;

        let release: GitHubRelease = if api_url.contains("per_page=1") {
            let list: Vec<GitHubRelease> = serde_json::from_str(&text)
                .context("Failed to parse GitHub releases list JSON")?;
            list.into_iter().next().ok_or_else(|| {
                anyhow!("No published GitHub releases found at {fallback_html_url}")
            })?
        } else {
            serde_json::from_str(&text).context("Failed to parse GitHub release JSON")?
        };

        let options = select_github_assets(&release);
        if options.is_empty() {
            let page_url = release
                .html_url
                .as_deref()
                .unwrap_or(fallback_html_url);
            bail!(
                "GitHub release has no .zip, .lua, or .ini mod assets. Open {page_url} in your browser."
            );
        }

        Ok(options)
    }

    pub async fn fetch_thumbnail(&self, url: &str) -> Result<(u32, u32, Vec<u8>)> {
        let abs_url = absolutize_url(url)
            .ok_or_else(|| anyhow!("Invalid thumbnail URL: {url}"))?;

        let tx = match acquire_singleflight(&self.inner.thumb_inflight, &abs_url) {
            SingleflightRole::Leader(tx) => tx,
            SingleflightRole::Waiter(mut rx) => loop {
                if let Some(res) = rx.borrow().clone() {
                    return res.map(|arc| (*arc).clone()).map_err(|msg| anyhow!("{msg}"));
                }
                if rx.changed().await.is_err() {
                    bail!("Coalesced thumbnail request cancelled for {abs_url}");
                }
            },
        };
        let _guard = InflightGuard {
            map: &self.inner.thumb_inflight,
            key: abs_url.clone(),
            active: true,
        };

        let result = self.fetch_thumbnail_leader(&abs_url).await;
        match result {
            Ok(data) => {
                let shared = Arc::new(data);
                let _ = tx.send(Some(Ok(Arc::clone(&shared))));
                Ok(Arc::try_unwrap(shared).unwrap_or_else(|a| (*a).clone()))
            }
            Err(err) => {
                let _ = tx.send(Some(Err(format!("{err:#}"))));
                Err(err)
            }
        }
    }

    async fn fetch_thumbnail_leader(&self, abs_url: &str) -> Result<(u32, u32, Vec<u8>)> {
        let cache_path = self.thumb_cache_path(abs_url);
        let cache_path_read = cache_path.clone();

        if let Ok(Some(decoded)) = tokio::task::spawn_blocking(move || {
            let bytes = std::fs::read(&cache_path_read).ok()?;
            Some(decode_and_downscale_image(&bytes))
        })
        .await
        {
            match decoded {
                Ok(img) => return Ok(img),
                Err(err) => {
                    warn!(
                        "Removing corrupted cached thumbnail {}: {err:#}",
                        cache_path.display()
                    );
                    let _ = tokio::fs::remove_file(&cache_path).await;
                }
            }
        }

        let bytes = {
            let _permit = self
                .inner
                .thumb_sem
                .acquire()
                .await
                .context("Catalogue thumbnail semaphore closed")?;

            let resp = self
                .inner
                .http
                .get(abs_url)
                .send()
                .await
                .with_context(|| format!("Failed to fetch thumbnail {abs_url}"))?;

            let status = resp.status();
            if !status.is_success() {
                bail!("Thumbnail request returned HTTP {status} for {abs_url}");
            }

            if let Some(len) = resp
                .headers()
                .get(CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<usize>().ok())
            {
                if len > MAX_THUMBNAIL_BYTES {
                    bail!("Thumbnail too large ({len} bytes) for {abs_url}");
                }
            }

            let data = resp
                .bytes()
                .await
                .with_context(|| format!("Failed to read thumbnail bytes from {abs_url}"))?;
            if data.len() > MAX_THUMBNAIL_BYTES {
                bail!("Thumbnail too large ({} bytes) for {abs_url}", data.len());
            }
            data.to_vec()
        };

        // Move `bytes` directly into spawn_blocking (zero clone of 2 MB gallery PNGs).
        let (decoded, bytes_to_cache) =
            tokio::task::spawn_blocking(move || decode_downscale_and_prepare_cache(bytes))
                .await
                .context("Image decode task panicked")?
                .with_context(|| format!("Failed to decode thumbnail image from {abs_url}"))?;

        if !self.inner.thumb_cache_dir.as_os_str().is_empty() {
            let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let tmp_name = format!(
                "{}.{}.{seq}.tmp",
                cache_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("thumb"),
                std::process::id()
            );
            let tmp_path = self.inner.thumb_cache_dir.join(tmp_name);
            let write_ok = match tokio::fs::write(&tmp_path, &bytes_to_cache).await {
                Ok(()) => true,
                Err(_) => {
                    let _ = tokio::fs::create_dir_all(&self.inner.thumb_cache_dir).await;
                    tokio::fs::write(&tmp_path, &bytes_to_cache).await.is_ok()
                }
            };
            if write_ok {
                if let Err(err) = tokio::fs::rename(&tmp_path, &cache_path).await {
                    let _ = tokio::fs::remove_file(&tmp_path).await;
                    debug!("Failed to commit thumbnail {}: {err:#}", cache_path.display());
                }
            } else {
                debug!("Failed to write temp thumbnail {}", tmp_path.display());
            }
        }

        Ok(decoded)
    }

    pub async fn fetch_upstream_game_version(&self) -> Result<String> {
        const UPSTREAM_KEY: &str = "upstream";
        if let Some(cached) = self
            .inner
            .upstream_version_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(UPSTREAM_KEY)
        {
            return Ok(cached);
        }

        let gh_err = match self.fetch_upstream_from_github().await {
            Ok(ver) => {
                self.inner
                    .upstream_version_cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(UPSTREAM_KEY.to_string(), ver.clone());
                return Ok(ver);
            }
            Err(err) => {
                debug!("GitHub latest release check failed, falling back to version.h: {err:#}");
                err
            }
        };

        let header = self
            .get_text(UPSTREAM_VERSION_URL)
            .await
            .with_context(|| format!("Fallback version.h fetch failed after GitHub error: {gh_err:#}"))?;

        let ver = parse_upstream_version_header(&header)
            .ok_or_else(|| anyhow!("Could not parse upstream version from version.h (GitHub error: {gh_err:#})"))?;
        self.inner
            .upstream_version_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(UPSTREAM_KEY.to_string(), ver.clone());
        Ok(ver)
    }

    async fn fetch_upstream_from_github(&self) -> Result<String> {
        let _permit = self
            .inner
            .github_sem
            .acquire()
            .await
            .context("Catalogue GitHub semaphore closed")?;

        let resp = self
            .inner
            .http
            .get(GITHUB_LATEST_RELEASE_API)
            .header(ACCEPT, "application/vnd.github+json")
            .send()
            .await
            .context("Failed to request SM64CoopDX latest release from GitHub")?;

        let status = resp.status();
        if !status.is_success() {
            bail!("GitHub latest release returned HTTP {status}");
        }

        let release: GitHubRelease = resp
            .json()
            .await
            .context("Failed to decode SM64CoopDX GitHub release JSON")?;

        release
            .tag_name
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow!("GitHub release JSON missing tag_name"))
    }

    pub async fn check_for_updates(
        &self,
        installed: &[InstalledMod],
        skipped: &HashMap<u32, String>,
    ) -> (Vec<UpdateCandidate>, Vec<String>) {
        let targets: Vec<InstalledMod> = installed
            .iter()
            .filter(|m| m.resource_id.is_some() && !m.is_builtin)
            .cloned()
            .collect();

        if targets.is_empty() {
            return (Vec::new(), Vec::new());
        }

        // Deduplicate network fetches per resource_id.
        let mut unique_ids: Vec<(u32, Option<String>, Option<String>)> = Vec::new();
        let mut seen_ids = HashSet::new();
        for m in &targets {
            if let Some(rid) = m.resource_id {
                if seen_ids.insert(rid) {
                    unique_ids.push((
                        rid,
                        m.catalogue_slug.clone(),
                        m.catalogue_url.clone(),
                    ));
                }
            }
        }

        let client = self.clone();
        let fetch_results = stream::iter(unique_ids)
            .map(|(rid, slug, url)| {
                let client = client.clone();
                async move {
                    let res = client
                        .fetch_detail_inner(rid, slug.as_deref(), url.as_deref(), false)
                        .await;
                    (rid, res)
                }
            })
            .buffer_unordered(MAX_HTML_CONCURRENCY)
            .collect::<Vec<_>>()
            .await;

        let mut details: HashMap<u32, ModDetail> = HashMap::new();
        let mut errors = Vec::new();
        for (rid, res) in fetch_results {
            match res {
                Ok(detail) => {
                    details.insert(rid, detail);
                }
                Err(err) => {
                    errors.push(format!("Mod #{rid}: {err}"));
                }
            }
        }

        let mut candidates = Vec::new();
        for m in targets {
            let Some(rid) = m.resource_id else {
                continue;
            };
            let Some(detail) = details.get(&rid) else {
                continue;
            };
            let Some(latest_ver) = detail
                .summary
                .version
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };

            let installed_ver = m
                .installed_version
                .as_deref()
                .or(m.version.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty());

            let has_update = is_update_available(
                installed_ver,
                latest_ver,
                m.installed_at,
                detail.summary.updated_ts,
            );

            if !has_update {
                continue;
            }

            let is_skipped = skipped
                .get(&rid)
                .is_some_and(|sv| !versions_differ(Some(sv.as_str()), Some(latest_ver)));

            candidates.push(UpdateCandidate {
                local_key: m.local_key,
                resource_id: rid,
                title: if detail.summary.title.trim().is_empty() {
                    m.display_name
                } else {
                    detail.summary.title.clone()
                },
                installed_version: installed_ver.map(str::to_string),
                latest_version: latest_ver.to_string(),
                updated_ts: detail.summary.updated_ts,
                catalogue_url: detail.summary.url.clone(),
                icon_url: detail.summary.icon_url.clone().or(m.icon_url),
                selected_filename: m.selected_filename,
                skipped: is_skipped,
            });
        }

        (candidates, errors)
    }

    fn thumb_cache_path(&self, url: &str) -> PathBuf {
        let mut hasher = Sha256::new();
        hasher.update(url.as_bytes());
        let hash = hex::encode(hasher.finalize());
        self.inner.thumb_cache_dir.join(format!("{hash}.bin"))
    }

    async fn get_text(&self, url: &str) -> Result<String> {
        let (_, text) = self.get_text_with_url(url).await?;
        Ok(text)
    }

    async fn get_text_with_url(&self, url: &str) -> Result<(Url, String)> {
        let _permit = self
            .inner
            .html_sem
            .acquire()
            .await
            .context("Catalogue HTML semaphore closed")?;

        let resp = self
            .inner
            .http
            .get(url)
            .send()
            .await
            .with_context(|| format!("HTTP GET failed for {url}"))?;

        let final_url = resp.url().clone();
        let status = resp.status();
        if !status.is_success() {
            bail!("HTTP {status} for {url}");
        }

        let body = resp
            .text()
            .await
            .with_context(|| format!("Failed to read response body from {url}"))?;
        Ok((final_url, body))
    }
}

#[derive(Debug, Deserialize)]
struct GitHubRelease {
    tag_name: Option<String>,
    html_url: Option<String>,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

#[derive(Debug, Deserialize)]
struct GitHubAsset {
    id: u64,
    name: String,
    size: u64,
    browser_download_url: String,
}

#[derive(Debug, PartialEq, Eq)]
enum GitHubTarget {
    ReleaseApi { api_url: String, html_url: String },
    DirectAsset { url: String, filename: String },
    OtherGitHub,
    NonGitHub,
}

fn build_listing_url(query: &CatalogueQuery, page: u32) -> Result<String> {
    let has_creator = query
        .creator
        .as_deref()
        .is_some_and(|c| !c.trim().is_empty());

    let base_path = if has_creator {
        format!("{CATALOGUE_BASE_URL}/mods/")
    } else if let Some(cat_id) = query.category_id {
        if let Some(entry) = CATALOGUE_CATEGORIES.iter().find(|e| e.0 == cat_id) {
            format!("{CATALOGUE_BASE_URL}/mods/categories/{}.{}/", entry.1, entry.0)
        } else {
            format!("{CATALOGUE_BASE_URL}/mods/")
        }
    } else {
        format!("{CATALOGUE_BASE_URL}/mods/")
    };

    let mut url = Url::parse(&base_path).context("Invalid catalogue base URL")?;
    {
        let mut qp = url.query_pairs_mut();
        if query.featured_only {
            qp.append_pair("featured", "1");
        }
        if let Some(creator) = query
            .creator
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
        {
            qp.append_pair("creator", creator);
        }
        qp.append_pair("page", &page.to_string());
        qp.append_pair("order", query.sort.query_order());
        qp.append_pair("direction", query.sort.query_direction());
    }
    Ok(url.to_string())
}

fn build_search_url(query: &CatalogueQuery) -> Result<String> {
    let mut url =
        Url::parse(&format!("{CATALOGUE_BASE_URL}/search/search")).context("Invalid search URL")?;
    {
        let mut qp = url.query_pairs_mut();
        qp.append_pair("keywords", query.keywords.trim());
        qp.append_pair("search_type", "resource");
        qp.append_pair("o", "date");
        if let Some(cat_id) = query.category_id {
            qp.append_pair("c[categories][]", &cat_id.to_string());
        }
    }
    Ok(url.to_string())
}

fn set_page_param(url: &Url, page: u32) -> String {
    let mut next = url.clone();
    let existing: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(k, _)| k != "page")
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    {
        let mut qp = next.query_pairs_mut();
        qp.clear();
        qp.append_pair("page", &page.to_string());
        for (k, v) in existing {
            qp.append_pair(&k, &v);
        }
    }
    next.to_string()
}

fn resolve_detail_url(
    resource_id: u32,
    slug_hint: Option<&str>,
    url_hint: Option<&str>,
) -> String {
    if let Some(u) = url_hint.and_then(absolutize_url) {
        if u.contains("/mods/") {
            return ensure_trailing_slash(&u);
        }
    }
    if let Some(slug) = slug_hint.map(str::trim).filter(|s| !s.is_empty()) {
        return format!("{CATALOGUE_BASE_URL}/mods/{slug}.{resource_id}/");
    }
    format!("{CATALOGUE_BASE_URL}/mods/{resource_id}/")
}

fn build_history_url(mod_url: &str) -> Option<String> {
    let abs = absolutize_url(mod_url)?;
    let trimmed = abs.trim_end_matches('/');
    let trimmed = trimmed.strip_suffix("/download").unwrap_or(trimmed);
    Some(format!("{trimmed}/history"))
}

fn build_download_endpoint(mod_url: &str, resource_id: Option<u32>) -> Result<String> {
    if let Some(abs) = absolutize_url(mod_url) {
        let trimmed = abs.trim_end_matches('/');
        if trimmed.ends_with("/download") {
            return Ok(trimmed.to_string());
        }
        return Ok(format!("{trimmed}/download"));
    }
    if let Some(rid) = resource_id {
        return Ok(format!("{CATALOGUE_BASE_URL}/mods/{rid}/download"));
    }
    bail!("Cannot build download URL from empty mod URL and missing resource ID")
}

fn is_catalogue_host(raw_url: &str) -> bool {
    Url::parse(raw_url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.eq_ignore_ascii_case("mods.sm64coopdx.com")))
        .unwrap_or(false)
}

fn base_url() -> &'static Url {
    static BASE: OnceLock<Url> = OnceLock::new();
    BASE.get_or_init(|| Url::parse(CATALOGUE_BASE_URL).expect("valid CATALOGUE_BASE_URL"))
}

fn is_default_library_query(query: &CatalogueQuery, page: u32) -> bool {
    page == 1
        && query.keywords.trim().is_empty()
        && query.category_id.is_none()
        && query.sort == SortOrder::Popular
        && !query.featured_only
        && query.creator.as_deref().is_none_or(|c| c.trim().is_empty())
}

fn has_canonical_slug(url: &str) -> bool {
    extract_mod_slug_and_id(url).is_some_and(|(slug, _)| !slug.is_empty())
}

fn read_swr_json<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn spawn_persist_swr_json<T: Serialize + Send + 'static>(
    dir: PathBuf,
    filename: &'static str,
    value: T,
) {
    tokio::spawn(async move {
        let Ok(bytes) = tokio::task::spawn_blocking(move || serde_json::to_vec(&value)).await else {
            return;
        };
        let Ok(bytes) = bytes else {
            return;
        };
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp_path = dir.join(format!("{filename}.{}.{seq}.tmp", std::process::id()));
        let final_path = dir.join(filename);
        let write_ok = match tokio::fs::write(&tmp_path, &bytes).await {
            Ok(()) => true,
            Err(_) => {
                let _ = tokio::fs::create_dir_all(&dir).await;
                tokio::fs::write(&tmp_path, &bytes).await.is_ok()
            }
        };
        if write_ok {
            if let Err(err) = tokio::fs::rename(&tmp_path, &final_path).await {
                let _ = tokio::fs::remove_file(&tmp_path).await;
                debug!("Failed to persist SWR cache {}: {err:#}", final_path.display());
            }
        }
    });
}

fn absolutize_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with("data:") {
        return None;
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return Url::parse(trimmed).ok().map(|u| u.to_string());
    }
    base_url().join(trimmed).ok().map(|u| u.to_string())
}

fn ensure_trailing_slash(url: &str) -> String {
    if url.ends_with('/') {
        url.to_string()
    } else {
        format!("{url}/")
    }
}

fn short_hash(s: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(s.as_bytes());
    hex::encode(&hasher.finalize()[..6])
}

fn extract_mod_slug_and_id(href: &str) -> Option<(String, u32)> {
    let path_owned;
    let path = if href.starts_with('/') {
        href.split(['?', '#']).next().unwrap_or(href)
    } else if href.starts_with("http://") || href.starts_with("https://") {
        path_owned = Url::parse(href).ok()?.path().to_string();
        path_owned.as_str()
    } else {
        path_owned = base_url().join(href).ok()?.path().to_string();
        path_owned.as_str()
    };

    let rest = path.strip_prefix("/mods/")?;
    let segment = rest.split('/').next()?;
    if segment.is_empty()
        || matches!(
            segment,
            "categories" | "featured" | "authors" | "filters" | "latest-reviews" | "add"
        )
    {
        return None;
    }
    if let Some((slug, id_str)) = segment.rsplit_once('.') {
        let id = id_str.parse::<u32>().ok()?;
        return Some((slug.to_string(), id));
    }
    let id = segment.parse::<u32>().ok()?;
    Some((String::new(), id))
}

fn extract_category_id_from_href(href: &str) -> Option<u32> {
    let path = Url::parse(href)
        .map(|u| u.path().to_string())
        .unwrap_or_else(|_| href.to_string());
    let rest = path.strip_prefix("/mods/categories/")?;
    let segment = rest.split('/').next()?;
    let (_, id_str) = segment.rsplit_once('.')?;
    id_str.parse::<u32>().ok()
}

fn extract_id_from_class(classes: &str, prefix: &str) -> Option<u32> {
    classes
        .split_whitespace()
        .find_map(|c| c.strip_prefix(prefix)?.parse::<u32>().ok())
}

fn parse_comma_int(s: &str) -> Option<u64> {
    let digits: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse::<u64>().ok()
    }
}

fn parse_rating_stars(title_attr: Option<&str>, count: Option<u32>) -> Option<f32> {
    if count == Some(0) {
        return None;
    }
    let raw = title_attr?.trim();
    if raw.to_ascii_lowercase().starts_with("0.00 star") {
        return None;
    }
    let num_token = raw.split_whitespace().next()?;
    let val = num_token.parse::<f32>().ok()?;
    if val <= 0.0 {
        None
    } else {
        Some(val)
    }
}

fn parse_rating_count(text: &str) -> Option<u32> {
    parse_comma_int(text).and_then(|v| u32::try_from(v).ok())
}

struct PageNavSelectors {
    nav: Selector,
    jump: Selector,
}

fn page_nav_selectors() -> &'static PageNavSelectors {
    static SEL: OnceLock<PageNavSelectors> = OnceLock::new();
    SEL.get_or_init(|| PageNavSelectors {
        nav: Selector::parse(".pageNav-main .pageNav-page a").unwrap(),
        jump: Selector::parse("input.js-pageJumpPage[max]").unwrap(),
    })
}

fn parse_total_pages(doc: &Html) -> u32 {
    let sel = page_nav_selectors();

    let mut max_page = 1u32;
    for el in doc.select(&sel.nav) {
        let text = el.text().collect::<String>();
        if let Ok(n) = text.trim().parse::<u32>() {
            max_page = max_page.max(n);
        }
    }
    for el in doc.select(&sel.jump) {
        if let Some(m) = el.value().attr("max").and_then(|v| v.trim().parse::<u32>().ok()) {
            max_page = max_page.max(m);
        }
    }
    max_page
}

struct ListingSelectors {
    card: Selector,
    title: Selector,
    title_fallback: Selector,
    version: Selector,
    author: Selector,
    tagline: Selector,
    cat: Selector,
    created: Selector,
    updated: Selector,
    any_time: Selector,
    downloads: Selector,
    rating: Selector,
    rating_count: Selector,
    icon: Selector,
}

fn listing_selectors() -> &'static ListingSelectors {
    static SEL: OnceLock<ListingSelectors> = OnceLock::new();
    SEL.get_or_init(|| ListingSelectors {
        card: Selector::parse("div.structItem.structItem--resource").unwrap(),
        title: Selector::parse("div.structItem-title a[data-tp-primary=\"on\"]").unwrap(),
        title_fallback: Selector::parse("div.structItem-title a[href*=\"/mods/\"]").unwrap(),
        version: Selector::parse("div.structItem-title span.u-muted").unwrap(),
        author: Selector::parse("a.username").unwrap(),
        tagline: Selector::parse("div.structItem-resourceTagLine").unwrap(),
        cat: Selector::parse("a[href*=\"/mods/categories/\"]").unwrap(),
        created: Selector::parse("li.structItem-startDate time.u-dt").unwrap(),
        updated: Selector::parse(".structItem-metaItem--lastUpdate time.u-dt").unwrap(),
        any_time: Selector::parse("time.u-dt").unwrap(),
        downloads: Selector::parse(".structItem-metaItem--downloads dd").unwrap(),
        rating: Selector::parse("span.ratingStars").unwrap(),
        rating_count: Selector::parse("span.ratingStarsRow-text").unwrap(),
        icon: Selector::parse(".structItem-iconContainer img").unwrap(),
    })
}

fn parse_listing_page(html: &str, page: u32, featured_page: bool) -> CataloguePage {
    let doc = Html::parse_document(html);
    let sel = listing_selectors();

    let mut items = Vec::new();
    for card in doc.select(&sel.card) {
        let title_link = card
            .select(&sel.title)
            .next()
            .or_else(|| card.select(&sel.title_fallback).next());

        let Some(link) = title_link else {
            continue;
        };
        let Some(href) = link.value().attr("href") else {
            continue;
        };
        let Some((slug, href_id)) = extract_mod_slug_and_id(href) else {
            continue;
        };

        let class_attr = card.value().attr("class").unwrap_or("");
        let id = extract_id_from_class(class_attr, "js-resourceListItem-").unwrap_or(href_id);
        let url = absolutize_url(href)
            .unwrap_or_else(|| format!("{CATALOGUE_BASE_URL}/mods/{slug}.{id}/"));

        let title = normalize_inline_ws(&link.text().collect::<String>());
        let version = card
            .select(&sel.version)
            .next()
            .map(|el| normalize_inline_ws(&el.text().collect::<String>()))
            .filter(|s| !s.is_empty());

        let author_el = card.select(&sel.author).next();
        let author = card
            .value()
            .attr("data-author")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                author_el
                    .as_ref()
                    .map(|el| normalize_inline_ws(&el.text().collect::<String>()))
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| "Unknown".to_string());

        let author_id = author_el.as_ref().and_then(|el| {
            el.value()
                .attr("data-user-id")
                .and_then(|s| s.parse::<u32>().ok())
                .filter(|&v| v > 0)
        });

        let tagline = card
            .select(&sel.tagline)
            .next()
            .map(|el| normalize_inline_ws(&el.text().collect::<String>()))
            .unwrap_or_default();

        let (category_id, category_name_val) = card
            .select(&sel.cat)
            .next()
            .map(|el| {
                let cid = el.value().attr("href").and_then(extract_category_id_from_href);
                let cname = normalize_inline_ws(&el.text().collect::<String>());
                let cname_opt = if cname.is_empty() {
                    cid.and_then(category_name).map(str::to_string)
                } else {
                    Some(cname)
                };
                (cid, cname_opt)
            })
            .unwrap_or((None, None));

        let created_ts = card
            .select(&sel.created)
            .next()
            .or_else(|| card.select(&sel.any_time).next())
            .and_then(|el| el.value().attr("data-timestamp")?.parse::<i64>().ok());

        let updated_ts = card
            .select(&sel.updated)
            .next()
            .and_then(|el| el.value().attr("data-timestamp")?.parse::<i64>().ok())
            .or(created_ts);

        let downloads = card
            .select(&sel.downloads)
            .next()
            .and_then(|el| parse_comma_int(&el.text().collect::<String>()));

        let rating_count = card
            .select(&sel.rating_count)
            .next()
            .and_then(|el| parse_rating_count(&el.text().collect::<String>()));

        let rating = card.select(&sel.rating).next().and_then(|el| {
            parse_rating_stars(el.value().attr("title"), rating_count)
        });

        let icon_url = card
            .select(&sel.icon)
            .find_map(|img| {
                let src = img.value().attr("src")?;
                if src.contains("/data/resource_icons/") {
                    absolutize_url(src)
                } else {
                    None
                }
            })
            .or_else(|| {
                card.select(&sel.icon)
                    .next()
                    .and_then(|img| img.value().attr("src"))
                    .filter(|src| !src.contains("/data/avatars/"))
                    .and_then(absolutize_url)
            });

        items.push(ModSummary {
            id,
            slug,
            title,
            version,
            author,
            author_id,
            tagline,
            category_id,
            category_name: category_name_val,
            url,
            icon_url,
            created_ts,
            updated_ts,
            downloads,
            rating,
            rating_count,
            featured: featured_page || class_attr.contains("is-featured"),
            download_mode: DownloadModeHint::Unknown,
        });
    }

    let total_pages = parse_total_pages(&doc);
    CataloguePage {
        items,
        page,
        total_pages,
        total_items: None,
        is_search: false,
    }
}

struct SearchSelectors {
    row: Selector,
    title: Selector,
    version: Selector,
    snippet: Selector,
    author: Selector,
    time: Selector,
    cat: Selector,
    figure_img: Selector,
}

fn search_selectors() -> &'static SearchSelectors {
    static SEL: OnceLock<SearchSelectors> = OnceLock::new();
    SEL.get_or_init(|| SearchSelectors {
        row: Selector::parse(".contentRow-main").unwrap(),
        title: Selector::parse("h3.contentRow-title a").unwrap(),
        version: Selector::parse("h3.contentRow-title span.u-muted").unwrap(),
        snippet: Selector::parse(".contentRow-snippet").unwrap(),
        author: Selector::parse("a.username, span.username").unwrap(),
        time: Selector::parse("time.u-dt").unwrap(),
        cat: Selector::parse("a[href*=\"/mods/categories/\"]").unwrap(),
        figure_img: Selector::parse(".contentRow-figure img").unwrap(),
    })
}

fn parse_search_page(html: &str, page: u32) -> CataloguePage {
    let doc = Html::parse_document(html);
    let sel = search_selectors();
    let mut seen_ids = HashSet::new();
    let mut items = Vec::new();

    for row in doc.select(&sel.row) {
        let Some(link) = row.select(&sel.title).next() else {
            continue;
        };
        let Some(href) = link.value().attr("href") else {
            continue;
        };
        let Some((slug, id)) = extract_mod_slug_and_id(href) else {
            continue;
        };
        if !seen_ids.insert(id) {
            continue;
        }

        let url = absolutize_url(href)
            .unwrap_or_else(|| format!("{CATALOGUE_BASE_URL}/mods/{slug}.{id}/"));
        let title = normalize_inline_ws(&link.text().collect::<String>());
        let version = row
            .select(&sel.version)
            .next()
            .map(|el| normalize_inline_ws(&el.text().collect::<String>()))
            .filter(|s| !s.is_empty());

        let tagline = row
            .select(&sel.snippet)
            .next()
            .map(|el| normalize_inline_ws(&el.text().collect::<String>()))
            .unwrap_or_default();

        let author_el = row.select(&sel.author).next();
        let author = author_el
            .as_ref()
            .map(|el| normalize_inline_ws(&el.text().collect::<String>()))
            .filter(|s| !s.is_empty())
            .or_else(|| {
                row.ancestors()
                    .filter_map(ElementRef::wrap)
                    .find_map(|a| a.value().attr("data-author").map(str::to_string))
            })
            .unwrap_or_else(|| "Unknown".to_string());

        let author_id = author_el.as_ref().and_then(|el| {
            el.value()
                .attr("data-user-id")
                .and_then(|s| s.parse::<u32>().ok())
                .filter(|&v| v > 0)
        });

        let ts = row
            .select(&sel.time)
            .next()
            .and_then(|el| el.value().attr("data-timestamp")?.parse::<i64>().ok());

        let (category_id, category_name_val) = row
            .select(&sel.cat)
            .next()
            .map(|el| {
                let cid = el.value().attr("href").and_then(extract_category_id_from_href);
                let cname = normalize_inline_ws(&el.text().collect::<String>());
                let cname_opt = if cname.is_empty() {
                    cid.and_then(category_name).map(str::to_string)
                } else {
                    Some(cname)
                };
                (cid, cname_opt)
            })
            .unwrap_or((None, None));

        // Search rows show author avatar instead of mod icon; check parent figure for a real
        // resource icon first, otherwise fall back to XenForo's deterministic resource_icons path.
        let icon_url = row
            .parent()
            .and_then(ElementRef::wrap)
            .and_then(|container| {
                container.select(&sel.figure_img).find_map(|img| {
                    let src = img.value().attr("src")?;
                    if src.contains("/data/resource_icons/") {
                        absolutize_url(src)
                    } else {
                        None
                    }
                })
            })
            .or_else(|| {
                Some(format!(
                    "{CATALOGUE_BASE_URL}/data/resource_icons/{}/{id}.jpg",
                    id / 1000
                ))
            });

        items.push(ModSummary {
            id,
            slug,
            title,
            version,
            author,
            author_id,
            tagline,
            category_id,
            category_name: category_name_val,
            url,
            icon_url,
            created_ts: ts,
            updated_ts: ts,
            downloads: None,
            rating: None,
            rating_count: None,
            featured: false,
            download_mode: DownloadModeHint::Unknown,
        });
    }

    let total_pages = parse_total_pages(&doc);
    CataloguePage {
        items,
        page,
        total_pages,
        total_items: None,
        is_search: true,
    }
}

fn sort_search_items(items: &mut [ModSummary], sort: SortOrder) {
    match sort {
        SortOrder::Name => {
            items.sort_by_key(|a| a.title.to_ascii_lowercase());
        }
        SortOrder::Newest => {
            if items.iter().any(|i| i.created_ts.or(i.updated_ts).is_some()) {
                items.sort_by(|a, b| {
                    b.created_ts
                        .or(b.updated_ts)
                        .cmp(&a.created_ts.or(a.updated_ts))
                });
            }
        }
        SortOrder::LastUpdated => {
            if items.iter().any(|i| i.updated_ts.or(i.created_ts).is_some()) {
                items.sort_by(|a, b| {
                    b.updated_ts
                        .or(b.created_ts)
                        .cmp(&a.updated_ts.or(a.created_ts))
                });
            }
        }
        // XenForo search rows omit download counts and ratings; preserve server date order
        // rather than implying a popularity or rating ranking that we do not have.
        SortOrder::Popular | SortOrder::Rating => {}
    }
}

struct DetailSelectors {
    h1: Selector,
    muted: Selector,
    header_icon: Selector,
    label: Selector,
    pair: Selector,
    dt: Selector,
    dd: Selector,
    time: Selector,
    desc_author: Selector,
    desc_time: Selector,
    rating_group: Selector,
    rating_stars: Selector,
    rating_text: Selector,
    breadcrumb: Selector,
    tag: Selector,
    dl_btn: Selector,
    body: Selector,
    img: Selector,
    link: Selector,
}

fn detail_selectors() -> &'static DetailSelectors {
    static SEL: OnceLock<DetailSelectors> = OnceLock::new();
    SEL.get_or_init(|| DetailSelectors {
        h1: Selector::parse("h1.p-title-value").unwrap(),
        muted: Selector::parse("span.u-muted").unwrap(),
        header_icon: Selector::parse(".p-body-header img, .resourceBody-main img").unwrap(),
        label: Selector::parse("span.label.label--accent").unwrap(),
        pair: Selector::parse(".resourceSidebarGroup dl.pairs").unwrap(),
        dt: Selector::parse("dt").unwrap(),
        dd: Selector::parse("dd").unwrap(),
        time: Selector::parse("time.u-dt").unwrap(),
        desc_author: Selector::parse(
            ".p-description a.username, .p-description span.username, .resourceSidebarGroup .username",
        )
        .unwrap(),
        desc_time: Selector::parse(".p-description time.u-dt").unwrap(),
        rating_group: Selector::parse(".resourceSidebarGroup--rating").unwrap(),
        rating_stars: Selector::parse("span.ratingStars").unwrap(),
        rating_text: Selector::parse("span.ratingStarsRow-text").unwrap(),
        breadcrumb: Selector::parse("ul.p-breadcrumbs a[href*=\"/mods/categories/\"]").unwrap(),
        tag: Selector::parse("span.js-tagList a.tagItem, a.tagItem").unwrap(),
        dl_btn: Selector::parse(
            ".p-title-pageAction a.button--icon--download, .p-title-pageAction a.button--icon--redirect, a.button--icon--download, a.button--icon--redirect",
        )
        .unwrap(),
        body: Selector::parse(".resourceBody-main .bbWrapper").unwrap(),
        img: Selector::parse("img").unwrap(),
        link: Selector::parse("a[href]").unwrap(),
    })
}

fn parse_detail_page(html: &str, resource_id: u32, page_url: &str) -> Result<ModDetail> {
    let doc = Html::parse_document(html);
    let sel = detail_selectors();

    let (slug, id) = extract_mod_slug_and_id(page_url).unwrap_or((String::new(), resource_id));
    let canonical_url = if slug.is_empty() {
        ensure_trailing_slash(page_url)
    } else {
        format!("{CATALOGUE_BASE_URL}/mods/{slug}.{id}/")
    };

    let (title, version) = if let Some(h1) = doc.select(&sel.h1).next() {
        let ver = h1
            .select(&sel.muted)
            .next()
            .map(|el| normalize_inline_ws(&el.text().collect::<String>()))
            .filter(|s| !s.is_empty());

        let mut raw_title = String::new();
        for child in h1.children() {
            if let Some(el) = ElementRef::wrap(child) {
                let skip_child = el.value().attr("class").is_some_and(|c| {
                    c.split_whitespace()
                        .any(|t| t == "u-muted" || t == "label" || t.starts_with("label--"))
                });
                if skip_child {
                    continue;
                }
                raw_title.push_str(&el.text().collect::<String>());
            } else if let Node::Text(t) = child.value() {
                raw_title.push_str(t);
            }
        }
        (normalize_inline_ws(&raw_title), ver)
    } else {
        (format!("Mod #{id}"), None)
    };

    let icon_url = doc.select(&sel.header_icon).find_map(|img| {
        let src = img.value().attr("src")?;
        if src.contains("/data/resource_icons/") {
            absolutize_url(src)
        } else {
            None
        }
    });

    let featured = doc
        .select(&sel.label)
        .any(|el| el.text().collect::<String>().to_ascii_lowercase().contains("featured"));

    let mut author: Option<String> = None;
    let mut downloads: Option<u64> = None;
    let mut views: Option<u64> = None;
    let mut created_ts: Option<i64> = None;
    let mut updated_ts: Option<i64> = None;

    for pair in doc.select(&sel.pair) {
        let Some(dt) = pair.select(&sel.dt).next() else {
            continue;
        };
        let Some(dd) = pair.select(&sel.dd).next() else {
            continue;
        };
        let label = normalize_inline_ws(&dt.text().collect::<String>()).to_ascii_lowercase();
        let val_text = normalize_inline_ws(&dd.text().collect::<String>());
        match label.as_str() {
            "author" if !val_text.is_empty() => author = Some(val_text),
            "downloads" => downloads = parse_comma_int(&val_text),
            "views" => views = parse_comma_int(&val_text),
            "first release" => {
                created_ts = dd
                    .select(&sel.time)
                    .next()
                    .and_then(|t| t.value().attr("data-timestamp")?.parse::<i64>().ok());
            }
            "last update" => {
                updated_ts = dd
                    .select(&sel.time)
                    .next()
                    .and_then(|t| t.value().attr("data-timestamp")?.parse::<i64>().ok());
            }
            _ => {}
        }
    }

    let author_el = doc.select(&sel.desc_author).next();
    let author = author
        .or_else(|| {
            author_el
                .as_ref()
                .map(|el| normalize_inline_ws(&el.text().collect::<String>()))
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "Unknown".to_string());

    let author_id = author_el.as_ref().and_then(|el| {
        el.value()
            .attr("data-user-id")
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|&v| v > 0)
    });

    if created_ts.is_none() {
        created_ts = doc
            .select(&sel.desc_time)
            .next()
            .and_then(|t| t.value().attr("data-timestamp")?.parse::<i64>().ok());
    }
    if updated_ts.is_none() {
        updated_ts = created_ts;
    }

    let (rating, rating_count) = doc
        .select(&sel.rating_group)
        .next()
        .map(|grp| {
            let cnt = grp
                .select(&sel.rating_text)
                .next()
                .and_then(|el| parse_rating_count(&el.text().collect::<String>()));
            let stars = grp
                .select(&sel.rating_stars)
                .next()
                .and_then(|el| parse_rating_stars(el.value().attr("title"), cnt));
            (stars, cnt)
        })
        .unwrap_or((None, None));

    let (category_id, category_name_val) = doc
        .select(&sel.breadcrumb)
        .next_back()
        .map(|el| {
            let cid = el.value().attr("href").and_then(extract_category_id_from_href);
            let cname = normalize_inline_ws(&el.text().collect::<String>());
            let cname_opt = if cname.is_empty() {
                cid.and_then(category_name).map(str::to_string)
            } else {
                Some(cname)
            };
            (cid, cname_opt)
        })
        .unwrap_or((None, None));

    let mut seen_tags = HashSet::new();
    let mut tags = Vec::new();
    for el in doc.select(&sel.tag) {
        let t = normalize_inline_ws(&el.text().collect::<String>());
        if !t.is_empty() && seen_tags.insert(t.to_ascii_lowercase()) {
            tags.push(t);
        }
    }

    let mut download_mode = DownloadModeHint::Unknown;
    let mut external_url: Option<String> = None;

    if let Some(btn) = doc.select(&sel.dl_btn).next() {
        let cls = btn.value().attr("class").unwrap_or("");
        let is_overlay = btn.value().attr("data-xf-click") == Some("overlay");
        let href = btn.value().attr("href").and_then(absolutize_url);
        let tooltip = btn
            .value()
            .attr("title")
            .unwrap_or("")
            .to_ascii_lowercase();

        if cls.contains("button--icon--redirect") {
            external_url = href;
            if tooltip.contains("github.com") {
                download_mode = DownloadModeHint::ExternalGitHub;
            }
        } else if cls.contains("button--icon--download") {
            download_mode = if is_overlay {
                DownloadModeHint::MultiFile
            } else {
                DownloadModeHint::Direct
            };
        }
    }

    let (description_html, description_text, gallery_urls, dependencies) =
        if let Some(body) = doc.select(&sel.body).next() {
            let desc_html = body.inner_html();
            let desc_text = html_element_to_plain_text(body);
            let gallery = extract_gallery_urls(body);
            let deps = extract_dependencies(id, category_id, body);
            (desc_html, desc_text, gallery, deps)
        } else {
            (
                String::new(),
                String::new(),
                Vec::new(),
                extract_category_dependencies(id, category_id),
            )
        };

    let incompatible_hints = extract_incompatible_hints(&description_text);

    Ok(ModDetail {
        summary: ModSummary {
            id,
            slug,
            title,
            version,
            author,
            author_id,
            tagline: description_text
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or("")
                .chars()
                .take(180)
                .collect(),
            category_id,
            category_name: category_name_val,
            url: canonical_url,
            icon_url,
            created_ts,
            updated_ts,
            downloads,
            rating,
            rating_count,
            featured,
            download_mode,
        },
        description_html,
        description_text,
        views,
        tags,
        gallery_urls,
        dependencies,
        download_options: Vec::new(),
        external_url,
        version_history: Vec::new(),
        incompatible_hints,
    })
}

fn extract_gallery_urls(body: ElementRef<'_>) -> Vec<String> {
    let mut attachments = Vec::new();
    let mut others = Vec::new();
    let mut seen = HashSet::new();

    for img in body.select(&detail_selectors().img) {
        // Skip <noscript> duplicates only if already seen (handled by `seen`).
        let cls = img.value().attr("class").unwrap_or("").to_ascii_lowercase();
        if cls.contains("smilie") || cls.contains("emoji") || cls.contains("avatar") {
            continue;
        }
        if let Some(w) = img
            .value()
            .attr("width")
            .and_then(|s| s.trim().parse::<u32>().ok())
        {
            if w > 0 && w <= 48 {
                continue;
            }
        }
        if let Some(h) = img
            .value()
            .attr("height")
            .and_then(|s| s.trim().parse::<u32>().ok())
        {
            if h > 0 && h <= 48 {
                continue;
            }
        }

        let raw = img
            .value()
            .attr("data-src")
            .filter(|s| !s.trim().is_empty() && !s.trim().starts_with("data:"))
            .or_else(|| {
                img.value()
                    .attr("src")
                    .filter(|s| !s.trim().is_empty() && !s.trim().starts_with("data:"))
            });
        let Some(raw_url) = raw else {
            continue;
        };
        if raw_url.contains("/styles/") && (raw_url.contains("smilie") || raw_url.contains("emoji"))
        {
            continue;
        }
        let Some(abs) = absolutize_url(raw_url) else {
            continue;
        };
        if !seen.insert(abs.clone()) {
            continue;
        }

        if abs.contains("/attachments/") && !abs.contains("/data/attachments/") {
            attachments.push(abs);
        } else {
            others.push(abs);
        }
    }

    attachments.extend(others);
    attachments.truncate(MAX_GALLERY_IMAGES);
    attachments
}

fn extract_category_dependencies(mod_id: u32, category_id: Option<u32>) -> Vec<ModDependency> {
    let mut deps = Vec::new();
    match category_id {
        Some(14 | 15) if mod_id != 149 => {
            deps.push(ModDependency {
                resource_id: 149,
                slug: Some("character-select".to_string()),
                name: "Character Select".to_string(),
                required_version: None,
                latest_version: None,
                reason: DependencyReason::Category,
                url: format!("{CATALOGUE_BASE_URL}/mods/character-select.149/"),
                status: DependencyStatus::Missing,
            });
        }
        Some(20) if mod_id != 209 => {
            deps.push(ModDependency {
                resource_id: 209,
                slug: Some("widdlepets".to_string()),
                name: "WiddlePets".to_string(),
                required_version: None,
                latest_version: None,
                reason: DependencyReason::Category,
                url: format!("{CATALOGUE_BASE_URL}/mods/widdlepets.209/"),
                status: DependencyStatus::Missing,
            });
        }
        _ => {}
    }
    deps
}

fn extract_dependencies(
    mod_id: u32,
    category_id: Option<u32>,
    body: ElementRef<'_>,
) -> Vec<ModDependency> {
    let mut deps = extract_category_dependencies(mod_id, category_id);
    let mut seen: HashSet<u32> = deps.iter().map(|d| d.resource_id).collect();

    for link in body.select(&detail_selectors().link) {
        let Some(href) = link.value().attr("href") else {
            continue;
        };
        let Some((slug, dep_id)) = extract_mod_slug_and_id(href) else {
            continue;
        };
        if dep_id == mod_id || seen.contains(&dep_id) {
            continue;
        }

        let known = KNOWN_LIBRARIES.iter().find(|k| k.0 == dep_id);
        let reason = if known.is_some() {
            DependencyReason::KnownLibrary
        } else if surrounding_text_mentions_dependency(link) {
            DependencyReason::DescriptionLink
        } else {
            continue;
        };

        let link_text = normalize_inline_ws(&link.text().collect::<String>());
        let name = if let Some((_, _, known_name)) = known {
            (*known_name).to_string()
        } else if !link_text.is_empty() && !link_text.starts_with("http") {
            link_text
        } else if !slug.is_empty() {
            slug.replace('-', " ")
        } else {
            format!("Mod #{dep_id}")
        };

        let url = if !slug.is_empty() {
            format!("{CATALOGUE_BASE_URL}/mods/{slug}.{dep_id}/")
        } else {
            absolutize_url(href)
                .unwrap_or_else(|| format!("{CATALOGUE_BASE_URL}/mods/{dep_id}/"))
        };

        seen.insert(dep_id);
        deps.push(ModDependency {
            resource_id: dep_id,
            slug: if slug.is_empty() {
                known.map(|k| k.1.to_string())
            } else {
                Some(slug)
            },
            name,
            required_version: None,
            latest_version: None,
            reason,
            url,
            status: DependencyStatus::Missing,
        });
    }

    deps
}

fn surrounding_text_mentions_dependency(link: ElementRef<'_>) -> bool {
    // Walk up to the nearest block-level container, then extract only the line containing `link`.
    let container = link
        .ancestors()
        .filter_map(ElementRef::wrap)
        .find(|el| {
            matches!(
                el.value().name(),
                "p" | "li" | "div" | "blockquote" | "td" | "th" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
            )
        })
        .unwrap_or(link);

    let mut line_before = String::new();
    let mut line_after = String::new();
    let mut found_link = false;

    fn collect_around(
        el: ElementRef<'_>,
        target: ElementRef<'_>,
        found: &mut bool,
        before: &mut String,
        after: &mut String,
    ) {
        if el.id() == target.id() {
            *found = true;
            return;
        }
        for child in el.children() {
            if let Some(child_el) = ElementRef::wrap(child) {
                let tag = child_el.value().name();
                if matches!(tag, "script" | "style" | "noscript") {
                    continue;
                }
                if tag == "br" {
                    if *found {
                        after.push('\n');
                    } else {
                        before.push('\n');
                    }
                    continue;
                }
                collect_around(child_el, target, found, before, after);
            } else if let Node::Text(t) = child.value() {
                if *found {
                    after.push_str(t);
                } else {
                    before.push_str(t);
                }
            }
        }
    }

    collect_around(container, link, &mut found_link, &mut line_before, &mut line_after);

    let before_seg = line_before.rsplit('\n').next().unwrap_or(&line_before);
    let after_seg = line_after.split('\n').next().unwrap_or(&line_after);
    let combined = format!("{before_seg} {after_seg}").to_ascii_lowercase();
    DEP_KEYWORDS.iter().any(|kw| combined.contains(kw))
}

struct HistorySelectors {
    row: Selector,
    cell: Selector,
    time: Selector,
    link: Selector,
}

fn history_selectors() -> &'static HistorySelectors {
    static SEL: OnceLock<HistorySelectors> = OnceLock::new();
    SEL.get_or_init(|| HistorySelectors {
        row: Selector::parse("tr.dataList-row").unwrap(),
        cell: Selector::parse("td.dataList-cell").unwrap(),
        time: Selector::parse("time.u-dt").unwrap(),
        link: Selector::parse("a[href]").unwrap(),
    })
}

fn parse_history_page(html: &str) -> Vec<ModVersionEntry> {
    let doc = Html::parse_document(html);
    let sel = history_selectors();

    let mut entries = Vec::new();
    for row in doc.select(&sel.row) {
        let cls = row.value().attr("class").unwrap_or("");
        if cls.contains("dataList-row--header") {
            continue;
        }
        let cells: Vec<_> = row.select(&sel.cell).collect();
        if cells.is_empty() {
            continue;
        }
        let version = normalize_inline_ws(&cells[0].text().collect::<String>());
        if version.is_empty() {
            continue;
        }
        let released_ts = cells.get(1).and_then(|c| {
            c.select(&sel.time)
                .next()
                .and_then(|t| t.value().attr("data-timestamp")?.parse::<i64>().ok())
        });
        let downloads = cells
            .get(2)
            .and_then(|c| parse_comma_int(&c.text().collect::<String>()));
        let download_url = cells
            .last()
            .and_then(|c| c.select(&sel.link).next())
            .and_then(|a| a.value().attr("href"))
            .and_then(absolutize_url);

        entries.push(ModVersionEntry {
            version,
            released_ts,
            downloads,
            download_url,
        });
    }

    entries
}

struct OverlaySelectors {
    row: Selector,
    title: Selector,
    minor: Selector,
    link: Selector,
}

fn overlay_selectors() -> &'static OverlaySelectors {
    static SEL: OnceLock<OverlaySelectors> = OnceLock::new();
    SEL.get_or_init(|| OverlaySelectors {
        row: Selector::parse(".contentRow-main").unwrap(),
        title: Selector::parse("h3.contentRow-title").unwrap(),
        minor: Selector::parse(".contentRow-minor").unwrap(),
        link: Selector::parse("a[href*=\"download\"]").unwrap(),
    })
}

fn parse_download_overlay(html: &str, base_url: &str) -> Vec<DownloadOption> {
    let doc = Html::parse_document(html);
    let sel = overlay_selectors();
    let base = Url::parse(base_url).ok();

    let mut options = Vec::new();
    let mut seen_urls = HashSet::new();

    for row in doc.select(&sel.row) {
        let Some(link) = row.select(&sel.link).next() else {
            continue;
        };
        let Some(raw_href) = link.value().attr("href") else {
            continue;
        };
        if !raw_href.contains("file=") && !raw_href.contains("/version/") {
            continue;
        }
        let abs_url = base
            .as_ref()
            .and_then(|b| b.join(raw_href).ok())
            .map(|u| u.to_string())
            .or_else(|| absolutize_url(raw_href));
        let Some(url) = abs_url else {
            continue;
        };
        if !seen_urls.insert(url.clone()) {
            continue;
        }

        let filename = row
            .select(&sel.title)
            .next()
            .map(|el| normalize_inline_ws(&el.text().collect::<String>()))
            .filter(|s| !s.is_empty())
            .or_else(|| filename_from_url(&url))
            .unwrap_or_else(|| "mod.zip".to_string());

        let size_bytes = row
            .select(&sel.minor)
            .next()
            .and_then(|el| parse_human_size(&el.text().collect::<String>()));

        let id = Url::parse(&url)
            .ok()
            .and_then(|u| {
                u.query_pairs()
                    .find(|(k, _)| k == "file")
                    .map(|(_, v)| format!("file-{v}"))
            })
            .unwrap_or_else(|| format!("overlay-{}", short_hash(&url)));

        options.push(DownloadOption {
            id,
            filename,
            size_bytes,
            url,
            is_github_asset: false,
        });
    }

    options
}

fn classify_github_url(raw_url: &str) -> GitHubTarget {
    let Ok(url) = Url::parse(raw_url) else {
        return GitHubTarget::NonGitHub;
    };
    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
    let segments: Vec<&str> = url
        .path_segments()
        .map(|s| s.filter(|p| !p.is_empty()).collect())
        .unwrap_or_default();

    if host == "raw.githubusercontent.com" {
        let filename = segments
            .last()
            .map(|s| percent_decode_lossy(s))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "download.zip".to_string());
        return GitHubTarget::DirectAsset {
            url: raw_url.to_string(),
            filename,
        };
    }

    if host != "github.com" && host != "www.github.com" {
        return GitHubTarget::NonGitHub;
    }

    if segments.len() < 2 {
        return GitHubTarget::OtherGitHub;
    }
    let owner = segments[0];
    let repo = segments[1].strip_suffix(".git").unwrap_or(segments[1]);

    match segments.as_slice() {
        [_, _, "releases", "latest"] => GitHubTarget::ReleaseApi {
            api_url: format!("https://api.github.com/repos/{owner}/{repo}/releases/latest"),
            html_url: raw_url.to_string(),
        },
        [_, _, "releases", "tag", tag, ..] => GitHubTarget::ReleaseApi {
            api_url: format!("https://api.github.com/repos/{owner}/{repo}/releases/tags/{tag}"),
            html_url: raw_url.to_string(),
        },
        [_, _, "releases"] => GitHubTarget::ReleaseApi {
            api_url: format!("https://api.github.com/repos/{owner}/{repo}/releases?per_page=1"),
            html_url: raw_url.to_string(),
        },
        [_, _, "releases", "download", _tag, file, ..] => GitHubTarget::DirectAsset {
            url: raw_url.to_string(),
            filename: sanitize_header_filename(&percent_decode_lossy(file)),
        },
        [_, _, "raw", ..] if segments.len() >= 4 => {
            let file = segments.last().copied().unwrap_or("download.zip");
            GitHubTarget::DirectAsset {
                url: raw_url.to_string(),
                filename: sanitize_header_filename(&percent_decode_lossy(file)),
            }
        }
        _ => GitHubTarget::OtherGitHub,
    }
}

fn select_github_assets(release: &GitHubRelease) -> Vec<DownloadOption> {
    let mut assets: Vec<&GitHubAsset> = release
        .assets
        .iter()
        .filter(|a| {
            let lower = a.name.to_ascii_lowercase();
            lower.ends_with(".zip") || lower.ends_with(".lua") || lower.ends_with(".ini")
        })
        .collect();

    assets.sort_by_key(|a| {
        let lower = a.name.to_ascii_lowercase();
        let is_zip = !lower.ends_with(".zip"); // false (0) sorts before true (1)
        let is_variant = lower.contains("lite")
            || lower.contains("extra")
            || lower.contains("source")
            || lower.contains("src")
            || lower.contains("music")
            || lower.contains("voice")
            || lower.contains("palette")
            || lower.contains("patch");
        (is_zip, is_variant, lower)
    });

    assets
        .into_iter()
        .map(|a| DownloadOption {
            id: format!("gh-{}", a.id),
            filename: sanitize_header_filename(&a.name),
            size_bytes: Some(a.size),
            url: a.browser_download_url.clone(),
            is_github_asset: true,
        })
        .collect()
}

fn parse_content_disposition_filename(header: &str) -> Option<String> {
    // Prefer RFC 5987 filename*=UTF-8''...
    for part in header.split(';') {
        let trimmed = part.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("filename*=") {
            let value = &trimmed[10..];
            let unquoted = value.trim().trim_matches('"');
            let encoded = if let Some((_, rest)) = unquoted.split_once("''") {
                rest
            } else {
                unquoted
            };
            let decoded = percent_decode_lossy(encoded);
            let clean = sanitize_header_filename(&decoded);
            if !clean.is_empty() {
                return Some(clean);
            }
        }
    }

    for part in header.split(';') {
        let trimmed = part.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("filename=") {
            let raw_val = trimmed[9..].trim();
            let value = if let Some(inner) = raw_val.strip_prefix('"') {
                let mut out = String::new();
                let mut chars = inner.chars();
                while let Some(c) = chars.next() {
                    if c == '\\' {
                        if let Some(esc) = chars.next() {
                            out.push(esc);
                        }
                    } else if c == '"' {
                        break;
                    } else {
                        out.push(c);
                    }
                }
                out
            } else {
                raw_val.to_string()
            };
            let clean = sanitize_header_filename(&value);
            if !clean.is_empty() {
                return Some(clean);
            }
        }
    }

    None
}

fn sanitize_header_filename(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw).trim();
    base.chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .to_string()
}

fn filename_from_url(raw_url: &str) -> Option<String> {
    let url = Url::parse(raw_url).ok()?;
    let last = url.path_segments()?.rfind(|s| !s.is_empty())?;
    let lower = last.to_ascii_lowercase();
    if lower == "download" {
        return None;
    }
    let decoded = sanitize_header_filename(&percent_decode_lossy(last));
    if decoded.is_empty() {
        None
    } else {
        Some(decoded)
    }
}

fn percent_decode_lossy(input: &str) -> String {
    let mut bytes = Vec::with_capacity(input.len());
    let raw = input.as_bytes();
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%' && i + 2 < raw.len() {
            if let (Some(hi), Some(lo)) = (hex_val(raw[i + 1]), hex_val(raw[i + 2])) {
                bytes.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        bytes.push(raw[i]);
        i += 1;
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn parse_human_size(raw: &str) -> Option<u64> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE
        .get_or_init(|| Regex::new(r"([0-9]+(?:\.[0-9]+)?)\s*(B|KB|KIB|MB|MIB|GB|GIB)").unwrap());
    let trimmed = raw.trim().to_ascii_uppercase();
    let caps = re.captures(&trimmed)?;
    let num = caps.get(1)?.as_str().parse::<f64>().ok()?;
    let unit = caps.get(2)?.as_str();
    let mult = match unit {
        "B" => 1.0,
        "KB" | "KIB" => 1024.0,
        "MB" | "MIB" => 1024.0 * 1024.0,
        "GB" | "GIB" => 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some((num * mult).round() as u64)
}

fn decode_and_downscale_image(bytes: &[u8]) -> Result<ThumbData> {
    let format = image::guess_format(bytes).context("Unrecognized image magic bytes")?;
    let mut img = image::load_from_memory_with_format(bytes, format)
        .with_context(|| format!("Failed to decode {format:?} image"))?;
    if img.width().max(img.height()) > MAX_THUMBNAIL_DIM {
        img = img.resize(MAX_THUMBNAIL_DIM, MAX_THUMBNAIL_DIM, FilterType::Triangle);
    }
    let rgba = img.to_rgba8();
    Ok((rgba.width(), rgba.height(), rgba.into_raw()))
}

fn encode_downscaled_cache_bytes(w: u32, h: u32, rgba: &[u8]) -> Option<Vec<u8>> {
    let (pixels, _) = rgba.as_chunks::<4>();
    let has_alpha = pixels.iter().any(|p| p[3] < 255);
    let mut buf = Vec::new();
    if has_alpha {
        let encoder =
            PngEncoder::new_with_quality(&mut buf, CompressionType::Fast, PngFilterType::Sub);
        encoder
            .write_image(rgba, w, h, image::ExtendedColorType::Rgba8)
            .ok()?;
    } else {
        let mut rgb = Vec::with_capacity((w as usize) * (h as usize) * 3);
        for px in pixels {
            rgb.extend_from_slice(&px[..3]);
        }
        let mut encoder = JpegEncoder::new_with_quality(&mut buf, 88);
        encoder
            .encode(&rgb, w, h, image::ExtendedColorType::Rgb8)
            .ok()?;
    }
    Some(buf)
}

fn decode_downscale_and_prepare_cache(bytes: Vec<u8>) -> Result<(ThumbData, Vec<u8>)> {
    let format = image::guess_format(&bytes).context("Unrecognized image magic bytes")?;
    let img = image::load_from_memory_with_format(&bytes, format)
        .with_context(|| format!("Failed to decode {format:?} image"))?;
    let was_downscaled = img.width().max(img.height()) > MAX_THUMBNAIL_DIM;
    let img = if was_downscaled {
        img.resize(MAX_THUMBNAIL_DIM, MAX_THUMBNAIL_DIM, FilterType::Triangle)
    } else {
        img
    };
    let rgba = img.to_rgba8();
    let (w, h) = (rgba.width(), rgba.height());
    let raw = rgba.into_raw();

    // Persist the compact downscaled image when the original exceeded 640px so future restarts
    // decode a small thumbnail instead of a 2 MB PNG attachment.
    let cache_bytes = if was_downscaled {
        encode_downscaled_cache_bytes(w, h, &raw)
            .filter(|enc| enc.len() < bytes.len())
            .unwrap_or(bytes)
    } else {
        bytes
    };
    Ok(((w, h, raw), cache_bytes))
}

struct UpstreamVersionRegexes {
    str_def: Regex,
    num_def: Regex,
    major: Regex,
    minor: Regex,
    patch: Regex,
}

fn upstream_version_regexes() -> &'static UpstreamVersionRegexes {
    static RE: OnceLock<UpstreamVersionRegexes> = OnceLock::new();
    RE.get_or_init(|| UpstreamVersionRegexes {
        str_def: Regex::new(
            r#"#\s*define\s+(?:SM64COOPDX_VERSION|VERSION_TEXT|VERSION_NUMBER|COOP_VERSION)\s+"([^"]+)""#,
        )
        .unwrap(),
        num_def: Regex::new(r#"#\s*define\s+VERSION_NUMBER\s+([0-9]+(?:\.[0-9]+)+)"#).unwrap(),
        major: Regex::new(r#"#\s*define\s+MAJOR_VERSION\s+([0-9]+)"#).unwrap(),
        minor: Regex::new(r#"#\s*define\s+MINOR_VERSION\s+([0-9]+)"#).unwrap(),
        patch: Regex::new(r#"#\s*define\s+PATCH_VERSION\s+([0-9]+)"#).unwrap(),
    })
}

fn parse_upstream_version_header(header: &str) -> Option<String> {
    let re = upstream_version_regexes();
    if let Some(caps) = re.str_def.captures(header) {
        let v = caps.get(1)?.as_str().trim();
        if !v.is_empty() {
            return Some(if v.starts_with('v') || v.starts_with('V') {
                v.to_string()
            } else {
                format!("v{v}")
            });
        }
    }

    if let Some(caps) = re.num_def.captures(header) {
        return Some(format!("v{}", caps.get(1)?.as_str()));
    }

    if let (Some(maj), Some(min)) = (re.major.captures(header), re.minor.captures(header)) {
        let ma = maj.get(1)?.as_str();
        let mi = min.get(1)?.as_str();
        if let Some(pat) = re.patch.captures(header) {
            return Some(format!("v{ma}.{mi}.{}", pat.get(1)?.as_str()));
        }
        return Some(format!("v{ma}.{mi}"));
    }

    None
}

fn has_numeric_version_prefix(raw: &str) -> bool {
    let trimmed = raw.trim();
    let rest = match trimmed.as_bytes() {
        [b'v' | b'V', next, ..] if next.is_ascii_digit() => &trimmed[1..],
        _ => trimmed,
    };
    rest.as_bytes()
        .first()
        .is_some_and(u8::is_ascii_digit)
}

fn is_update_available(
    installed_ver: Option<&str>,
    latest_ver: &str,
    installed_at: Option<i64>,
    updated_ts: Option<i64>,
) -> bool {
    match installed_ver {
        Some(iv) if has_numeric_version_prefix(iv) && has_numeric_version_prefix(latest_ver) => {
            is_newer_version(Some(iv), Some(latest_ver))
        }
        Some(iv) => {
            versions_differ(Some(iv), Some(latest_ver))
                && updated_ts
                    .zip(installed_at)
                    .is_some_and(|(u, i)| u > i)
        }
        None => updated_ts
            .zip(installed_at)
            .is_some_and(|(u, i)| u > i),
    }
}

fn normalize_match_token(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    let stem = lower.strip_suffix(".lua").unwrap_or(&lower);
    let mut out = String::with_capacity(stem.len());
    let mut prev_dash = false;
    for ch in stem.chars() {
        if ch.is_whitespace() || ch == '_' || ch == '-' {
            if !out.is_empty() && !prev_dash {
                out.push('-');
                prev_dash = true;
            }
        } else {
            out.push(ch);
            prev_dash = false;
        }
    }
    out.trim_matches('-').to_string()
}

fn find_matching_installed<'a>(
    dep: &ModDependency,
    installed: &'a [InstalledMod],
) -> Option<&'a InstalledMod> {
    if let Some(found) = installed.iter().find(|m| m.resource_id == Some(dep.resource_id)) {
        return Some(found);
    }

    let aliases: &[&str] = match dep.resource_id {
        149 => &["character-select-coop", "character-select"],
        209 => &["widdle-pets", "widdlepets"],
        604 => &["cmdlib"],
        1214 => &["pause-menu-engine"],
        1321 => &["cammy-camera-library", "cammy-camera"],
        914 => &["bmfont"],
        912 => &["dbg"],
        913 => &["uv-scroll", "uvscroll"],
        1408 => &["better-chat-commands-api", "better-chat-commands"],
        _ => &[],
    };

    let dep_slug_norm = dep
        .slug
        .as_deref()
        .map(normalize_match_token)
        .filter(|s| !s.is_empty());

    installed.iter().find(|m| {
        let mut tokens = vec![
            normalize_match_token(&m.enable_token),
            normalize_match_token(&m.local_key),
            normalize_match_token(&m.display_name),
        ];
        if let Some(raw) = &m.raw_lua_name {
            tokens.push(normalize_match_token(raw));
        }
        if let Some(slug) = &m.catalogue_slug {
            tokens.push(normalize_match_token(slug));
        }
        if let Some(fname) = m.path.file_name().and_then(|s| s.to_str()) {
            tokens.push(normalize_match_token(fname));
        }
        tokens.retain(|t| !t.is_empty());

        if let Some(ds) = dep_slug_norm.as_deref() {
            if tokens.iter().any(|t| t == ds) {
                return true;
            }
        }
        aliases
            .iter()
            .any(|alias| tokens.iter().any(|t| t == alias))
    })
}

fn html_element_to_plain_text(root: ElementRef<'_>) -> String {
    let mut out = String::new();
    render_element(root, &mut out, false);
    clean_plain_text(&out)
}

fn render_element(el: ElementRef<'_>, out: &mut String, in_pre: bool) {
    for child in el.children() {
        if let Some(child_el) = ElementRef::wrap(child) {
            let tag = child_el.value().name();
            if matches!(tag, "script" | "style" | "noscript" | "svg") {
                continue;
            }
            match tag {
                "br" => out.push('\n'),
                "hr" => {
                    ensure_newline(out);
                    out.push_str("---\n");
                }
                "li" => {
                    ensure_newline(out);
                    out.push_str("• ");
                    render_element(child_el, out, in_pre);
                    ensure_newline(out);
                }
                "pre" => {
                    ensure_paragraph_break(out);
                    render_element(child_el, out, true);
                    ensure_paragraph_break(out);
                }
                "p" | "div" | "blockquote" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
                | "section" | "article" | "ul" | "ol" => {
                    ensure_paragraph_break(out);
                    render_element(child_el, out, in_pre);
                    ensure_paragraph_break(out);
                }
                "tr" => {
                    ensure_newline(out);
                    render_element(child_el, out, in_pre);
                    ensure_newline(out);
                }
                "td" | "th" => {
                    render_element(child_el, out, in_pre);
                    out.push('\t');
                }
                _ => {
                    render_element(child_el, out, in_pre);
                }
            }
        } else if let Node::Text(t) = child.value() {
            if in_pre {
                out.push_str(t);
            } else {
                append_collapsed_text(out, t);
            }
        }
    }
}

fn append_collapsed_text(out: &mut String, text: &str) {
    let mut pending_space = false;
    for ch in text.chars() {
        if ch == '\n' || ch == '\r' || ch == '\t' || ch == ' ' {
            if !out.is_empty() && !out.ends_with([' ', '\n', '\t']) {
                pending_space = true;
            }
        } else {
            if pending_space {
                out.push(' ');
                pending_space = false;
            }
            out.push(ch);
        }
    }
}

fn ensure_newline(out: &mut String) {
    if !out.is_empty() && !out.ends_with('\n') {
        while out.ends_with(' ') || out.ends_with('\t') {
            out.pop();
        }
        out.push('\n');
    }
}

fn ensure_paragraph_break(out: &mut String) {
    if out.is_empty() {
        return;
    }
    while out.ends_with(' ') || out.ends_with('\t') {
        out.pop();
    }
    if out.ends_with("\n\n") {
        return;
    }
    if out.ends_with('\n') {
        out.push('\n');
    } else {
        out.push_str("\n\n");
    }
}

fn clean_plain_text(raw: &str) -> String {
    let mut lines = Vec::new();
    let mut blank_run = 0;

    for line in raw.lines() {
        let trimmed = line.trim_end();
        if trimmed.trim().is_empty() {
            if !lines.is_empty() && blank_run == 0 {
                lines.push(String::new());
            }
            blank_run += 1;
        } else {
            blank_run = 0;
            lines.push(trimmed.to_string());
        }
    }

    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

fn normalize_inline_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn extract_incompatible_hints(description_text: &str) -> Vec<String> {
    let mut hints = Vec::new();
    let mut seen = HashSet::new();
    for line in description_text.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        if (lower.contains("incompatible with") || lower.contains("not compatible with"))
            && seen.insert(lower)
        {
            let short: String = trimmed.chars().take(160).collect();
            hints.push(short);
            if hints.len() >= 5 {
                break;
            }
        }
    }
    hints
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgba};
    use std::io::Cursor;

    #[test]
    fn parses_listing_card_and_unrated_is_none() {
        let html = r#"
        <html><body>
        <div class="structItem structItem--resource js-resourceListItem-1590" data-author="MoldyN64!!">
          <div class="structItem-iconContainer">
            <a href="/mods/super-mario-star-scatter.1590/"><img src="/data/resource_icons/1/1590.jpg?1798681980" /></a>
          </div>
          <div class="structItem-title">
            <a href="/mods/super-mario-star-scatter.1590/" data-tp-primary="on">Super Mario Star Scatter</a>
            <span class="u-muted">v1.0.2</span>
          </div>
          <ul class="structItem-parts">
            <li><a href="/members/moldyn64.1665/" class="username" data-user-id="1665">MoldyN64!!</a></li>
            <li class="structItem-startDate"><time class="u-dt" data-timestamp="1798681980"></time></li>
            <li><a href="/mods/categories/rom-hacks.9/">Rom Hacks</a></li>
          </ul>
          <div class="structItem-resourceTagLine">A 120 star hack.</div>
          <div class="structItem-cell--resourceMeta">
            <span class="ratingStars" title="0.00 star(s)"></span>
            <span class="ratingStarsRow-text">0 ratings</span>
            <dl class="structItem-metaItem--downloads"><dt>Downloads</dt><dd>1,212</dd></dl>
            <dl class="structItem-metaItem--lastUpdate"><dt>Updated</dt><dd><time class="u-dt" data-timestamp="1798700000"></time></dd></dl>
          </div>
        </div>
        <div class="structItem structItem--resource js-resourceListItem-149" data-author="Squishy6094">
          <div class="structItem-title">
            <a href="/mods/character-select.149/" data-tp-primary="on">Character Select</a>
            <span class="u-muted">v1.16.3</span>
          </div>
          <span class="ratingStars" title="4.21 star(s)"></span>
          <span class="ratingStarsRow-text">62 ratings</span>
          <dl class="structItem-metaItem--downloads"><dd>270,135</dd></dl>
        </div>
        <ul class="pageNav-main">
          <li class="pageNav-page"><a href="/mods/">1</a></li>
          <li class="pageNav-page"><a href="/mods/?page=70">70</a></li>
        </ul>
        </body></html>
        "#;

        let page = parse_listing_page(html, 1, false);
        assert_eq!(page.total_pages, 70);
        assert_eq!(page.items.len(), 2);

        let first = &page.items[0];
        assert_eq!(first.id, 1590);
        assert_eq!(first.slug, "super-mario-star-scatter");
        assert_eq!(first.title, "Super Mario Star Scatter");
        assert_eq!(first.version.as_deref(), Some("v1.0.2"));
        assert_eq!(first.author, "MoldyN64!!");
        assert_eq!(first.author_id, Some(1665));
        assert_eq!(first.category_id, Some(9));
        assert_eq!(first.category_name.as_deref(), Some("Rom Hacks"));
        assert_eq!(first.created_ts, Some(1798681980));
        assert_eq!(first.updated_ts, Some(1798700000));
        assert_eq!(first.downloads, Some(1212));
        assert_eq!(first.rating, None);
        assert_eq!(first.rating_count, Some(0));
        assert_eq!(
            first.icon_url.as_deref(),
            Some("https://mods.sm64coopdx.com/data/resource_icons/1/1590.jpg?1798681980")
        );

        let second = &page.items[1];
        assert_eq!(second.rating, Some(4.21));
        assert_eq!(second.rating_count, Some(62));
        assert_eq!(second.downloads, Some(270135));
    }

    #[test]
    fn parses_search_rows_and_skips_threads() {
        let html = r#"
        <ul>
          <li class="block-row" data-author="Alice">
            <div class="contentRow">
              <div class="contentRow-figure"><img src="/data/avatars/s/1/1.jpg" /></div>
              <div class="contentRow-main">
                <h3 class="contentRow-title"><a href="/threads/mario-help.42/">Help!</a></h3>
              </div>
            </div>
          </li>
          <li class="block-row" data-author="LazTheDumb">
            <div class="contentRow">
              <div class="contentRow-figure"><img src="/data/avatars/s/86/86470.jpg" /></div>
              <div class="contentRow-main">
                <h3 class="contentRow-title">
                  <a href="/mods/shared-mario.1594/">Shared <em class="textHighlight">Mario</em></a>
                  <span class="u-muted">1.0</span>
                </h3>
                <div class="contentRow-snippet">Challenge with friends.</div>
                <div class="contentRow-minor">
                  <ul>
                    <li><a class="username" data-user-id="86470">LazTheDumb</a></li>
                    <li><time class="u-dt" data-timestamp="1798766394"></time></li>
                    <li>Category: <a href="/mods/categories/game-modes.5/">Game Modes</a></li>
                  </ul>
                </div>
              </div>
            </div>
          </li>
        </ul>
        <input class="js-pageJumpPage" max="4" />
        "#;

        let page = parse_search_page(html, 1);
        assert!(page.is_search);
        assert_eq!(page.total_pages, 4);
        assert_eq!(page.items.len(), 1);
        let item = &page.items[0];
        assert_eq!(item.id, 1594);
        assert_eq!(item.slug, "shared-mario");
        assert_eq!(item.title, "Shared Mario");
        assert_eq!(item.version.as_deref(), Some("1.0"));
        assert_eq!(item.author, "LazTheDumb");
        assert_eq!(item.category_id, Some(5));
        assert_eq!(item.created_ts, Some(1798766394));
        assert_eq!(
            item.icon_url.as_deref(),
            Some("https://mods.sm64coopdx.com/data/resource_icons/1/1594.jpg")
        );
    }

    #[test]
    fn parses_download_overlay_options() {
        let html = r#"
        <ul class="listPlain">
          <li class="block-row">
            <div class="contentRow-main">
              <span class="contentRow-extra">
                <a href="/mods/mega-man-x.167/version/2078/download?file=7855" class="button button--icon--download">Download</a>
              </span>
              <h3 class="contentRow-title">mmx_v1.2.14.zip</h3>
              <div class="contentRow-minor">4.4 MB</div>
            </div>
          </li>
          <li class="block-row">
            <div class="contentRow-main">
              <a href="/mods/mega-man-x.167/version/2078/download?file=7856" class="button button--icon--download">Download</a>
              <h3 class="contentRow-title">mmx_v1.2.14_extra_voices.zip</h3>
              <div class="contentRow-minor">2.4 MB</div>
            </div>
          </li>
        </ul>
        "#;

        let opts = parse_download_overlay(html, "https://mods.sm64coopdx.com/mods/mega-man-x.167/download");
        assert_eq!(opts.len(), 2);
        assert_eq!(opts[0].id, "file-7855");
        assert_eq!(opts[0].filename, "mmx_v1.2.14.zip");
        assert_eq!(
            opts[0].size_bytes,
            Some((4.4_f64 * 1024.0 * 1024.0).round() as u64)
        );
        assert_eq!(
            opts[0].url,
            "https://mods.sm64coopdx.com/mods/mega-man-x.167/version/2078/download?file=7855"
        );
        assert_eq!(opts[1].filename, "mmx_v1.2.14_extra_voices.zip");
    }

    #[test]
    fn extracts_honest_dependencies_without_false_positives() {
        let html = r#"
        <div class="resourceBody-main"><div class="bbWrapper">
          <p>Requires <a href="/mods/cool-helper.777/">Cool Helper</a> to work.</p>
          <p>Built on <a href="https://mods.sm64coopdx.com/mods/cmdlib.604/">CMDLib</a>.</p>
          <p>Requires something else.<br>Shoutout to <a href="/mods/unrelated-credits.888/">Unrelated</a>!</p>
          <p>Check out my <a href="/mods/self-mod.999/">self link</a>.</p>
          <script>alert('ignore me')</script>
        </div></div>
        "#;
        let doc = Html::parse_document(html);
        let body = doc
            .select(&Selector::parse(".resourceBody-main .bbWrapper").unwrap())
            .next()
            .unwrap();

        let deps = extract_dependencies(999, Some(14), body);
        let ids: Vec<(u32, DependencyReason)> =
            deps.iter().map(|d| (d.resource_id, d.reason)).collect();

        assert_eq!(
            ids,
            vec![
                (149, DependencyReason::Category),
                (777, DependencyReason::DescriptionLink),
                (604, DependencyReason::KnownLibrary),
            ]
        );
        assert!(!html_element_to_plain_text(body).contains("alert"));
    }

    #[test]
    fn classifies_github_urls_and_prefers_main_zip_asset() {
        assert_eq!(
            classify_github_url("https://github.com/coop-deluxe/character-select-coop/releases/latest"),
            GitHubTarget::ReleaseApi {
                api_url: "https://api.github.com/repos/coop-deluxe/character-select-coop/releases/latest".to_string(),
                html_url: "https://github.com/coop-deluxe/character-select-coop/releases/latest".to_string(),
            }
        );
        assert_eq!(
            classify_github_url("https://github.com/owner/repo/releases/tag/v1.2"),
            GitHubTarget::ReleaseApi {
                api_url: "https://api.github.com/repos/owner/repo/releases/tags/v1.2".to_string(),
                html_url: "https://github.com/owner/repo/releases/tag/v1.2".to_string(),
            }
        );
        assert_eq!(
            classify_github_url("https://github.com/owner/repo/releases"),
            GitHubTarget::ReleaseApi {
                api_url: "https://api.github.com/repos/owner/repo/releases?per_page=1".to_string(),
                html_url: "https://github.com/owner/repo/releases".to_string(),
            }
        );
        assert_eq!(
            classify_github_url("https://github.com/owner/repo/raw/refs/heads/main/Roblox%2064.zip"),
            GitHubTarget::DirectAsset {
                url: "https://github.com/owner/repo/raw/refs/heads/main/Roblox%2064.zip".to_string(),
                filename: "Roblox 64.zip".to_string(),
            }
        );
        assert_eq!(
            classify_github_url("https://mediafire.com/file/abc"),
            GitHubTarget::NonGitHub
        );

        let release = GitHubRelease {
            tag_name: Some("v2.0".to_string()),
            html_url: None,
            assets: vec![
                GitHubAsset {
                    id: 1,
                    name: "MarioHunt_Lite.zip".to_string(),
                    size: 100,
                    browser_download_url: "https://example.com/lite.zip".to_string(),
                },
                GitHubAsset {
                    id: 2,
                    name: "MarioHunt.exe".to_string(),
                    size: 200,
                    browser_download_url: "https://example.com/app.exe".to_string(),
                },
                GitHubAsset {
                    id: 3,
                    name: "MarioHunt.zip".to_string(),
                    size: 300,
                    browser_download_url: "https://example.com/main.zip".to_string(),
                },
            ],
        };
        let picked = select_github_assets(&release);
        assert_eq!(picked.len(), 2);
        assert_eq!(picked[0].filename, "MarioHunt.zip");
        assert_eq!(picked[1].filename, "MarioHunt_Lite.zip");
    }

    #[test]
    fn parses_content_disposition_variants() {
        assert_eq!(
            parse_content_disposition_filename(
                "attachment; filename=\"fallback.zip\"; filename*=UTF-8''Cool%20Mod%20v1.zip"
            )
            .as_deref(),
            Some("Cool Mod v1.zip")
        );
        assert_eq!(
            parse_content_disposition_filename("attachment; filename=\"../evil/mod\\\"1.lua\"")
                .as_deref(),
            Some("mod\"1.lua")
        );
        assert_eq!(
            parse_content_disposition_filename("attachment; filename=noclip.lua").as_deref(),
            Some("noclip.lua")
        );
    }

    #[test]
    fn sniffs_png_magic_bytes_and_downscales_large_images() {
        let img: ImageBuffer<Rgba<u8>, Vec<u8>> =
            ImageBuffer::from_pixel(800, 400, Rgba([255, 0, 128, 255]));
        let mut png_bytes = Vec::new();
        img.write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
            .unwrap();

        let (w, h, rgba) = decode_and_downscale_image(&png_bytes).unwrap();
        assert_eq!(w, 640);
        assert_eq!(h, 320);
        assert_eq!(rgba.len(), (640 * 320 * 4) as usize);
    }

    #[test]
    fn update_available_handles_numeric_and_non_numeric_versions() {
        assert!(is_update_available(Some("1.2"), "1.10", Some(100), Some(100)));
        assert!(!is_update_available(Some("1.10"), "1.2", Some(100), Some(200)));
        assert!(is_update_available(
            Some("archive (01/2025)"),
            "archive (02/2025)",
            Some(100),
            Some(200)
        ));
        assert!(!is_update_available(
            Some("archive (01/2025)"),
            "archive (02/2025)",
            Some(200),
            Some(100)
        ));
        assert!(is_update_available(None, "1.0", Some(100), Some(200)));
        assert!(!is_update_available(None, "1.0", None, Some(200)));
    }

    fn make_installed(token: &str, name: &str, resource_id: Option<u32>) -> InstalledMod {
        InstalledMod {
            local_key: token.to_string(),
            display_name: name.to_string(),
            raw_lua_name: None,
            description: None,
            author: None,
            version: None,
            installed_version: None,
            latest_version: None,
            update_available: false,
            target_kind: crate::models::InstallTargetKind::Mods,
            path: PathBuf::from(format!(r"C:\mods\{token}")),
            is_dir: true,
            is_in_game_dir: false,
            is_builtin: false,
            enabled: false,
            enable_token: token.to_string(),
            size_bytes: 0,
            installed_at: None,
            resource_id,
            catalogue_slug: None,
            catalogue_url: None,
            icon_url: None,
            selected_filename: None,
            incompatible: Vec::new(),
            category_tag: None,
            source: crate::models::InstallSource::LocalUnmanaged,
            skipped_update_version: None,
        }
    }

    #[test]
    fn find_matching_installed_rejects_substring_false_positives() {
        let cs_dep = ModDependency {
            resource_id: 149,
            slug: Some("character-select".to_string()),
            name: "Character Select".to_string(),
            required_version: None,
            latest_version: None,
            reason: DependencyReason::Category,
            url: "https://mods.sm64coopdx.com/mods/character-select.149/".to_string(),
            status: DependencyStatus::Missing,
        };
        let dbg_dep = ModDependency {
            resource_id: 912,
            slug: Some("dbg".to_string()),
            name: "Dbg".to_string(),
            required_version: None,
            latest_version: None,
            reason: DependencyReason::KnownLibrary,
            url: "https://mods.sm64coopdx.com/mods/dbg.912/".to_string(),
            status: DependencyStatus::Missing,
        };

        let luigi_pack = vec![make_installed("character-select-luigi", "[CS] Luigi", None)];
        assert!(find_matching_installed(&cs_dep, &luigi_pack).is_none());

        let dbg_helper = vec![make_installed("my-dbg-helper.lua", "My Dbg Helper", None)];
        assert!(find_matching_installed(&dbg_dep, &dbg_helper).is_none());

        let exact_coop = vec![make_installed("character-select-coop", "Character Select", None)];
        assert!(find_matching_installed(&cs_dep, &exact_coop).is_some());

        let exact_underscore = vec![make_installed("character_select", "Character Select", None)];
        assert!(find_matching_installed(&cs_dep, &exact_underscore).is_some());

        let exact_rid = vec![make_installed("custom-folder", "CS Custom", Some(149))];
        assert!(find_matching_installed(&cs_dep, &exact_rid).is_some());

        let exact_dbg_lua = vec![make_installed("dbg.lua", "Debug Lib", None)];
        assert!(find_matching_installed(&dbg_dep, &exact_dbg_lua).is_some());
    }

    #[test]
    fn build_listing_url_preserves_category_with_featured() {
        let query = CatalogueQuery {
            category_id: Some(9),
            featured_only: true,
            sort: SortOrder::Popular,
            page: 2,
            ..Default::default()
        };
        let url = build_listing_url(&query, 2).unwrap();
        assert_eq!(
            url,
            "https://mods.sm64coopdx.com/mods/categories/rom-hacks.9/?featured=1&page=2&order=download_count&direction=desc"
        );
    }

    #[test]
    fn sort_search_items_respects_name_and_newest_without_fake_popular_sort() {
        let make = |id: u32, title: &str, ts: i64| ModSummary {
            id,
            slug: format!("m-{id}"),
            title: title.to_string(),
            version: None,
            author: "A".to_string(),
            author_id: None,
            tagline: String::new(),
            category_id: None,
            category_name: None,
            url: format!("https://mods.sm64coopdx.com/mods/m-{id}.{id}/"),
            icon_url: None,
            created_ts: Some(ts),
            updated_ts: Some(ts),
            downloads: None,
            rating: None,
            rating_count: None,
            featured: false,
            download_mode: DownloadModeHint::Unknown,
        };

        let mut items = vec![
            make(1, "Zebra", 100),
            make(2, "alpha", 300),
            make(3, "Beta", 200),
        ];

        sort_search_items(&mut items, SortOrder::Popular);
        assert_eq!(items.iter().map(|i| i.id).collect::<Vec<_>>(), vec![1, 2, 3]);

        sort_search_items(&mut items, SortOrder::Newest);
        assert_eq!(items.iter().map(|i| i.id).collect::<Vec<_>>(), vec![2, 3, 1]);

        sort_search_items(&mut items, SortOrder::Name);
        assert_eq!(items.iter().map(|i| i.id).collect::<Vec<_>>(), vec![2, 3, 1]);
    }

    #[test]
    fn ttl_cache_evicts_lru_and_expires() {
        let mut cache = TtlCache::new(Duration::from_secs(60), 2);
        cache.insert("a".to_string(), 1);
        cache.insert("b".to_string(), 2);
        assert_eq!(cache.get("a"), Some(1));
        cache.insert("c".to_string(), 3);
        assert_eq!(cache.get("b"), None);
        assert_eq!(cache.get("a"), Some(1));
        assert_eq!(cache.get("c"), Some(3));

        let mut short = TtlCache::new(Duration::from_millis(0), 2);
        short.insert("x".to_string(), 99);
        assert_eq!(short.get("x"), None);
    }

    #[test]
    fn swr_cache_round_trips_library_and_featured() {
        let unique = format!(
            "sm64mm_swr_test_{}_{}",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let root = std::env::temp_dir().join(unique);
        let thumbs = root.join("thumbs");
        let client = CatalogueClient::new(thumbs).unwrap();
        let cat_dir = root.join("catalogue");
        std::fs::create_dir_all(&cat_dir).unwrap();

        let sample = ModSummary {
            id: 149,
            slug: "character-select".to_string(),
            title: "Character Select".to_string(),
            version: Some("v1.16.3".to_string()),
            author: "Squishy6094".to_string(),
            author_id: None,
            tagline: "Pick characters".to_string(),
            category_id: Some(4),
            category_name: Some("Custom Characters".to_string()),
            url: "https://mods.sm64coopdx.com/mods/character-select.149/".to_string(),
            icon_url: None,
            created_ts: None,
            updated_ts: None,
            downloads: Some(100),
            rating: Some(4.5),
            rating_count: Some(10),
            featured: true,
            download_mode: DownloadModeHint::ExternalGitHub,
        };
        let page = CataloguePage {
            items: vec![sample.clone()],
            page: 1,
            total_pages: 1,
            total_items: Some(1),
            is_search: false,
        };

        std::fs::write(
            cat_dir.join(SWR_LIBRARY_FILE),
            serde_json::to_vec(&page).unwrap(),
        )
        .unwrap();
        std::fs::write(
            cat_dir.join(SWR_FEATURED_FILE),
            serde_json::to_vec(&vec![sample]).unwrap(),
        )
        .unwrap();

        assert_eq!(client.load_cached_library_page(), Some(page));
        assert_eq!(client.load_cached_featured().map(|v| v.len()), Some(1));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn downscaled_cache_bytes_are_smaller_and_valid() {
        let img: ImageBuffer<Rgba<u8>, Vec<u8>> =
            ImageBuffer::from_pixel(1280, 720, Rgba([40, 120, 220, 255]));
        let mut png_bytes = Vec::new();
        img.write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
            .unwrap();
        let orig_len = png_bytes.len();

        let ((w, h, rgba), cached) = decode_downscale_and_prepare_cache(png_bytes).unwrap();
        assert_eq!(w, 640);
        assert_eq!(h, 360);
        assert_eq!(rgba.len(), (640 * 360 * 4) as usize);
        assert!(cached.len() <= orig_len);
        assert!(image::guess_format(&cached).is_ok());
    }
}
