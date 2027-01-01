#![allow(dead_code)]

use std::fs::{self, File, OpenOptions};
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result};
use image::codecs::png::{CompressionType, FilterType as PngFilterType, PngEncoder};
use image::imageops::FilterType;
use image::{DynamicImage, ExtendedColorType, ImageEncoder, ImageFormat, ImageReader, Limits};
use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::models::{
    sanitize_folder_name, AppNotification, AppSettings, InstalledMod, ModProfile,
};

const MAX_PROFILE_IMAGE_BYTES: u64 = 25 * 1024 * 1024;
const MAX_PROFILE_IMAGE_DIM: u32 = 8192;
const MAX_PROFILE_IMAGE_ALLOC: u64 = 128 * 1024 * 1024;
const PROFILE_COVER_W: u32 = 640;
const PROFILE_COVER_H: u32 = 360;

fn decode_image_limited(bytes: &[u8], format: ImageFormat) -> Result<DynamicImage> {
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_PROFILE_IMAGE_DIM);
    limits.max_image_height = Some(MAX_PROFILE_IMAGE_DIM);
    limits.max_alloc = Some(MAX_PROFILE_IMAGE_ALLOC);
    reader.limits(limits);
    reader.decode().map_err(Into::into)
}

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Returns `%LOCALAPPDATA%\sm64modmanager` on Windows (falling back to `./sm64mm_data`).
pub fn data_dir() -> PathBuf {
    dirs::data_local_dir()
        .map(|p| p.join("sm64modmanager"))
        .unwrap_or_else(|| PathBuf::from("./sm64mm_data"))
}

/// Directory storing cached mod thumbnails (`data_dir()/cache/thumbs`).
pub fn cache_dir() -> PathBuf {
    data_dir().join("cache").join("thumbs")
}

/// Directory storing temporary downloads and extraction scratch files (`data_dir()/tmp`).
pub fn temp_dir() -> PathBuf {
    data_dir().join("tmp")
}

/// Directory storing user-selected custom profile cover images (`data_dir()/profile_images`).
pub fn profile_images_dir() -> PathBuf {
    data_dir().join("profile_images")
}

/// Validates, center-crops to 16:9 (max 640x360), encodes as PNG, and atomically writes
/// a profile cover image inside `profile_images_dir()`.
pub fn save_profile_image(profile_id: &str, src_path: &Path) -> Result<PathBuf> {
    save_profile_image_in_dir(&profile_images_dir(), profile_id, src_path)
}

fn save_profile_image_in_dir(dest_dir: &Path, profile_id: &str, src_path: &Path) -> Result<PathBuf> {
    let meta = fs::metadata(src_path)
        .with_context(|| format!("Failed to inspect image {}", src_path.display()))?;
    if !meta.is_file() {
        anyhow::bail!("Image path is not a file: {}", src_path.display());
    }
    if meta.len() == 0 {
        anyhow::bail!("Image file is empty: {}", src_path.display());
    }
    if meta.len() > MAX_PROFILE_IMAGE_BYTES {
        anyhow::bail!(
            "Image file exceeds {} MB limit: {}",
            MAX_PROFILE_IMAGE_BYTES / (1024 * 1024),
            src_path.display()
        );
    }

    let bytes = fs::read(src_path)
        .with_context(|| format!("Failed to read image {}", src_path.display()))?;
    let format = image::guess_format(&bytes)
        .with_context(|| format!("Unsupported or corrupt image format: {}", src_path.display()))?;
    let img = decode_image_limited(&bytes, format)
        .with_context(|| format!("Failed to decode image {}", src_path.display()))?;

    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        anyhow::bail!("Image has invalid dimensions: {w}x{h}");
    }

    // Center-crop to 16:9 without distortion, then downscale only if larger than 640x360.
    let target_aspect = PROFILE_COVER_W as f64 / PROFILE_COVER_H as f64;
    let src_aspect = w as f64 / h as f64;
    let cropped = if (src_aspect - target_aspect).abs() > 0.01 {
        if src_aspect > target_aspect {
            let crop_w = ((h as f64 * target_aspect).round() as u32).clamp(1, w);
            let x = (w - crop_w) / 2;
            img.crop_imm(x, 0, crop_w, h)
        } else {
            let crop_h = ((w as f64 / target_aspect).round() as u32).clamp(1, h);
            let y = (h - crop_h) / 2;
            img.crop_imm(0, y, w, crop_h)
        }
    } else {
        img
    };

    let rgba = if cropped.width() > PROFILE_COVER_W || cropped.height() > PROFILE_COVER_H {
        cropped
            .resize_exact(PROFILE_COVER_W, PROFILE_COVER_H, FilterType::Lanczos3)
            .to_rgba8()
    } else {
        cropped.to_rgba8()
    };

    let mut png_bytes = Vec::new();
    let encoder = PngEncoder::new_with_quality(
        &mut png_bytes,
        CompressionType::Fast,
        PngFilterType::Sub,
    );
    encoder
        .write_image(
            rgba.as_raw(),
            rgba.width(),
            rgba.height(),
            ExtendedColorType::Rgba8,
        )
        .context("Failed to encode profile cover as PNG")?;

    let safe_id = sanitize_folder_name(profile_id);
    let dest = dest_dir.join(format!("{safe_id}.png"));
    write_bytes_atomic(&dest, &png_bytes)?;
    Ok(dest)
}

