//! Reading and writing song tags (artist, title, album, cover, volume levelling, lyrics).
//!
//! Tags are edited through lofty's TaggedFile, which keeps the frames it has no generic name for
//! and writes them back. MP3s are saved as ID3 v2.3, which every iPod, Rockbox and car stereo reads.
use crate::track::Track;
use lofty::config::{ParseOptions, ParsingMode, WriteOptions};
use lofty::file::{FileType, TaggedFile};
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::prelude::*;
use lofty::probe::Probe;
use lofty::tag::{ItemValue, Tag, TagItem, TagType};
use std::path::Path;

/// Some songs have one malformed tag field (a cut-short rating is common). The strict reader
/// refuses the whole file over it, so read those again leaving out what makes no sense.
fn open(path: &Path, cover: bool) -> Result<TaggedFile, String> {
    open_as(path, cover, ParsingMode::BestAttempt).or_else(|_| open_as(path, cover, ParsingMode::Relaxed))
}

fn open_as(path: &Path, cover: bool, mode: ParsingMode) -> Result<TaggedFile, String> {
    let opts = ParseOptions::new().read_cover_art(cover).parsing_mode(mode);
    Probe::open(path)
        .map_err(|e| e.to_string())?
        .options(opts)
        .guess_file_type()
        .map_err(|e| e.to_string())?
        .read()
        .map_err(|e| e.to_string())
}

fn save(file: &mut TaggedFile, path: &Path) -> Result<(), String> {
    // Rare extra tag that can only be rewritten beside an old ID3v1 tag; leave it as it is.
    file.remove(TagType::Lyrics3v2);
    // A comment without a language code (found in many shared MP3s) can't be written back.
    for kind in file.tags().iter().map(|t| t.tag_type()).collect::<Vec<_>>() {
        let Some(tag) = file.tag_mut(kind) else { continue };
        if tag.items().all(|i| i.lang().iter().all(u8::is_ascii_alphabetic)) {
            continue;
        }
        let mut items: Vec<TagItem> = tag.items().cloned().collect();
        tag.retain(|_| false);
        for mut i in items.drain(..) {
            if !i.lang().iter().all(u8::is_ascii_alphabetic) {
                i.set_lang(*b"XXX");
            }
            tag.push_unchecked(i);
        }
    }
    let mut opts = WriteOptions::default();
    let opts = opts.use_id3v23(true);
    file.save_to_path(path, opts).map_err(|e| e.to_string())
}

/// Edit the main tag (made if the file has none) and save.
fn edit<T>(path: &Path, f: impl FnOnce(&mut Tag, FileType) -> T) -> Result<T, String> {
    let mut file = open(path, true)?;
    let kind = file.file_type();
    if file.primary_tag().is_none() {
        let t = file.primary_tag_type();
        file.insert_tag(Tag::new(t));
    }
    let tag = file.primary_tag_mut().ok_or("no tag")?;
    let out = f(tag, kind);
    save(&mut file, path)?;
    Ok(out)
}

#[derive(Clone, Debug, Default)]
pub struct Basic {
    pub artist: String,
    pub title: String,
    pub album: String,
    pub albumartist: String,
    pub tracknumber: String,
    pub discnumber: String,
    pub genre: String,
    pub date: String,
    pub duration: f64,
}

/// The common tags and the length, without reading pictures (fast).
pub fn basic(path: &Path) -> Option<Basic> {
    let file = open(path, false).ok()?;
    let duration = file.properties().duration().as_secs_f64();
    let mut b = Basic { duration, ..Default::default() };
    if let Some(tag) = file.primary_tag().or_else(|| file.first_tag()) {
        let s = |k: ItemKey| tag.get_string(k).unwrap_or("").to_owned();
        b.artist = s(ItemKey::TrackArtist);
        b.title = s(ItemKey::TrackTitle);
        b.album = s(ItemKey::AlbumTitle);
        b.albumartist = s(ItemKey::AlbumArtist);
        b.tracknumber = s(ItemKey::TrackNumber);
        b.discnumber = s(ItemKey::DiscNumber);
        b.genre = s(ItemKey::Genre);
        b.date = s(ItemKey::RecordingDate);
        if b.date.is_empty() {
            b.date = s(ItemKey::Year);
        }
    }
    Some(b)
}

pub fn duration(path: &Path) -> Option<f64> {
    open(path, false).ok().map(|f| f.properties().duration().as_secs_f64())
}

