//! EXIF metadata handling for Snapchat memories.
//!
//! This module provides functionality for embedding EXIF metadata into JPEG images,
//! including capture timestamps and GPS coordinates. This ensures photos display
//! correct dates in photo management software and can be located on maps.

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use little_exif::exif_tag::ExifTag;
use little_exif::metadata::Metadata;
use little_exif::rational::uR64;
use std::path::Path;

/// Adds EXIF metadata to a JPEG image.
///
/// Embeds the capture timestamp and optional GPS coordinates into the image's
/// EXIF data. This allows photo management software to correctly sort and
/// display the image by its original capture date.
///
/// # Arguments
///
/// * `image_path` - Path to the JPEG image file to modify.
/// * `date` - The UTC timestamp when the photo was taken.
/// * `latitude` - Optional latitude coordinate in decimal degrees.
/// * `longitude` - Optional longitude coordinate in decimal degrees.
///
/// # Returns
///
/// Returns `Ok(())` on success, or an error if the EXIF data couldn't be written.
///
/// # Example
///
/// ```no_run
/// use chrono::Utc;
/// use std::path::Path;
/// use snatch_cli::exif::add_exif_data;
///
/// let date = Utc::now();
/// add_exif_data(
///     Path::new("photo.jpg"),
///     &date,
///     Some(40.7128),  // NYC latitude
///     Some(-74.0060), // NYC longitude
/// ).unwrap();
/// ```
pub fn add_exif_data(
    image_path: &Path,
    date: &DateTime<Utc>,
    latitude: Option<f64>,
    longitude: Option<f64>,
) -> Result<()> {
    let mut metadata = Metadata::new_from_path(image_path).unwrap_or_else(|_| Metadata::new());

    // Format datetime as EXIF expects: "YYYY:MM:DD HH:MM:SS"
    let dt_str = date.format("%Y:%m:%d %H:%M:%S").to_string();

    // Set all three standard EXIF datetime fields
    metadata.set_tag(ExifTag::DateTimeOriginal(dt_str.clone()));
    metadata.set_tag(ExifTag::CreateDate(dt_str.clone()));
    metadata.set_tag(ExifTag::ModifyDate(dt_str));

    // Add GPS coordinates if available
    if let (Some(lat), Some(lon)) = (latitude, longitude) {
        add_gps_tags(&mut metadata, lat, lon);
    }

    metadata
        .write_to_file(image_path)
        .with_context(|| format!("Failed to write EXIF data to {}", image_path.display()))?;

    Ok(())
}

/// Adds GPS coordinate tags to EXIF metadata.
///
/// Converts decimal degree coordinates to the degrees/minutes/seconds format
/// required by the EXIF GPS specification.
///
/// # Arguments
///
/// * `metadata` - The EXIF metadata object to modify.
/// * `latitude` - Latitude in decimal degrees (negative for South).
/// * `longitude` - Longitude in decimal degrees (negative for West).
fn add_gps_tags(metadata: &mut Metadata, latitude: f64, longitude: f64) {
    let lat_dms = decimal_to_dms(latitude);
    let lon_dms = decimal_to_dms(longitude);

    // Set latitude
    metadata.set_tag(ExifTag::GPSLatitude(vec![
        create_rational(lat_dms.degrees, 1),
        create_rational(lat_dms.minutes, 1),
        create_rational_from_f64(lat_dms.seconds, 10000),
    ]));
    metadata.set_tag(ExifTag::GPSLatitudeRef(lat_dms.reference.to_string()));

    // Set longitude
    metadata.set_tag(ExifTag::GPSLongitude(vec![
        create_rational(lon_dms.degrees, 1),
        create_rational(lon_dms.minutes, 1),
        create_rational_from_f64(lon_dms.seconds, 10000),
    ]));
    metadata.set_tag(ExifTag::GPSLongitudeRef(lon_dms.reference.to_string()));
}

/// Represents a coordinate in degrees, minutes, seconds format.
#[derive(Debug, Clone, Copy)]
struct DmsCoordinate {
    /// Whole degrees (always positive).
    degrees: u32,
    /// Minutes (0-59).
    minutes: u32,
    /// Seconds with decimal precision.
    seconds: f64,
    /// Cardinal direction reference (N/S for latitude, E/W for longitude).
    reference: char,
}

