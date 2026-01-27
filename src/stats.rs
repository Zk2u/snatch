//! Download statistics tracking.
//!
//! This module provides thread-safe statistics collection for tracking
//! download progress, including counts of successful downloads, failures,
//! skipped files, and data transfer metrics.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Instant;

/// Thread-safe statistics for tracking download progress.
///
/// All counters use atomic operations, making this safe to share
/// across multiple async tasks or threads without external locking.
///
/// # Example
///
/// ```no_run
/// use snatch_cli::stats::Stats;
///
/// let stats = Stats::new();
/// stats.record_download(1024 * 1024); // 1 MB downloaded
/// stats.record_failure();
/// stats.record_overlay();
///
/// let summary = stats.summary();
/// println!("{}", summary);
/// ```
#[derive(Debug)]
pub struct Stats {
    /// Number of successfully downloaded files.
    downloaded: AtomicUsize,

    /// Number of files skipped (already exist).
    skipped: AtomicUsize,

    /// Number of failed downloads.
    failed: AtomicUsize,

    /// Number of overlays successfully burned onto images.
    overlays_burned: AtomicUsize,

    /// Total bytes downloaded.
    bytes: AtomicU64,

    /// When the download session started.
    start_time: Instant,
}

impl Default for Stats {
    fn default() -> Self {
        Self::new()
    }
}

impl Stats {
    /// Creates a new Stats instance with all counters at zero.
    ///
    /// The start time is recorded at creation for calculating throughput.
    pub fn new() -> Self {
        Stats {
            downloaded: AtomicUsize::new(0),
            skipped: AtomicUsize::new(0),
            failed: AtomicUsize::new(0),
            overlays_burned: AtomicUsize::new(0),
            bytes: AtomicU64::new(0),
            start_time: Instant::now(),
        }
    }

    /// Records a successful download.
    ///
    /// # Arguments
    ///
    /// * `bytes` - The number of bytes downloaded for this file.
    pub fn record_download(&self, bytes: u64) {
        self.downloaded.fetch_add(1, Ordering::Relaxed);
        self.bytes.fetch_add(bytes, Ordering::Relaxed);
    }

    /// Records a skipped file (already exists).
    pub fn record_skip(&self) {
        self.skipped.fetch_add(1, Ordering::Relaxed);
    }

    /// Records a failed download.
    pub fn record_failure(&self) {
        self.failed.fetch_add(1, Ordering::Relaxed);
    }

    /// Records a successfully burned overlay.
    pub fn record_overlay(&self) {
        self.overlays_burned.fetch_add(1, Ordering::Relaxed);
    }

    /// Returns the number of successfully downloaded files.
    pub fn downloaded(&self) -> usize {
        self.downloaded.load(Ordering::Relaxed)
    }

    /// Returns the number of skipped files.
    pub fn skipped(&self) -> usize {
        self.skipped.load(Ordering::Relaxed)
    }

    /// Returns the number of failed downloads.
    pub fn failed(&self) -> usize {
        self.failed.load(Ordering::Relaxed)
    }

    /// Returns the number of overlays burned.
    pub fn overlays_burned(&self) -> usize {
        self.overlays_burned.load(Ordering::Relaxed)
    }

    /// Returns the total bytes downloaded.
    pub fn bytes(&self) -> u64 {
        self.bytes.load(Ordering::Relaxed)
    }

    /// Returns the total megabytes downloaded.
    pub fn megabytes(&self) -> f64 {
        self.bytes() as f64 / 1024.0 / 1024.0
    }

    /// Returns the elapsed time since tracking began.
    pub fn elapsed_secs(&self) -> f64 {
        self.start_time.elapsed().as_secs_f64()
    }

    /// Returns the current download throughput in MB/s.
    pub fn throughput_mbps(&self) -> f64 {
        let elapsed = self.elapsed_secs();
        if elapsed > 0.0 {
            self.megabytes() / elapsed
        } else {
            0.0
        }
    }

    /// Generates a formatted summary string of the download session.
    ///
    /// Includes download count, total size, throughput, skipped count,
    /// failed count, and overlay count (if any overlays were burned).
    pub fn summary(&self) -> String {
        let mut lines = vec![
            "=".repeat(60),
            format!(
                "Downloaded: {} ({:.1} MB @ {:.2} MB/s) | Skipped: {} | Failed: {}",
                self.downloaded(),
                self.megabytes(),
                self.throughput_mbps(),
                self.skipped(),
                self.failed()
            ),
        ];

        let overlays = self.overlays_burned();
        if overlays > 0 {
            lines.push(format!("Overlays burned: {}", overlays));
        }

        lines.push("=".repeat(60));
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_new_stats_are_zero() {
        let stats = Stats::new();
        assert_eq!(stats.downloaded(), 0);
        assert_eq!(stats.skipped(), 0);
        assert_eq!(stats.failed(), 0);
        assert_eq!(stats.overlays_burned(), 0);
        assert_eq!(stats.bytes(), 0);
    }

    #[test]
    fn test_record_download() {
        let stats = Stats::new();
        stats.record_download(1024);
        stats.record_download(2048);

        assert_eq!(stats.downloaded(), 2);
        assert_eq!(stats.bytes(), 3072);
    }

    #[test]
    fn test_record_counters() {
        let stats = Stats::new();
        stats.record_skip();
        stats.record_skip();
        stats.record_failure();
        stats.record_overlay();
        stats.record_overlay();
        stats.record_overlay();

        assert_eq!(stats.skipped(), 2);
        assert_eq!(stats.failed(), 1);
        assert_eq!(stats.overlays_burned(), 3);
    }

    #[test]
    fn test_megabytes_conversion() {
        let stats = Stats::new();
        stats.record_download(1024 * 1024); // 1 MB

        assert!((stats.megabytes() - 1.0).abs() < 0.001);
    }
}