/// Copies an existing profile cover image for a duplicated profile inside `profile_images_dir()`.
pub fn copy_profile_image(src_image: &Path, new_profile_id: &str) -> Result<PathBuf> {
    copy_profile_image_in_dir(&profile_images_dir(), src_image, new_profile_id)
}

fn copy_profile_image_in_dir(
    dest_dir: &Path,
    src_image: &Path,
    new_profile_id: &str,
) -> Result<PathBuf> {
    // Fast path: already-normalized PNG inside `dest_dir` needs no re-decode/re-encode.
    if let (Ok(root), Ok(canon_src)) = (fs::canonicalize(dest_dir), fs::canonicalize(src_image)) {
        if canon_src.starts_with(&root) && canon_src.is_file() {
            let len = fs::metadata(&canon_src).map(|m| m.len()).unwrap_or(0);
            if len > 0 && len <= MAX_PROFILE_IMAGE_BYTES {
                if let Ok(bytes) = fs::read(&canon_src) {
                    if matches!(image::guess_format(&bytes), Ok(ImageFormat::Png)) {
                        let safe_id = sanitize_folder_name(new_profile_id);
                        let dest = dest_dir.join(format!("{safe_id}.png"));
                        if fs::canonicalize(&dest).ok().as_ref() != Some(&canon_src) {
                            write_bytes_atomic(&dest, &bytes)?;
                        }
                        return Ok(dest);
                    }
                }
            }
        }
    }
    save_profile_image_in_dir(dest_dir, new_profile_id, src_image)
}

/// Deletes a custom profile image strictly if it resolves inside `profile_images_dir()`.
pub fn delete_profile_image(image_path: &str) {
    delete_profile_image_in_dir(&profile_images_dir(), image_path);
}

fn delete_profile_image_in_dir(allowed_dir: &Path, image_path: &str) {
    let trimmed = image_path.trim();
    if trimmed.is_empty() {
        return;
    }
    let root = match fs::canonicalize(allowed_dir) {
        Ok(p) => p,
        Err(_) => return,
    };
    let candidate = match fs::canonicalize(Path::new(trimmed)) {
        Ok(p) => p,
        Err(_) => return,
    };
    if !candidate.starts_with(&root) || candidate == root {
        tracing::warn!(
            "Refusing to delete profile image outside {}: {}",
            root.display(),
            candidate.display()
        );
        return;
    }
    if candidate.is_file() {
        if let Err(err) = fs::remove_file(&candidate) {
            tracing::warn!("Failed to delete profile image {}: {err}", candidate.display());
        }
    }
}

