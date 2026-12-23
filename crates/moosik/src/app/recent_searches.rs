//! Recent searches and library matches for the search box: opening, removing and keeping them
//! the same in the listener's accounts.
use super::*;
use crate::model::Provider;
use crate::search_history::{Opened, What};

/// How old an account's answer may be when the search box is opened.
const FRESH_FOR: Duration = Duration::from_secs(60);
/// How long an account may go on listing what was removed from it.
const GONE_FOR: Duration = Duration::from_secs(120);
/// How soon after a search the account that keeps it is worth reading again.
const KEPT_AFTER: Duration = Duration::from_secs(5);
/// How many library matches are offered under the suggestions.
const MATCHES: usize = 4;

/// The accounts that keep recent searches.
const ACCOUNTS: [Provider; 2] = [Provider::YouTubeMusic, Provider::Spotify];

#[derive(Default)]
pub(super) struct Sync {
    youtube: Link,
    spotify: Link,
}

/// One account's side of the list.
#[derive(Default)]
struct Link {
    /// The sign-in the list was last matched to, if it has been yet.
    account: Option<Option<u64>>,
    asked: Option<Instant>,
    /// What was removed here lately.
    gone: Vec<(What, Instant)>,
    cleared: Option<Instant>,
    /// Searched since the last clear, in lower case: the clear leaves these alone.
    since: Arc<std::sync::Mutex<Vec<String>>>,
    /// An answer waiting for the open list to be let go of.
    answer: Option<Answer>,
}

struct Answer {
    asked: u64,
    epoch: u64,
    searches: Vec<What>,
}

impl Link {
    /// Note a search, which is not removed any more if it was.
    fn searched(&mut self, what: &What) {
        self.gone.retain(|(gone, _)| !gone.is(what));
        if self.cleared.is_some() {
            self.since
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(name(what).to_lowercase());
        }
    }

    /// Leave out what was removed here but may still be listed there.
    fn without_removed(&mut self, mut searches: Vec<What>) -> Vec<What> {
        self.gone.retain(|(_, at)| at.elapsed() < GONE_FOR);
        searches.retain(|what| !self.gone.iter().any(|(gone, _)| gone.is(what)));
        if self.cleared.is_some_and(|at| at.elapsed() < GONE_FOR) {
            let since = self.since.lock().unwrap_or_else(|e| e.into_inner());
            searches.retain(|what| since.contains(&name(what).to_lowercase()));
        }
        searches
    }
}

/// What an account knows a search by.
fn name(what: &What) -> &str {
    match what {
        What::Words(words) => words,
        What::Opened(opened) => &opened.id,
    }
}

impl Sync {
    fn link(&mut self, provider: Provider) -> &mut Link {
        match provider {
            Provider::Spotify => &mut self.spotify,
            _ => &mut self.youtube,
        }
    }
}

/// The library's matches for what is typed, and what they were found for.
#[derive(Default)]
pub(crate) struct Matches {
    key: (String, usize, Provider),
    pub(crate) entries: Vec<Entry>,
}

/// How well `text` matches: at its start, at the start of a word, or anywhere.
fn rank(text: &str, query: &str) -> Option<u8> {
    let text = text.to_lowercase();
    if text.starts_with(query) {
        Some(0)
    } else if text
        .match_indices(query)
        .any(|(at, _)| text[..at].ends_with(|before: char| !before.is_alphanumeric()))
    {
        Some(1)
    } else {
        text.contains(query).then_some(2)
    }
}