/// Converts a decimal degree coordinate to degrees/minutes/seconds.
///
/// # Arguments
///
/// * `decimal` - The coordinate in decimal degrees. Negative values indicate
///   South (for latitude) or West (for longitude).
///
/// # Returns
///
/// A `DmsCoordinate` with the converted values and appropriate reference.
fn decimal_to_dms(decimal: f64) -> DmsCoordinate {
    let is_positive = decimal >= 0.0;
    let abs_decimal = decimal.abs();

    let degrees = abs_decimal.floor() as u32;
    let minutes_decimal = (abs_decimal - degrees as f64) * 60.0;
    let minutes = minutes_decimal.floor() as u32;
    let seconds = (minutes_decimal - minutes as f64) * 60.0;

    // Determine reference based on sign
    // For latitude: positive = North, negative = South
    // For longitude: positive = East, negative = West
    // Note: Caller must know which coordinate type this is
    let reference = if is_positive { 'N' } else { 'S' };

    DmsCoordinate {
        degrees,
        minutes,
        seconds,
        reference,
    }
}

/// Converts latitude to DMS with proper N/S reference.
#[allow(dead_code)]
fn latitude_to_dms(latitude: f64) -> DmsCoordinate {
    let mut dms = decimal_to_dms(latitude);
    dms.reference = if latitude >= 0.0 { 'N' } else { 'S' };
    dms
}

/// Converts longitude to DMS with proper E/W reference.
#[allow(dead_code)]
fn longitude_to_dms(longitude: f64) -> DmsCoordinate {
    let mut dms = decimal_to_dms(longitude);
    dms.reference = if longitude >= 0.0 { 'E' } else { 'W' };
    dms
}

/// Creates an unsigned rational number for EXIF tags.
///
/// # Arguments
///
/// * `numerator` - The numerator value.
/// * `denominator` - The denominator value.
#[inline]
fn create_rational(numerator: u32, denominator: u32) -> uR64 {
    uR64 {
        nominator: numerator,
        denominator,
    }
}

/// Creates an unsigned rational from a floating-point value.
///
/// Multiplies the value by the precision factor to preserve decimal places.
///
/// # Arguments
///
/// * `value` - The floating-point value to convert.
/// * `precision` - The denominator to use (e.g., 10000 for 4 decimal places).
#[inline]
fn create_rational_from_f64(value: f64, precision: u32) -> uR64 {
    uR64 {
        nominator: (value * precision as f64) as u32,
        denominator: precision,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_decimal_to_dms_positive() {
        let dms = decimal_to_dms(40.7128);

        assert_eq!(dms.degrees, 40);
        assert_eq!(dms.minutes, 42);
        assert!((dms.seconds - 46.08).abs() < 0.1);
    }

    #[test]
    fn test_decimal_to_dms_negative() {
        let dms = decimal_to_dms(-74.0060);

        assert_eq!(dms.degrees, 74);
        assert_eq!(dms.minutes, 0);
        assert!((dms.seconds - 21.6).abs() < 0.1);
        assert_eq!(dms.reference, 'S'); // Default for negative
    }

    #[test]
    fn test_latitude_to_dms_north() {
        let dms = latitude_to_dms(51.5074);
        assert_eq!(dms.reference, 'N');
    }

    #[test]
    fn test_latitude_to_dms_south() {
        let dms = latitude_to_dms(-33.8688);
        assert_eq!(dms.reference, 'S');
    }

    #[test]
    fn test_longitude_to_dms_east() {
        let dms = longitude_to_dms(139.6917);
        assert_eq!(dms.reference, 'E');
    }

    #[test]
    fn test_longitude_to_dms_west() {
        let dms = longitude_to_dms(-122.4194);
        assert_eq!(dms.reference, 'W');
    }

    #[test]
    fn test_create_rational() {
        let r = create_rational(45, 1);
        assert_eq!(r.nominator, 45);
        assert_eq!(r.denominator, 1);
    }

    #[test]
    fn test_create_rational_from_f64() {
        let r = create_rational_from_f64(30.5, 10);
        assert_eq!(r.nominator, 305);
        assert_eq!(r.denominator, 10);
    }
}
