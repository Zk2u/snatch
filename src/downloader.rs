//! Asynchronous download functionality for Snapchat memories.
//!
//! This module handles all HTTP operations including:
//! - Obtaining CDN URLs from Snapchat's API
//! - Downloading media files (photos and videos)
//! - Managing concurrent downloads with configurable limits
//!
//! # Architecture
//!
//! Downloads are performed asynchronously using Tokio and reqwest. A semaphore
//! controls the maximum number of concurrent downloads to avoid overwhelming
//! the network or the Snapchat API.
//!
//! # Example
//!
//! ```no_run
//! use snatch::downloader::Downloader;
//! use std::path::Path;
//!
//! #[tokio::main]
//! async fn main() -> anyhow::Result<()> {
//!     let downloader = Downloader::new(40)?; // 40 concurrent downloads
//!
//!     // Download a single memory
//!     let result = downloader.download_memory(
//!         "https://app.snapchat.com/...",
//!         Path::new("./downloads"),
//!         "2023-05-15_14-32-10",
//!     ).await?;
//!
//!     Ok(())
//! }
//! ```

use anyhow::{Context, Result};
use reqwest::Client;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;

/// Default timeout for HTTP requests in seconds.
const DEFAULT_TIMEOUT_SECS: u64 = 30;

/// Result of a successful download operation.
#[derive(Debug, Clone)]
pub struct DownloadResult {
    /// Path where the file was saved.
    pub output_path: PathBuf,

    /// File extension (e.g., ".jpg" or ".mp4").
    pub extension: String,

    /// Number of bytes downloaded.
    pub bytes: u64,
}

/// HTTP client wrapper for downloading Snapchat memories.
///
/// Manages connection pooling, timeouts, and concurrent download limits.
/// The client is designed to be cloned cheaply and shared across tasks.
#[derive(Clone)]
pub struct Downloader {
    /// The underlying HTTP client (connection-pooled).
    client: Client,

    /// Semaphore for limiting concurrent downloads.
    semaphore: Arc<Semaphore>,
}

impl Downloader {
    /// Creates a new Downloader with the specified concurrency limit.
    ///
    /// # Arguments
    ///
    /// * `max_concurrent` - Maximum number of simultaneous downloads.
    ///
    /// # Returns
    ///
    /// A Result containing the new Downloader or an error if client creation fails.
    ///
    /// # Example
    ///
    /// ```no_run
    /// use snatch::downloader::Downloader;
    ///
    /// let downloader = Downloader::new(40).unwrap(); // Allow 40 concurrent downloads
    /// ```
    pub fn new(max_concurrent: usize) -> Result<Self> {
        let client = Client::builder()
            .timeout(Duration::from_secs(DEFAULT_TIMEOUT_SECS))
            .pool_max_idle_per_host(max_concurrent)
            .build()
            .context("Failed to create HTTP client")?;

        let semaphore = Arc::new(Semaphore::new(max_concurrent));

        Ok(Self { client, semaphore })
    }

    /// Obtains the CDN download URL from Snapchat's API.
    ///
    /// Snapchat's data export provides API endpoints that must be POSTed to
    /// in order to receive a temporary CDN URL for the actual media file.
    ///
    /// # Arguments
    ///
    /// * `download_link` - The Snapchat API endpoint from the JSON export.
    ///
    /// # Returns
    ///
    /// The CDN URL string that can be used to download the actual media.
    ///
    /// # Errors
    ///
    /// Returns an error if the request fails or returns a non-success status.
    pub async fn get_cdn_url(&self, download_link: &str) -> Result<String> {
        let response = self
            .client
            .post(download_link)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .header("Content-Length", "0")
            .body("")
            .send()
            .await
            .with_context(|| format!("Failed to POST to {}", download_link))?;

        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            anyhow::bail!(
                "API returned HTTP {} {}: {}",
                status.as_u16(),
                status.canonical_reason().unwrap_or("Unknown"),
                if body.is_empty() {
                    "(empty response)"
                } else {
                    &body
                }
            );
        }

        let cdn_url = response
            .text()
            .await
            .context("Failed to read API response")?;