pub struct Props {
    pub kind: FileType,
    pub duration: f64,
    /// kbps
    pub bitrate: u32,
}

pub fn props(path: &Path) -> Option<Props> {
    let f = open(path, false).ok()?;
    let p = f.properties();
    Some(Props {
        kind: f.file_type(),
        duration: p.duration().as_secs_f64(),
        bitrate: p.audio_bitrate().or(p.overall_bitrate()).unwrap_or(0),
    })
}

/// 'MP3 320k' / 'FLAC 16-bit/44.1kHz' for a finished file ('' if it can't be read).
pub fn describe(path: &Path) -> String {
    let Ok(f) = open(path, false) else { return String::new() };
    let p = f.properties();
    let name = match f.file_type() {
        FileType::Mpeg => "MP3",
        FileType::Flac => "FLAC",
        FileType::Mp4 => "MP4",
        FileType::Vorbis => "OggVorbis",
        FileType::Opus => "OggOpus",
        FileType::Wav => "WAVE",
        FileType::Aiff => "AIFF",
        FileType::Aac => "AAC",
        FileType::Ape => "APE",
        FileType::WavPack => "WavPack",
        _ => "Audio",
    };
    if name == "FLAC" {
        if let (Some(bits), Some(rate)) = (p.bit_depth(), p.sample_rate()) {
            return format!("FLAC {bits}-bit/{}kHz", fmt_g(rate as f64 / 1000.0));
        }
    }
    match p.audio_bitrate().or(p.overall_bitrate()) {
        Some(b) if b > 0 && name != "OggOpus" => format!("{name} {b}k"),
        _ => name.to_owned(),
    }
}

/// Like Python's `{:g}`: 44.1, 48, 88.2
pub fn fmt_g(x: f64) -> String {
    let s = format!("{x:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    s.to_owned()
}

/// 'MP3 320k' -> 320; unknown -> 0
pub fn kbps(quality: &str) -> u32 {
    static RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"(\d+)k").unwrap());
    RE.captures(quality).and_then(|c| c[1].parse().ok()).unwrap_or(0)
}

fn has_text(tag: &Tag, k: ItemKey) -> bool {
    tag.get_string(k).is_some_and(|s| !s.trim().is_empty())
}

/// Artist, title, album and numbers from the link. `overwrite` false keeps what the file has
/// (Soulseek files usually come well tagged).
pub fn write_track(path: &Path, t: &Track, overwrite: bool) -> Result<(), String> {
    let mut vals: Vec<(ItemKey, String)> = vec![
        (ItemKey::TrackArtist, if t.artists.is_empty() { t.artist.clone() } else { t.artists.join(", ") }),
        (ItemKey::TrackTitle, t.title.clone()),
    ];
    if !t.album.is_empty() {
        vals.push((ItemKey::AlbumTitle, t.album.clone()));
        let aa = if t.album_artist.is_empty() { t.first_artist() } else { t.album_artist.clone() };
        vals.push((ItemKey::AlbumArtist, aa));
        let n = if t.track_no > 0 { t.track_no } else { t.number };
        if n > 0 {
            vals.push((ItemKey::TrackNumber, n.to_string()));
        }
        if t.disc_no > 0 {
            vals.push((ItemKey::DiscNumber, t.disc_no.to_string()));
        }
    }
    if !t.year.is_empty() {
        vals.push((ItemKey::RecordingDate, t.year.clone()));
    }
    edit(path, |tag, _| {
        for (k, v) in vals {
            if !v.is_empty() && (overwrite || !has_text(tag, k)) {
                tag.insert_text(k, v);
            }
        }
    })
}

pub fn set_album(path: &Path, album: &str) -> Result<(), String> {
    edit(path, |tag, _| {
        tag.insert_text(ItemKey::AlbumTitle, album.to_owned());
    })
}

// ---- volume levelling ---------------------------------------------------------
/// iTunes Sound Check value (what an iPod reads) from a ReplayGain gain in dB.
pub fn itunnorm(gain: f64) -> String {
    let v = |base: f64| ((base * 10f64.powf(-gain / 10.0)).round() as i64).clamp(1, 65534);
    let (a, b) = (v(1000.0), v(2500.0));
    let vals = [a, a, b, b, 0x24CA, 0x24CA, 0x7FFF, 0x7FFF, 0x24CA, 0x24CA];
    format!(" {}", vals.iter().map(|x| format!("{x:08X}")).collect::<Vec<_>>().join(" "))
}

