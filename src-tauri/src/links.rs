// Parse a paste before starting any resolver threads. Preserve order and query commas.
use std::collections::HashSet;
use tauri::Url;

const INVALID: &str = "Paste a Spotify, Apple Music, YouTube or Deezer track, album or playlist link.";

fn normalize(input: &str) -> Result<String, String> {
    if input == "spotify:liked" {
        return Ok(input.into());
    }
    if let Some(uri) = input.strip_prefix("spotify:") {
        let (kind, id) = uri.split_once(':').ok_or(INVALID)?;
        if matches!(kind, "track" | "playlist" | "album")
            && id.len() == 22
            && id.bytes().all(|c| c.is_ascii_alphanumeric())
        {
            return Ok(input.into());
        }
        return Err(INVALID.into());
    }
    let text = if input.contains("://") {
        input.to_owned()
    } else {
        format!("https://{input}")
    };
    let url = Url::parse(&text).map_err(|_| INVALID)?;
    let host = url.host_str().ok_or(INVALID)?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || !matches!(
            host,
            "open.spotify.com"
                | "youtube.com"
                | "www.youtube.com"
                | "m.youtube.com"
                | "music.youtube.com"
                | "youtu.be"
                | "deezer.com"
                | "www.deezer.com"
                | "music.apple.com"
                | "geo.music.apple.com"
                | "itunes.apple.com"
        )
        || url.path() == "/"
    {
        return Err(INVALID.into());
    }
    Ok(url.into())
}

pub fn parse(input: &str) -> Result<Vec<String>, String> {
    let mut seen = HashSet::new();
    let mut links = Vec::new();
    for token in input.split_whitespace() {
        let mut start = 0;
        for (i, _) in token.match_indices(',') {
            let tail = &token[i + 1..];
            if tail.starts_with("https://")
                || tail.starts_with("http://")
                || tail.starts_with("spotify:")
            {
                links.push(normalize(&token[start..i])?);
                start = i + 1;
            }
        }
        let last = token[start..].trim_end_matches(',');
        if !last.is_empty() {
            links.push(normalize(last)?);
        }
    }
    links.retain(|url| seen.insert(url.clone()));
    if links.is_empty() {
        return Err(INVALID.into());
    }
    Ok(links)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_order_and_query_commas() {
        assert_eq!(parse("youtu.be/x,https://music.youtube.com/search?q=a,b\nhttps://youtu.be/x, spotify:liked").unwrap(),
            ["https://youtu.be/x","https://music.youtube.com/search?q=a,b","spotify:liked"]);
    }
    #[test]
    fn rejects_bad_batches_before_dispatch() {
        for bad in [
            "https://youtube.com.example.org/x",
            "file:///youtube.com",
            "https://x@youtube.com/watch",
            "spotify:track:bad",
            "https://example.net/?youtube.com",
        ] {
            assert!(parse(&format!("youtu.be/x {bad}")).is_err());
        }
    }
    #[test]
    fn supports_other_providers() {
        assert_eq!(parse("spotify:track:0123456789012345678901 https://www.deezer.com/en/album/42 open.spotify.com/playlist/0123456789012345678901").unwrap().len(),3);
        assert!(parse("https://music.apple.com/us/album/better-together/1440857781?i=1440857786").is_ok());
    }
}
