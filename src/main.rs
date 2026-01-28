//! Snatch - Snapchat Memories Downloader
//!
//! Snatch your memories back from Snapchat. A high-performance tool for
//! downloading Snapchat memories from a data export.
//! Downloads photos and videos, burns overlay images, embeds EXIF metadata,
//! and sets correct file timestamps.
//!
//! # Features
//!
//! - Concurrent async downloads with configurable limits
//! - Pipelined processing with real-time progress feedback
//! - Overlay burning for images and videos (FFmpeg required for videos)
//! - EXIF metadata embedding (dates and GPS coordinates)
//! - Automatic file timestamp correction
//! - Resume support (skips existing files)
//!
//! # Usage
//!
//! ```bash
//! snatch path/to/memories_history.json -o ./downloads
//! ```

mod downloader;
mod exif;
mod memory;
mod overlay;
mod stats;

use anyhow::{Context, Result};
use clap::Parser;
use filetime::FileTime;
use futures::stream::{StreamExt, iter as stream_iter};
use indicatif::{MultiProgress, ProgressBar, ProgressStyle};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::mpsc;

use crate::downloader::Downloader;
use crate::memory::{Memory, load_memories};
use crate::overlay::OverlayIndex;
use crate::stats::Stats;

/// Command-line arguments for Snatch.
#[derive(Parser, Debug)]
#[command(
    name = "snatch",
    about = "Snatch your memories back from Snapchat",
    version,
    author
)]
struct Args {
    /// Path to memories_history.json file from Snapchat data export.
    #[arg(default_value = "json/memories_history.json")]
    json_file: PathBuf,

    /// Output directory for downloaded files.
    #[arg(short, long, default_value = "./downloads")]
    output: PathBuf,

    /// Maximum number of concurrent downloads.
    ///
    /// Higher values increase throughput but use more bandwidth and memory.
    #[arg(short, long, default_value_t = 40)]
    concurrent: usize,

    /// Disable EXIF metadata embedding.
    ///
    /// By default, EXIF data (capture date, GPS coordinates) is embedded
    /// into downloaded JPEG files.
    #[arg(long)]
    no_exif: bool,

    /// Re-download existing files instead of skipping them.
    #[arg(long)]
    no_skip_existing: bool,

    /// Burn overlay images onto photos.
    ///
    /// When enabled (default), PNG overlay files containing stickers,
    /// text, and drawings are composited onto the main images.
    #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
    burn_overlays: bool,

    /// Directory containing overlay PNG files.
    ///
    /// If not specified, the tool will attempt to auto-detect the
    /// overlays directory relative to the JSON file location.
    #[arg(long)]
    overlays_dir: Option<PathBuf>,

    /// Number of worker threads for post-processing.
    ///
    /// Defaults to the number of CPU cores.
    #[arg(long)]
    workers: Option<usize>,
}

/// Information about a downloaded file pending post-processing.
#[derive(Debug, Clone)]
struct PendingFile {
    /// Path to the downloaded file.
    path: PathBuf,
    /// The memory metadata.
    memory: Memory,
    /// File extension (e.g., ".jpg").
    extension: String,
    /// Path to overlay file if one exists.
    overlay_path: Option<PathBuf>,
}

/// Counters for tracking processing progress across workers.
#[derive(Debug, Default)]
struct ProcessingCounters {
    overlays_applied: AtomicUsize,
    metadata_applied: AtomicUsize,
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();

    // Create MultiProgress early for all logging
    let multi_progress = MultiProgress::new();

    // Load memories from JSON
    let memories = load_memories(&args.json_file)?;
    multi_progress.println(format!(
        "Loaded {} memories from {}",
        memories.len(),
        args.json_file.display()
    ))?;

    // Auto-detect overlays directory if not specified
    let overlays_dir = resolve_overlays_dir(&args);