        Ok(cdn_url.trim().to_string())
    }

    /// Downloads a file from a URL and saves it to disk.
    ///
    /// # Arguments
    ///
    /// * `url` - The URL to download from.
    /// * `output_path` - Where to save the downloaded file.
    ///
    /// # Returns
    ///
    /// The number of bytes downloaded.
    ///
    /// # Errors
    ///
    /// Returns an error if the download fails or the file cannot be written.
    pub async fn download_file(&self, url: &str, output_path: &Path) -> Result<u64> {
        let response = self
            .client
            .get(url)
            .send()
            .await
            .with_context(|| format!("Failed to GET {}", url))?;

        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            anyhow::bail!(
                "CDN returned HTTP {} {}: {}",
                status.as_u16(),
                status.canonical_reason().unwrap_or("Unknown"),
                if body.len() > 200 {
                    &body[..200]
                } else {
                    &body
                }
            );
        }

        let bytes = response.bytes().await.with_context(|| {
            "Failed to read response body (timeout or connection reset)".to_string()
        })?;

        let bytes_len = bytes.len() as u64;

        // Reject 0-byte downloads as errors
        if bytes_len == 0 {
            anyhow::bail!("Downloaded file is empty (0 bytes)");
        }

        tokio::fs::write(output_path, &bytes)
            .await
            .with_context(|| format!("Failed to write file: {}", output_path.display()))?;

        Ok(bytes_len)
    }

    /// Downloads a Snapchat memory, handling the full flow.
    ///
    /// This method:
    /// 1. Acquires a semaphore permit to respect concurrency limits
    /// 2. Gets the CDN URL from Snapchat's API
    /// 3. Determines the file extension from the CDN URL
    /// 4. Downloads and saves the file
    ///
    /// # Arguments
    ///
    /// * `download_link` - The Snapchat API endpoint from the JSON export.
    /// * `output_dir` - Directory to save the downloaded file.
    /// * `filename_base` - Base filename without extension (e.g., "2023-05-15_14-32-10").
    ///
    /// # Returns
    ///
    /// A `DownloadResult` containing the output path, extension, and byte count.
    ///
    /// # Errors
    ///
    /// Returns an error if any step of the download process fails.
    pub async fn download_memory(
        &self,
        download_link: &str,
        output_dir: &Path,
        filename_base: &str,
    ) -> Result<DownloadResult> {
        // Acquire semaphore permit to limit concurrency
        let _permit = self
            .semaphore
            .acquire()
            .await
            .context("Semaphore closed unexpectedly")?;

        // Get the CDN URL
        let cdn_url = self.get_cdn_url(download_link).await?;

        // Extract file extension from CDN URL
        let extension = extract_extension(&cdn_url);

        // Build output path
        let output_path = output_dir.join(format!("{}{}", filename_base, extension));

        // Download the file
        let bytes = self.download_file(&cdn_url, &output_path).await?;

        Ok(DownloadResult {
            output_path,
            extension,
            bytes,
        })
    }

    /// Checks if a memory file already exists.
    ///
    /// Checks for both .jpg and .mp4 extensions since we don't know
    /// the actual extension until we query the API.
    ///
    /// # Arguments
    ///
    /// * `output_dir` - Directory where files are saved.
    /// * `filename_base` - Base filename without extension.
    ///
    /// # Returns
    ///
    /// `true` if a file with this base name already exists.
    pub fn file_exists(output_dir: &Path, filename_base: &str) -> bool {
        let jpg_path = output_dir.join(format!("{}.jpg", filename_base));
        let mp4_path = output_dir.join(format!("{}.mp4", filename_base));

        jpg_path.exists() || mp4_path.exists()
    }
}

/// Extracts the file extension from a CDN URL.
///
/// The URL typically looks like:
/// `https://...s3.amazonaws.com/.../file.jpg?X-Amz-Algorithm=...`
///
/// This function extracts the extension from the path component
/// before the query string.
///
/// # Arguments
///
/// * `url` - The CDN URL to parse.
///
/// # Returns
///
/// The file extension including the dot (e.g., ".jpg"), or ".jpg" as default.
fn extract_extension(url: &str) -> String {
    url.split('?')
        .next()
        .and_then(|path| Path::new(path).extension())
        .and_then(|ext| ext.to_str())
        .map(|ext| format!(".{}", ext))
        .unwrap_or_else(|| ".jpg".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_extension_jpg() {
        let url = "https://s3.amazonaws.com/bucket/file.jpg?X-Amz-Algorithm=AWS4";
        assert_eq!(extract_extension(url), ".jpg");
    }

    #[test]
    fn test_extract_extension_mp4() {
        let url = "https://s3.amazonaws.com/bucket/video.mp4?signature=abc123";
        assert_eq!(extract_extension(url), ".mp4");
    }

    #[test]
    fn test_extract_extension_no_query() {
        let url = "https://example.com/path/to/image.png";
        assert_eq!(extract_extension(url), ".png");
    }

    #[test]
    fn test_extract_extension_no_extension() {
        let url = "https://example.com/path/to/file";
        assert_eq!(extract_extension(url), ".jpg");
    }

    #[test]
    fn test_extract_extension_empty() {
        let url = "";
        assert_eq!(extract_extension(url), ".jpg");
    }

    #[test]
    fn test_file_exists_neither() {
        // Test with a path that definitely doesn't exist
        let exists = Downloader::file_exists(Path::new("/nonexistent/path"), "test");
        assert!(!exists);
    }

    #[tokio::test]
    async fn test_downloader_creation() {
        let downloader = Downloader::new(10);
        assert!(downloader.is_ok());
    }
}
