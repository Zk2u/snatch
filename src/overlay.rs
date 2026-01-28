//! Overlay image handling and compositing.
//!
//! This module provides functionality for finding Snapchat overlay files and
//! burning (compositing) them onto the main images and videos. Overlays are PNG
//! files with transparency that contain stickers, text, drawings, and other
//! decorations that were added to snaps.
//!
//! # Image Overlays
//!
//! Image overlays are composited directly using the `image` crate with alpha
//! blending.
//!
//! # Video Overlays
//!
//! Video overlays require FFmpeg to be installed on the system. The overlay is
//! applied to all frames of the video using FFmpeg's filter system.

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use image::ImageReader;
use image::{ImageFormat, RgbaImage};
use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// Index of overlay files for efficient lookup.
///
/// Pre-scans a directory and builds a map from media IDs to overlay file paths,
/// enabling O(1) lookups when processing many images.
#[derive(Debug, Clone)]
pub struct OverlayIndex {
    /// Map from lowercase media ID to overlay file path.
    overlays: HashMap<String, PathBuf>,
}

impl OverlayIndex {
    /// Creates a new overlay index by scanning a directory.
    ///
    /// Searches for files containing "overlay" in their name and extracts
    /// the media ID from the filename for indexing.
    ///
    /// # Arguments
    ///
    /// * `overlays_dir` - Directory containing overlay PNG files.
    ///
    /// # Returns
    ///
    /// An `OverlayIndex` that can be used for efficient overlay lookups.
    ///
    /// # Example
    ///
    /// ```no_run
    /// use std::path::Path;
    /// use snatch_cli::overlay::OverlayIndex;
    ///
    /// let index = OverlayIndex::new(Path::new("memories/"));
    /// println!("Found {} overlay files", index.len());
    /// ```
    pub fn new(overlays_dir: &Path) -> Self {
        let mut overlays = HashMap::new();

        if let Ok(entries) = std::fs::read_dir(overlays_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if let Some(filename) = path.file_name().and_then(|f| f.to_str()) {
                    let filename_lower = filename.to_lowercase();

                    // Only index overlay files
                    if filename_lower.contains("overlay") {
                        // Extract media ID from filename
                        // Format: YYYY-MM-DD_<uuid>-overlay.png
                        if let Some(media_id) = extract_media_id_from_filename(&filename_lower) {
                            overlays.insert(media_id, path);
                        }
                    }
                }
            }
        }

        Self { overlays }
    }

    /// Returns the number of indexed overlay files.
    pub fn len(&self) -> usize {
        self.overlays.len()
    }

    /// Finds an overlay file for the given media ID.
    ///
    /// # Arguments
    ///
    /// * `media_id` - The media ID to search for (case-insensitive).
    ///
    /// # Returns
    ///
    /// The path to the overlay file if found, or `None` if no match exists.
    pub fn find(&self, media_id: &str) -> Option<&PathBuf> {
        self.overlays.get(&media_id.to_lowercase())
    }
}

/// Extracts a media ID from an overlay filename.
///
/// Overlay files have the format: `YYYY-MM-DD_<uuid>-overlay.png`
/// This function extracts the UUID portion.
fn extract_media_id_from_filename(filename: &str) -> Option<String> {
    // Remove extension and "-overlay" suffix
    let base = filename
        .strip_suffix(".png")
        .or_else(|| filename.strip_suffix(".jpg"))?;

    let base = base.strip_suffix("-overlay")?;

    // Extract UUID after the date prefix (YYYY-MM-DD_)
    // The format is: YYYY-MM-DD_<uuid>-main or YYYY-MM-DD_<uuid>-overlay
    if let Some(underscore_pos) = base.find('_') {
        let uuid_part = &base[underscore_pos + 1..];
        // Remove any "-main" suffix if present
        let uuid = uuid_part.strip_suffix("-main").unwrap_or(uuid_part);
        return Some(uuid.to_lowercase());
    }

    None
}

