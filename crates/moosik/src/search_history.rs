//! Recent searches: the words typed into the search box and the music opened from its results,
//! newest first.
//!
//! Kept on this machine beside the other local stores in the config dir, and offered by the
//! search box while it is focused and empty (`ui/search_box.rs`). When the listener syncs them,
//! YouTube Music shares the words and Spotify shares what was opened: neither keeps the other
//! kind, so this list is the only one with both.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::model::{
    AlbumRef, ArtistActions, ArtistLink, ArtistRef, Entry, PlaylistRef, PlaylistSource, Provider,
};

/// How many recent searches are kept.
pub const MAX: usize = 40;
/// How many of them are read from one account.
const FROM_ACCOUNT: usize = 20;
/// How long after a search here an account may still list it in its old place, or not at all.
const SETTLES_MS: u64 = 60_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Song,
    Video,
    Artist,
    Album,
    Playlist,
}

/// Something opened from the search results, with enough to show it and open it again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opened {
    pub kind: Kind,
    pub id: String,
    pub title: String,
    /// The artists of a song or an album, or the owner of a playlist.
    pub by: String,
    pub thumbnail: Option<String>,
    provider: Provider,
    /// The same artist on the other service, when both were opened as one page.
    #[serde(default)]
    pub also: Option<String>,
}

impl Opened {
    pub fn from_entry(entry: &Entry) -> Option<Self> {
        let art = |thumbnail: &Option<std::sync::Arc<str>>| thumbnail.as_deref().map(str::to_owned);
        let (kind, id, title, by, thumbnail) = match entry {
            Entry::Song(track) | Entry::Video(track) => (
                if matches!(entry, Entry::Video(_)) {
                    Kind::Video
                } else {
                    Kind::Song
                },
                &track.video_id,
                &track.title,
                track.artist_line(),
                art(&track.thumbnail),
            ),
            Entry::Artist(artist) => (
                Kind::Artist,
                &artist.id,
                &artist.name,
                String::new(),
                art(&artist.thumbnail),
            ),
            Entry::Album(album) => (
                Kind::Album,
                &album.id,
                &album.title,
                album.artist.clone(),
                art(&album.thumbnail),
            ),
            Entry::Playlist(playlist) => (
                Kind::Playlist,
                &playlist.id,
                &playlist.title,
                playlist.author.clone(),
                art(&playlist.thumbnail),
            ),
            Entry::Mood(_) => return None,
        };
        Some(Self {
            kind,
            id: id.clone(),
            title: title.clone(),
            by,
            thumbnail,
            provider: crate::source_groups::entry_provider(entry),
            also: None,
        })
    }

    pub fn entry(&self) -> Entry {
        let thumbnail = self.thumbnail.as_deref().map(std::sync::Arc::from);
        match self.kind {
            Kind::Song | Kind::Video => {
                let mut track = crate::listening::Metadata {
                    id: self.id.clone(),
                    title: self.title.clone(),
                    video: self.kind == Kind::Video,
                    ..Default::default()
                }
                .to_track();
                track.artists = vec![ArtistLink::plain(&self.by)];
                track.thumbnail = thumbnail;
                if self.kind == Kind::Video {
                    Entry::Video(track)
                } else {
                    Entry::Song(track)
                }
            }
            Kind::Artist => Entry::Artist(ArtistRef {
                id: self.id.clone(),
                name: self.title.clone(),
                subscribers: None,
                thumbnail,
                actions: ArtistActions::default(),
            }),
            Kind::Album => Entry::Album(AlbumRef {
                id: self.id.clone(),
                title: self.title.clone(),
                artist: self.by.clone(),
                artists: Vec::new(),
                explicit: None,
                year: None,
                kind: None,
                thumbnail,
            }),
            Kind::Playlist => Entry::Playlist(PlaylistRef {
                id: self.id.clone(),
                title: self.title.clone(),
                author: self.by.clone(),
                author_id: None,
                track_count: None,
                thumbnail,
                editable: false,
                source: match self.provider {
                    Provider::YouTubeMusic => PlaylistSource::YouTube,
                    Provider::Spotify => PlaylistSource::Spotify,
                    Provider::Local => PlaylistSource::Local,
                },
            }),
        }
    }

