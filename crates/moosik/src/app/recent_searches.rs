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
    /// Whose answer the list was last matched to, for a removal to go to the same account.
    answered: Option<u64>,
    asked: Option<Instant>,
    /// When the newest answer taken was asked for.
    newest: u64,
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
    /// Take an answer in, unless it is for another sign-in or a newer one came first.
    fn take(&mut self, account: u64, answer: Answer) {
        if self.account == Some(Some(answer.epoch)) && answer.asked >= self.newest {
            self.answered = Some(account);
            self.newest = answer.asked;
            self.answer = Some(answer);
        }
    }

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
    key: Option<(String, Provider)>,
    pub(crate) entries: Vec<Entry>,
}

impl Matches {
    /// Find them again the next time they are shown.
    pub(crate) fn forget(&mut self) {
        self.key = None;
    }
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

    fn provider(&self) -> Provider {
        use crate::model::PlaylistSource;
        let of = |id: &str| {
            if id.starts_with("spotify:") {
                Provider::Spotify
            } else {
                Provider::YouTubeMusic
            }
        };
        match self {
            Self::Song(track) => track.provider(),
            Self::Artist(artist) => of(&artist.id),
            Self::Album(album) => of(&album.id),
            Self::Playlist(playlist) => match playlist.source {
                PlaylistSource::YouTube => Provider::YouTubeMusic,
                PlaylistSource::Spotify => Provider::Spotify,
                PlaylistSource::Local => Provider::Local,
            },
        }
    }

    fn is_twin(&self, other: &Self) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
            && self.title().to_lowercase() == other.title().to_lowercase()
            && self.by().to_lowercase() == other.by().to_lowercase()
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
    let mut matches: Vec<(u8, Candidate)> = Vec::new();
    for (rank, candidate) in found {
        let last = matches.last().map_or(rank, |(rank, _)| *rank);
        if matches.len() == MATCHES && rank > last {
            // The same music has the same rank, so no copy of a match is left.
            break;
        }
        let twin = matches
            .iter_mut()
            .find(|(_, known)| known.is_twin(&candidate));
        if let Some((_, known)) = twin {
            if candidate.provider() == preferred && known.provider() != preferred {
                *known = candidate;
            }
        } else if matches.len() < MATCHES {
            matches.push((rank, candidate));
        }
    }
    matches
        .into_iter()
        .map(|(_, candidate)| candidate.entry())
        .collect()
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
            if let Some(answer) = link.answer.take() {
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
        account: u64,
        asked: u64,
        epoch: u64,
        searches: Vec<What>,
    ) {
        let answer = Answer {
            asked,
            epoch,
            searches,
        };
        self.recent_sync.link(provider).take(account, answer);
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
            if let Some(account) = self.synced_account(Provider::Spotify) {
                self.backend.save_spotify_search(account, opened.id.clone());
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
        self.forget_in_account(provider, Some(name(&what).to_owned()));
    }

    /// Remove a recent search from the account the list was matched to, or all of them.
    fn forget_in_account(&mut self, provider: Provider, only: Option<String>) {
        if self.synced_account(provider).is_none() {
            return;
        }
        let link = self.recent_sync.link(provider);
        match (provider, link.account.flatten()) {
            (Provider::YouTubeMusic, _) => {
                let (account, since) = (link.answered, Arc::clone(&link.since));
                self.backend.forget_youtube_searches(account, only, since);
            }
            (Provider::Spotify, Some(account)) => {
                self.backend.forget_spotify_searches(account, only);
            }
            _ => {}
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
            self.forget_in_account(provider, None);
        }
    }

    /// Find the library's matches for what is typed, once per change to either.
    pub(crate) fn find_library_matches(&mut self) {
        let key = (self.query.clone(), self.settings.preferred_provider);
        if self.library_matches.key.as_ref() == Some(&key) {
            return;
        }
        let library = &self.library;
        let candidates = (library.artists.items.iter().map(Candidate::Artist))
            .chain(library.songs.items.iter().map(Candidate::Song))
            .chain(library.albums.items.iter().map(Candidate::Album))
            .chain(library.playlists.items.iter().map(Candidate::Playlist))
            .chain(self.local_tracks.iter().map(Candidate::Song));
        self.library_matches = Matches {
            entries: best_matches(candidates, &key.0, key.1),
            key: Some(key),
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
    fn the_preferred_copy_is_found_past_a_full_list() {
        let mut songs: Vec<_> = (0..MATCHES + 2)
            .map(|i| song(&format!("youtube{i}"), &format!("Let {i}"), "Radiohead"))
            .collect();
        let spotify = format!("spotify:track:{}", "a".repeat(22));
        songs.push(song(&spotify, "Let 1", "Radiohead"));
        let expected = ["youtube0", spotify.as_str(), "youtube2", "youtube3"];
        assert_eq!(found(&songs, "let", Provider::Spotify), expected);
    }

    #[test]
    fn an_older_answer_or_another_sign_ins_is_not_taken() {
        let answer = |asked, epoch| Answer {
            asked,
            epoch,
            searches: Vec::new(),
        };
        let mut link = Link {
            account: Some(Some(1)),
            ..Default::default()
        };
        link.take(7, answer(20, 1));
        link.take(8, answer(10, 1));
        link.take(9, answer(30, 2));
        assert_eq!(link.answer.as_ref().map(|answer| answer.asked), Some(20));
        assert_eq!(link.answered, Some(7));
        link.answer = None;
        link.take(8, answer(10, 1));
        assert!(
            link.answer.is_none(),
            "an answer older than the last one used"
        );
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