/// Loads a profile cover image from disk as `(width, height, rgba_bytes)`.
pub fn load_profile_image_rgba(path: &Path) -> Result<(u32, u32, Vec<u8>)> {
    let bytes = fs::read(path)
        .with_context(|| format!("Failed to read profile image {}", path.display()))?;
    let format = image::guess_format(&bytes)
        .with_context(|| format!("Unsupported profile image format: {}", path.display()))?;
    let rgba = decode_image_limited(&bytes, format)
        .with_context(|| format!("Failed to decode profile image {}", path.display()))?
        .to_rgba8();
    let (w, h) = rgba.dimensions();
    Ok((w, h, rgba.into_raw()))
}

pub fn settings_path() -> PathBuf {
    data_dir().join("settings.json")
}

pub fn manifest_path() -> PathBuf {
    data_dir().join("manifest.json")
}

pub fn profiles_path() -> PathBuf {
    data_dir().join("profiles.json")
}

pub fn notifications_path() -> PathBuf {
    data_dir().join("notifications.json")
}

/// Writes raw bytes atomically with durability (`fsync = true`) by creating a sibling temp file,
/// syncing to disk, and renaming over `path` (retrying briefly on Windows sharing violations).
pub fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    write_bytes_atomic_opts(path, bytes, true)
}

/// Writes raw bytes atomically with optional `sync_all()`. Pass `fsync = false` only for
/// regenerable cache files to avoid expensive NTFS `FlushFileBuffers` stalls.
pub fn write_bytes_atomic_opts(path: &Path, bytes: &[u8], fsync: bool) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if !parent.is_dir() {
        fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create directory {}", parent.display()))?;
    }

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("data");
    let pid = std::process::id();

    let (tmp_path, mut file) = create_unique_temp_file(parent, file_name, pid)?;
    let write_res = (|| -> Result<()> {
        file.write_all(bytes).with_context(|| {
            format!("Failed to write temp file {}", tmp_path.display())
        })?;
        if fsync {
            file.sync_all().with_context(|| {
                format!("Failed to sync temp file {}", tmp_path.display())
            })?;
        }
        Ok(())
    })();
    drop(file);

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = rename_replace(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err).with_context(|| {
            format!(
                "Failed to replace {} with {}",
                path.display(),
                tmp_path.display()
            )
        });
    }

    Ok(())
}

fn create_unique_temp_file(parent: &Path, file_name: &str, pid: u32) -> Result<(PathBuf, File)> {
    for _ in 0..16 {
        let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".{file_name}.{pid}.{seq}.tmp"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(err).with_context(|| {
                    format!("Failed to create temp file {}", candidate.display())
                });
            }
        }
    }
    anyhow::bail!(
        "Could not allocate unique temp file beside {}/{file_name}",
        parent.display()
    );
}

fn rename_replace(tmp_path: &Path, target_path: &Path) -> std::io::Result<()> {
    let mut last_err = None;
    for attempt in 0..5 {
        match fs::rename(tmp_path, target_path) {
            Ok(()) => return Ok(()),
            Err(err) => {
                let transient = matches!(
                    err.kind(),
                    std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::WouldBlock
                ) || matches!(err.raw_os_error(), Some(5) | Some(32));
                last_err = Some(err);
                if !transient || attempt == 4 {
                    break;
                }
                thread::sleep(Duration::from_millis(15 << attempt));
            }
        }
    }
    Err(last_err.unwrap())
}

/// Serializes `value` as pretty JSON and writes it atomically to `path`.
pub fn write_json_atomic<T: Serialize + ?Sized>(path: &Path, value: &T) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(value)
        .with_context(|| format!("Failed to serialize JSON for {}", path.display()))?;
    write_bytes_atomic(path, &bytes)
}

fn load_json_or_default<T: DeserializeOwned + Default>(path: &Path, label: &str) -> T {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return T::default(),
        Err(err) => {
            tracing::warn!("Failed to read {label} at {}: {err}", path.display());
            return T::default();
        }
    };

    match serde_json::from_slice(&bytes) {
        Ok(val) => val,
        Err(err) => {
            tracing::warn!("Failed to parse {label} at {}: {err}", path.display());
            T::default()
        }
    }
}