    // Build overlay index if we have an overlays directory
    let overlay_index = if args.burn_overlays {
        if let Some(ref dir) = overlays_dir {
            multi_progress.println(format!("Scanning overlays directory: {}", dir.display()))?;
            let index = OverlayIndex::new(dir);
            multi_progress.println(format!("Found {} overlay files", index.len()))?;

            // Check FFmpeg availability for video overlays
            if overlay::is_ffmpeg_available() {
                multi_progress.println("FFmpeg detected - video overlays enabled")?;
            } else {
                multi_progress
                    .println("Note: FFmpeg not found - video overlays will be skipped")?;
            }

            Some(index)
        } else {
            multi_progress
                .println("Note: No overlays directory found. Use --overlays-dir to specify one.")?;
            None
        }
    } else {
        None
    };

    // Run the download process
    download_all(
        memories,
        args.output,
        args.concurrent,
        !args.no_exif,
        !args.no_skip_existing,
        args.burn_overlays,
        overlay_index,
        args.workers
            .unwrap_or_else(|| num_cpus::get().saturating_sub(1).max(1)),
        multi_progress,
    )
    .await?;

    Ok(())
}

/// Resolves the overlays directory from CLI args or auto-detection.
fn resolve_overlays_dir(args: &Args) -> Option<PathBuf> {
    // Use explicit path if provided
    if let Some(ref dir) = args.overlays_dir {
        if dir.is_dir() {
            return Some(dir.clone());
        }
    }

    // Try to auto-detect: if json_file is /path/to/json/memories_history.json,
    // look for /path/to/memories/
    args.json_file.parent().and_then(|json_dir| {
        let memories_dir = json_dir.parent()?.join("memories");
        if memories_dir.is_dir() {
            Some(memories_dir)
        } else {
            None
        }
    })
}

