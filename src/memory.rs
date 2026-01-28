//! Memory data structures and JSON parsing.
//!
//! This module handles the representation of Snapchat memories and parsing
//! them from the JSON export format.

use anyhow::{Context, Result};
use chrono::{DateTime, NaiveDateTime, Utc};
use regex::Regex;
use serde::Deserialize;
use std::path::Path;

/// A Snapchat memory with its metadata.
///
/// This represents a single photo or video from the Snapchat data export,
/// containing the capture date, download URL, and optional location data.
#[derive(Debug, Clone)]
pub struct Memory {
    /// The UTC timestamp when the memory was captured.
    pub date: DateTime<Utc>,

    /// The Snapchat API endpoint to POST to for obtaining the CDN download URL.
    pub download_link: String,

    /// The media ID extracted from the download link, used for matching overlay files.
    pub media_id: Option<String>,

    /// Latitude coordinate if location was recorded.
    pub latitude: Option<f64>,

    /// Longitude coordinate if location was recorded.
    pub longitude: Option<f64>,
}

/// Raw memory structure matching the JSON export format.
///
/// This is an intermediate representation used for deserialization.
#[derive(Debug, Deserialize)]
struct RawMemory {
    #[serde(rename = "Date")]
    date: String,

    #[serde(rename = "Download Link")]
    download_link: String,

    #[serde(rename = "Location", default)]
    location: String,
}

/// Root structure of the memories_history.json file.
#[derive(Debug, Deserialize)]
struct MemoriesFile {
    #[serde(rename = "Saved Media")]
    saved_media: Vec<RawMemory>,
}

impl Memory {
    /// Creates a Memory from the raw JSON representation.
    ///
    /// Parses the date string, extracts location coordinates if present,
    /// and extracts the media ID from the download link for overlay matching.
    ///
    /// # Arguments
    ///
    /// * `raw` - The raw memory data deserialized from JSON.
    ///
    /// # Returns
    ///
    /// A Result containing the parsed Memory or an error if date parsing fails.
    fn from_raw(raw: RawMemory) -> Result<Self> {
        let naive = NaiveDateTime::parse_from_str(&raw.date, "%Y-%m-%d %H:%M:%S UTC")
            .with_context(|| format!("Failed to parse date: {}", raw.date))?;
        let date = DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc);

        let (latitude, longitude) = Self::parse_location(&raw.location);
        let media_id = Self::extract_media_id(&raw.download_link);

        Ok(Memory {
            date,
            download_link: raw.download_link,
            media_id,
            latitude,
            longitude,
        })
    }

    /// Parses latitude and longitude from a location string.
    ///
    /// The location string format is typically "Latitude, Longitude: 40.7128, -74.0060"
    /// or similar patterns containing decimal coordinates.
    fn parse_location(location: &str) -> (Option<f64>, Option<f64>) {
        if location.is_empty() {
            return (None, None);
        }

        let re = Regex::new(r"([-\d.]+),\s*([-\d.]+)").unwrap();
        if let Some(caps) = re.captures(location) {
            let lat = caps.get(1).and_then(|m| m.as_str().parse::<f64>().ok());
            let lon = caps.get(2).and_then(|m| m.as_str().parse::<f64>().ok());

            // Filter out 0.0, 0.0 coordinates which indicate no location
            if lat == Some(0.0) && lon == Some(0.0) {
                return (None, None);
            }

            (lat, lon)
        } else {
            (None, None)
        }
    }

    /// Extracts the media ID (mid parameter) from the download link URL.
    ///
    /// The media ID is used to match memories with their overlay files
    /// in the extracted export directory.
    fn extract_media_id(download_link: &str) -> Option<String> {
        let re = Regex::new(r"[?&]mid=([^&]+)").ok()?;
        re.captures(download_link)
            .and_then(|caps| caps.get(1))
            .map(|m| m.as_str().to_lowercase())
    }

    /// Generates a filename based on the memory's capture date and media ID.
    ///
    /// The format is `YYYY-MM-DD_HH-MM-SS_MEDIAID8`, which sorts chronologically,
    /// is filesystem-safe, and unique even for multiple memories with the same timestamp.
    ///
    /// # Returns
    ///
    /// A string suitable for use as a filename (without extension).
    pub fn filename(&self) -> String {
        let date_part = self.date.format("%Y-%m-%d_%H-%M-%S").to_string();
        match &self.media_id {
            Some(mid) => format!("{}_{}", date_part, &mid[..8.min(mid.len())]),
            None => date_part,
        }
    }
}

/// Loads and parses memories from a JSON export file.
///
/// Reads the Snapchat data export JSON file and converts it into
/// a vector of Memory structs ready for processing.
///
/// # Arguments
///
/// * `json_path` - Path to the memories_history.json file.
///
/// # Returns
///
/// A Result containing a vector of parsed memories or an error.
///
/// # Example
///
/// ```no_run
/// use std::path::Path;
/// use snatch_cli::memory::load_memories;
///
/// let memories = load_memories(Path::new("json/memories_history.json")).unwrap();
/// println!("Loaded {} memories", memories.len());
/// ```
pub fn load_memories(json_path: &Path) -> Result<Vec<Memory>> {
    let content = std::fs::read_to_string(json_path)
        .with_context(|| format!("Failed to read file: {}", json_path.display()))?;

    let data: MemoriesFile =
        serde_json::from_str(&content).with_context(|| "Failed to parse JSON")?;

    let memories: Result<Vec<Memory>> =
        data.saved_media.into_iter().map(Memory::from_raw).collect();

    memories
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_location_valid() {
        let (lat, lon) = Memory::parse_location("Latitude, Longitude: 40.7128, -74.0060");
        assert_eq!(lat, Some(40.7128));
        assert_eq!(lon, Some(-74.006));
    }

    #[test]
    fn test_parse_location_zeros() {
        let (lat, lon) = Memory::parse_location("Latitude, Longitude: 0.0, 0.0");
        assert_eq!(lat, None);
        assert_eq!(lon, None);
    }

    #[test]
    fn test_parse_location_empty() {
        let (lat, lon) = Memory::parse_location("");
        assert_eq!(lat, None);
        assert_eq!(lon, None);
    }

    #[test]
    fn test_extract_media_id() {
        let url = "https://app.snapchat.com/dmd/memories?uid=abc&mid=6C20EDA8-3EDC-4FC8&sig=xyz";
        let id = Memory::extract_media_id(url);
        assert_eq!(id, Some("6c20eda8-3edc-4fc8".to_string()));
    }

    #[test]
    fn test_filename_format_with_media_id() {
        let memory = Memory {
            date: DateTime::parse_from_rfc3339("2023-05-15T14:32:10Z")
                .unwrap()
                .with_timezone(&Utc),
            download_link: String::new(),
            media_id: Some("6c20eda8-3edc-4fc8-b712-5be4f6ff6943".to_string()),
            latitude: None,
            longitude: None,
        };
        assert_eq!(memory.filename(), "2023-05-15_14-32-10_6c20eda8");
    }

    #[test]
    fn test_filename_format_without_media_id() {
        let memory = Memory {
            date: DateTime::parse_from_rfc3339("2023-05-15T14:32:10Z")
                .unwrap()
                .with_timezone(&Utc),
            download_link: String::new(),
            media_id: None,
            latitude: None,
            longitude: None,
        };
        assert_eq!(memory.filename(), "2023-05-15_14-32-10");
    }
}