/// Loads an image using content-based format detection.
///
/// This is necessary because Snapchat exports some overlay files as WebP
/// but with a .png extension. The standard `image::open()` trusts the
/// extension, so we need to detect the format from the file contents.
fn load_image_auto_format(path: &Path) -> Result<image::DynamicImage> {
    let bytes =
        std::fs::read(path).with_context(|| format!("Failed to read file: {}", path.display()))?;

    // Use ImageReader with format guessing from content
    let reader = ImageReader::new(Cursor::new(&bytes))
        .with_guessed_format()
        .with_context(|| "Failed to guess image format")?;

    let format = reader.format();

    reader
        .decode()
        .with_context(|| format!("Failed to decode image (detected format: {:?})", format))
}

/// Burns an overlay PNG onto a main image.
///
/// Composites the overlay onto the base image using alpha blending.
/// The overlay is expected to be a PNG with transparency.
///
/// # Arguments
///
/// * `image_path` - Path to the base image (will be overwritten).
/// * `overlay_path` - Path to the overlay PNG file.
///
/// # Returns
///
/// `Ok(())` on success, or an error if compositing fails.
///
/// # Example
///
/// ```no_run
/// use std::path::Path;
/// use snatch_cli::overlay::burn_overlay;
///
/// burn_overlay(
///     Path::new("photo.jpg"),
///     Path::new("photo-overlay.png"),
/// ).unwrap();
/// ```
pub fn burn_overlay(image_path: &Path, overlay_path: &Path) -> Result<()> {
    // Load the base image
    let base = image::open(image_path)
        .with_context(|| format!("Failed to open base image: {}", image_path.display()))?;

    // Load the overlay - use content-based format detection because Snapchat
    // exports some overlays as WebP files with .png extension
    let overlay = load_image_auto_format(overlay_path)
        .with_context(|| format!("Failed to open overlay: {}", overlay_path.display()))?;

    // Convert both to RGBA
    let base_rgba = base.to_rgba8();
    let overlay_rgba = overlay.to_rgba8();

    // Composite the images
    let result = composite_images(&base_rgba, &overlay_rgba);

    // Determine output format based on extension
    let format = match image_path.extension().and_then(|e| e.to_str()) {
        Some("jpg") | Some("jpeg") => ImageFormat::Jpeg,
        Some("png") => ImageFormat::Png,
        _ => ImageFormat::Jpeg, // Default to JPEG
    };

    // Save the result - convert to RGB for JPEG (doesn't support alpha)
    if format == ImageFormat::Jpeg {
        let rgb_result = image::DynamicImage::ImageRgba8(result).to_rgb8();
        rgb_result
            .save_with_format(image_path, format)
            .with_context(|| {
                format!("Failed to save composited image: {}", image_path.display())
            })?;
    } else {
        result
            .save_with_format(image_path, format)
            .with_context(|| {
                format!("Failed to save composited image: {}", image_path.display())
            })?;
    }

    Ok(())
}

/// Composites two RGBA images using alpha blending.
///
/// The overlay is resized to match the base image dimensions if necessary.
/// Alpha blending formula: result = overlay * alpha + base * (1 - alpha)
fn composite_images(base: &RgbaImage, overlay: &RgbaImage) -> RgbaImage {
    let (width, height) = base.dimensions();

    // Resize overlay if dimensions don't match
    let overlay_resized = if overlay.dimensions() != (width, height) {
        image::imageops::resize(
            overlay,
            width,
            height,
            image::imageops::FilterType::Lanczos3,
        )
    } else {
        overlay.clone()
    };

    let mut result = base.clone();

    for y in 0..height {
        for x in 0..width {
            let base_pixel = base.get_pixel(x, y);
            let overlay_pixel = overlay_resized.get_pixel(x, y);

            // Alpha blend
            let alpha = overlay_pixel[3] as f32 / 255.0;
            let inv_alpha = 1.0 - alpha;

            let r = (overlay_pixel[0] as f32 * alpha + base_pixel[0] as f32 * inv_alpha) as u8;
            let g = (overlay_pixel[1] as f32 * alpha + base_pixel[1] as f32 * inv_alpha) as u8;
            let b = (overlay_pixel[2] as f32 * alpha + base_pixel[2] as f32 * inv_alpha) as u8;
            let a = ((overlay_pixel[3] as f32 * alpha + base_pixel[3] as f32 * inv_alpha) as u8)
                .max(base_pixel[3]);

            result.put_pixel(x, y, image::Rgba([r, g, b, a]));
        }
    }

    result
}

// ============================================================================
// FFmpeg Video Overlay Support
// ============================================================================