/// Main download orchestration function with pipelined processing.
///
/// Uses a pipeline architecture:
/// 1. Download files concurrently (shows download progress)
/// 2. As each file completes, send it to processing channel
/// 3. Worker tasks process files (overlays, EXIF, timestamps)
/// 4. Progress bars update continuously throughout
///
/// This eliminates the "hang at the end" problem of batch processing.
#[allow(clippy::too_many_arguments)]
async fn download_all(
    memories: Vec<Memory>,
    output_dir: PathBuf,
    max_concurrent: usize,
    add_exif: bool,
    skip_existing: bool,
    burn_overlays: bool,
    overlay_index: Option<OverlayIndex>,
    num_workers: usize,
    multi_progress: MultiProgress,
) -> Result<()> {
    // Ensure output directory exists
    tokio::fs::create_dir_all(&output_dir)
        .await
        .with_context(|| {
            format!(
                "Failed to create output directory: {}",
                output_dir.display()
            )
        })?;

    // Initialize statistics
    let stats = Arc::new(Stats::new());

    // Filter memories based on skip_existing setting
    let to_download: Vec<Memory> = memories
        .into_iter()
        .filter(|memory| {
            if skip_existing && Downloader::file_exists(&output_dir, &memory.filename()) {
                stats.record_skip();
                false
            } else {
                true
            }
        })
        .collect();

    if to_download.is_empty() {
        multi_progress.println("All files already downloaded!")?;
        return Ok(());
    }

    let total_files = to_download.len();

    // Print status
    multi_progress.println(format!(
        "Downloading {} files ({} skipped)",
        total_files,
        stats.skipped()
    ))?;

    // Count how many files will need overlays and metadata
    let overlay_index = Arc::new(overlay_index);
    let files_with_overlays = if burn_overlays {
        to_download
            .iter()
            .filter(|m| {
                m.media_id
                    .as_ref()
                    .and_then(|id| overlay_index.as_ref().as_ref().and_then(|idx| idx.find(id)))
                    .is_some()
            })
            .count()
    } else {
        0
    };

    // Create progress bars
    let download_pb = multi_progress.add(create_progress_bar(
        total_files as u64,
        "📥 Downloading",
        "cyan",
    ));
    let overlay_pb = multi_progress.add(create_progress_bar(
        files_with_overlays as u64,
        "🎨 Overlays   ",
        "magenta",
    ));
    let metadata_pb = multi_progress.add(create_progress_bar(
        total_files as u64,
        "📝 Metadata   ",
        "green",
    ));

    // Enable steady tick after all bars are added to avoid initial duplication
    let tick_interval = std::time::Duration::from_millis(100);
    download_pb.enable_steady_tick(tick_interval);
    overlay_pb.enable_steady_tick(tick_interval);
    metadata_pb.enable_steady_tick(tick_interval);

    // Processing counters
    let counters = Arc::new(ProcessingCounters::default());

    // Create bounded channel for pipeline (backpressure if processing is slow)
    let channel_capacity = (num_workers * 4).max(100);
    let (tx, rx) = mpsc::channel::<PendingFile>(channel_capacity);

    // Spawn processing workers
    let processor_handle = spawn_processing_workers(
        rx,
        num_workers,
        add_exif,
        burn_overlays,
        overlay_pb.clone(),
        metadata_pb.clone(),
        counters.clone(),
        stats.clone(),
    );

    // Create downloader
    let downloader = Arc::new(Downloader::new(max_concurrent)?);

    // Download all files concurrently, sending to processing pipeline
    let download_stats = stats.clone();
    stream_iter(to_download)
        .map(|memory| {
            let downloader = Arc::clone(&downloader);
            let output_dir = output_dir.clone();
            let stats = Arc::clone(&download_stats);
            let pb = download_pb.clone();
            let tx = tx.clone();
            let overlay_index = Arc::clone(&overlay_index);

            async move {
                let result = downloader
                    .download_memory(&memory.download_link, &output_dir, &memory.filename())
                    .await;

                match result {
                    Ok(download_result) => {
                        stats.record_download(download_result.bytes);
                        update_download_progress(&pb, &stats);

                        // Find overlay path if applicable
                        let overlay_path = if burn_overlays {
                            memory.media_id.as_ref().and_then(|id| {
                                overlay_index
                                    .as_ref()
                                    .as_ref()
                                    .and_then(|idx| idx.find(id).cloned())
                            })
                        } else {
                            None
                        };

                        // Send to processing pipeline
                        let pending = PendingFile {
                            path: download_result.output_path,
                            memory,
                            extension: download_result.extension,
                            overlay_path,
                        };

                        // Ignore send errors (receiver dropped means we're shutting down)
                        let _ = tx.send(pending).await;
                    }
                    Err(e) => {
                        pb.println(format!("❌ Error downloading {}: {}", memory.filename(), e));
                        stats.record_failure();
                        update_download_progress(&pb, &stats);
                    }
                }
            }
        })
        .buffer_unordered(max_concurrent)
        .collect::<Vec<()>>()
        .await;

    // Close the channel to signal processing workers to finish
    drop(tx);

    // Mark downloads complete
    download_pb.finish_with_message("complete");

    // Wait for all processing to complete
    processor_handle.await?;

    // Finish progress bars
    overlay_pb.finish_with_message("complete");
    metadata_pb.finish_with_message("complete");

    // Update final stats from counters
    let final_overlays = counters.overlays_applied.load(Ordering::Relaxed);
    for _ in 0..final_overlays {
        stats.record_overlay();
    }

    // Print summary
    println!("\n{}", stats.summary());

    Ok(())
}

/// Spawns worker tasks for processing downloaded files.
///
/// Workers pull files from the channel and process them:
/// 1. Burn overlay (if applicable)
/// 2. Add EXIF metadata (if JPEG)
/// 3. Set file timestamp
#[allow(clippy::too_many_arguments)]
fn spawn_processing_workers(
    rx: mpsc::Receiver<PendingFile>,
    num_workers: usize,
    add_exif: bool,
    burn_overlays: bool,
    overlay_pb: ProgressBar,
    metadata_pb: ProgressBar,
    counters: Arc<ProcessingCounters>,
    _stats: Arc<Stats>,
) -> tokio::task::JoinHandle<()> {
    // Wrap receiver in Arc<Mutex> for sharing across workers
    let rx = Arc::new(tokio::sync::Mutex::new(rx));

    tokio::spawn(async move {
        let mut handles = Vec::with_capacity(num_workers);

        for _ in 0..num_workers {
            let rx = Arc::clone(&rx);
            let overlay_pb = overlay_pb.clone();
            let metadata_pb = metadata_pb.clone();
            let counters = Arc::clone(&counters);

            let handle = tokio::spawn(async move {
                loop {
                    // Try to receive a file to process
                    let pending = {
                        let mut rx_guard = rx.lock().await;
                        rx_guard.recv().await
                    };

                    let pending = match pending {
                        Some(p) => p,
                        None => break, // Channel closed, no more work
                    };

                    // Process the file using spawn_blocking for CPU-bound work
                    let overlay_pb_clone = overlay_pb.clone();
                    let metadata_pb_clone = metadata_pb.clone();
                    let counters_clone = Arc::clone(&counters);

                    let _ = tokio::task::spawn_blocking(move || {
                        process_single_file(
                            pending,
                            add_exif,
                            burn_overlays,
                            &overlay_pb_clone,
                            &metadata_pb_clone,
                            &counters_clone,
                        );
                    })
                    .await;
                }
            });

            handles.push(handle);
        }

        // Wait for all workers to complete
        for handle in handles {
            let _ = handle.await;
        }
    })
}