pub fn load_settings() -> AppSettings {
    load_json_or_default(&settings_path(), "settings")
}

pub fn save_settings(settings: &AppSettings) -> Result<()> {
    write_json_atomic(&settings_path(), settings)
}

pub fn load_manifest() -> Vec<InstalledMod> {
    load_json_or_default(&manifest_path(), "manifest")
}

pub fn save_manifest(mods: &[InstalledMod]) -> Result<()> {
    write_json_atomic(&manifest_path(), mods)
}

pub fn load_profiles() -> Vec<ModProfile> {
    load_json_or_default(&profiles_path(), "profiles")
}

pub fn save_profiles(profiles: &[ModProfile]) -> Result<()> {
    write_json_atomic(&profiles_path(), profiles)
}

pub fn load_notifications() -> Vec<AppNotification> {
    load_json_or_default(&notifications_path(), "notifications")
}

pub fn save_notifications(notes: &[AppNotification]) -> Result<()> {
    write_json_atomic(&notifications_path(), notes)
}

/// Computes total file size in bytes without following symlinks or junctions.
pub fn dir_size_bytes(path: &Path) -> u64 {
    let root_meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(_) => return 0,
    };
    if root_meta.file_type().is_symlink() {
        return 0;
    }
    if root_meta.is_file() {
        return root_meta.len();
    }
    if !root_meta.is_dir() {
        return 0;
    }

    let mut total = 0u64;
    let mut stack = vec![path.to_path_buf()];

    while let Some(dir) = stack.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            // On Windows, `entry.file_type()` and `entry.metadata()` reuse `WIN32_FIND_DATA`
            // without issuing an extra `CreateFile`/`GetFileAttributes` syscall per file.
            let ft = match entry.file_type() {
                Ok(ft) => ft,
                Err(_) => match fs::symlink_metadata(entry.path()) {
                    Ok(meta) => meta.file_type(),
                    Err(_) => continue,
                },
            };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_file() {
                if let Ok(meta) = entry.metadata() {
                    total = total.saturating_add(meta.len());
                }
            } else if ft.is_dir() {
                stack.push(entry.path());
            }
        }
    }

    total
}