/// Cached result of FFmpeg availability check.
static FFMPEG_AVAILABLE: OnceLock<bool> = OnceLock::new();

/// Checks if FFmpeg is available on the system.
///
/// The result is cached after the first call for efficiency.
///
/// # Returns
///
/// `true` if FFmpeg is installed and accessible, `false` otherwise.
///
/// # Example
///
/// ```
/// use snatch_cli::overlay::is_ffmpeg_available;
///
/// if is_ffmpeg_available() {
///     println!("FFmpeg is available for video processing");
/// } else {
///     println!("FFmpeg not found - video overlays will be skipped");
/// }
/// ```
pub fn is_ffmpeg_available() -> bool {
    *FFMPEG_AVAILABLE.get_or_init(|| {
        Command::new("ffmpeg")
            .arg("-version")
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false)
    })
}

/// Burns an overlay PNG onto a video file using FFmpeg.
///
/// This function:
/// 1. Creates a temporary output file
/// 2. Runs FFmpeg to composite the overlay onto all video frames
/// 3. Preserves the original audio stream
/// 4. Replaces the original file with the processed version
///
/// # Arguments
///
/// * `video_path` - Path to the video file (will be overwritten).
/// * `overlay_path` - Path to the overlay PNG file.
///
/// # Returns
///
/// `Ok(())` on success, or an error if FFmpeg fails or isn't available.
///
/// # Requirements
///
/// FFmpeg must be installed and accessible in the system PATH.
///
/// # Example
///
/// ```no_run
/// use std::path::Path;
/// use snatch_cli::overlay::burn_video_overlay;
///
/// burn_video_overlay(
///     Path::new("video.mp4"),
///     Path::new("video-overlay.png"),
/// ).unwrap();
/// ```
pub fn burn_video_overlay(
    video_path: &Path,
    overlay_path: &Path,
    date: &DateTime<Utc>,
    latitude: Option<f64>,
    longitude: Option<f64>,
) -> Result<()> {
    if !is_ffmpeg_available() {
        anyhow::bail!("FFmpeg is not available on this system");
    }

    // Create a temporary output path
    let temp_output = video_path.with_extension("temp.mp4");

    // Convert overlay to temp PNG to avoid FFmpeg WebP decoding issues
    // (Snapchat exports some overlays as WebP with .png extension, and
    // FFmpeg's WebP decoder can't handle all of them)
    let temp_overlay = video_path.with_extension("temp_overlay.png");

    // Load overlay using our robust format detection and save as proper PNG
    let overlay_img = load_image_auto_format(overlay_path)
        .with_context(|| format!("Failed to load overlay: {}", overlay_path.display()))?;
    overlay_img
        .save_with_format(&temp_overlay, ImageFormat::Png)
        .with_context(|| "Failed to save temporary overlay PNG")?;

    // Helper to clean up temp files on failure
    let cleanup_temp = || {
        let _ = std::fs::remove_file(&temp_output);
        let _ = std::fs::remove_file(&temp_overlay);
    };

    // Format creation time as ISO 8601 for FFmpeg
    let creation_time = date.format("%Y-%m-%dT%H:%M:%SZ").to_string();

    // Format location as ISO 6709 (e.g., "+40.7128-074.0060/")
    let location = match (latitude, longitude) {
        (Some(lat), Some(lon)) => Some(format!("{:+.6}{:+.6}/", lat, lon)),
        _ => None,
    };

    // Build FFmpeg command:
    // -i input.mp4          : input video
    // -i overlay.png        : input overlay image
    // -filter_complex       : use complex filtergraph
    //   scale2ref scales overlay [1:v] to match video [0:v] dimensions
    //   then overlay the scaled image on the video
    // -map_metadata 0       : copy metadata from first input (the video)
    // -metadata creation_time: set the correct creation timestamp
    // -c:a copy             : copy audio stream without re-encoding
    // -y                    : overwrite output file without asking
    let mut args = vec![
        "-i".to_string(),
        video_path.to_str().unwrap_or_default().to_string(),
        "-i".to_string(),
        temp_overlay.to_str().unwrap_or_default().to_string(),
        "-filter_complex".to_string(),
        "[1:v][0:v]scale2ref[ovr][base];[base][ovr]overlay=0:0:format=auto".to_string(),
        "-map_metadata".to_string(),
        "0".to_string(),
        "-metadata".to_string(),
        format!("creation_time={}", creation_time),
    ];

    if let Some(ref loc) = location {
        args.push("-metadata".to_string());
        args.push(format!("location={}", loc));
    }

    args.extend([
        "-c:a".to_string(),
        "copy".to_string(),
        "-y".to_string(),
        temp_output.to_str().unwrap_or_default().to_string(),
    ]);

    let output = Command::new("ffmpeg")
        .args(&args)
        .output()
        .with_context(|| {
            cleanup_temp();
            "Failed to execute FFmpeg"
        })?;

    let stderr = String::from_utf8_lossy(&output.stderr);

    if !output.status.success() {
        cleanup_temp();
        anyhow::bail!("FFmpeg failed: {}", stderr);
    }

    // Verify temp output was created
    if !temp_output.exists() {
        cleanup_temp();
        anyhow::bail!(
            "FFmpeg did not create output file. Video: {}, Expected temp: {}, FFmpeg stderr: {}",
            video_path.display(),
            temp_output.display(),
            stderr
        );
    }

    // Replace original file with processed version
    if let Err(e) = std::fs::rename(&temp_output, video_path) {
        let temp_size = std::fs::metadata(&temp_output)
            .map(|m| m.len())
            .unwrap_or(0);
        let orig_size = std::fs::metadata(video_path).map(|m| m.len()).unwrap_or(0);
        cleanup_temp();
        anyhow::bail!(
            "Failed to replace {} with processed video: {} (temp_file: {}, temp_size: {}, orig_size: {})",
            video_path.display(),
            e,
            temp_output.display(),
            temp_size,
            orig_size
        );
    }

    // Clean up temp overlay file
    let _ = std::fs::remove_file(&temp_overlay);

    Ok(())
}