    pub fn provider(&self) -> Provider {
        self.provider
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum What {
    Words(String),
    Opened(Opened),
}

impl What {
    pub(crate) fn is(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Words(a), Self::Words(b)) => a.trim().to_lowercase() == b.trim().to_lowercase(),
            (Self::Opened(a), Self::Opened(b)) => a.id == b.id,
            _ => false,
        }
    }

    /// The account that keeps this kind of search.
    pub fn account(&self) -> Option<Provider> {
        match self {
            Self::Words(_) => Some(Provider::YouTubeMusic),
            Self::Opened(opened) => {
                (opened.provider == Provider::Spotify).then_some(Provider::Spotify)
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recent {
    pub what: What,
    /// When it was searched, in Unix milliseconds. An account gives an order but no times, so
    /// for what only came from one this is when it was first seen, in that order.
    at: u64,
    /// Searched in Moosik, rather than only read from an account.
    here: bool,
    /// Last seen in the account that keeps it.
    synced: bool,
}

impl Recent {
    /// The service it is listed with: words go with YouTube Music, which keeps them.
    fn lane(&self) -> Provider {
        match &self.what {
            What::Words(_) => Provider::YouTubeMusic,
            What::Opened(opened) => opened.provider,
        }
    }

    /// The service this came from: where the music is, or the account that has the words.
    pub fn source(&self) -> Option<Provider> {
        match &self.what {
            What::Words(_) => self.synced.then_some(Provider::YouTubeMusic),
            What::Opened(opened) => Some(opened.provider),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchHistory {
    pub recents: Vec<Recent>,
}

impl SearchHistory {
    /// Put `query` at the top. A repeat moves up rather than appearing twice, matched without
    /// regard to case and kept in its newest spelling; blank text is not a search.
    pub fn record(&mut self, query: &str) {
        let query = query.trim();
        if !query.is_empty() {
            self.add(What::Words(query.to_owned()), now_ms());
        }
    }

    pub fn record_opened(&mut self, mut opened: Opened) {
        opened.also = opened.also.or_else(|| self.also(&opened.id));
        self.add(What::Opened(opened), now_ms());
    }

    /// The other service's id for an artist that was opened as one page.
    pub fn also(&self, id: &str) -> Option<String> {
        self.recents.iter().find_map(|recent| match &recent.what {
            What::Opened(opened) if opened.id == id => opened.also.clone(),
            _ => None,
        })
    }

    fn add(&mut self, what: What, now: u64) {
        let synced = self
            .recents
            .iter()
            .any(|recent| recent.synced && recent.what.is(&what));
        self.recents.retain(|recent| !recent.what.is(&what));
        let newest = self.recents.first().map_or(0, |recent| recent.at + 1);
        self.recents.insert(
            0,
            Recent {
                what,
                at: now.max(newest),
                here: true,
                synced,
            },
        );
        self.trim();
    }

    /// Keep the newest, letting go of what only came from an account first.
    fn trim(&mut self) {
        while self.recents.len() > MAX {
            let last = self.recents.len() - 1;
            let index = self.recents.iter().rposition(|recent| !recent.here);
            self.recents.remove(index.unwrap_or(last));
        }
    }

    pub fn remove(&mut self, index: usize) -> Option<What> {
        (index < self.recents.len()).then(|| self.recents.remove(index).what)
    }

    pub fn clear(&mut self) {
        self.recents.clear();
    }

    /// The list in the order it is shown: newest first, or with `preferred` leading two to one
    /// as it does in Moosik's other combined lists.
    pub fn ordered(&self, preferred: Option<Provider>) -> Vec<usize> {
        let all = 0..self.recents.len();
        let Some(preferred) = preferred else {
            return all.collect();
        };
        let (first, others): (Vec<_>, Vec<_>) =
            all.partition(|&index| self.recents[index].lane() == preferred);
        crate::source_groups::lead_with(first, others, 2)
    }

    /// Take in what `account` has, newest first, as it was at `asked`. An account gives no
    /// times, so what is new here is placed by its neighbours in that order. What the account
    /// had before and has dropped goes here too, unless it is older than anything it still
    /// lists. A search made here just now stays put: the account may not have it yet.
    pub fn merge(&mut self, account: Provider, theirs: Vec<What>, asked: u64) {
        let ours = |recent: &Recent| recent.synced && recent.what.account() == Some(account);
        let settling = |recent: &Recent| recent.here && recent.at + SETTLES_MS >= asked;
        let first = !self.recents.iter().any(ours);
        let base = self.recents.iter().map(|recent| recent.at).min();
        let theirs: Vec<(What, Option<Recent>)> = theirs
            .into_iter()
            .take(FROM_ACCOUNT)
            .map(|what| {
                let known = self
                    .recents
                    .iter()
                    .position(|recent| recent.what.is(&what))
                    .map(|index| self.recents.remove(index));
                (what, known)
            })
            .collect();

        // Known times have to rise towards the newest. One that does not was searched again
        // somewhere else, so its time says nothing any more.
        let mut kept = vec![None; theirs.len()];
        let mut floor = 0;
        for (place, (_, known)) in theirs.iter().enumerate().rev() {
            if let Some(known) = known.as_ref().filter(|known| !settling(known))
                && (known.at > floor || floor == 0)
            {
                kept[place] = Some(known.at);
                floor = known.at;
            }
        }
        let mut seen: Vec<Recent> = Vec::new();
        let mut older = None;
        for (place, (what, known)) in theirs.into_iter().enumerate().rev() {
            let behind = place as u64;
            let newer = (0..place).rev().find_map(|at| Some((at, kept[at]?)));
            let pinned = known.as_ref().filter(|known| settling(known));
            let at = match (pinned, kept[place], older, newer) {
                (Some(known), ..) => known.at,
                (_, Some(at), ..) => at,
                (_, _, older, None) if !first => asked
                    .saturating_sub(behind)
                    .max(older.map_or(0, |older| older + 1)),
                (_, _, Some(older), _) => older + 1,
                (_, _, None, Some((near, at))) => at.saturating_sub((place - near) as u64),
                (_, _, None, None) => base.unwrap_or(asked).saturating_sub(1 + behind),
            };
            if pinned.is_none() {
                older = Some(at);
            }
            let (mut what, known) = (what, known);
            if let (What::Opened(new), Some(What::Opened(old))) =
                (&mut what, known.as_ref().map(|known| &known.what))
            {
                new.also.clone_from(&old.also);
            }
            seen.push(Recent {
                what,
                at,
                here: known.is_some_and(|recent| recent.here),
                synced: true,
            });
        }
        let oldest = seen.iter().map(|recent| recent.at).min().unwrap_or(0);
        self.recents
            .retain(|recent| !ours(recent) || settling(recent) || recent.at < oldest);
        seen.reverse();
        self.recents.extend(seen);
        self.recents
            .sort_by_key(|recent| std::cmp::Reverse(recent.at));
        self.trim();
    }

    /// Forget what only came from `account`, when it is signed out of or no longer synced.
    /// Returns whether that changed anything.
    pub fn unlink(&mut self, account: Provider) -> bool {
        let before = self.clone();
        self.recents.retain_mut(|recent| {
            let theirs = recent.synced && recent.what.account() == Some(account);
            recent.synced &= !theirs;
            !theirs || recent.here
        });
        *self != before
    }
}

pub(crate) fn now_ms() -> u64 {
    crate::spotify::now_ms()
}

/// The file. `entries` is the words alone, which is all that earlier versions wrote and read.
#[derive(Default, Serialize, Deserialize)]
struct Stored {
    #[serde(default)]
    entries: Vec<String>,
    #[serde(default)]
    recents: Vec<Recent>,
}

impl From<Stored> for SearchHistory {
    fn from(stored: Stored) -> Self {
        let mut history = Self {
            recents: stored.recents,
        };
        if history.recents.is_empty() {
            // They have an order but no times, and none of them was searched just now.
            let before = now_ms().saturating_sub(24 * 60 * 60 * 1000);
            for words in stored.entries.into_iter().rev() {
                history.add(What::Words(words), before);
            }
        }
        history
    }
}

fn path() -> Result<PathBuf> {
    let dirs = crate::profile_dirs().context("could not find the config directory")?;
    Ok(dirs.config_dir().join("search_history.json"))
}

/// Load the saved searches, empty for a missing or unreadable file: a broken file should not stop
/// the app starting, same reasoning as `settings::load`.
pub fn load() -> SearchHistory {
    path().map(|p| load_from(&p)).unwrap_or_default()
}

pub fn save(history: &SearchHistory) -> Result<()> {
    save_to(history, &path()?)
}

fn load_from(path: &Path) -> SearchHistory {
    let Ok(bytes) = std::fs::read(path) else {
        return SearchHistory::default();
    };
    serde_json::from_slice::<Stored>(&bytes)
        .unwrap_or_else(|e| {
            tracing::warn!(error = %e, "search history could not be parsed; starting empty");
            Stored::default()
        })
        .into()
}

fn save_to(history: &SearchHistory, path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("could not create {}", parent.display()))?;
    }
    let stored = Stored {
        entries: history
            .recents
            .iter()
            .filter_map(|recent| match &recent.what {
                What::Words(words) => Some(words.clone()),
                What::Opened(_) => None,
            })
            .collect(),
        recents: history.recents.clone(),
    };
    let json = serde_json::to_vec_pretty(&stored).context("could not encode search history")?;
    crate::persist::write_json_atomic(path, &json)
        .with_context(|| format!("could not write {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> What {
        What::Words(text.to_owned())
    }

    pub(crate) fn album(id: &str) -> What {
        What::Opened(Opened {
            kind: Kind::Album,
            id: id.to_owned(),
            title: id.to_owned(),
            by: "Someone".to_owned(),
            thumbnail: None,
            provider: if id.starts_with("spotify:") {
                Provider::Spotify
            } else {
                Provider::YouTubeMusic
            },
            also: None,
        })
    }

    fn names(h: &SearchHistory) -> Vec<&str> {
        h.recents.iter().map(|recent| name(&recent.what)).collect()
    }

    fn name(what: &What) -> &str {
        match what {
            What::Words(words) => words,
            What::Opened(opened) => &opened.id,
        }
    }

    fn history(list: &[What]) -> SearchHistory {
        let mut h = SearchHistory::default();
        for (at, what) in list.iter().rev().enumerate() {
            h.add(what.clone(), at as u64 + 1);
        }
        h
    }

    #[test]
    fn a_repeat_moves_to_the_top_in_its_newest_spelling() {
        let mut h = SearchHistory::default();
        h.record("travis scott");
        h.record("mary j blige");
        h.record("  Travis Scott ");
        assert_eq!(names(&h), ["Travis Scott", "mary j blige"]);
    }

    #[test]
    fn blank_searches_are_not_kept() {
        let mut h = SearchHistory::default();
        h.record("");
        h.record("   ");
        assert!(h.recents.is_empty());
    }

    #[test]
    fn only_the_newest_are_kept() {
        let mut h = SearchHistory::default();
        for i in 0..MAX + 5 {
            h.record(&format!("search {i}"));
        }
        assert_eq!(h.recents.len(), MAX);
        assert_eq!(names(&h)[0], format!("search {}", MAX + 4));
        assert_eq!(names(&h)[MAX - 1], "search 5");
    }

    #[test]
    fn remove_and_clear() {
        let mut h = history(&[words("b"), words("a")]);
        assert_eq!(h.remove(0), Some(words("b")));
        assert_eq!(names(&h), ["a"]);
        assert_eq!(h.remove(5), None);
        h.clear();
        assert!(h.recents.is_empty());
    }

    #[test]
    fn the_preferred_service_leads_two_to_one() {
        let mut h = SearchHistory::default();
        h.merge(
            Provider::YouTubeMusic,
            vec![words("y1"), words("y2"), words("y3")],
            1000,
        );
        h.merge(
            Provider::Spotify,
            ["spotify:1", "spotify:2", "spotify:3"].map(album).to_vec(),
            1000,
        );
        let shown = |h: &SearchHistory, preferred| -> Vec<String> {
            h.ordered(preferred)
                .into_iter()
                .map(|index| name(&h.recents[index].what).to_owned())
                .collect()
        };
        assert_eq!(
            shown(&h, Some(Provider::Spotify)),
            ["spotify:1", "spotify:2", "y1", "spotify:3", "y2", "y3"]
        );
        assert_eq!(
            shown(&h, Some(Provider::YouTubeMusic)),
            ["y1", "y2", "spotify:1", "y3", "spotify:2", "spotify:3"]
        );
        h.record("just now");
        assert_eq!(shown(&h, None)[0], "just now");
    }

    /// Long enough after the entries `history` makes for none of them to be settling.
    const LATER: u64 = 10 * SETTLES_MS;

    fn list(ids: &[&str]) -> Vec<What> {
        ids.iter().map(|id| words(id)).collect()
    }

    const YOUTUBE: Provider = Provider::YouTubeMusic;

    #[test]
    fn a_first_sync_goes_around_and_below_what_was_searched_here() {
        let mut h = history(&list(&["here", "both", "older here"]));
        h.merge(YOUTUBE, list(&["phone", "Both", "old", "oldest"]), LATER);
        assert_eq!(names(&h)[..3], ["here", "phone", "Both"]);
        assert!(names(&h).contains(&"older here"));
        assert_eq!(h.recents.len(), 6);
        let source = |text: &str| {
            let recent = h.recents.iter().find(|recent| name(&recent.what) == text);
            recent.unwrap().source()
        };
        assert_eq!(source("Both"), Some(YOUTUBE));
        assert_eq!(source("here"), None);

        let mut h = history(&list(&["a", "b"]));
        h.merge(YOUTUBE, list(&["x", "y"]), LATER);
        assert_eq!(names(&h), ["a", "b", "x", "y"]);
    }

    #[test]
    fn a_full_account_does_not_push_out_what_was_only_searched_here() {
        let here: Vec<_> = (0..MAX - 5).map(|i| format!("here {i}")).collect();
        let here: Vec<_> = here.iter().map(String::as_str).collect();
        let theirs: Vec<_> = (0..20).map(|i| words(&format!("theirs {i}"))).collect();
        let mut h = history(&list(&here));
        h.merge(YOUTUBE, theirs, LATER);
        assert_eq!(h.recents.len(), MAX);
        assert!(here.iter().all(|text| names(&h).contains(text)));
    }

    #[test]
    fn new_searches_on_a_phone_come_first_and_repeats_move_up() {
        let mut h = SearchHistory::default();
        h.merge(YOUTUBE, list(&["b", "a"]), LATER);
        h.add(album("spotify:between"), LATER + 1);
        h.merge(YOUTUBE, list(&["c", "b", "a"]), 2 * LATER);
        assert_eq!(names(&h), ["c", "spotify:between", "b", "a"]);
        h.merge(YOUTUBE, list(&["a", "c", "b"]), 3 * LATER);
        assert_eq!(names(&h), ["a", "c", "spotify:between", "b"]);
    }

    #[test]
    fn an_old_entry_that_comes_into_view_stays_old() {
        let mut h = SearchHistory::default();
        h.merge(YOUTUBE, list(&["c", "b"]), LATER);
        h.add(album("spotify:newer"), LATER + 1);
        h.merge(YOUTUBE, list(&["c", "b", "a"]), 2 * LATER);
        assert_eq!(names(&h), ["spotify:newer", "c", "b", "a"]);
    }

    #[test]
    fn what_an_account_drops_goes_but_what_it_no_longer_lists_stays() {
        let mut h = SearchHistory::default();
        h.merge(YOUTUBE, list(&["c", "b", "a"]), LATER);
        h.add(album("spotify:kept"), LATER + 1);
        h.merge(YOUTUBE, list(&["d", "c"]), 2 * LATER);
        assert_eq!(names(&h), ["d", "spotify:kept", "c", "b", "a"]);
        h.merge(YOUTUBE, list(&["d", "b"]), 3 * LATER);
        assert_eq!(names(&h), ["d", "spotify:kept", "b", "a"]);
        h.merge(YOUTUBE, Vec::new(), 4 * LATER);
        assert_eq!(names(&h), ["spotify:kept"]);
    }

    #[test]
    fn a_search_made_just_now_keeps_its_place_until_the_account_catches_up() {
        let mut h = SearchHistory::default();
        h.merge(YOUTUBE, list(&["a", "b", "x"]), LATER);
        let now = 2 * LATER;
        h.add(words("x"), now);
        h.merge(YOUTUBE, list(&["a", "b", "x"]), now + 1);
        assert_eq!(names(&h), ["x", "a", "b"]);
        h.add(words("new"), now + 2);
        h.merge(YOUTUBE, list(&["x", "a", "b"]), now + 3);
        assert_eq!(names(&h), ["new", "x", "a", "b"]);
        h.merge(YOUTUBE, list(&["new", "x", "a", "b"]), now + LATER);
        assert_eq!(names(&h), ["new", "x", "a", "b"]);
    }

    #[test]
    fn an_artist_opened_as_one_page_stays_one() {
        let mut h = SearchHistory::default();
        let What::Opened(mut artist) = album("spotify:artist") else {
            unreachable!()
        };
        artist.also = Some("UCartist".to_owned());
        h.record_opened(artist.clone());
        artist.also = None;
        h.record_opened(artist.clone());
        h.merge(Provider::Spotify, vec![What::Opened(artist)], now_ms());
        assert_eq!(h.also("spotify:artist").as_deref(), Some("UCartist"));
        assert_eq!(h.also("other"), None);
    }

    #[test]
    fn signing_out_forgets_only_what_came_from_that_account() {
        let mut h = history(&[words("here"), album("spotify:here")]);
        h.merge(
            Provider::YouTubeMusic,
            vec![words("theirs"), words("here")],
            LATER,
        );
        h.merge(Provider::Spotify, vec![album("spotify:theirs")], LATER);
        assert!(h.unlink(Provider::YouTubeMusic));
        assert_eq!(names(&h).len(), 3);
        assert!(!names(&h).contains(&"theirs"));
        assert!(h.unlink(Provider::Spotify));
        assert!(!names(&h).contains(&"spotify:theirs"));
        assert!(names(&h).contains(&"spotify:here"));
        assert!(!h.unlink(Provider::Spotify));
    }

    #[test]
    fn opened_music_opens_again_as_it_was() {
        let entry = album("spotify:album:1");
        let What::Opened(opened) = &entry else {
            unreachable!()
        };
        assert_eq!(Opened::from_entry(&opened.entry()).as_ref(), Some(opened));
        let mut song = crate::listening::Metadata {
            id: "video".to_owned(),
            title: "Song".to_owned(),
            ..Default::default()
        }
        .to_track();
        song.artists = vec![ArtistLink::plain("Artist")];
        let opened = Opened::from_entry(&Entry::Song(song)).unwrap();
        assert_eq!(opened.provider(), Provider::YouTubeMusic);
        assert_eq!(Opened::from_entry(&opened.entry()), Some(opened));
    }

    #[test]
    fn it_survives_a_save_and_load_and_reads_older_files() {
        let dir =
            std::env::temp_dir().join(format!("moosik-search-history-{}", std::process::id()));
        let path = dir.join("search_history.json");
        let mut h = SearchHistory::default();
        h.record("verdi requiem");
        h.recents
            .push(history(&[album("spotify:1")]).recents.remove(0));
        save_to(&h, &path).unwrap();
        assert_eq!(load_from(&path), h);
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["entries"], serde_json::json!(["verdi requiem"]));

        std::fs::write(&path, br#"{"entries": ["newest", "older"]}"#).unwrap();
        assert_eq!(names(&load_from(&path)), ["newest", "older"]);
        std::fs::write(&path, b"not json").unwrap();
        assert_eq!(load_from(&path), SearchHistory::default());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