/// Deletes all entries inside `path` (preserving `path` itself) and returns freed bytes.
/// Does not follow symlinks or junctions outside `path`.
pub fn clear_cache_dir(path: &Path) -> Result<u64> {
    if !path.exists() {
        return Ok(0);
    }
    let root_meta = fs::symlink_metadata(path)
        .with_context(|| format!("Failed to inspect cache dir {}", path.display()))?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        anyhow::bail!("Cache path is not a regular directory: {}", path.display());
    }

    let mut freed = 0u64;
    for entry in fs::read_dir(path)
        .with_context(|| format!("Failed to read cache dir {}", path.display()))?
    {
        let entry = entry?;
        let entry_path = entry.path();
        let ft = match entry.file_type() {
            Ok(ft) => ft,
            Err(_) => match fs::symlink_metadata(&entry_path) {
                Ok(meta) => meta.file_type(),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                Err(err) => return Err(err.into()),
            },
        };

        if ft.is_symlink() {
            if fs::remove_file(&entry_path).is_err() {
                let _ = fs::remove_dir(&entry_path);
            }
        } else if ft.is_file() {
            let len = entry.metadata().map(|m| m.len()).unwrap_or(0);
            fs::remove_file(&entry_path)
                .with_context(|| format!("Failed to remove {}", entry_path.display()))?;
            freed = freed.saturating_add(len);
        } else if ft.is_dir() {
            let bytes = dir_size_bytes(&entry_path);
            fs::remove_dir_all(&entry_path)
                .with_context(|| format!("Failed to remove dir {}", entry_path.display()))?;
            freed = freed.saturating_add(bytes);
        }
    }

    Ok(freed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_test_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "sm64mm_storage_test_{}_{}_{}",
            tag,
            std::process::id(),
            TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn write_json_atomic_creates_and_replaces_without_leftover_tmp() {
        let dir = unique_test_dir("atomic");
        let target = dir.join("nested").join("settings.json");

        let s1 = AppSettings {
            download_concurrency: 3,
            ..AppSettings::default()
        };
        write_json_atomic(&target, &s1).unwrap();
        let read1: AppSettings = serde_json::from_slice(&fs::read(&target).unwrap()).unwrap();
        assert_eq!(read1.download_concurrency, 3);

        let s2 = AppSettings {
            download_concurrency: 5,
            ..AppSettings::default()
        };
        write_json_atomic(&target, &s2).unwrap();
        let read2: AppSettings = serde_json::from_slice(&fs::read(&target).unwrap()).unwrap();
        assert_eq!(read2.download_concurrency, 5);

        let entries: Vec<_> = fs::read_dir(target.parent().unwrap())
            .unwrap()
            .flatten()
            .collect();
        assert_eq!(entries.len(), 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_bytes_atomic_opts_no_fsync_works() {
        let dir = unique_test_dir("nofsync");
        let target = dir.join("cache.bin");
        write_bytes_atomic_opts(&target, b"hello", false).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"hello");

        write_bytes_atomic_opts(&target, b"world", false).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"world");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn profile_image_save_copy_load_and_guarded_delete() {
        let dir = unique_test_dir("profimg");
        let imgs_dir = dir.join("profile_images");
        let outside = dir.join("outside.png");

        // Build a synthetic 1000x1000 source PNG outside profile_images_dir.
        let src_img = image::RgbaImage::from_fn(1000, 1000, |x, y| {
            image::Rgba([(x % 256) as u8, (y % 256) as u8, 200, 255])
        });
        src_img.save_with_format(&outside, ImageFormat::Png).unwrap();

        let saved = save_profile_image_in_dir(&imgs_dir, "my:profile", &outside).unwrap();
        assert!(saved.starts_with(&imgs_dir));
        assert!(saved.is_file());

        let (w, h, rgba) = load_profile_image_rgba(&saved).unwrap();
        assert_eq!((w, h), (PROFILE_COVER_W, PROFILE_COVER_H));
        assert_eq!(rgba.len(), (w * h * 4) as usize);

        let copied = copy_profile_image_in_dir(&imgs_dir, &saved, "prof-copy").unwrap();
        assert!(copied.is_file());
        assert_ne!(copied, saved);

        // Guard must refuse deleting anything outside allowed_dir (including traversal paths).
        delete_profile_image_in_dir(&imgs_dir, outside.to_str().unwrap());
        assert!(outside.is_file());
        let traversal = imgs_dir.join("..").join("outside.png");
        delete_profile_image_in_dir(&imgs_dir, traversal.to_str().unwrap());
        assert!(outside.is_file());

        // Inside allowed_dir deletes cleanly.
        delete_profile_image_in_dir(&imgs_dir, saved.to_str().unwrap());
        assert!(!saved.exists());
        assert!(copied.is_file());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dir_size_and_clear_cache_work() {
        let dir = unique_test_dir("cache");
        let sub = dir.join("sub");
        fs::create_dir_all(&sub).unwrap();
        fs::write(dir.join("a.bin"), vec![1u8; 120]).unwrap();
        fs::write(sub.join("b.bin"), vec![2u8; 80]).unwrap();

        assert_eq!(dir_size_bytes(&dir), 200);
        let freed = clear_cache_dir(&dir).unwrap();
        assert_eq!(freed, 200);
        assert!(dir.is_dir());
        assert_eq!(dir_size_bytes(&dir), 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_json_or_default_handles_missing_and_corrupt_files() {
        let dir = unique_test_dir("corrupt");
        let missing = dir.join("missing.json");
        let loaded_missing: AppSettings = load_json_or_default(&missing, "missing");
        assert_eq!(loaded_missing, AppSettings::default());

        let corrupt = dir.join("corrupt.json");
        fs::write(&corrupt, b"{not valid json").unwrap();
        let loaded_corrupt: Vec<ModProfile> = load_json_or_default(&corrupt, "corrupt");
        assert!(loaded_corrupt.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }
}