/// Fixes the embedded creation_time and location metadata in an MP4 file.
///
/// Snapchat exports often have incorrect embedded timestamps that reflect
/// when the export was processed rather than when the memory was captured.
/// This function re-muxes the video with the correct timestamp without
/// re-encoding, making it very fast.
///
/// # Arguments
///
/// * `video_path` - Path to the MP4 file to fix.
/// * `date` - The correct capture date to embed in the file.
/// * `latitude` - Optional GPS latitude coordinate.
/// * `longitude` - Optional GPS longitude coordinate.
///
/// # Returns
///
/// `Ok(())` if successful, or an error if FFmpeg fails.
pub fn fix_video_metadata(
    video_path: &Path,
    date: &DateTime<Utc>,
    latitude: Option<f64>,
    longitude: Option<f64>,
) -> Result<()> {
    if !is_ffmpeg_available() {
        anyhow::bail!("FFmpeg is not available on this system");
    }

    // Create a temporary output path
    let temp_output = video_path.with_extension("temp_fixed.mp4");

    // Format creation time as ISO 8601 for FFmpeg
    let creation_time = date.format("%Y-%m-%dT%H:%M:%SZ").to_string();

    // Format location as ISO 6709 (e.g., "+40.7128-074.0060/")
    let location = match (latitude, longitude) {
        (Some(lat), Some(lon)) => Some(format!("{:+.6}{:+.6}/", lat, lon)),
        _ => None,
    };

    // Build FFmpeg args
    let mut args = vec![
        "-i".to_string(),
        video_path.to_str().unwrap_or_default().to_string(),
        "-c".to_string(),
        "copy".to_string(),
        "-metadata".to_string(),
        format!("creation_time={}", creation_time),
    ];

    if let Some(ref loc) = location {
        args.push("-metadata".to_string());
        args.push(format!("location={}", loc));
    }

    args.extend([
        "-y".to_string(),
        temp_output.to_str().unwrap_or_default().to_string(),
    ]);

    let output = Command::new("ffmpeg")
        .args(&args)
        .output()
        .with_context(|| {
            let _ = std::fs::remove_file(&temp_output);
            "Failed to execute FFmpeg"
        })?;

    let stderr = String::from_utf8_lossy(&output.stderr);

    if !output.status.success() {
        let _ = std::fs::remove_file(&temp_output);
        anyhow::bail!("FFmpeg failed: {}", stderr);
    }

    // Verify temp output was created
    if !temp_output.exists() {
        anyhow::bail!(
            "FFmpeg did not create output file. Video: {}, Expected temp: {}, FFmpeg stderr: {}",
            video_path.display(),
            temp_output.display(),
            stderr
        );
    }

    // Replace original file with fixed version
    if let Err(e) = std::fs::rename(&temp_output, video_path) {
        let temp_size = std::fs::metadata(&temp_output)
            .map(|m| m.len())
            .unwrap_or(0);
        let orig_size = std::fs::metadata(video_path).map(|m| m.len()).unwrap_or(0);
        let _ = std::fs::remove_file(&temp_output);
        anyhow::bail!(
            "Failed to replace {} with fixed video: {} (temp_file: {}, temp_size: {}, orig_size: {})",
            video_path.display(),
            e,
            temp_output.display(),
            temp_size,
            orig_size
        );
    }

    Ok(())
}

