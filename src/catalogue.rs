#![allow(dead_code)]

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use futures_util::stream::{self, StreamExt};
use image::imageops::FilterType;
use regex::Regex;
use reqwest::header::{ACCEPT, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_TYPE, LOCATION};
use reqwest::redirect::Policy;
use reqwest::{Client, StatusCode};
use scraper::node::Node;
use scraper::{ElementRef, Html, Selector};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;
use tracing::{debug, warn};
use url::Url;

use crate::models::{
    category_name, is_newer_version, sanitize_folder_name, versions_differ, CataloguePage,
    CatalogueQuery, DependencyReason, DependencyStatus, DownloadModeHint, DownloadOption,
    InstalledMod, ModDependency, ModDetail, ModSummary, ModVersionEntry, SortOrder,
    UpdateCandidate, CATALOGUE_BASE_URL, CATALOGUE_CATEGORIES, GITHUB_LATEST_RELEASE_API,
    UPSTREAM_VERSION_URL, USER_AGENT,
};

const MAX_POLITE_CONCURRENCY: usize = 4;
const MAX_META_CONCURRENCY: usize = 3;
const MAX_GALLERY_IMAGES: usize = 8;
const MAX_THUMBNAIL_DIM: u32 = 640;
const MAX_THUMBNAIL_BYTES: usize = 25 * 1024 * 1024;
const MAX_REDIRECT_HOPS: usize = 5;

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

struct CatalogueInner {
    http: Client,
    no_redirect_http: Client,
    thumb_cache_dir: PathBuf,
    semaphore: Arc<Semaphore>,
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

        let http = Client::builder()
            .user_agent(USER_AGENT)
            .connect_timeout(Duration::from_secs(20))
            .timeout(Duration::from_secs(25))
            .redirect(Policy::limited(10))
            .build()
            .context("Failed to build HTTP client")?;

        let no_redirect_http = Client::builder()
            .user_agent(USER_AGENT)
            .connect_timeout(Duration::from_secs(20))
            .timeout(Duration::from_secs(25))
            .redirect(Policy::none())
            .build()
            .context("Failed to build no-redirect HTTP client")?;