/// Something in the library, borrowed until it is known to match.
#[derive(Clone, Copy)]
enum Candidate<'a> {
    Artist(&'a crate::model::ArtistRef),
    Song(&'a Track),
    Album(&'a crate::model::AlbumRef),
    Playlist(&'a crate::model::PlaylistRef),
}

impl Candidate<'_> {
    fn title(&self) -> &str {
        match self {
            Self::Artist(artist) => &artist.name,
            Self::Song(track) => &track.title,
            Self::Album(album) => &album.title,
            Self::Playlist(playlist) => &playlist.title,
        }
    }

    fn by(&self) -> String {
        match self {
            Self::Song(track) => track.artist_line(),
            Self::Album(album) => album.artist.clone(),
            Self::Artist(_) | Self::Playlist(_) => String::new(),
        }
    }

    fn entry(&self) -> Entry {
        match *self {
            Self::Artist(artist) => Entry::Artist(artist.clone()),
            Self::Song(track) => Entry::Song(track.clone()),
            Self::Album(album) => Entry::Album(album.clone()),
            Self::Playlist(playlist) => Entry::Playlist(playlist.clone()),
        }
    }
}

/// The best matches among `candidates` by name, then by artist. The same music from two
/// services is offered once, from the preferred one.
fn best_matches<'a>(
    candidates: impl Iterator<Item = Candidate<'a>>,
    query: &str,
    preferred: Provider,
) -> Vec<Entry> {
    use crate::source_groups::entry_provider;
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    let mut found: Vec<_> = candidates
        .filter_map(|candidate| {
            rank(candidate.title(), &query)
                .or_else(|| rank(&candidate.by(), &query).map(|rank| rank + 3))
                .map(|rank| (rank, candidate))
        })
        .collect();
    found.sort_by_key(|(rank, _)| *rank);
    let mut matches: Vec<(String, Entry)> = Vec::new();
    for (_, candidate) in found {
        let name = format!("{}\n{}", candidate.title(), candidate.by()).to_lowercase();
        let entry = candidate.entry();
        let twin = matches.iter_mut().find(|(other, known)| {
            *other == name && std::mem::discriminant(known) == std::mem::discriminant(&entry)
        });
        if let Some((_, known)) = twin {
            if entry_provider(&entry) == preferred && entry_provider(known) != preferred {
                *known = entry;
            }
        } else if matches.len() == MATCHES {
            break;
        } else {
            matches.push((name, entry));
        }
    }
    matches.into_iter().map(|(_, entry)| entry).collect()
}

impl App {
    /// Write the recent searches out after a change. A failure only costs the list on the next
    /// launch, so it is logged and never stops a search.
    fn save_recent_searches(&self) {
        if let Err(e) = crate::search_history::save(&self.search_history) {
            tracing::warn!(error = %format!("{e:#}"), "could not save the search history");
        }
    }

    /// Keep the words of a search. YouTube Music keeps them itself when it is searched signed
    /// in, so its list is worth reading again soon after.
    pub(super) fn note_searched(&mut self, query: &str) {
        self.search_history.record(query);
        self.save_recent_searches();
        let link = &mut self.recent_sync.youtube;
        link.searched(&What::Words(query.trim().to_owned()));
        link.asked = Instant::now().checked_sub(FRESH_FOR - KEPT_AFTER);
    }

    /// Which sign-in to sync with, when the account is connected and shares its searches.
    fn synced_account(&self, provider: Provider) -> Option<u64> {
        match provider {
            Provider::YouTubeMusic => (self.settings.youtube_search_sync && self.signed_in())
                .then_some(self.account_epoch),
            Provider::Spotify => (self.settings.spotify_search_sync
                && crate::spotify::is_signed_in())
            .then(crate::spotify::account),
            Provider::Local => None,
        }
    }

    /// Read each account's recent searches when it is first connected, and again when the
    /// search box is opened on an old answer.
    pub(super) fn poll_recent_searches(&mut self, ctx: &egui::Context) {
        use crate::auth::AuthState;
        // Neither says whose account it is, or that there is none.
        let unsure = matches!(self.auth, AuthState::Checking | AuthState::Failed(_));
        let open = ctx.memory(|m| m.has_focus(crate::ui::search_box::search_id()));
        let in_use = crate::ui::search_box::in_use(ctx, self.suggestion_cursor);
        for provider in ACCOUNTS {
            if unsure && provider == Provider::YouTubeMusic {
                continue;
            }
            let account = self.synced_account(provider);
            let link = self.recent_sync.link(provider);
            let changed = link.account != Some(account);
            if changed {
                // The first sign-in seen is the one the list was saved with.
                let another = link.account.is_some() || account.is_none();
                *link = Link {
                    account: Some(account),
                    ..Default::default()
                };
                if another && self.search_history.unlink(provider) {
                    self.save_recent_searches();
                }
            }
            let Some(epoch) = account else {
                continue;
            };
            let link = self.recent_sync.link(provider);
            let stale = link.asked.is_none_or(|asked| asked.elapsed() >= FRESH_FOR);
            if changed || (open && stale) {
                link.asked = Some(Instant::now());
                self.backend.fetch_recent_searches(provider, epoch);
            }
            if in_use {
                continue;
            }
            if let Some(answer) = link.answer.take().filter(|answer| answer.epoch == epoch) {
                let searches = link.without_removed(answer.searches);
                let before = self.search_history.clone();
                self.search_history.merge(provider, searches, answer.asked);
                if self.search_history != before {
                    self.save_recent_searches();
                }
            }
        }
    }

    pub(super) fn recent_searches_loaded(
        &mut self,
        provider: Provider,
        asked: u64,
        epoch: u64,
        searches: Vec<What>,
    ) {
        self.recent_sync.link(provider).answer = Some(Answer {
            asked,
            epoch,
            searches,
        });
    }

    /// An account kept what was to be removed, so it is read again and comes back.
    pub(super) fn recent_searches_failed(&mut self, provider: Provider) {
        let link = self.recent_sync.link(provider);
        link.gone.clear();
        link.cleared = None;
        link.asked = None;
        self.toast_error(&format!(
            "Couldn’t remove recent searches from {}",
            provider.name()
        ));
    }

    /// The service that leads the list, when there is more than one to choose from.
    pub(crate) fn leading_provider(&self) -> Option<Provider> {
        let available = self.available_providers();
        (available.len() > 1 && available.contains(&self.settings.preferred_provider))
            .then_some(self.settings.preferred_provider)
    }

    /// Keep what was opened from the search results. `artist` is the YouTube Music and Spotify
    /// ids of an artist opened as one page.
    pub(crate) fn note_opened(&mut self, entry: &Entry, artist: Option<(String, String)>) {
        let Some(mut opened) = Opened::from_entry(entry) else {
            return;
        };
        let spotify = opened.provider() == Provider::Spotify;
        opened.also = artist.map(
            |(on_youtube, on_spotify)| {
                if spotify { on_youtube } else { on_spotify }
            },
        );
        if spotify {
            let what = What::Opened(opened.clone());
            self.recent_sync.spotify.searched(&what);
            if self.synced_account(Provider::Spotify).is_some() {
                self.backend.save_spotify_search(opened.id.clone());
            }
        }
        self.search_history.record_opened(opened);
        self.save_recent_searches();
    }

    /// An artist's page, on both services when it is known there too.
    fn artist_page(&self, id: String) -> Route {
        if let Some(route) = self.combined_artist_route(&id) {
            return route;
        }
        match self.search_history.also(&id) {
            Some(also) if self.signed_in() && crate::spotify::is_signed_in() => {
                let (spotify, youtube) = if id.starts_with("spotify:") {
                    (id, also)
                } else {
                    (also, id)
                };
                Route::ArtistGroup { youtube, spotify }
            }
            _ => Route::Artist(id),
        }
    }

    /// Open music from the search box: songs play, everything else opens its page.
    pub(crate) fn open_found(&mut self, entry: Entry) {
        self.note_opened(&entry, None);
        match entry {
            Entry::Song(track) | Entry::Video(track) => self.play_row(vec![track], 0),
            Entry::Artist(artist) => {
                let page = self.artist_page(artist.id);
                self.navigate(page);
            }
            Entry::Album(album) => self.navigate(Route::Album(album.id)),
            Entry::Playlist(playlist) => self.navigate(Route::Playlist(playlist.id)),
            Entry::Mood(mood) => self.navigate(Route::Mood(mood.params)),
        }
    }

    /// Play music from the search box without leaving the page.
    pub(crate) fn play_found(&mut self, entry: Entry) {
        match &entry {
            Entry::Album(album) => {
                self.note_opened(&entry, None);
                self.play_album(album.id.clone());
            }
            Entry::Playlist(playlist) => {
                self.note_opened(&entry, None);
                self.play_playlist(playlist.id.clone());
            }
            _ => self.open_found(entry),
        }
    }

    pub(crate) fn remove_recent_search(&mut self, index: usize) {
        let Some(what) = self.search_history.remove(index) else {
            return;
        };
        self.save_recent_searches();
        let Some(provider) = what.account() else {
            return;
        };
        let link = self.recent_sync.link(provider);
        link.gone.push((what.clone(), Instant::now()));
        let since = Arc::clone(&link.since);
        if self.synced_account(provider).is_some() {
            let only = Some(name(&what).to_owned());
            self.backend.forget_recent_searches(provider, only, since);
        }
    }

    /// Clear the recent searches, asking first when that also clears them from an account.
    pub(crate) fn ask_to_clear_recent_searches(&mut self) {
        if self.synced_accounts().is_empty() {
            self.clear_recent_searches();
        } else {
            self.clear_recents_asked = true;
        }
    }

    pub(crate) fn synced_accounts(&self) -> Vec<Provider> {
        ACCOUNTS
            .into_iter()
            .filter(|provider| self.synced_account(*provider).is_some())
            .collect()
    }

    pub(crate) fn clear_recent_searches(&mut self) {
        self.clear_recents_asked = false;
        self.search_history.clear();
        self.save_recent_searches();
        for provider in self.synced_accounts() {
            let link = self.recent_sync.link(provider);
            link.cleared = Some(Instant::now());
            // A new list, so a clear still running keeps the one it was given.
            link.since = Default::default();
            let since = Arc::clone(&link.since);
            self.backend.forget_recent_searches(provider, None, since);
        }
    }

    /// Find the library's matches for what is typed, once per change to either.
    pub(crate) fn find_library_matches(&mut self) {
        let library = &self.library;
        let size = library.songs.items.len()
            + library.artists.items.len()
            + library.albums.items.len()
            + library.playlists.items.len()
            + self.local_tracks.len();
        let preferred = self.settings.preferred_provider;
        let (query, found_in, led_by) = &self.library_matches.key;
        if *query == self.query && *found_in == size && *led_by == preferred {
            return;
        }
        let candidates = (library.artists.items.iter().map(Candidate::Artist))
            .chain(library.songs.items.iter().map(Candidate::Song))
            .chain(library.albums.items.iter().map(Candidate::Album))
            .chain(library.playlists.items.iter().map(Candidate::Playlist))
            .chain(self.local_tracks.iter().map(Candidate::Song));
        self.library_matches = Matches {
            entries: best_matches(candidates, &self.query, preferred),
            key: (self.query.clone(), size, preferred),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(id: &str, title: &str, artist: &str) -> Track {
        let mut track = crate::listening::Metadata {
            id: id.to_owned(),
            title: title.to_owned(),
            ..Default::default()
        }
        .to_track();
        track.artists = vec![crate::model::ArtistLink::plain(artist)];
        track
    }

    fn found(songs: &[Track], query: &str, preferred: Provider) -> Vec<String> {
        best_matches(songs.iter().map(Candidate::Song), query, preferred)
            .iter()
            .map(|entry| entry.track().unwrap().video_id.clone())
            .collect()
    }

    #[test]
    fn names_match_before_artists_and_starts_before_middles() {
        let songs = [
            song("artist", "Karma Police", "The Letters"),
            song("middle", "Outlet", "Someone"),
            song("word", "Please Let Go", "Someone"),
            song("start", "Let Down", "Radiohead"),
            song("none", "Airbag", "Radiohead"),
        ];
        let youtube = Provider::YouTubeMusic;
        assert_eq!(
            found(&songs, " LET", youtube),
            ["start", "word", "middle", "artist"]
        );
        assert!(found(&songs, "  ", youtube).is_empty());
        assert!(found(&songs, "zzz", youtube).is_empty());
    }

    #[test]
    fn a_song_on_both_services_is_offered_once_from_the_preferred_one() {
        let spotify = format!("spotify:track:{}", "a".repeat(22));
        let songs = [
            song("youtube", "Let Down", "Radiohead"),
            song(&spotify, "Let Down", "Radiohead"),
        ];
        assert_eq!(found(&songs, "let", Provider::Spotify), [spotify.as_str()]);
        assert_eq!(found(&songs, "let", Provider::YouTubeMusic), ["youtube"]);
    }

    #[test]
    fn a_removed_search_is_left_out_of_a_late_answer_until_it_is_searched_again() {
        let words = |text: &str| What::Words(text.to_owned());
        let mut link = Link::default();
        link.gone.push((words("Old"), Instant::now()));
        let answer = || vec![words("old"), words("kept")];
        assert_eq!(link.without_removed(answer()), [words("kept")]);
        link.searched(&words("old"));
        assert_eq!(link.without_removed(answer()).len(), 2);

        link.cleared = Some(Instant::now());
        assert!(link.without_removed(answer()).is_empty());
        link.searched(&words("Kept"));
        assert_eq!(link.without_removed(answer()), [words("kept")]);
    }

    #[test]
    fn matching_text_outside_ascii_does_not_split_a_letter() {
        assert_eq!(rank("Beyoncé", "yoncé"), Some(2));
        assert_eq!(rank("Sigur Rós", "rós"), Some(1));
        assert_eq!(rank("Ágætis byrjun", "ágæ"), Some(0));
    }
}