/// Processes a single downloaded file.
///
/// This function runs in a blocking thread pool and handles:
/// - Overlay burning (images and videos)
/// - EXIF metadata embedding (JPEGs only)
/// - File timestamp correction
fn process_single_file(
    pending: PendingFile,
    add_exif: bool,
    burn_overlays: bool,
    overlay_pb: &ProgressBar,
    metadata_pb: &ProgressBar,
    counters: &ProcessingCounters,
) {
    // Burn overlay if applicable
    if burn_overlays {
        if let Some(ref overlay_path) = pending.overlay_path {
            match overlay::burn_overlay_auto(
                &pending.path,
                overlay_path,
                &pending.memory.date,
                pending.memory.latitude,
                pending.memory.longitude,
            ) {
                Ok(true) => {
                    counters.overlays_applied.fetch_add(1, Ordering::Relaxed);
                    overlay_pb.inc(1);
                }
                Ok(false) => {
                    // Skipped (e.g., FFmpeg not available for video)
                }
                Err(e) => {
                    overlay_pb.println(format!(
                        "⚠️  Overlay error for {}: {}",
                        pending
                            .path
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy(),
                        e
                    ));
                }
            }
        }
    }

    // Add EXIF metadata (only for JPEGs)
    if add_exif && pending.extension == ".jpg" {
        let _ = exif::add_exif_data(
            &pending.path,
            &pending.memory.date,
            pending.memory.latitude,
            pending.memory.longitude,
        );
    }

    // Fix MP4 embedded metadata (creation_time) for videos without overlays
    // Videos with overlays already get the correct timestamp from burn_video_overlay
    if pending.extension == ".mp4"
        && pending.overlay_path.is_none()
        && overlay::is_ffmpeg_available()
    {
        if let Err(e) = overlay::fix_video_metadata(
            &pending.path,
            &pending.memory.date,
            pending.memory.latitude,
            pending.memory.longitude,
        ) {
            metadata_pb.println(format!(
                "⚠️  MP4 metadata fix error for {}: {}",
                pending
                    .path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy(),
                e
            ));
        }
    }

    // Set file timestamp
    let timestamp = pending.memory.date.timestamp();
    let file_time = FileTime::from_unix_time(timestamp, 0);
    let _ = filetime::set_file_times(&pending.path, file_time, file_time);

    // Update metadata progress
    counters.metadata_applied.fetch_add(1, Ordering::Relaxed);
    metadata_pb.inc(1);
}

/// Creates a styled progress bar with the given parameters.
///
/// Note: Does not enable steady tick - caller should do that after all bars
/// are added to MultiProgress to avoid initial duplication.
fn create_progress_bar(total: u64, prefix: &str, color: &str) -> ProgressBar {
    let pb = ProgressBar::new(total);
    let template = format!(
        "{{prefix:.bold}} [{{elapsed_precise}}] [{{bar:40.{color}/{color}}}] {{pos}}/{{len}} {{msg}}"
    );
    pb.set_style(
        ProgressStyle::default_bar()
            .template(&template)
            .expect("Invalid progress bar template")
            .progress_chars("█▓░"),
    );
    pb.set_prefix(prefix.to_string());
    pb
}

/// Updates the download progress bar with current throughput.
fn update_download_progress(pb: &ProgressBar, stats: &Stats) {
    let mb_per_sec = stats.throughput_mbps();
    pb.set_message(format!("{:.2} MB/s", mb_per_sec));
    pb.inc(1);
}