        Ok(Self {
            inner: Arc::new(CatalogueInner {
                http,
                no_redirect_http,
                thumb_cache_dir,
                semaphore: Arc::new(Semaphore::new(MAX_POLITE_CONCURRENCY)),
            }),
        })
    }

    pub fn cache_dir(&self) -> &Path {
        &self.inner.thumb_cache_dir
    }

    pub async fn fetch_listing(&self, query: &CatalogueQuery) -> Result<CataloguePage> {
        let page = query.page.max(1);
        if !query.keywords.trim().is_empty() {
            return self.fetch_search(query, page).await;
        }

        let url = build_listing_url(query, page)?;
        let html = self.get_text(&url).await?;
        let mut parsed = parse_listing_page(&html, page, query.featured_only);
        if page == 1 && parsed.total_pages == 1 {
            parsed.total_items = Some(parsed.items.len() as u32);
        }
        Ok(parsed)
    }

    async fn fetch_search(&self, query: &CatalogueQuery, page: u32) -> Result<CataloguePage> {
        let search_url = build_search_url(query)?;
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
        Ok(parsed)
    }

    pub async fn fetch_featured(&self) -> Result<Vec<ModSummary>> {
        let query = CatalogueQuery {
            featured_only: true,
            sort: SortOrder::LastUpdated,
            page: 1,
            ..Default::default()
        };
        let page = self.fetch_listing(&query).await?;
        Ok(page.items)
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
        let url = resolve_detail_url(resource_id, slug_hint, url_hint);
        let (final_url, html) = self.get_text_with_url(&url).await?;
        let mut detail = parse_detail_page(&html, resource_id, final_url.as_str())
            .with_context(|| format!("Failed to parse detail page for mod {resource_id}"))?;

        if include_history {
            if let Some(hist_url) = build_history_url(&detail.summary.url) {
                match self.get_text(&hist_url).await {
                    Ok(hist_html) => {
                        detail.version_history = parse_history_page(&hist_html);
                    }
                    Err(err) => {
                        debug!("Version history unavailable for {}: {err:#}", detail.summary.id);
                    }
                }
            }
        }

        Ok(detail)
    }

    pub async fn resolve_dependencies_metadata(
        &self,
        deps: Vec<ModDependency>,
        installed: &[InstalledMod],
    ) -> Vec<ModDependency> {
        let installed_owned: Vec<InstalledMod> = installed.to_vec();
        let client = self.clone();

        stream::iter(deps.into_iter().enumerate())
            .map(|(idx, mut dep)| {
                let client = client.clone();
                let installed_ref = installed_owned.clone();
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
            .buffer_unordered(MAX_META_CONCURRENCY)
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
        let mut current_url = initial_url;

        for _ in 0..MAX_REDIRECT_HOPS {
            let _permit = self
                .inner
                .semaphore
                .acquire()
                .await
                .context("Catalogue semaphore closed")?;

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

                return self.resolve_external_redirect(&target_url).await;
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

            return Ok(vec![DownloadOption {
                id,
                filename,
                size_bytes,
                url: current_url,
                is_github_asset: false,
            }]);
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
            .semaphore
            .acquire()
            .await
            .context("Catalogue semaphore closed")?;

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
        let cache_path = self.thumb_cache_path(&abs_url);

        if let Ok(cached_bytes) = tokio::fs::read(&cache_path).await {
            let decoded =
                tokio::task::spawn_blocking(move || decode_and_downscale_image(&cached_bytes))
                    .await
                    .context("Image decode task panicked")?;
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
                .semaphore
                .acquire()
                .await
                .context("Catalogue semaphore closed")?;

            let resp = self
                .inner
                .http
                .get(&abs_url)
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

        let bytes_for_decode = bytes.clone();
        let decoded =
            tokio::task::spawn_blocking(move || decode_and_downscale_image(&bytes_for_decode))
                .await
                .context("Image decode task panicked")?
                .with_context(|| format!("Failed to decode thumbnail image from {abs_url}"))?;

        if !self.inner.thumb_cache_dir.as_os_str().is_empty() {
            let _ = tokio::fs::create_dir_all(&self.inner.thumb_cache_dir).await;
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
            if let Err(err) = tokio::fs::write(&tmp_path, &bytes).await {
                debug!("Failed to write temp thumbnail {}: {err:#}", tmp_path.display());
            } else if let Err(err) = tokio::fs::rename(&tmp_path, &cache_path).await {
                let _ = tokio::fs::remove_file(&tmp_path).await;
                debug!("Failed to commit thumbnail {}: {err:#}", cache_path.display());
            }
        }

        Ok(decoded)
    }

    pub async fn fetch_upstream_game_version(&self) -> Result<String> {
        let gh_err = match self.fetch_upstream_from_github().await {
            Ok(ver) => return Ok(ver),
            Err(err) => {
                debug!("GitHub latest release check failed, falling back to version.h: {err:#}");
                err
            }
        };

        let header = self
            .get_text(UPSTREAM_VERSION_URL)
            .await
            .with_context(|| format!("Fallback version.h fetch failed after GitHub error: {gh_err:#}"))?;

        parse_upstream_version_header(&header)
            .ok_or_else(|| anyhow!("Could not parse upstream version from version.h (GitHub error: {gh_err:#})"))
    }

    async fn fetch_upstream_from_github(&self) -> Result<String> {
        let _permit = self
            .inner
            .semaphore
            .acquire()
            .await
            .context("Catalogue semaphore closed")?;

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
            .buffer_unordered(MAX_META_CONCURRENCY)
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
            .semaphore
            .acquire()
            .await
            .context("Catalogue semaphore closed")?;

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

fn absolutize_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with("data:") {
        return None;
    }
    if let Ok(parsed) = Url::parse(trimmed) {
        if matches!(parsed.scheme(), "http" | "https") {
            return Some(parsed.to_string());
        }
        return None;
    }
    let base = Url::parse(CATALOGUE_BASE_URL).ok()?;
    base.join(trimmed).ok().map(|u| u.to_string())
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
    let path = if let Ok(url) = Url::parse(href) {
        url.path().to_string()
    } else if let Ok(base) = Url::parse(CATALOGUE_BASE_URL) {
        base.join(href).ok()?.path().to_string()
    } else {
        return None;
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

fn parse_total_pages(doc: &Html) -> u32 {
    let nav_sel = Selector::parse(".pageNav-main .pageNav-page a").unwrap();
    let jump_sel = Selector::parse("input.js-pageJumpPage[max]").unwrap();

    let mut max_page = 1u32;
    for el in doc.select(&nav_sel) {
        let text = el.text().collect::<String>();
        if let Ok(n) = text.trim().parse::<u32>() {
            max_page = max_page.max(n);
        }
    }
    for el in doc.select(&jump_sel) {
        if let Some(m) = el.value().attr("max").and_then(|v| v.trim().parse::<u32>().ok()) {
            max_page = max_page.max(m);
        }
    }
    max_page
}

fn parse_listing_page(html: &str, page: u32, featured_page: bool) -> CataloguePage {
    let doc = Html::parse_document(html);
    let card_sel = Selector::parse("div.structItem.structItem--resource").unwrap();
    let title_sel = Selector::parse("div.structItem-title a[data-tp-primary=\"on\"]").unwrap();
    let title_fallback_sel = Selector::parse("div.structItem-title a[href*=\"/mods/\"]").unwrap();
    let version_sel = Selector::parse("div.structItem-title span.u-muted").unwrap();
    let author_sel = Selector::parse("a.username").unwrap();
    let tagline_sel = Selector::parse("div.structItem-resourceTagLine").unwrap();
    let cat_sel = Selector::parse("a[href*=\"/mods/categories/\"]").unwrap();
    let created_sel = Selector::parse("li.structItem-startDate time.u-dt").unwrap();
    let updated_sel =
        Selector::parse(".structItem-metaItem--lastUpdate time.u-dt").unwrap();
    let any_time_sel = Selector::parse("time.u-dt").unwrap();
    let downloads_sel = Selector::parse(".structItem-metaItem--downloads dd").unwrap();
    let rating_sel = Selector::parse("span.ratingStars").unwrap();
    let rating_count_sel = Selector::parse("span.ratingStarsRow-text").unwrap();
    let icon_sel = Selector::parse(".structItem-iconContainer img").unwrap();

    let mut items = Vec::new();
    for card in doc.select(&card_sel) {
        let title_link = card
            .select(&title_sel)
            .next()
            .or_else(|| card.select(&title_fallback_sel).next());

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
            .select(&version_sel)
            .next()
            .map(|el| normalize_inline_ws(&el.text().collect::<String>()))
            .filter(|s| !s.is_empty());

        let author_el = card.select(&author_sel).next();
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
            .select(&tagline_sel)
            .next()
            .map(|el| normalize_inline_ws(&el.text().collect::<String>()))
            .unwrap_or_default();

        let (category_id, category_name_val) = card
            .select(&cat_sel)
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
            .select(&created_sel)
            .next()
            .or_else(|| card.select(&any_time_sel).next())
            .and_then(|el| el.value().attr("data-timestamp")?.parse::<i64>().ok());

        let updated_ts = card
            .select(&updated_sel)
            .next()
            .and_then(|el| el.value().attr("data-timestamp")?.parse::<i64>().ok())
            .or(created_ts);

        let downloads = card
            .select(&downloads_sel)
            .next()
            .and_then(|el| parse_comma_int(&el.text().collect::<String>()));

        let rating_count = card
            .select(&rating_count_sel)
            .next()
            .and_then(|el| parse_rating_count(&el.text().collect::<String>()));

        let rating = card.select(&rating_sel).next().and_then(|el| {
            parse_rating_stars(el.value().attr("title"), rating_count)
        });

        let icon_url = card
            .select(&icon_sel)
            .find_map(|img| {
                let src = img.value().attr("src")?;
                if src.contains("/data/resource_icons/") {
                    absolutize_url(src)
                } else {
                    None
                }
            })
            .or_else(|| {
                card.select(&icon_sel)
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

fn parse_search_page(html: &str, page: u32) -> CataloguePage {
    let doc = Html::parse_document(html);
    let row_sel = Selector::parse(".contentRow-main").unwrap();
    let title_sel = Selector::parse("h3.contentRow-title a").unwrap();
    let version_sel = Selector::parse("h3.contentRow-title span.u-muted").unwrap();
    let snippet_sel = Selector::parse(".contentRow-snippet").unwrap();
    let author_sel = Selector::parse("a.username, span.username").unwrap();
    let time_sel = Selector::parse("time.u-dt").unwrap();
    let cat_sel = Selector::parse("a[href*=\"/mods/categories/\"]").unwrap();

    let figure_img_sel = Selector::parse(".contentRow-figure img").unwrap();
    let mut seen_ids = HashSet::new();
    let mut items = Vec::new();

    for row in doc.select(&row_sel) {
        let Some(link) = row.select(&title_sel).next() else {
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
            .select(&version_sel)
            .next()
            .map(|el| normalize_inline_ws(&el.text().collect::<String>()))
            .filter(|s| !s.is_empty());

        let tagline = row
            .select(&snippet_sel)
            .next()
            .map(|el| normalize_inline_ws(&el.text().collect::<String>()))
            .unwrap_or_default();

        let author_el = row.select(&author_sel).next();
        let author = author_el
            .as_ref()
            .map(|el| normalize_inline_ws(&el.text().collect::<String>()))
            .filter(|s| !s.is_empty())
            .or_else(|| {
                row.ancestors()
                    .find_map(ElementRef::wrap)
                    .and_then(|parent| {
                        // Look at enclosing <li data-author="...">
                        row.ancestors()
                            .filter_map(ElementRef::wrap)
                            .find_map(|a| a.value().attr("data-author").map(str::to_string))
                            .or_else(|| parent.value().attr("data-author").map(str::to_string))
                    })
            })
            .unwrap_or_else(|| "Unknown".to_string());

        let author_id = author_el.as_ref().and_then(|el| {
            el.value()
                .attr("data-user-id")
                .and_then(|s| s.parse::<u32>().ok())
                .filter(|&v| v > 0)
        });

        let ts = row
            .select(&time_sel)
            .next()
            .and_then(|el| el.value().attr("data-timestamp")?.parse::<i64>().ok());

        let (category_id, category_name_val) = row
            .select(&cat_sel)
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
                container.select(&figure_img_sel).find_map(|img| {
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

fn parse_detail_page(html: &str, resource_id: u32, page_url: &str) -> Result<ModDetail> {
    let doc = Html::parse_document(html);

    let (slug, id) = extract_mod_slug_and_id(page_url).unwrap_or((String::new(), resource_id));
    let canonical_url = if slug.is_empty() {
        ensure_trailing_slash(page_url)
    } else {
        format!("{CATALOGUE_BASE_URL}/mods/{slug}.{id}/")
    };

    let h1_sel = Selector::parse("h1.p-title-value").unwrap();
    let muted_sel = Selector::parse("span.u-muted").unwrap();
    let (title, version) = if let Some(h1) = doc.select(&h1_sel).next() {
        let ver = h1
            .select(&muted_sel)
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

    // Icon in header.
    let header_icon_sel =
        Selector::parse(".p-body-header img, .resourceBody-main img").unwrap();
    let icon_url = doc.select(&header_icon_sel).find_map(|img| {
        let src = img.value().attr("src")?;
        if src.contains("/data/resource_icons/") {
            absolutize_url(src)
        } else {
            None
        }
    });

    // Featured badge.
    let label_sel = Selector::parse("span.label.label--accent").unwrap();
    let featured = doc
        .select(&label_sel)
        .any(|el| el.text().collect::<String>().to_ascii_lowercase().contains("featured"));

    // Sidebar key/value metadata.
    let pair_sel = Selector::parse(".resourceSidebarGroup dl.pairs").unwrap();
    let dt_sel = Selector::parse("dt").unwrap();
    let dd_sel = Selector::parse("dd").unwrap();
    let time_sel = Selector::parse("time.u-dt").unwrap();

    let mut author: Option<String> = None;
    let mut downloads: Option<u64> = None;
    let mut views: Option<u64> = None;
    let mut created_ts: Option<i64> = None;
    let mut updated_ts: Option<i64> = None;

    for pair in doc.select(&pair_sel) {
        let Some(dt) = pair.select(&dt_sel).next() else {
            continue;
        };
        let Some(dd) = pair.select(&dd_sel).next() else {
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
                    .select(&time_sel)
                    .next()
                    .and_then(|t| t.value().attr("data-timestamp")?.parse::<i64>().ok());
            }
            "last update" => {
                updated_ts = dd
                    .select(&time_sel)
                    .next()
                    .and_then(|t| t.value().attr("data-timestamp")?.parse::<i64>().ok());
            }
            _ => {}
        }
    }

    let desc_author_sel =
        Selector::parse(".p-description a.username, .p-description span.username, .resourceSidebarGroup .username")
            .unwrap();
    let author_el = doc.select(&desc_author_sel).next();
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
        let p_desc_time = Selector::parse(".p-description time.u-dt").unwrap();
        created_ts = doc
            .select(&p_desc_time)
            .next()
            .and_then(|t| t.value().attr("data-timestamp")?.parse::<i64>().ok());
    }
    if updated_ts.is_none() {
        updated_ts = created_ts;
    }

    // Ratings from sidebar.
    let rating_group_sel = Selector::parse(".resourceSidebarGroup--rating").unwrap();
    let rating_stars_sel = Selector::parse("span.ratingStars").unwrap();
    let rating_text_sel = Selector::parse("span.ratingStarsRow-text").unwrap();
    let (rating, rating_count) = doc
        .select(&rating_group_sel)
        .next()
        .map(|grp| {
            let cnt = grp
                .select(&rating_text_sel)
                .next()
                .and_then(|el| parse_rating_count(&el.text().collect::<String>()));
            let stars = grp
                .select(&rating_stars_sel)
                .next()
                .and_then(|el| parse_rating_stars(el.value().attr("title"), cnt));
            (stars, cnt)
        })
        .unwrap_or((None, None));

    // Category from deepest breadcrumb link.
    let bc_sel = Selector::parse("ul.p-breadcrumbs a[href*=\"/mods/categories/\"]").unwrap();
    let (category_id, category_name_val) = doc
        .select(&bc_sel)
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

    // Tags.
    let tag_sel = Selector::parse("span.js-tagList a.tagItem, a.tagItem").unwrap();
    let mut seen_tags = HashSet::new();
    let mut tags = Vec::new();
    for el in doc.select(&tag_sel) {
        let t = normalize_inline_ws(&el.text().collect::<String>());
        if !t.is_empty() && seen_tags.insert(t.to_ascii_lowercase()) {
            tags.push(t);
        }
    }

    // Download button classification.
    let dl_btn_sel = Selector::parse(
        ".p-title-pageAction a.button--icon--download, .p-title-pageAction a.button--icon--redirect, a.button--icon--download, a.button--icon--redirect",
    )
    .unwrap();
    let mut download_mode = DownloadModeHint::Unknown;
    let mut external_url: Option<String> = None;

    if let Some(btn) = doc.select(&dl_btn_sel).next() {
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

    // Description HTML, plain text, gallery URLs, and dependencies.
    let body_sel = Selector::parse(".resourceBody-main .bbWrapper").unwrap();
    let (description_html, description_text, gallery_urls, dependencies) =
        if let Some(body) = doc.select(&body_sel).next() {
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
    let img_sel = Selector::parse("img").unwrap();
    let mut attachments = Vec::new();
    let mut others = Vec::new();
    let mut seen = HashSet::new();

    for img in body.select(&img_sel) {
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

    let link_sel = Selector::parse("a[href]").unwrap();
    for link in body.select(&link_sel) {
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

fn parse_history_page(html: &str) -> Vec<ModVersionEntry> {
    let doc = Html::parse_document(html);
    let row_sel = Selector::parse("tr.dataList-row").unwrap();
    let cell_sel = Selector::parse("td.dataList-cell").unwrap();
    let time_sel = Selector::parse("time.u-dt").unwrap();
    let link_sel = Selector::parse("a[href]").unwrap();

    let mut entries = Vec::new();
    for row in doc.select(&row_sel) {
        let cls = row.value().attr("class").unwrap_or("");
        if cls.contains("dataList-row--header") {
            continue;
        }
        let cells: Vec<_> = row.select(&cell_sel).collect();
        if cells.is_empty() {
            continue;
        }
        let version = normalize_inline_ws(&cells[0].text().collect::<String>());
        if version.is_empty() {
            continue;
        }
        let released_ts = cells.get(1).and_then(|c| {
            c.select(&time_sel)
                .next()
                .and_then(|t| t.value().attr("data-timestamp")?.parse::<i64>().ok())
        });
        let downloads = cells
            .get(2)
            .and_then(|c| parse_comma_int(&c.text().collect::<String>()));
        let download_url = cells
            .last()
            .and_then(|c| c.select(&link_sel).next())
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

fn parse_download_overlay(html: &str, base_url: &str) -> Vec<DownloadOption> {
    let doc = Html::parse_document(html);
    let row_sel = Selector::parse(".contentRow-main").unwrap();
    let title_sel = Selector::parse("h3.contentRow-title").unwrap();
    let minor_sel = Selector::parse(".contentRow-minor").unwrap();
    let link_sel = Selector::parse("a[href*=\"download\"]").unwrap();
    let base = Url::parse(base_url).ok();

    let mut options = Vec::new();
    let mut seen_urls = HashSet::new();

    for row in doc.select(&row_sel) {
        let Some(link) = row.select(&link_sel).next() else {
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
            .select(&title_sel)
            .next()
            .map(|el| normalize_inline_ws(&el.text().collect::<String>()))
            .filter(|s| !s.is_empty())
            .or_else(|| filename_from_url(&url))
            .unwrap_or_else(|| "mod.zip".to_string());

        let size_bytes = row
            .select(&minor_sel)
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
    let trimmed = raw.trim().to_ascii_uppercase();
    let re = Regex::new(r"([0-9]+(?:\.[0-9]+)?)\s*(B|KB|KIB|MB|MIB|GB|GIB)").ok()?;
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

fn decode_and_downscale_image(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    let format = image::guess_format(bytes).context("Unrecognized image magic bytes")?;
    let mut img = image::load_from_memory_with_format(bytes, format)
        .with_context(|| format!("Failed to decode {format:?} image"))?;
    if img.width().max(img.height()) > MAX_THUMBNAIL_DIM {
        img = img.resize(MAX_THUMBNAIL_DIM, MAX_THUMBNAIL_DIM, FilterType::CatmullRom);
    }
    let rgba = img.to_rgba8();
    Ok((rgba.width(), rgba.height(), rgba.into_raw()))
}

fn parse_upstream_version_header(header: &str) -> Option<String> {
    let str_re = Regex::new(
        r#"#\s*define\s+(?:SM64COOPDX_VERSION|VERSION_TEXT|VERSION_NUMBER|COOP_VERSION)\s+"([^"]+)""#,
    )
    .ok()?;
    if let Some(caps) = str_re.captures(header) {
        let v = caps.get(1)?.as_str().trim();
        if !v.is_empty() {
            return Some(if v.starts_with('v') || v.starts_with('V') {
                v.to_string()
            } else {
                format!("v{v}")
            });
        }
    }

    let num_re = Regex::new(r#"#\s*define\s+VERSION_NUMBER\s+([0-9]+(?:\.[0-9]+)+)"#).ok()?;
    if let Some(caps) = num_re.captures(header) {
        return Some(format!("v{}", caps.get(1)?.as_str()));
    }

    let maj_re = Regex::new(r#"#\s*define\s+MAJOR_VERSION\s+([0-9]+)"#).ok()?;
    let min_re = Regex::new(r#"#\s*define\s+MINOR_VERSION\s+([0-9]+)"#).ok()?;
    let pat_re = Regex::new(r#"#\s*define\s+PATCH_VERSION\s+([0-9]+)"#).ok()?;
    if let (Some(maj), Some(min)) = (maj_re.captures(header), min_re.captures(header)) {
        let ma = maj.get(1)?.as_str();
        let mi = min.get(1)?.as_str();
        if let Some(pat) = pat_re.captures(header) {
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
}