/// Burns an overlay onto a media file (image or video).
///
/// Automatically detects the file type and uses the appropriate method:
/// - JPEG images: Direct compositing with the `image` crate
/// - MP4 videos: FFmpeg-based overlay (if FFmpeg is available)
///
/// # Arguments
///
/// * `media_path` - Path to the media file (will be overwritten).
/// * `overlay_path` - Path to the overlay PNG file.
///
/// # Returns
///
/// `Ok(true)` if overlay was burned, `Ok(false)` if skipped (e.g., FFmpeg not
/// available for video), or an error if processing fails.
///
/// # Example
///
/// ```no_run
/// use std::path::Path;
/// use snatch_cli::overlay::burn_overlay_auto;
///
/// let date = Utc::now();
/// let burned = burn_overlay_auto(
///     Path::new("media.mp4"),
///     Path::new("media-overlay.png"),
///     &date,
///     Some(40.7128),
///     Some(-74.0060),
/// ).unwrap();
///
/// if burned {
///     println!("Overlay applied successfully");
/// }
/// ```
pub fn burn_overlay_auto(
    media_path: &Path,
    overlay_path: &Path,
    date: &DateTime<Utc>,
    latitude: Option<f64>,
    longitude: Option<f64>,
) -> Result<bool> {
    let extension = media_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_lowercase())
        .unwrap_or_default();

    match extension.as_str() {
        "jpg" | "jpeg" => {
            burn_overlay(media_path, overlay_path)?;
            Ok(true)
        }
        "mp4" | "mov" | "avi" | "mkv" => {
            if is_ffmpeg_available() {
                burn_video_overlay(media_path, overlay_path, date, latitude, longitude)?;
                Ok(true)
            } else {
                // FFmpeg not available, skip video overlay
                Ok(false)
            }
        }
        _ => {
            // Unknown format, skip
            Ok(false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_media_id_from_filename() {
        let id = extract_media_id_from_filename(
            "2021-10-25_96e621b2-25a1-b883-91b4-7073a86c1755-overlay.png",
        );
        assert_eq!(id, Some("96e621b2-25a1-b883-91b4-7073a86c1755".to_string()));
    }

    #[test]
    fn test_extract_media_id_uppercase() {
        let id = extract_media_id_from_filename(
            "2021-10-25_6C20EDA8-3EDC-4FC8-B712-5BE4F6FF6943-overlay.png",
        );
        assert_eq!(id, Some("6c20eda8-3edc-4fc8-b712-5be4f6ff6943".to_string()));
    }

    #[test]
    fn test_extract_media_id_invalid() {
        let id = extract_media_id_from_filename("random-file.png");
        assert_eq!(id, None);
    }

    #[test]
    fn test_overlay_index_empty_dir() {
        let index = OverlayIndex::new(Path::new("/nonexistent/path"));
        assert_eq!(index.len(), 0);
    }

    #[test]
    fn test_ffmpeg_availability_check() {
        // This test just verifies the function doesn't panic
        let _ = is_ffmpeg_available();
    }

    #[test]
    fn test_burn_overlay_auto_unknown_extension() {
        // Should return Ok(false) for unknown extensions
        let date = Utc::now();
        let result = burn_overlay_auto(
            Path::new("file.xyz"),
            Path::new("overlay.png"),
            &date,
            Some(40.7128),
            Some(-74.0060),
        );
        // This will fail because the file doesn't exist, but tests the logic path
        assert!(result.is_err() || matches!(result, Ok(false)));
    }
}