pub fn write_gain(path: &Path, gain: f64, peak: f64) -> Result<(), String> {
    let kind = edit(path, |tag, kind| {
        tag.insert_text(ItemKey::ReplayGainTrackGain, format!("{gain:+.2} dB"));
        if kind != FileType::Mp4 {
            tag.insert_text(ItemKey::ReplayGainTrackPeak, format!("{peak:.6}"));
        }
        if kind == FileType::Mpeg {
            tag.retain(|i| !(i.key() == ItemKey::Comment && i.description() == "iTunNORM"));
            let mut item = TagItem::new(ItemKey::Comment, ItemValue::Text(itunnorm(gain)));
            item.set_lang(*b"eng");
            item.set_description("iTunNORM".into());
            tag.push(item);
        }
        kind
    })?;
    if kind == FileType::Mp4 {
        mp4_itunnorm(path, &itunnorm(gain))?;
    }
    Ok(())
}

fn mp4_itunnorm(path: &Path, value: &str) -> Result<(), String> {
    use lofty::mp4::{Atom, AtomData, AtomIdent, Mp4File};
    let mut fh = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let file = Mp4File::read_from(&mut fh, ParseOptions::new()).map_err(|e| e.to_string())?;
    drop(fh);
    let mut ilst = file.ilst().cloned().unwrap_or_default();
    ilst.replace_atom(Atom::new(
        AtomIdent::Freeform { mean: "com.apple.iTunes".into(), name: "iTunNORM".into() },
        AtomData::UTF8(value.to_owned()),
    ));
    let mut opts = WriteOptions::default();
    ilst.save_to_path(path, opts.use_id3v23(true)).map_err(|e| e.to_string())
}

pub fn has_gain(path: &Path) -> bool {
    let Ok(f) = open(path, false) else { return false };
    f.tags().iter().any(|t| {
        t.get(ItemKey::ReplayGainTrackGain).is_some()
            || t.items().any(|i| i.key() == ItemKey::Comment && i.description().eq_ignore_ascii_case("itunnorm"))
    })
}

// ---- lyrics -------------------------------------------------------------------------
pub fn write_lyrics(path: &Path, text: &str) -> Result<(), String> {
    edit(path, |tag, _| {
        tag.remove_key(ItemKey::UnsyncLyrics);
        let mut item = TagItem::new(ItemKey::UnsyncLyrics, ItemValue::Text(text.to_owned()));
        item.set_lang(*b"eng");
        tag.push(item);
    })
}

pub fn has_lyrics(path: &Path) -> bool {
    let Ok(f) = open(path, false) else { return false };
    f.tags().iter().any(|t| t.get(ItemKey::UnsyncLyrics).is_some())
}

// ---- pictures ---------------------------------------------------------------------
/// Embedded pictures, front cover first.
pub fn pictures(path: &Path) -> Vec<Vec<u8>> {
    let Ok(f) = open(path, true) else { return vec![] };
    let mut pics: Vec<(bool, Vec<u8>)> = f
        .tags()
        .iter()
        .flat_map(|t| t.pictures().iter())
        .map(|p| (p.pic_type() != PictureType::CoverFront, p.data().to_vec()))
        .collect();
    pics.sort_by_key(|p| p.0);
    pics.into_iter().map(|p| p.1).collect()
}

pub fn picture_count(path: &Path) -> usize {
    open(path, true).map(|f| f.tags().iter().map(|t| t.pictures().len()).sum()).unwrap_or(0)
}

pub fn first_picture(path: &Path) -> Option<Vec<u8>> {
    pictures(path).into_iter().next()
}

/// Replace every picture with one front cover.
pub fn set_cover(path: &Path, jpeg: Vec<u8>) -> Result<(), String> {
    edit(path, |tag, _| {
        while !tag.pictures().is_empty() {
            tag.remove_picture(0);
        }
        tag.push_picture(Picture::unchecked(jpeg).pic_type(PictureType::CoverFront).mime_type(MimeType::Jpeg).build());
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sound_check() {
        assert_eq!(
            itunnorm(-6.0),
            " 00000F8D 00000F8D 000026E1 000026E1 000024CA 000024CA 00007FFF 00007FFF 000024CA 000024CA"
        );
        assert_eq!(fmt_g(44.1), "44.1");
        assert_eq!(fmt_g(48.0), "48");
        assert_eq!(kbps("MP3 320k VBR"), 320);
    }
}
