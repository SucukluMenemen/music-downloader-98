use serde::{Deserialize, Serialize};

/// One song from a link. Field names match the saved Downloads format.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Track {
    pub artist: String,
    pub title: String,
    pub album: String,
    /// seconds
    pub duration: f64,
    pub youtube_url: String,
    /// position in the playlist or album
    pub number: u32,
    pub artists: Vec<String>,
    pub cover: String,
    pub uri: String,
    pub track_no: u32,
    pub disc_no: u32,
    pub year: String,
    pub album_artist: String,
}

impl Track {
    pub fn new(artist: impl Into<String>, title: impl Into<String>) -> Self {
        Track { artist: artist.into(), title: title.into(), ..Default::default() }
    }

    pub fn label(&self) -> String {
        if self.artist.is_empty() {
            self.title.clone()
        } else {
            format!("{} - {}", self.artist, self.title)
        }
    }

    pub fn first_artist(&self) -> String {
        crate::text::first_artist(&self.artists, &self.artist)
    }
}

#[derive(Clone, Debug)]
pub struct Collection {
    pub name: String,
    /// track / album / playlist
    pub kind: String,
    /// spotify / youtube / deezer / discover
    pub source: String,
    pub tracks: Vec<Track>,
}
