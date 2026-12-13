#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Track {
    pub id: String,
    pub name: String,
    pub album_id: String,
    pub album_name: String,
    pub artist_id: String,
    pub artist_name: String,
}

pub fn id_from_sync(sync_id: &str) -> Option<&str> {
    let id = match sync_id.strip_prefix("spotify:") {
        Some(rest) => rest.strip_prefix("track:")?,
        None => sync_id,
    };
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric())).then_some(id)
}

pub fn track_url(track: &Track) -> Option<String> {
    (!track.id.is_empty()).then(|| format!("https://open.spotify.com/track/{}", track.id))
}

pub fn album_url(track: &Track) -> Option<String> {
    (!track.album_id.is_empty()).then(|| format!("https://open.spotify.com/album/{}", track.album_id))
}

pub fn artist_url(track: &Track) -> Option<String> {
    (!track.artist_id.is_empty()).then(|| format!("https://open.spotify.com/artist/{}", track.artist_id))
}

pub fn with_message(message: &str, url: &str) -> String {
    if message.is_empty() {
        url.to_owned()
    } else {
        format!("{message} {url}")
    }
}

pub fn embed_token(page: &str) -> Option<String> {
    let start = page.find("\"accessToken\":\"")? + "\"accessToken\":\"".len();
    let rest = &page[start..];
    let end = rest.find('"')?;
    (!rest[..end].is_empty()).then(|| rest[..end].to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_track_id() {
        assert_eq!(id_from_sync("spotify:track:4uLU6hMCjMI75M1A2tKUQC"), Some("4uLU6hMCjMI75M1A2tKUQC"));
        assert_eq!(id_from_sync("spotify:album:xyz"), None);
        assert_eq!(id_from_sync("spotify:track:"), None);
        assert_eq!(id_from_sync("5KvSGw4wm1NeI4NNdBIMZd"), Some("5KvSGw4wm1NeI4NNdBIMZd"));
        assert_eq!(id_from_sync(""), None);
    }

    #[test]
    fn builds_urls() {
        let track = Track {
            id: "t1".to_owned(),
            album_id: "a1".to_owned(),
            artist_id: "r1".to_owned(),
            ..Track::default()
        };
        assert_eq!(track_url(&track).as_deref(), Some("https://open.spotify.com/track/t1"));
        assert_eq!(album_url(&track).as_deref(), Some("https://open.spotify.com/album/a1"));
        assert_eq!(artist_url(&track).as_deref(), Some("https://open.spotify.com/artist/r1"));
        assert_eq!(album_url(&Track::default()), None);
    }

    #[test]
    fn prefixes_message() {
        assert_eq!(with_message("", "u"), "u");
        assert_eq!(with_message("now", "u"), "now u");
    }

    #[test]
    fn finds_embed_token() {
        assert_eq!(embed_token("x\"accessToken\":\"TOK\",\"y"), Some("TOK".to_owned()));
        assert_eq!(embed_token("nothing"), None);
    }
}
