//! Album art: find a cover for a track and embed it, and keep embedded covers small and baseline
//! (Rockbox on small iPods can't decode progressive JPEGs and runs out of memory on big ones).
use crate::http;
use crate::tags;
use crate::track::Track;
use base64::Engine;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageDecoder, ImageReader};
use regex::Regex;
use std::io::Cursor;
use std::path::Path;
use std::sync::LazyLock;

pub fn cover_url(t: &Track) -> String {
    if !t.cover.is_empty() {
        return t.cover.clone();
    }
    if t.uri.starts_with("spotify:track:") {
        if let Ok(r) = http::get("https://open.spotify.com/oembed", &[("url", t.uri.clone())], &[], 15) {
            if r.ok() {
                if let Some(u) = r.json().ok().and_then(|j| j["thumbnail_url"].as_str().map(str::to_owned)) {
                    if !u.is_empty() {
                        return u;
                    }
                }
            }
        }
    }
    static YT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:v=|youtu\.be/)([\w-]{11})").unwrap());
    if let Some(c) = YT.captures(&t.youtube_url) {
        return format!("https://i.ytimg.com/vi/{}/maxresdefault.jpg", &c[1]);
    }
    String::new()
}

fn decode(data: &[u8]) -> Option<DynamicImage> {
    let reader = ImageReader::new(Cursor::new(data)).with_guessed_format().ok()?;
    let mut decoder = reader.into_decoder().ok()?;
    let orientation = decoder.orientation().ok();
    let mut img = DynamicImage::from_decoder(decoder).ok()?;
    if let Some(o) = orientation {
        img.apply_orientation(o);
    }
    Some(img)
}

fn jpeg(img: &DynamicImage, quality: u8) -> Vec<u8> {
    let mut out = Vec::new();
    let rgb = DynamicImage::ImageRgb8(img.to_rgb8());
    let _ = JpegEncoder::new_with_quality(&mut out, quality).encode_image(&rgb);
    out
}

fn square(img: &DynamicImage) -> DynamicImage {
    let (w, h) = (img.width(), img.height());
    let side = w.min(h);
    img.crop_imm((w - side) / 2, (h - side) / 2, side, side)
}

/// Download the image and make it a centred 600x600 JPEG (YouTube thumbnails are 16:9).
pub fn fetch_jpeg(url: &str) -> Result<Option<Vec<u8>>, String> {
    let headers = [("User-Agent", "Mozilla/5.0")];
    let mut r = http::get(url, &[], &headers, 20)?;
    if !r.ok() && url.contains("maxresdefault") {
        r = http::get(&url.replace("maxresdefault", "hqdefault"), &[], &headers, 20)?;
    }
    if !r.ok() {
        return Err(format!("HTTP {} for the cover", r.status));
    }
    if let Some(img) = decode(&r.body) {
        let sq = square(&img).resize_exact(600, 600, FilterType::Lanczos3);
        return Ok(Some(jpeg(&sq, 85)));
    }
    Ok(if r.content_type.starts_with("image/jpeg") { Some(r.body) } else { None })
}

/// Embed art unless the file already has some. True when art was added.
pub fn add_cover(path: &Path, t: &Track, force: bool) -> Result<bool, String> {
    if !force && tags::picture_count(path) > 0 {
        return Ok(false);
    }
    let url = cover_url(t);
    if url.is_empty() {
        return Ok(false);
    }
    match fetch_jpeg(&url)? {
        Some(data) => {
            tags::set_cover(path, data)?;
            Ok(true)
        }
        None => Ok(false),
    }
}

/// Square, at most size x size, baseline JPEG, under `limit` bytes when it can be.
pub fn small_jpeg(data: &[u8], size: u32, limit: usize) -> Option<(Vec<u8>, u32)> {
    let img = decode(data)?;
    let mut sq = square(&img);
    let side = sq.width();
    if side > size {
        sq = sq.resize_exact(size, size, FilterType::Lanczos3);
    }
    let mut out = Vec::new();
    for q in [85u8, 75, 65, 55] {
        out = jpeg(&sq, q);
        if limit == 0 || out.len() <= limit {
            break;
        }
    }
    Some((out, side.min(size)))
}

pub fn is_progressive(data: &[u8]) -> bool {
    let mut i = 2;
    while i + 4 <= data.len() && data[i] == 0xFF {
        let marker = data[i + 1];
        if matches!(marker, 0xC2 | 0xC6 | 0xCA | 0xCE) {
            return true;
        }
        if matches!(marker, 0xC0 | 0xC1 | 0xDA) {
            return false;
        }
        i += 2 + u16::from_be_bytes([data[i + 2], data[i + 3]]) as usize;
    }
    false
}

fn needs_work(pics: &[Vec<u8>], limit: usize) -> bool {
    pics.len() > 1 || pics.iter().any(|d| d.len() > limit || is_progressive(d))
}

/// Keep one cover, at most size x size, small and baseline. Audio is not touched.
/// Returns the JPEG now embedded (None if the file has no picture or was left as it was).
pub fn shrink(path: &Path, size: u32, limit: usize) -> Result<Option<Vec<u8>>, String> {
    let pics = tags::pictures(path);
    if pics.is_empty() || !needs_work(&pics, limit) {
        return Ok(None);
    }
    let small = pics.iter().find_map(|p| small_jpeg(p, size, limit)).ok_or("no readable cover image")?;
    tags::set_cover(path, small.0.clone())?;
    Ok(Some(small.0))
}

pub fn shrink_default(path: &Path) -> Result<Option<Vec<u8>>, String> {
    shrink(path, 500, 200_000)
}

const IPOD_ART: u32 = 200;
const IPOD_ART_BYTES: usize = 40_000;

/// Make the iPod's copy of a song carry one small baseline cover.
pub fn for_ipod(path: &Path) -> Option<Vec<u8>> {
    if let Ok(Some(j)) = shrink(path, IPOD_ART, IPOD_ART_BYTES) {
        return Some(j);
    }
    let data = tags::first_picture(path)?;
    if data.len() <= IPOD_ART_BYTES && !is_progressive(&data) {
        return Some(data);
    }
    small_jpeg(&data, IPOD_ART, IPOD_ART_BYTES).map(|s| s.0)
}

/// A cover for the Library: a JPEG data URL at most `size` px wide, or "" (never an error).
pub fn thumbnail(path: &Path, size: u32) -> String {
    let Some(data) = tags::first_picture(path) else { return String::new() };
    if data.len() > 16 * 1024 * 1024 {
        return String::new();
    }
    let Ok(reader) = ImageReader::new(Cursor::new(&data)).with_guessed_format() else { return String::new() };
    if let Ok((w, h)) = reader.into_dimensions() {
        if (w as u64) * (h as u64) > 24_000_000 {
            return String::new();
        }
    }
    let Some(img) = decode(&data) else { return String::new() };
    let t = if img.width() > size || img.height() > size { img.thumbnail(size, size) } else { img };
    format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(jpeg(&t, 86)))
}
