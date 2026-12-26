//! The boundary between the UI thread and everything slow.
//!
//! The rule this file exists to enforce: **the UI thread never awaits and never blocks.** Search
//! and stream resolution take seconds; both run on tokio worker threads and report back through a
//! channel that `App` drains once per frame. Background work calls `request_repaint` when it has
//! something to say, which is what lets the app sit at zero CPU when idle and still feel instant.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

use libmpv2::Mpv;
use moosik_resolve::{
    ChainResolver, StreamCache, StreamResolver, VideoId, VideoResolver, VideoStreamCache,
    YtDlpResolver,
};
use moosik_spotify::{DeviceCommand, DevicePlayback};
use tracing::{debug, info, warn};

use crate::api::Api;
use crate::auth::{self, AuthState};
use crate::downloads;
use crate::images;
use crate::model::{
    Album, Artist, Entry, Library, MoodPlaylists, Paged, Playlist, Provider, SearchResults,
    SearchScope, Shelf, Track,
};
use crate::player;
use crate::search_cache::{
    Key as SearchKey, SearchCache, Snapshot as SearchSnapshot, Value as SearchValue,
};

/// Commit each successful page to the queue before asking for the next one.
async fn collect_folder_pages<T, FirstPage, NextPage>(
    playlists: Vec<(String, String)>,
    tracks: &mut Vec<T>,
    first: impl Fn(String) -> FirstPage,
    more: impl Fn(String, String) -> NextPage,
) -> Vec<String>
where
    FirstPage: Future<Output = anyhow::Result<crate::model::Paged<T>>>,
    NextPage: Future<Output = anyhow::Result<crate::model::Paged<T>>>,
{
    let mut incomplete = Vec::new();
    for (id, title) in playlists {
        let mut page = first(id.clone()).await;
        let mut visited = std::collections::HashSet::new();
        loop {
            match page {
                Ok(batch) => {
                    tracks.extend(batch.items);
                    let Some(token) = batch.next else {
                        break;
                    };
                    page = if visited.insert(token.clone()) {
                        more(id.clone(), token).await
                    } else {
                        Err(anyhow::anyhow!("repeated playlist continuation"))
                    };
                }
                Err(error) => {
                    warn!(%id,%error,"could not finish loading folder playlist");
                    incomplete.push(title);
                    break;
                }
            }
        }
    }
    incomplete
}

/// Something finished happening off-thread.
#[derive(Debug)]
pub enum Event {
    FolderTracks {
        request: u64,
        epoch: u64,
        tracks: Vec<Track>,
        incomplete: Vec<String>,
    },
    BrowseScoped {
        epoch: u64,
        event: Box<Event>,
    },
    ProviderBrowseWarning {
        message: String,
        epoch: u64,
    },
    SpotifySignInFinished(Result<(), String>),
    SpotifySignOutFinished(Result<(), String>),
    SpotifyProfileLoaded {
        profile: crate::model::AccountProfile,
    },
    SpotifyProfileFailed {
        error: String,
    },
    SearchDone {
        request: u64,
        provider: Option<Provider>,
        query: String,
        results: SearchResults,
        warnings: Vec<String>,
    },
    SearchFailed {
        request: u64,
        provider: Option<Provider>,
        query: String,
        error: String,
    },
    ScopedSearchDone {
        request: u64,
        provider: Option<Provider>,
        query: String,
        scope: crate::model::SearchScope,
        results: Vec<Entry>,
        warnings: Vec<String>,
    },
    ScopedSearchFailed {
        request: u64,
        provider: Option<Provider>,
        query: String,
        scope: crate::model::SearchScope,
        error: String,
    },
    /// Autocomplete for the search field. `query` is the staleness guard: the app drops a reply
    /// whose query is no longer in the box.
    SuggestionsDone {
        provider: Option<Provider>,
        query: String,
        items: Vec<String>,
        source_revision: u64,
    },
    SuggestionsFailed {
        provider: Option<Provider>,
        query: String,
        error: String,
        source_revision: u64,
    },
    /// A download in progress: `percent` is 0–100.
    DownloadProgress {
        video_id: String,
        percent: f32,
    },
    /// A control another Spotify app sent this device: pause, seek, volume, or a play
    /// request for a specific track. `account` is [`crate::spotify::account`] when it
    /// arrived.
    SpotifyRemote {
        command: moosik_spotify::RemoteCommand,
        account: u64,
    },
    /// What another of the listener's Spotify devices is playing; `None` once none is.
    SpotifyDevice {
        playback: Option<Box<DevicePlayback>>,
        account: u64,
    },
    /// What an account had as its recent searches at `asked`, in Unix milliseconds. `epoch` is
    /// the app's count of sign-ins when it asked, and `account` whose answer it is.
    RecentSearches {
        provider: Provider,
        account: u64,
        asked: u64,
        epoch: u64,
        searches: Vec<crate::search_history::What>,
    },
    /// An account did not take a change to its recent searches.
    RecentSearchesFailed {
        provider: Provider,
    },
    /// Another Spotify device did not take a control.
    SpotifyDeviceFailed {
        account: u64,
    },
    DownloadDone {
        video_id: String,
        path: std::path::PathBuf,
        track: Box<Track>,
    },
    DownloadFailed {
        video_id: String,
        error: String,
    },
    LocalScanDone {
        tracks: Vec<Track>,
    },
    LocalScanFailed {
        error: String,
    },
    LatestUpdate(Result<crate::update::Check, String>),
    /// The update check's answer: a newer release, or `None` when this build is the latest.
    /// `manual` is a click on "Check now", which wants an answer either way.
    UpdateChecked {
        release: Option<Box<crate::update::Release>>,
        manual: bool,
    },
    UpdateCheckFailed {
        error: String,
        manual: bool,
    },
    UpdateNotPublished {
        manual: bool,
    },
    #[cfg(target_os = "macos")]
    NativeUpdateFeedReady,
    /// The update's download, 0–100.
    UpdateProgress {
        percent: f32,
    },
    /// The update is downloaded, checked and staged: close the window and `main` runs it.
    UpdateReady,
    UpdateFailed {
        error: String,
    },
    ArtistLoaded {
        id: String,
        artist: Artist,
    },
    ArtistFailed {
        id: String,
        error: String,
    },
    ArtistAlbumsLoaded {
        /// Whatever browse id the request actually used — the shelf's own, when it had one,
        /// not necessarily the artist's channel id. See `App::expand_artist_shelf`.
        artist_id: String,
        items: Vec<Entry>,
    },
    ArtistAlbumsFailed {
        artist_id: String,
        error: String,
    },
    /// One page of Liked Music, in the playlist's own (recently-saved) order, from the
    /// background scan that builds `App::liked`.
    LikedPage {
        tracks: Vec<crate::model::Track>,
        epoch: u64,
    },
    /// The liked scan ended. `complete` is true only when the playlist was read to its end —
    /// an error midway stops the scan without marking the partial list authoritative.
    LikedScanDone {
        complete: bool,
        epoch: u64,
    },
    LikedMusicPage {
        provider: Provider,
        epoch: u64,
        generation: u64,
        result: Result<Paged<Track>, String>,
    },
    AlbumLoaded {
        id: String,
        album: Album,
    },
    AlbumFailed {
        id: String,
        error: String,
    },
    PlaylistLoaded {
        id: String,
        playlist: Playlist,
    },
    PlaylistFailed {
        id: String,
        error: String,
    },
    PlaylistMore {
        id: String,
        revision: u64,
        page: crate::innertube::Page,
    },
    PlaylistMoreFailed {
        id: String,
        revision: u64,
        error: String,
    },
    /// Whether the account holds YouTube Premium. `None` when it could not be asked (offline,
    /// an error): the last answer stands. `epoch` is the account it was asked for.
    PremiumChecked {
        premium: Option<bool>,
        epoch: u64,
    },
    /// The answer to [`Backend::probe_connection`]: whether YouTube Music answered at all.
    Connection {
        online: bool,
    },
    /// The Suggestions under one of your playlists. `None` when there were none, or the fetch
    /// failed — either way the page simply shows no Suggestions.
    PlaylistSuggestions {
        id: String,
        suggestions: Option<crate::innertube::Suggestions>,
    },
    /// An album/playlist card's own play button was pressed — its tracks, fetched just to
    /// start playing them, not to open the page. Deliberately its own event rather than
    /// reusing `AlbumLoaded`/`PlaylistLoaded`: those are guarded by `album_is_for`/
    /// `playlist_is_for` so a fetch for a card you never navigated to is silently discarded,
    /// which is exactly wrong here.
    CardTracksReady {
        id: String,
        tracks: Vec<Track>,
    },
    /// `epoch` is the account epoch this fetch was issued under — see `App::account_epoch`'s own
    /// doc comment for why a reply whose epoch has since moved on must be dropped.
    LibraryLoaded {
        loaded: crate::providers::LibraryLoad,
        epoch: u64,
        songs_generation: u64,
    },
    LibraryProviderRetried {
        epoch: u64,
        request: u64,
        provider: Provider,
        result: Result<crate::providers::Loaded<Library>, String>,
    },
    LibraryMore {
        epoch: u64,
        songs_generation: u64,
        section: crate::api::LibrarySection,
        page: crate::innertube::Page,
    },
    LibraryMoreFailed {
        epoch: u64,
        songs_generation: u64,
        section: crate::api::LibrarySection,
        error: String,
    },
    /// The sidebar's playlists, fetched on sign-in ahead of the Library page.
    ///
    /// Deliberately not a `LibraryMore` page: that one *appends*, and this can land after a full
    /// library load has already put the same playlists there — which is exactly what happened,
    /// and the rail listed all 31 of them twice.
    SidebarPlaylists {
        page: crate::innertube::Page,
        epoch: u64,
    },
    SidebarPlaylistsFailed {
        error: String,
        epoch: u64,
    },
    LibraryFailed {
        error: String,
        epoch: u64,
        songs_generation: u64,
    },
    SubscriptionChanged {
        channel_id: String,
        subscribed: bool,
    },
    SubscriptionFailed {
        channel_id: String,
        previous: bool,
        error: String,
    },
    ExploreLoaded {
        shelves: Vec<Shelf>,
        links: Vec<crate::model::ExploreLink>,
    },
    ExploreFailed {
        error: String,
    },
    ReleasesLoaded {
        shelves: Vec<Shelf>,
        warnings: Vec<String>,
    },
    ReleasesFailed {
        error: String,
    },
    ChartsLoaded {
        params: Option<String>,
        feed: crate::model::ChartsFeed,
    },
    ChartsFailed {
        params: Option<String>,
        error: String,
    },
    MoodsLoaded {
        sections: Vec<crate::model::MoodSection>,
    },
    MoodsFailed {
        error: String,
    },
    HistoryLoaded {
        shelves: Vec<Shelf>,
        /// The visit this was fetched for; a reply for a superseded visit is stale.
        epoch: u64,
    },
    HistoryFailed {
        error: String,
        epoch: u64,
    },
    PlaylistCreated {
        title: String,
    },
    PlaylistCreateFailed {
        error: String,
    },
    HomeLoaded {
        /// The filter this was fetched with. A reply for a filter since changed is stale.
        filter: Option<String>,
        shelves: Vec<Shelf>,
        chips: Vec<crate::model::HomeChip>,
        /// Where the feed continues; see `HomeFeed::next`.
        next: Option<String>,
        /// See `LibraryLoaded::epoch`'s own doc comment.
        epoch: u64,
        request: u64,
        warnings: Vec<String>,
    },
    HomeFailed {
        filter: Option<String>,
        error: String,
        epoch: u64,
        request: u64,
    },
    /// The next page of the home feed, loaded on scroll.
    HomeMore {
        filter: Option<String>,
        shelves: Vec<Shelf>,
        next: Option<String>,
        epoch: u64,
        request: u64,
    },
    HomeMoreFailed {
        filter: Option<String>,
        error: String,
        epoch: u64,
        request: u64,
    },
    /// The full list behind a Home shelf's "Show all", from that shelf's own "more" target.
    HomeShelfLoaded {
        title: String,
        items: Vec<crate::model::Entry>,
        request: u64,
    },
    HomeShelfFailed {
        title: String,
        error: String,
        request: u64,
    },
    MoodPlaylistsLoaded {
        params: String,
        mood: MoodPlaylists,
    },
    MoodPlaylistsFailed {
        params: String,
        error: String,
    },
    /// A radio queue arrived. `seed` is the video id it was opened from — reseeding a dead
    /// continuation starts here (M14.9).
    MixLoaded {
        seed: String,
        queue: crate::innertube::WatchQueue,
    },
    MixTuned {
        request: u64,
        label: String,
        result: Result<crate::innertube::WatchQueue, String>,
    },
    QueuedMix {
        request: u64,
        tracks: Result<Vec<Track>, String>,
    },
    MixFailed {
        seed: String,
        error: String,
    },
    /// More river. `token` is the one that was followed, so the app can drop a reply for a
    /// river that has since been replaced.
    MixMore {
        token: String,
        queue: crate::innertube::WatchQueue,
    },
    MixMoreFailed {
        token: String,
        error: String,
    },
    /// The first page of a hand-picked queue's autoplay tail. `seed` identifies the pending
    /// river it was fetched for — a queue replaced while the request was in flight has its own.
    MixSeeded {
        seed: String,
        queue: crate::innertube::WatchQueue,
    },
    MixSeedFailed {
        seed: String,
        error: String,
    },
    SpotifyAutoplay {
        generation: u64,
        result: Result<Option<Track>, String>,
    },
    /// Lyrics for the now-playing track: synced from LRCLIB when it had them, else plain text
    /// from InnerTube.
    LyricsLoaded {
        video_id: String,
        lyrics: crate::model::Lyrics,
    },
    LyricsFailed {
        video_id: String,
        error: String,
    },
    /// A rating write was refused. The app updates optimistically, so this carries what to
    /// revert: the state is never left claiming something YouTube refused.
    RatingFailed {
        video_id: String,
        /// The rating that was attempted. Only revert when nothing newer has landed since —
        /// two overlapping ratings for one track resolve in arrival order otherwise.
        attempted: crate::model::LikeStatus,
        previous: crate::model::LikeStatus,
        error: String,
    },
    /// A library toggle landed. `in_library` is the new state.
    LibraryToggled {
        video_id: String,
        in_library: bool,
    },
    LibraryToggleFailed {
        video_id: String,
        previous: bool,
        error: String,
    },
    SpotifyTrackLiked {
        track: Track,
        liked: bool,
        result: Result<(), String>,
    },
    EditablePlaylists {
        video_id: String,
        result: Result<crate::model::EditablePlaylists, String>,
    },
    /// A page's (album or playlist header) library toggle landed. `album` picks the page to
    /// repaint; `in_library` is the new state.
    PageLibraryToggled {
        album: bool,
        in_library: bool,
    },
    PageLibraryFailed {
        album: bool,
        previous: bool,
        error: String,
    },
    /// A playlist's title/description rename landed, or was refused (the app optimistically
    /// repaints, so the failure carries the id to revert).
    PlaylistEdited {
        id: String,
    },
    PlaylistEditFailed {
        id: String,
        error: String,
    },
    /// A playlist delete landed, or was refused. The rail is repainted optimistically.
    PlaylistDeleted {
        id: String,
    },
    PlaylistDeleteFailed {
        id: String,
        error: String,
    },
    /// A saved playlist was removed from the library (unliked), or the write was refused.
    PlaylistLibraryChanged {
        id: String,
        saved: bool,
    },
    PlaylistLibraryFailed {
        id: String,
        error: String,
    },
    /// A bulk save landed. One verdict for the whole page — per-song toasts would bury the bar.
    PlaylistBulkSaved {
        playlist_id: String,
        added: usize,
        dated_items: Vec<(String, i64)>,
        /// Songs left out because the playlist already had them.
        duplicates: usize,
        total: usize,
    },
    /// The song is already in that playlist, so it was not added. `message` is YouTube's own
    /// sentence for it; the app asks whether to add it anyway.
    PlaylistDuplicate {
        playlist_id: String,
        video_id: String,
        message: String,
    },
    /// A playlist write landed. Saving needs no UI change — the song lives elsewhere now —
    /// while a removal drops the row from the open page.
    PlaylistSaved {
        item_id: Option<String>,
        playlist_id: String,
        video_id: String,
    },
    PlaylistSaveFailed {
        playlist_id: String,
        video_id: String,
        error: String,
    },
    PlaylistRemoved {
        item_id: String,
        playlist_id: String,
        video_id: String,
    },
    PlaylistRemoveFailed {
        playlist_id: String,
        video_id: String,
        error: String,
    },
    /// A drag-to-reorder within the open playlist's own track list was confirmed by the
    /// server. The row already moved locally when the drag was released — this is only the
    /// server catching up.
    PlaylistMoved {
        playlist_id: String,
    },
    PlaylistMoveFailed {
        playlist_id: String,
        error: String,
    },
    AuthChanged(AuthState),
    AccountsLoaded {
        accounts: Vec<crate::model::Account>,
        epoch: u64,
    },
    /// A sign-in *attempt* failed. Deliberately distinct from `AuthChanged`: a refused attempt
    /// must not disturb a session that is already working.
    SignInFailed {
        error: String,
    },
    /// The stored session was checked at launch, YouTube no longer knows it, and it could not be
    /// renewed in the background. Said out loud because the only other sign was the library
    /// quietly emptying.
    SessionExpired,
    /// `generation` is the value `Backend::play`/`play_video` returned when this attempt was
    /// started — see `App::play_generation`'s own doc comment for why every one of these three
    /// carries it.
    Resolving(Track, u64),
    Playing(Track, u64),
    VideoCaptions {
        generation: u64,
        tracks: Vec<moosik_resolve::CaptionTrack>,
    },
    CaptionLoaded {
        generation: u64,
        request: u64,
        result: Result<tempfile::NamedTempFile, String>,
    },
    PlaybackFailed {
        track: Track,
        error: String,
        generation: u64,
    },
    /// Cover art finished decoding on a worker; the UI thread uploads it as a texture.
    ImageReady(Box<images::Loaded>),
    /// The URL and the size that was asked for — the cache keys on both.
    ImageFailed(Arc<str>, u32, bool),
}

/// Why one run of the Spotify remote listener ended.
enum RemoteEnd {
    /// The transport was replaced: start over on the new one now.
    Replaced,
    /// The connection dropped after it was up.
    Dropped,
    /// No transport, connection or registration.
    Failed,
}

impl Event {
    /// Whether this event carries what a big response was parsed into: a feed, a library, a page.
    /// The parse tree behind it is already freed, and the memory it used is worth handing back.
    fn follows_big_parse(&self) -> bool {
        if let Self::BrowseScoped { event, .. } = self {
            return event.follows_big_parse();
        }
        matches!(
            self,
            Event::HomeLoaded { .. }
                | Event::HomeMore { .. }
                | Event::HomeShelfLoaded { .. }
                | Event::SidebarPlaylists { .. }
                | Event::LibraryLoaded { .. }
                | Event::LibraryProviderRetried { result: Ok(_), .. }
                | Event::LibraryMore { .. }
                | Event::LikedPage { .. }
                | Event::LikedMusicPage { result: Ok(_), .. }
                | Event::SearchDone { .. }
                | Event::ScopedSearchDone { .. }
                | Event::ArtistLoaded { .. }
                | Event::AlbumLoaded { .. }
                | Event::PlaylistLoaded { .. }
                | Event::ExploreLoaded { .. }
                | Event::ReleasesLoaded { .. }
                | Event::ChartsLoaded { .. }
                | Event::MoodsLoaded { .. }
                | Event::HistoryLoaded { .. }
        )
    }

    /// Whether this event is a page's content (or a song's lyrics) arriving or failing to, which
    /// is what swaps a skeleton out — for the debug-only `MOOSIK_HOLD_LOADING`.
    #[cfg(debug_assertions)]
    pub fn is_page_load(&self) -> bool {
        matches!(
            self,
            Event::SearchDone { .. }
                | Event::SearchFailed { .. }
                | Event::SpotifyProfileLoaded { .. }
                | Event::SpotifyProfileFailed { .. }
                | Event::ScopedSearchDone { .. }
                | Event::ScopedSearchFailed { .. }
                | Event::ArtistLoaded { .. }
                | Event::ArtistFailed { .. }
                | Event::AlbumLoaded { .. }
                | Event::AlbumFailed { .. }
                | Event::PlaylistLoaded { .. }
                | Event::PlaylistFailed { .. }
                | Event::PlaylistSuggestions { .. }
                | Event::LibraryLoaded { .. }
                | Event::LibraryFailed { .. }
                | Event::LikedMusicPage { .. }
                | Event::ExploreLoaded { .. }
                | Event::ExploreFailed { .. }
                | Event::ReleasesLoaded { .. }
                | Event::ReleasesFailed { .. }
                | Event::ChartsLoaded { .. }
                | Event::ChartsFailed { .. }
                | Event::MoodsLoaded { .. }
                | Event::MoodsFailed { .. }
                | Event::HistoryLoaded { .. }
                | Event::HistoryFailed { .. }
                | Event::HomeLoaded { .. }
                | Event::HomeFailed { .. }
                | Event::HomeShelfLoaded { .. }
                | Event::HomeShelfFailed { .. }
                | Event::MoodPlaylistsLoaded { .. }
                | Event::MoodPlaylistsFailed { .. }
                | Event::LyricsLoaded { .. }
                | Event::LyricsFailed { .. }
        )
    }

    /// The error a failure carries, for the one question asked of all of them at once: does
    /// this read as having no connection? See [`crate::api::looks_offline`]. A local folder scan
    /// failing is left out — the disk has nothing to say about the network.
    pub fn error(&self) -> Option<&str> {
        match self {
            Event::SearchFailed { error, .. }
            | Event::SpotifyProfileFailed { error }
            | Event::ScopedSearchFailed { error, .. }
            | Event::SuggestionsFailed { error, .. }
            | Event::DownloadFailed { error, .. }
            | Event::ArtistFailed { error, .. }
            | Event::ArtistAlbumsFailed { error, .. }
            | Event::AlbumFailed { error, .. }
            | Event::PlaylistFailed { error, .. }
            | Event::PlaylistMoreFailed { error, .. }
            | Event::LibraryMoreFailed { error, .. }
            | Event::LikedMusicPage {
                result: Err(error), ..
            }
            | Event::SidebarPlaylistsFailed { error, .. }
            | Event::LibraryFailed { error, .. }
            | Event::LibraryProviderRetried {
                result: Err(error), ..
            }
            | Event::SubscriptionFailed { error, .. }
            | Event::ExploreFailed { error, .. }
            | Event::ReleasesFailed { error, .. }
            | Event::ChartsFailed { error, .. }
            | Event::MoodsFailed { error, .. }
            | Event::HistoryFailed { error, .. }
            | Event::PlaylistCreateFailed { error, .. }
            | Event::HomeFailed { error, .. }
            | Event::HomeMoreFailed { error, .. }
            | Event::HomeShelfFailed { error, .. }
            | Event::MoodPlaylistsFailed { error, .. }
            | Event::MixFailed { error, .. }
            | Event::MixMoreFailed { error, .. }
            | Event::MixSeedFailed { error, .. }
            | Event::LyricsFailed { error, .. }
            | Event::RatingFailed { error, .. }
            | Event::LibraryToggleFailed { error, .. }
            | Event::SpotifyTrackLiked {
                result: Err(error), ..
            }
            | Event::EditablePlaylists {
                result: Err(error), ..
            }
            | Event::PageLibraryFailed { error, .. }
            | Event::PlaylistEditFailed { error, .. }
            | Event::PlaylistDeleteFailed { error, .. }
            | Event::PlaylistLibraryFailed { error, .. }
            | Event::PlaylistSaveFailed { error, .. }
            | Event::PlaylistRemoveFailed { error, .. }
            | Event::PlaylistMoveFailed { error, .. }
            | Event::SignInFailed { error, .. }
            | Event::PlaybackFailed { error, .. } => Some(error),
            Event::AuthChanged(AuthState::Failed(error)) => Some(error),
            _ => None,
        }
    }
}

/// How a page header's library flip is written. Album headers carry no feedback token —
/// saving one is a like on its like-playlist id — while a playlist header that carries a
/// bookmark rides `feedback` like a row does.
#[derive(Clone, Debug)]
pub enum PageWrite {
    Feedback(String),
    LikePlaylist(String),
}

async fn fetch_bytes(http: &reqwest::Client, url: &str) -> anyhow::Result<bytes::Bytes> {
    Ok(http
        .get(url)
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?)
}

async fn fetch_cover(
    http: &reqwest::Client,
    url: &str,
    px: u32,
) -> anyhow::Result<(egui::ColorImage, [u8; 3])> {
    let bytes = fetch_bytes(http, url).await?;
    images::decode(&bytes, px)
}

/// LRCLIB's synced lyrics for a track, if it has them. No auth, one GET. `None` on any miss —
/// the caller falls back to InnerTube's plain text.
async fn lrclib(http: &reqwest::Client, track: &Track) -> Option<crate::model::Lyrics> {
    let artist = track.artist_line();
    let duration = track.duration.map(|d| d.to_string());
    let mut query: Vec<(&str, &str)> = vec![
        ("track_name", track.title.as_str()),
        ("artist_name", artist.as_str()),
    ];
    if let Some(album) = track.album.as_deref() {
        query.push(("album_name", album));
    }
    if let Some(duration) = duration.as_deref() {
        query.push(("duration", duration));
    }
    let response = http
        .get("https://lrclib.net/api/get")
        .query(&query)
        .send()
        .await
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let body: serde_json::Value = response.json().await.ok()?;
    if let Some(lrc) = body.get("syncedLyrics").and_then(serde_json::Value::as_str) {
        let lines = parse_lrc(lrc);
        if !lines.is_empty() {
            return Some(crate::model::Lyrics {
                lines,
                synced: true,
                source: "LRCLIB".to_owned(),
            });
        }
    }
    let plain = body
        .get("plainLyrics")
        .and_then(serde_json::Value::as_str)?;
    Some(crate::model::Lyrics {
        lines: plain_lines(plain),
        synced: false,
        source: "LRCLIB".to_owned(),
    })
}

/// A single/album track's `wide: true` id points at a music-video upload, with no separate
/// audio-only id anywhere in the album metadata itself — the typed and raw album parsers both
/// read exactly one id per row (see `map_album`/`track_states`), so the only way to find the
/// audio version, when one exists, is to search for it. Match confidence is deliberately loose
/// (trimmed, case-insensitive whole-string compare) since remasters/features/parenthetical tags
/// can differ between the two uploads; a search failure or no close-enough match just means the
/// caller falls back to the original id.
async fn audio_alternative(api: &Api, track: &Track) -> anyhow::Result<Option<String>> {
    let artist = track.artist_line();
    let query = format!("{} {}", track.title, artist);
    let results = api
        .find_songs(&query)
        .await
        .inspect_err(|e| warn!(error = %format!("{e:#}"), "audio-alternative search failed"))?;
    Ok(results.into_iter().find_map(|entry| match entry {
        Entry::Song(t)
            if t.title.trim().eq_ignore_ascii_case(track.title.trim())
                && t.artist_line().trim().eq_ignore_ascii_case(artist.trim()) =>
        {
            Some(t.video_id)
        }
        _ => None,
    }))
}

struct AudioPrefetch {
    video_id: String,
    alternative: tokio::sync::OnceCell<Option<String>>,
}

impl AudioPrefetch {
    async fn resolve_id(
        &self,
        lookup: impl Future<Output = anyhow::Result<Option<String>>>,
    ) -> anyhow::Result<VideoId> {
        let alternative = self.alternative.get_or_try_init(|| lookup).await;
        VideoId::new(
            alternative
                .ok()
                .and_then(Option::as_deref)
                .unwrap_or(&self.video_id),
        )
    }
}

/// Split plain text into lines, trimming the ends.
fn plain_lines(text: &str) -> Vec<crate::model::LyricLine> {
    text.lines()
        .map(|l| crate::model::LyricLine {
            at_ms: 0,
            text: l.trim_end().to_owned(),
        })
        .collect()
}

/// Parse an LRC body (`[mm:ss.xx] line`) into sorted, timestamped lines. Malformed stamps are
/// skipped rather than failing the whole set.
fn parse_lrc(text: &str) -> Vec<crate::model::LyricLine> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if !line.starts_with('[') {
            continue;
        }
        let Some(close) = line.find(']') else {
            continue;
        };
        let Some(at_ms) = lrc_time_ms(&line[1..close]) else {
            continue;
        };
        out.push(crate::model::LyricLine {
            at_ms,
            text: line[close + 1..].trim().to_owned(),
        });
    }
    out.sort_by_key(|l| l.at_ms);
    out
}

/// `mm:ss.xx` (or `.xxx`) to milliseconds. A two-digit fraction is hundredths.
fn lrc_time_ms(stamp: &str) -> Option<u64> {
    let (mm, rest) = stamp.split_once(':')?;
    let mm: u64 = mm.trim().parse().ok()?;
    let (ss, frac) = rest.split_once('.').unwrap_or((rest, ""));
    let ss: u64 = ss.trim().parse().ok()?;
    let frac: u64 = frac
        .chars()
        .take(3)
        .collect::<String>()
        .parse()
        .unwrap_or(0);
    let ms = match frac.to_string().len() {
        1 => frac * 100,
        2 => frac * 10,
        _ => frac,
    };
    Some(mm * 60_000 + ss * 1000 + ms)
}

/// The `yt-dlp` binary to run.
///
/// yt-dlp is not optional (it is the only resolver that actually produces a playable URL; see
/// `YtDlpResolver`'s own doc comment) and every packaged build carries its own copy rather than
/// assuming the target machine already has one on `PATH`: `scripts/build-appimage.sh` downloads
/// a fresh standalone build into `usr/bin/yt-dlp`, and `scripts/build-windows.sh` places
/// `yt-dlp.exe` right next to `moosik.exe`. `$APPDIR` (the standard AppImage runtime variable an
/// AppRun sets to the mounted image's root) is checked first since that copy is not sitting
/// next to this binary; everywhere else, a copy beside the running executable itself is
/// preferred over a bare `PATH` lookup — deterministic rather than depending on how a given OS
/// orders its search, and what lets `browser_cookies::import` (which needs the very same binary)
/// share this instead of guessing again. A plain `cargo run` has no bundled copy next to the dev
/// binary either, so local development falls back to whatever `yt-dlp` a real `PATH` lookup
/// finds.
///
/// `scripts/build-macos.sh` puts a standalone `yt-dlp` beside the executable inside the app
/// bundle, so a packaged macOS build takes the "beside the executable" path. On macOS there is one
/// more fallback, after that: an app opened from Finder or a login item gets launchd's minimal
/// `PATH` (`/usr/bin:/bin:/usr/sbin:/sbin`), which does not include Homebrew, so the Homebrew
/// prefixes (`/opt/homebrew/bin` on Apple Silicon, `/usr/local/bin` on Intel) are checked
/// explicitly before giving up and trusting `PATH`.
pub(crate) fn yt_dlp_program() -> String {
    if let Ok(appdir) = std::env::var("APPDIR") {
        return format!("{appdir}/usr/bin/yt-dlp");
    }
    let exe_name = if cfg!(windows) {
        "yt-dlp.exe"
    } else {
        "yt-dlp"
    };
    let bundled = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(exe_name)));
    match bundled {
        Some(path) if path.is_file() => return path.to_string_lossy().into_owned(),
        _ => {}
    }
    // A bundle launched from Finder or a LaunchAgent gets launchd's minimal `PATH`
    // (`/usr/bin:/bin:/usr/sbin:/sbin`), which has none of Homebrew's prefixes.
    #[cfg(target_os = "macos")]
    for dir in ["/opt/homebrew/bin", "/usr/local/bin"] {
        let path = std::path::Path::new(dir).join(exe_name);
        if path.is_file() {
            return path.to_string_lossy().into_owned();
        }
    }
    "yt-dlp".to_owned()
}

/// The URL mpv should load for `stream`: through the proxy when the stream has to be read in
/// ranges, its own URL otherwise (or if the proxy is unavailable).
fn playable_url(
    proxy: Option<&moosik_resolve::StreamProxy>,
    id: &VideoId,
    stream: &moosik_resolve::AudioStream,
) -> url::Url {
    match proxy {
        Some(proxy) if stream.needs_ranged => proxy
            .url_for(id, stream)
            .inspect_err(
                |e| warn!(error = %format!("{e:#}"), "stream proxy: playing the URL directly"),
            )
            .unwrap_or_else(|_| stream.url.clone()),
        _ => stream.url.clone(),
    }
}

/// Run yt-dlp for one track, emitting progress as it goes, and return the file it produced.
///
/// Anonymous first, like playback; a failed download is tried once more as the signed-in
/// account, for the songs YouTube only hands to one (its bot check, its age gate). Unlike
/// playback the retry keeps the audio-only format, so a video file never lands in the music
/// folder — see `YtDlpResolver::run_gated` for why signed-in is not the default.
async fn run_download(
    track: &Track,
    session: &moosik_resolve::SessionCookie,
    format: &str,
    tx: &Sender<Event>,
    ctx: &egui::Context,
) -> anyhow::Result<std::path::PathBuf> {
    let anonymous = run_download_as(track, None, format, tx, ctx).await;
    if anonymous.is_ok() {
        return anonymous;
    }
    // Held until yt-dlp exits; dropping it deletes the file.
    let Some(cookies) = moosik_resolve::CookieFile::for_session(session) else {
        return anonymous;
    };
    tracing::info!(video_id = %track.video_id, "download failed anonymously; retrying as the account");
    run_download_as(track, Some(&cookies), format, tx, ctx).await
}

async fn run_download_as(
    track: &Track,
    cookies: Option<&moosik_resolve::CookieFile>,
    format: &str,
    tx: &Sender<Event>,
    ctx: &egui::Context,
) -> anyhow::Result<std::path::PathBuf> {
    use tokio::io::{AsyncBufReadExt, BufReader};

    let dir = crate::downloads::dir()?;
    std::fs::create_dir_all(&dir)?;
    let args = crate::downloads::yt_dlp_args(track, format, &dir);
    // Shares playback's cap on concurrent yt-dlp runs; held until the process has exited.
    let _permit = moosik_resolve::ytdlp_permit().await;
    let mut cmd = tokio::process::Command::new(yt_dlp_program());
    cmd.args(&args);
    if let Some(file) = cookies {
        cmd.arg("--cookies").arg(file.path());
    }
    cmd.stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    // `CREATE_NO_WINDOW`: yt-dlp is a console-subsystem binary, and without this Windows gives
    // it a console of its own — a terminal window sitting on screen for the whole download.
    #[cfg(windows)]
    {
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| anyhow::anyhow!("could not start yt-dlp: {e}"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow::anyhow!("yt-dlp gave no output"))?;
    let mut lines = BufReader::new(stdout).lines();
    while let Some(line) = lines.next_line().await? {
        if let Some(percent) = parse_progress(&line) {
            Backend::emit(
                tx,
                ctx,
                Event::DownloadProgress {
                    video_id: track.video_id.clone(),
                    percent,
                },
            );
        }
    }
    let status = child
        .wait()
        .await
        .map_err(|e| anyhow::anyhow!("yt-dlp did not finish: {e}"))?;
    if !status.success() {
        anyhow::bail!("yt-dlp exited with {status}");
    }
    // Not from stdout: the sanitized title can carry characters yt-dlp's own stream drops (see
    // `yt_dlp_args`), so the file is located by the id marker the template guarantees.
    crate::downloads::find_downloaded(&dir, &track.video_id)
        .ok_or_else(|| anyhow::anyhow!("yt-dlp reported success but left no file"))
}

/// A `[download]  42.3% of ...` line as a number, or `None` for any other line.
fn parse_progress(line: &str) -> Option<f32> {
    let before = line.split('%').next()?;
    if before.len() == line.len() {
        return None;
    }
    before.split_whitespace().last()?.parse::<f32>().ok()
}

/// The track's cover art bytes, for embedding. Best-effort.
async fn cover_bytes(http: &reqwest::Client, track: &Track) -> Option<Vec<u8>> {
    let url = track.thumbnail.as_deref()?;
    let response = http.get(url).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    Some(response.bytes().await.ok()?.to_vec())
}

struct SearchProviders {
    allowed: Vec<Provider>,
    revision: u64,
}

impl Default for SearchProviders {
    fn default() -> Self {
        Self {
            allowed: vec![Provider::YouTubeMusic],
            revision: 0,
        }
    }
}

impl SearchProviders {
    fn replace(&mut self, allowed: Vec<Provider>) -> bool {
        let allowed: Vec<_> = Provider::ALL
            .into_iter()
            .filter(|provider| allowed.contains(provider))
            .collect();
        if self.allowed == allowed {
            return false;
        }
        self.allowed = allowed;
        self.revision = self.revision.wrapping_add(1);
        true
    }
}

struct SearchContext {
    api: Arc<Api>,
    cache: Arc<SearchCache>,
    snapshot: SearchSnapshot,
    local_tracks: Arc<Vec<Track>>,
    allowed: Vec<Provider>,
    source_revision: u64,
    sources: Arc<std::sync::RwLock<SearchProviders>>,
}

impl SearchContext {
    fn sources_current(&self) -> bool {
        self.sources
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .revision
            == self.source_revision
    }

    fn require_allowed(&self, provider: Provider) -> anyhow::Result<()> {
        require_search_provider(&self.allowed, Some(provider))
    }
}

fn require_search_provider(allowed: &[Provider], selected: Option<Provider>) -> anyhow::Result<()> {
    if let Some(provider) = selected
        && !allowed.contains(&provider)
    {
        anyhow::bail!("{} is not available for search", provider.name());
    }
    Ok(())
}

fn search_candidates(
    allowed: &[Provider],
    selected: Option<Provider>,
    scope: SearchScope,
    spotify_signed_in: bool,
) -> anyhow::Result<Vec<Provider>> {
    require_search_provider(allowed, selected)?;
    Ok(Provider::ALL
        .into_iter()
        .filter(|provider| {
            allowed.contains(provider)
                && selected.is_none_or(|selected| selected == *provider)
                && provider.search_scopes().contains(&scope)
                && (selected.is_some() || *provider != Provider::Spotify || spotify_signed_in)
        })
        .collect())
}

async fn search_source(
    context: &SearchContext,
    provider: Provider,
    query: &str,
    scope: SearchScope,
    spotify_signed_in: bool,
) -> anyhow::Result<SearchResults> {
    context.require_allowed(provider)?;
    if provider == Provider::Spotify && !spotify_signed_in {
        anyhow::bail!("Sign in to Spotify in Settings first");
    }
    let key = SearchKey::results(provider, query, scope, context.snapshot);
    let value = context
        .cache
        .get_or_fetch(key, || async {
            let results = match provider {
                Provider::YouTubeMusic if scope == SearchScope::All => {
                    context.api.search(query).await?
                }
                Provider::YouTubeMusic => {
                    let items = context.api.search_scoped(query, scope).await?;
                    SearchResults {
                        no_results: items.is_empty(),
                        items,
                        ..Default::default()
                    }
                }
                Provider::Spotify
                    if matches!(scope, SearchScope::All | SearchScope::Songs)
                        && crate::spotify::track_uri(query).is_some() =>
                {
                    let track = crate::spotify::metadata(query).await?;
                    SearchResults {
                        no_results: track.is_none(),
                        items: track.into_iter().map(Entry::Song).collect(),
                        ..Default::default()
                    }
                }
                Provider::Spotify if scope == SearchScope::All => {
                    crate::spotify::search(query).await?
                }
                Provider::Spotify => {
                    let items = crate::spotify::search_scope(query, scope).await?;
                    SearchResults {
                        no_results: items.is_empty(),
                        items,
                        ..Default::default()
                    }
                }
                Provider::Local => {
                    let tracks = Arc::clone(&context.local_tracks);
                    let query = query.to_owned();
                    tokio::task::spawn_blocking(move || crate::local::search(&tracks, &query))
                        .await
                        .map_err(|error| anyhow::anyhow!("Local search failed: {error}"))?
                }
            };
            Ok(SearchValue::Results(results))
        })
        .await?;
    match value.as_ref() {
        SearchValue::Results(results) => Ok(results.clone()),
        SearchValue::Suggestions(_) => anyhow::bail!("Search cache returned an invalid result"),
    }
}

async fn search_sources(
    context: &SearchContext,
    selected: Option<Provider>,
    query: &str,
    scope: SearchScope,
    spotify_signed_in: bool,
) -> anyhow::Result<(SearchResults, Vec<String>)> {
    let candidates = search_candidates(&context.allowed, selected, scope, spotify_signed_in)?;
    let query = query.trim();
    if query.is_empty() {
        return Ok((
            SearchResults {
                no_results: true,
                ..Default::default()
            },
            Vec::new(),
        ));
    }
    let fetch = |provider| {
        let enabled = candidates.contains(&provider);
        async move {
            if enabled {
                Some((
                    provider,
                    search_source(context, provider, query, scope, spotify_signed_in).await,
                ))
            } else {
                None
            }
        }
    };
    let (youtube, spotify, local) = tokio::join!(
        fetch(Provider::YouTubeMusic),
        fetch(Provider::Spotify),
        fetch(Provider::Local)
    );
    merge_search_results([youtube, spotify, local].into_iter().flatten().collect())
}

fn interleave<T>(lists: Vec<Vec<T>>) -> Vec<T> {
    let capacity = lists.iter().map(Vec::len).sum();
    let mut lists: Vec<_> = lists.into_iter().map(Vec::into_iter).collect();
    let mut items = Vec::with_capacity(capacity);
    loop {
        let mut added = false;
        for list in &mut lists {
            if let Some(item) = list.next() {
                items.push(item);
                added = true;
            }
        }
        if !added {
            break;
        }
    }
    items
}

fn merge_search_results(
    responses: Vec<(Provider, anyhow::Result<SearchResults>)>,
) -> anyhow::Result<(SearchResults, Vec<String>)> {
    let mut results = Vec::new();
    let mut warnings = Vec::new();
    for (provider, response) in responses {
        match response {
            Ok(result) => results.push(result),
            Err(error) => warnings.push(format!("{}: {error:#}", provider.name())),
        }
    }
    if results.is_empty() && !warnings.is_empty() {
        anyhow::bail!("{}", warnings.join("\n"));
    }
    let no_results = warnings.is_empty() && results.iter().all(|result| result.no_results);
    let did_you_mean = results
        .iter()
        .find_map(|result| result.did_you_mean.clone());
    let items = interleave(results.into_iter().map(|result| result.items).collect());
    Ok((
        SearchResults {
            no_results: items.is_empty() && no_results,
            items,
            did_you_mean,
        },
        warnings,
    ))
}

async fn source_suggestions(
    context: &SearchContext,
    provider: Provider,
    query: &str,
) -> anyhow::Result<Vec<String>> {
    context.require_allowed(provider)?;
    let key = SearchKey::suggestions(provider, query, context.snapshot);
    let value = context
        .cache
        .get_or_fetch(key, || async {
            let items = match provider {
                Provider::YouTubeMusic => context.api.suggestions(query).await?,
                Provider::Local => {
                    let results =
                        search_source(context, provider, query, SearchScope::All, false).await?;
                    let mut titles = Vec::new();
                    for entry in results.items {
                        let title = entry.title().trim();
                        if !title.is_empty()
                            && !titles
                                .iter()
                                .any(|existing: &String| existing.eq_ignore_ascii_case(title))
                        {
                            titles.push(title.to_owned());
                            if titles.len() == 8 {
                                break;
                            }
                        }
                    }
                    titles
                }
                Provider::Spotify => Vec::new(),
            };
            Ok(SearchValue::Suggestions(items))
        })
        .await?;
    match value.as_ref() {
        SearchValue::Suggestions(items) => Ok(items.clone()),
        SearchValue::Results(_) => anyhow::bail!("Search cache returned invalid suggestions"),
    }
}

async fn search_suggestions(
    context: &SearchContext,
    selected: Option<Provider>,
    query: &str,
) -> anyhow::Result<Vec<String>> {
    let candidates = search_candidates(&context.allowed, selected, SearchScope::All, true)?;
    let query = query.trim();
    if query.is_empty() || crate::spotify::resource_uri(query).is_some() {
        return Ok(Vec::new());
    }
    let fetch = |provider| {
        let enabled = candidates.contains(&provider);
        async move {
            if enabled {
                Some(source_suggestions(context, provider, query).await)
            } else {
                None
            }
        }
    };
    let (youtube, local) = tokio::join!(fetch(Provider::YouTubeMusic), fetch(Provider::Local));
    let mut lists = Vec::new();
    let mut errors = Vec::new();
    for response in [youtube, local].into_iter().flatten() {
        match response {
            Ok(items) => lists.push(items),
            Err(error) => errors.push(format!("{error:#}")),
        }
    }
    if lists.iter().all(Vec::is_empty) && !errors.is_empty() {
        anyhow::bail!("{}", errors.join("\n"));
    }
    let mut items = Vec::new();
    for item in interleave(lists) {
        if !items
            .iter()
            .any(|existing: &String| existing.eq_ignore_ascii_case(&item))
        {
            items.push(item);
        }
    }
    Ok(items)
}

/// What an account has as its recent searches, and which account that is.
async fn recent_searches(
    api: &Api,
    provider: Provider,
) -> anyhow::Result<(u64, Vec<crate::search_history::What>)> {
    use crate::search_history::{Opened, What};
    Ok(match provider {
        Provider::YouTubeMusic => {
            let (account, past) = api.search_history().await?;
            let words = past.into_iter().map(|past| What::Words(past.words));
            (account, words.collect())
        }
        Provider::Spotify => {
            let account = crate::spotify::account();
            let opened = crate::spotify::recent_searches().await?;
            let opened = opened.iter().filter_map(Opened::from_entry);
            (account, opened.map(What::Opened).collect())
        }
        Provider::Local => (0, Vec::new()),
    })
}

#[derive(Default)]
struct LibrarySongsRequest {
    active: Option<tokio::task::AbortHandle>,
}

impl LibrarySongsRequest {
    fn spawn(
        &mut self,
        runtime: &tokio::runtime::Handle,
        request: impl Future<Output = ()> + Send + 'static,
    ) {
        self.cancel();
        self.active = Some(runtime.spawn(request).abort_handle());
    }

    fn cancel(&mut self) {
        if let Some(request) = self.active.take() {
            request.abort();
        }
    }
}

pub struct Backend {
    browse_epoch: AtomicU64,
    library_songs_request: LibrarySongsRequest,
    search_cache: Arc<SearchCache>,
    local_search_tracks: std::sync::RwLock<Arc<Vec<Track>>>,
    search_providers: Arc<std::sync::RwLock<SearchProviders>>,
    rt: tokio::runtime::Runtime,
    /// One client, reused for every cover, so connections stay pooled.
    http: reqwest::Client,
    tracking_http: reqwest::Client,
    api: Arc<Api>,
    resolver: Arc<StreamCache<ChainResolver>>,
    audio_prefetch: std::sync::Mutex<Option<Arc<AudioPrefetch>>>,
    /// Plays the guest resolver's streams to mpv in ranges (see `moosik_resolve::StreamProxy`).
    /// `None` only if no loopback port could be opened; those streams then play by URL, slowly.
    proxy: Option<Arc<moosik_resolve::StreamProxy>>,
    /// The video view's own resolver and cache. `yt-dlp` is the only path that can produce a
    /// video URL, so this is not a chain — and it is a separate cache because the video URL for
    /// an id is a different answer from the audio one, which the queue may be playing.
    video_resolver: Arc<VideoStreamCache<YtDlpResolver>>,
    tx: Sender<Event>,
    rx: Receiver<Event>,
    ctx: egui::Context,
    /// Bumped on every `play`, so a superseded track's scrobble task stops itself instead of
    /// beaconing a song mpv has already left.
    scrobble_generation: Arc<AtomicU64>,
    /// Video id → downloaded file. `App` owns `downloads.json` and pushes the map here; the
    /// backend only reads it, to play a downloaded track from disk instead of resolving.
    downloads: Arc<std::sync::Mutex<std::collections::HashMap<String, std::path::PathBuf>>>,
    /// Controls for another Spotify device, by its id, in the order they were asked for.
    device_controls: tokio::sync::mpsc::UnboundedSender<(String, DeviceCommand)>,
    /// Changes to Spotify's recent searches, made one after another: a search saved while they
    /// are being cleared has to land after the clear.
    spotify_searches: tokio::sync::mpsc::UnboundedSender<Task>,
}

type Task = std::pin::Pin<Box<dyn Future<Output = ()> + Send>>;

impl Drop for Backend {
    /// One line for the exit log: dropping the runtime waits for whatever is still in flight,
    /// so a quit that drags needs to show whether this is where it drags. The `App` drop order
    /// runs this before the player's, so a missing `player: dropping` line names this one.
    fn drop(&mut self) {
        tracing::info!("backend: dropping");
    }
}

impl Backend {
    pub(crate) fn runtime(&self) -> &tokio::runtime::Handle {
        self.rt.handle()
    }

    pub(crate) fn cancel_play(&self) -> u64 {
        self.scrobble_generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub(crate) fn shared_song(&self, id: String) -> Receiver<Option<Track>> {
        let (tx, rx) = channel();
        let api = self.api.clone();
        let ctx = self.ctx.clone();
        self.rt.spawn(async move {
            let track = api
                .mix(&id)
                .await
                .ok()
                .and_then(|q| q.tracks.into_iter().find(|t| t.video_id == id))
                .or_else(|| {
                    VideoId::new(&id).ok().map(|_| {
                        crate::listening::Metadata {
                            id,
                            title: "Shared song".into(),
                            ..Default::default()
                        }
                        .to_track()
                    })
                });
            let _ = tx.send(track);
            ctx.request_repaint();
        });
        rx
    }

    pub fn new(ctx: egui::Context) -> anyhow::Result<Self> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            // Two workers is plenty: this app does a handful of concurrent HTTP requests, and
            // every thread costs memory we are trying not to spend.
            .worker_threads(2)
            .enable_all()
            .thread_name("moosik-worker")
            .build()?;

        let (tx, rx) = channel();

        Self::spawn_spotify_remote(&rt, tx.clone(), ctx.clone());
        let device_controls = Self::spawn_device_controls(&rt, tx.clone(), ctx.clone());
        let (spotify_searches, mut waiting) = tokio::sync::mpsc::unbounded_channel::<Task>();
        rt.spawn(async move {
            while let Some(task) = waiting.recv().await {
                task.await;
            }
        });

        let api = Arc::new(Api::new()?);
        // One pool for the guest `player` requests and the stream ranges after them, kept warm
        // between tracks: a new connection to the stream host costs ~1.3 s before the first byte,
        // a pooled one ~0.7 s for a whole MiB (measured 2026-09-23).
        let stream_http = reqwest::Client::builder()
            .pool_idle_timeout(std::time::Duration::from_secs(90))
            .build()
            .map_err(|e| anyhow::anyhow!("could not build the stream client: {e}"))?;
        let mut guest = moosik_resolve::GuestResolver::new(stream_http.clone());
        if let Some(dirs) = crate::profile_dirs() {
            let _ = std::fs::create_dir_all(dirs.config_dir());
            guest = guest.with_visitor_file(dirs.config_dir().join("visitor"));
        }
        let resolver = Arc::new(StreamCache::new(ChainResolver::default_order(
            guest,
            YtDlpResolver::new()
                .with_program(yt_dlp_program())
                .with_session(api.ytdlp_session()),
        )));
        let refreshing = Arc::clone(&resolver);
        let refresh: moosik_resolve::Refresh = Arc::new(move |id| {
            let resolver = Arc::clone(&refreshing);
            Box::pin(async move { resolver.refresh(&id).await })
        });
        let proxy = moosik_resolve::StreamProxy::start(rt.handle(), stream_http, refresh)
            .inspect_err(|e| warn!(error = %format!("{e:#}"), "stream proxy did not start"))
            .ok();
        let video_resolver = VideoStreamCache::new(
            YtDlpResolver::new()
                .with_program(yt_dlp_program())
                .with_format(moosik_resolve::VIDEO_FORMAT)
                .with_session(api.ytdlp_session()),
        );

        Ok(Self {
            browse_epoch: AtomicU64::new(0),
            library_songs_request: LibrarySongsRequest::default(),
            search_cache: Arc::new(SearchCache::default()),
            local_search_tracks: std::sync::RwLock::new(Arc::new(Vec::new())),
            search_providers: Arc::new(std::sync::RwLock::new(SearchProviders::default())),
            rt,
            http: reqwest::Client::builder()
                .use_rustls_tls()
                .build()
                .map_err(|e| anyhow::anyhow!("could not build the image client: {e}"))?,
            tracking_http: crate::trusted_requests::client_builder().build()?,
            api,
            resolver,
            audio_prefetch: std::sync::Mutex::new(None),
            proxy,
            video_resolver: Arc::new(video_resolver),
            tx,
            rx,
            ctx,
            scrobble_generation: Arc::new(AtomicU64::new(0)),
            downloads: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
            device_controls,
            spotify_searches,
        })
    }

    /// Replace the backend's view of what is downloaded, after the index loads or changes.
    pub fn set_downloads(&self, paths: std::collections::HashMap<String, std::path::PathBuf>) {
        if let Ok(mut guard) = self.downloads.lock() {
            *guard = paths;
        }
    }

    pub(crate) fn control_spotify_device(&self, device_id: String, command: DeviceCommand) {
        let _ = self.device_controls.send((device_id, command));
    }

    /// Sends controls to other Spotify devices one at a time. A slider's older values are
    /// skipped once a newer one is waiting, and a refused control drops the ones behind it
    /// and reports what the device is really doing.
    fn spawn_device_controls(
        rt: &tokio::runtime::Runtime,
        tx: Sender<Event>,
        ctx: egui::Context,
    ) -> tokio::sync::mpsc::UnboundedSender<(String, DeviceCommand)> {
        let (controls, mut waiting) = tokio::sync::mpsc::unbounded_channel();
        rt.spawn(async move {
            let mut next: Option<(String, DeviceCommand)> = None;
            while let Some((device, mut command)) = match next.take() {
                Some(control) => Some(control),
                None => waiting.recv().await,
            } {
                while let Ok(newer) = waiting.try_recv() {
                    if newer.0 == device && newer.1.replaces(&command) {
                        command = newer.1;
                    } else {
                        next = Some(newer);
                        break;
                    }
                }
                let account = crate::spotify::account();
                let Err(error) = crate::spotify::control_device(&device, command).await else {
                    continue;
                };
                warn!(error = %format!("{error:#}"), "Spotify device control failed");
                next = None;
                while waiting.try_recv().is_ok() {}
                Self::emit(&tx, &ctx, Event::SpotifyDeviceFailed { account });
                if let Ok(playback) = crate::spotify::current_device_playback().await {
                    let playback = playback.map(Box::new);
                    Self::emit(&tx, &ctx, Event::SpotifyDevice { playback, account });
                }
            }
        });
        controls
    }

    /// Listens for Spotify's remote control for the whole app's life: register this device
    /// so other Spotify apps can see and target it, then forward every control command to
    /// the app, along with what the listener's other devices play. It starts over on the
    /// current transport whenever that is replaced (a sign-in, a sign-out, a token refresh)
    /// and soon after the connection drops, and backs off while it cannot connect or
    /// register.
    fn spawn_spotify_remote(rt: &tokio::runtime::Runtime, tx: Sender<Event>, ctx: egui::Context) {
        const RETRY: std::time::Duration = std::time::Duration::from_secs(5);
        const RETRY_MAX: std::time::Duration = std::time::Duration::from_secs(60);
        rt.spawn(async move {
            let mut retry = RETRY;
            let mut device = false;
            loop {
                let mut changes = crate::spotify::transport_changes();
                let account = crate::spotify::account();
                let end =
                    Self::listen_spotify_remote(&tx, &ctx, &mut changes, account, &mut device)
                        .await;
                if matches!(end, RemoteEnd::Failed) && std::mem::take(&mut device) {
                    let playback = None;
                    Self::emit(&tx, &ctx, Event::SpotifyDevice { playback, account });
                }
                let delay = match end {
                    RemoteEnd::Replaced => {
                        retry = RETRY;
                        continue;
                    }
                    RemoteEnd::Dropped => {
                        retry = RETRY;
                        RETRY
                    }
                    RemoteEnd::Failed => {
                        let delay = retry;
                        retry = (retry * 2).min(RETRY_MAX);
                        delay
                    }
                };
                tokio::select! {
                    _ = tokio::time::sleep(delay) => {}
                    _ = changes.changed() => retry = RETRY,
                }
            }
        });
    }

    /// One run of the remote listener on the current transport, until it is replaced or its
    /// connection drops. Each command carries the account it arrived for. `device` is
    /// whether the app was last told of another device playing.
    async fn listen_spotify_remote(
        tx: &Sender<Event>,
        ctx: &egui::Context,
        changes: &mut tokio::sync::watch::Receiver<u64>,
        account: u64,
        device: &mut bool,
    ) -> RemoteEnd {
        let Ok(transport) = crate::spotify::transport().await else {
            return RemoteEnd::Failed;
        };
        let mut events = match transport.dealer_events().await {
            Ok(events) => events,
            Err(error) => {
                tracing::debug!(
                    error = %format!("{error:#}"),
                    "Spotify remote channel unavailable"
                );
                return RemoteEnd::Failed;
            }
        };
        if let Err(error) = transport.register_presence().await {
            tracing::debug!(
                error = %format!("{error:#}"),
                "Spotify presence registration failed"
            );
            return RemoteEnd::Failed;
        }
        let devices = Self::follow_spotify_devices(
            tx,
            ctx,
            &transport,
            events.resubscribe(),
            account,
            device,
        );
        let commands = async {
            loop {
                tokio::select! {
                    _ = changes.changed() => return RemoteEnd::Replaced,
                    event = events.recv() => match event {
                        Ok(message) => {
                            if !moosik_spotify::is_command_uri(&message.uri) {
                                continue;
                            }
                            for command in moosik_spotify::remote_commands(&message.payload) {
                                if !transport.is_own_play(&command) {
                                    Self::emit(tx, ctx, Event::SpotifyRemote { command, account });
                                }
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                            return RemoteEnd::Dropped;
                        }
                    },
                }
            }
        };
        tokio::select! {
            end = commands => end,
            () = devices => RemoteEnd::Dropped,
        }
    }

    /// Reports what the listener's other devices play until the connection drops. Kept
    /// apart from the commands, which must not wait while a song is looked up.
    async fn follow_spotify_devices(
        tx: &Sender<Event>,
        ctx: &egui::Context,
        transport: &moosik_spotify::Transport,
        mut events: tokio::sync::broadcast::Receiver<moosik_spotify::DealerMessage>,
        account: u64,
        device: &mut bool,
    ) {
        const WATCH_RETRY: std::time::Duration = std::time::Duration::from_secs(30);
        let mut report = |playback: Option<DevicePlayback>| {
            if playback.is_some() || *device {
                *device = playback.is_some();
                let playback = playback.map(Box::new);
                Self::emit(tx, ctx, Event::SpotifyDevice { playback, account });
            }
        };
        let mut watching = false;
        let mut watch = tokio::time::interval(WATCH_RETRY);
        loop {
            tokio::select! {
                _ = watch.tick(), if !watching => match transport.watch_devices().await {
                    Ok(playback) => {
                        watching = true;
                        report(playback);
                    }
                    Err(error) => {
                        tracing::debug!(
                            error = %format!("{error:#}"),
                            "Spotify device updates unavailable"
                        );
                        report(None);
                    }
                },
                event = events.recv() => match event {
                    Ok(message) => {
                        let cluster = &message.payload["cluster"];
                        if moosik_spotify::is_cluster_uri(&message.uri) && cluster.is_object() {
                            report(transport.device_playback(cluster).await);
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                },
            }
        }
    }

    /// Download one track to `~/Music/moosik`, reporting progress, then write its tags and cover.
    /// Completion carries the `Track` back so the app can add it to the index.
    pub fn download_track(&self, track: Track, format: &'static str) {
        if track.is_spotify() {
            Self::emit(
                &self.tx,
                &self.ctx,
                Event::DownloadFailed {
                    video_id: track.video_id,
                    error: "Spotify downloads are unavailable".to_owned(),
                },
            );
            return;
        }
        let (tx, ctx, http) = (self.tx.clone(), self.ctx.clone(), self.http.clone());
        let session = self.api.ytdlp_session();
        self.rt.spawn(async move {
            let video_id = track.video_id.clone();
            match run_download(&track, &session, format, &tx, &ctx).await {
                Ok(path) => {
                    let cover = cover_bytes(&http, &track).await;
                    let (tag_path, tag_track) = (path.clone(), track.clone());
                    // Blocking `lofty` file I/O off the runtime's own worker threads (only 2 of
                    // them — see `Self::new`) so a slow tag-embed can't stall unrelated async
                    // work sharing the runtime.
                    let _ = tokio::task::spawn_blocking(move || {
                        downloads::embed_tags(&tag_path, &tag_track, cover.as_deref());
                    })
                    .await;
                    Self::emit(
                        &tx,
                        &ctx,
                        Event::DownloadDone {
                            video_id,
                            path,
                            track: Box::new(track),
                        },
                    );
                }
                Err(e) => Self::emit(
                    &tx,
                    &ctx,
                    Event::DownloadFailed {
                        video_id,
                        error: format!("{e:#}"),
                    },
                ),
            }
        });
    }

    /// Download several tracks one at a time — an album or playlist header's "Download all". One
    /// task, so a fifty-track album does not launch fifty yt-dlp processes at once.
    pub fn download_many(&self, tracks: Vec<Track>, format: &'static str) {
        let (tx, ctx, http) = (self.tx.clone(), self.ctx.clone(), self.http.clone());
        let session = self.api.ytdlp_session();
        self.rt.spawn(async move {
            for track in tracks {
                if track.is_spotify() {
                    continue;
                }
                let video_id = track.video_id.clone();
                match run_download(&track, &session, format, &tx, &ctx).await {
                    Ok(path) => {
                        let cover = cover_bytes(&http, &track).await;
                        let (tag_path, tag_track) = (path.clone(), track.clone());
                        let _ = tokio::task::spawn_blocking(move || {
                            downloads::embed_tags(&tag_path, &tag_track, cover.as_deref());
                        })
                        .await;
                        Self::emit(
                            &tx,
                            &ctx,
                            Event::DownloadDone {
                                video_id,
                                path,
                                track: Box::new(track),
                            },
                        );
                    }
                    Err(e) => Self::emit(
                        &tx,
                        &ctx,
                        Event::DownloadFailed {
                            video_id,
                            error: format!("{e:#}"),
                        },
                    ),
                }
            }
        });
    }

    fn emit(tx: &Sender<Event>, ctx: &egui::Context, event: Event) {
        let big = event.follows_big_parse();
        if tx.send(event).is_ok() {
            // Wake the UI thread; without this the result would sit unseen until the next
            // input event.
            ctx.request_repaint();
        }
        // The response is parsed and its tree dropped by now; give back what it left behind.
        if big {
            crate::memory::trim_after_parse();
        }
    }

    pub fn set_browsing_epoch(&mut self, epoch: u64) {
        if self.browse_epoch.swap(epoch, Ordering::AcqRel) != epoch {
            self.cancel_library_songs();
            self.invalidate_search_cache();
            self.audio_prefetch.lock().unwrap().take();
        }
    }

    pub fn invalidate_search_cache(&self) {
        self.search_cache.invalidate();
    }

    pub fn set_local_search_tracks(&self, tracks: Arc<Vec<Track>>) {
        let mut current = self
            .local_search_tracks
            .write()
            .unwrap_or_else(|error| error.into_inner());
        if !Arc::ptr_eq(&current, &tracks) && current.as_ref() != tracks.as_ref() {
            self.search_cache.invalidate_local();
        }
        *current = tracks;
    }

    pub fn set_search_providers(&self, providers: Vec<Provider>) -> bool {
        let mut current = self
            .search_providers
            .write()
            .unwrap_or_else(|error| error.into_inner());
        if current.replace(providers) {
            self.search_cache.invalidate();
            true
        } else {
            false
        }
    }

    pub fn search_sources_revision(&self) -> u64 {
        self.search_providers
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .revision
    }

    fn search_context(&self) -> SearchContext {
        let tracks = self
            .local_search_tracks
            .read()
            .unwrap_or_else(|error| error.into_inner());
        let providers = self
            .search_providers
            .read()
            .unwrap_or_else(|error| error.into_inner());
        SearchContext {
            api: Arc::clone(&self.api),
            cache: Arc::clone(&self.search_cache),
            snapshot: self.search_cache.snapshot(),
            local_tracks: Arc::clone(&tracks),
            allowed: providers.allowed.clone(),
            source_revision: providers.revision,
            sources: Arc::clone(&self.search_providers),
        }
    }

    fn emit_browse(tx: &Sender<Event>, ctx: &egui::Context, epoch: u64, event: Event) {
        Self::emit(
            tx,
            ctx,
            Event::BrowseScoped {
                epoch,
                event: Box::new(event),
            },
        );
    }

    /// Ask GitHub whether a newer release is out, after `delay`: the launch check waits until
    /// the first pages have had the network to themselves.
    pub fn check_for_update(&self, delay: std::time::Duration, manual: bool) {
        let (tx, ctx, http) = (self.tx.clone(), self.ctx.clone(), self.http.clone());
        self.rt.spawn(async move {
            tokio::time::sleep(delay).await;
            let event = match crate::update::check(&http).await {
                Ok(crate::update::Check::Available(release)) => Event::UpdateChecked {
                    release: Some(Box::new(release)),
                    manual,
                },
                Ok(crate::update::Check::Current) => Event::UpdateChecked {
                    release: None,
                    manual,
                },
                Ok(crate::update::Check::NotPublished) => Event::UpdateNotPublished { manual },
                Err(e) => Event::UpdateCheckFailed {
                    error: format!("{e:#}"),
                    manual,
                },
            };
            Self::emit(&tx, &ctx, event);
        });
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn check_update_feed(&self, url: String) {
        let (tx, ctx, http) = (self.tx.clone(), self.ctx.clone(), self.http.clone());
        self.rt.spawn(async move {
            let event = match crate::update::probe_feed(&http, &url).await {
                Ok(crate::update::FeedStatus::Ready) => Event::NativeUpdateFeedReady,
                Ok(crate::update::FeedStatus::NotPublished) => {
                    Event::UpdateNotPublished { manual: true }
                }
                Err(error) => Event::UpdateCheckFailed {
                    error: format!("{error:#}"),
                    manual: true,
                },
            };
            Self::emit(&tx, &ctx, event);
        });
    }

    pub(crate) fn refresh_update(&self, feed: Option<String>) {
        let (tx, ctx, http) = (self.tx.clone(), self.ctx.clone(), self.http.clone());
        self.rt.spawn(async move {
            let result = crate::update::latest_for_install(&http, feed.as_deref()).await;
            Self::emit(
                &tx,
                &ctx,
                Event::LatestUpdate(result.map_err(|e| format!("{e:#}"))),
            );
        });
    }

    /// Download the release, check it, and stage it for `main` to run once the window closes.
    pub fn install_update(&self, release: crate::update::Release) {
        let (tx, ctx, http) = (self.tx.clone(), self.ctx.clone(), self.http.clone());
        self.rt.spawn(async move {
            let progress = |percent| Self::emit(&tx, &ctx, Event::UpdateProgress { percent });
            let staged = match crate::update::download(&http, &release, progress).await {
                Ok(file) => tokio::task::spawn_blocking(move || crate::update::stage(&file))
                    .await
                    .unwrap_or_else(|e| Err(anyhow::anyhow!("{e}"))),
                Err(e) => Err(e),
            };
            let event = match staged {
                Ok(()) => Event::UpdateReady,
                Err(e) => Event::UpdateFailed {
                    error: format!("{e:#}"),
                },
            };
            Self::emit(&tx, &ctx, event);
        });
    }

    /// Synchronous check used to pick the initial auth UI state. Everything else that needs the
    /// answer is driven by `Event::AuthChanged`.
    pub fn is_signed_in_sync(&self) -> bool {
        self.api.is_signed_in_sync()
    }

    /// Instant local work that still lives here because this is where the UI thread's
    /// `egui::Context` is kept.
    pub fn copy_text(&self, text: String) {
        self.ctx.copy_text(text);
    }

    pub fn search(
        &self,
        request: u64,
        provider: Option<Provider>,
        query: String,
        video: Option<moosik_resolve::VideoId>,
    ) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        let context = self.search_context();
        let epoch = self.browse_epoch.load(Ordering::Acquire);
        let spotify_signed_in = crate::spotify::is_signed_in();
        self.rt.spawn(async move {
            let result = if let Some(id) = video {
                let song = crate::app::youtube_link::lookup(id).await;
                Ok((
                    SearchResults {
                        items: vec![Entry::Video(song.track())],
                        ..Default::default()
                    },
                    Vec::new(),
                ))
            } else {
                search_sources(
                    &context,
                    provider,
                    &query,
                    SearchScope::All,
                    spotify_signed_in,
                )
                .await
            };
            if !context.sources_current() {
                return;
            }
            let event = match result {
                Ok((results, warnings)) => Event::SearchDone {
                    request,
                    provider,
                    query,
                    results,
                    warnings,
                },
                Err(error) => Event::SearchFailed {
                    request,
                    provider,
                    query,
                    error: format!("{error:#}"),
                },
            };
            Self::emit_browse(&tx, &ctx, epoch, event);
        });
    }

    pub fn fetch_suggestions(&self, provider: Option<Provider>, query: String) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        let context = self.search_context();
        let epoch = self.browse_epoch.load(Ordering::Acquire);
        self.rt.spawn(async move {
            let result = search_suggestions(&context, provider, &query).await;
            if !context.sources_current() {
                return;
            }
            let event = match result {
                Ok(items) => Event::SuggestionsDone {
                    provider,
                    query,
                    items,
                    source_revision: context.source_revision,
                },
                Err(error) => Event::SuggestionsFailed {
                    provider,
                    query,
                    error: format!("{error:#}"),
                    source_revision: context.source_revision,
                },
            };
            Self::emit_browse(&tx, &ctx, epoch, event);
        });
    }

    pub fn fetch_recent_searches(&self, provider: Provider, epoch: u64) {
        let asked = crate::search_history::now_ms();
        let (tx, ctx, api) = (self.tx.clone(), self.ctx.clone(), Arc::clone(&self.api));
        self.rt.spawn(async move {
            match recent_searches(&api, provider).await {
                Ok((account, searches)) => Self::emit(
                    &tx,
                    &ctx,
                    Event::RecentSearches {
                        provider,
                        account,
                        asked,
                        epoch,
                        searches,
                    },
                ),
                Err(error) => debug!(
                    provider = provider.name(),
                    error = %format!("{error:#}"),
                    "recent searches unavailable"
                ),
            }
        });
    }

    pub fn share_youtube_searches(&self, share: bool) {
        self.api.set_share_searches(share);
    }

    pub fn save_spotify_search(&self, account: u64, uri: String) {
        let _ = self.spotify_searches.send(Box::pin(async move {
            if let Err(error) = crate::spotify::save_recent_search(account, &uri).await {
                debug!(error = %format!("{error:#}"), "Spotify recent search not saved");
            }
        }));
    }

    /// Remove one recent search from `account`, or all of them.
    pub fn forget_spotify_searches(&self, account: u64, only: Option<String>) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        let _ = self.spotify_searches.send(Box::pin(async move {
            let result = crate::spotify::forget_searches(account, only.as_deref()).await;
            Self::searches_forgotten(&tx, &ctx, Provider::Spotify, result);
        }));
    }

    /// Remove one recent search from `account`, or all of them. `since` collects what is
    /// searched while they are being cleared, which stays.
    pub fn forget_youtube_searches(
        &self,
        account: Option<u64>,
        only: Option<String>,
        since: Arc<std::sync::Mutex<Vec<String>>>,
    ) {
        let (tx, ctx, api) = (self.tx.clone(), self.ctx.clone(), Arc::clone(&self.api));
        self.rt.spawn(async move {
            let kept = |search: &str| {
                let since = since.lock().unwrap_or_else(|e| e.into_inner());
                since.contains(&search.to_lowercase())
            };
            let result = api.forget_searches(account, only.as_deref(), kept).await;
            Self::searches_forgotten(&tx, &ctx, Provider::YouTubeMusic, result);
        });
    }

    fn searches_forgotten(
        tx: &Sender<Event>,
        ctx: &egui::Context,
        provider: Provider,
        result: anyhow::Result<()>,
    ) {
        if let Err(error) = result {
            warn!(
                provider = provider.name(),
                error = %format!("{error:#}"),
                "recent searches not removed"
            );
            Self::emit(tx, ctx, Event::RecentSearchesFailed { provider });
        }
    }

    pub fn spotify_autoplay(&self, generation: u64, seed: String, recent: Vec<String>) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let result = tokio::time::timeout(
                std::time::Duration::from_secs(8),
                crate::spotify::autoplay_next(&seed, &recent),
            )
            .await
            .map_err(|_| "Spotify autoplay timed out".to_owned())
            .and_then(|result| result.map_err(|error| error.to_string()));
            Self::emit(&tx, &ctx, Event::SpotifyAutoplay { generation, result });
        });
    }

    pub fn sign_in_spotify(&self) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let result = crate::spotify::sign_in()
                .await
                .map_err(|error| error.to_string());
            Self::emit(&tx, &ctx, Event::SpotifySignInFinished(result));
        });
    }

    pub fn sign_out_spotify(&self) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let result = crate::spotify::sign_out()
                .await
                .map_err(|error| error.to_string());
            Self::emit(&tx, &ctx, Event::SpotifySignOutFinished(result));
        });
    }

    pub fn search_scoped(
        &self,
        request: u64,
        provider: Option<Provider>,
        query: String,
        scope: crate::model::SearchScope,
    ) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        let context = self.search_context();
        let epoch = self.browse_epoch.load(Ordering::Acquire);
        let spotify_signed_in = crate::spotify::is_signed_in();
        self.rt.spawn(async move {
            let result = search_sources(&context, provider, &query, scope, spotify_signed_in).await;
            if !context.sources_current() {
                return;
            }
            let event = match result {
                Ok((results, warnings)) => Event::ScopedSearchDone {
                    request,
                    provider,
                    query,
                    scope,
                    results: results.items,
                    warnings,
                },
                Err(error) => Event::ScopedSearchFailed {
                    request,
                    provider,
                    query,
                    scope,
                    error: format!("{error:#}"),
                },
            };
            Self::emit_browse(&tx, &ctx, epoch, event);
        });
    }

    /// Rescans every configured local-music folder from scratch. Directory walking and tag
    /// parsing are blocking I/O, so they run on `spawn_blocking` rather than on the runtime's
    /// async worker threads directly.
    pub fn scan_local_folders(&self, roots: Vec<String>) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let event = match tokio::task::spawn_blocking(move || crate::local::scan(&roots)).await
            {
                Ok(tracks) => Event::LocalScanDone { tracks },
                Err(e) => Event::LocalScanFailed {
                    error: format!("local scan panicked: {e}"),
                },
            };
            Self::emit(&tx, &ctx, event);
        });
    }

    /// Write the playback-persistence store off the render thread. `App::poll_playback` calls
    /// this every few seconds while something plays, and the queue it serializes only grows over
    /// a long session — doing the `serde_json` encode and the disk write synchronously on the UI
    /// thread turned a routine periodic save into a growing frame hitch.
    pub fn save_playback(&self, store: crate::playback::Store) {
        self.rt.spawn(async move {
            if let Err(e) = tokio::task::spawn_blocking(move || crate::playback::save(&store))
                .await
                .unwrap_or_else(|e| Err(anyhow::anyhow!("playback save panicked: {e}")))
            {
                tracing::debug!(error = %format!("{e:#}"), "could not save the playback state");
            }
        });
    }

    pub fn fetch_spotify_profile(&self) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        let epoch = self.browse_epoch.load(Ordering::Acquire);
        self.rt.spawn(async move {
            let event = match crate::spotify::account_profile().await {
                Ok(profile) => Event::SpotifyProfileLoaded { profile },
                Err(error) => Event::SpotifyProfileFailed {
                    error: format!("{error:#}"),
                },
            };
            Self::emit_browse(&tx, &ctx, epoch, event);
        });
    }

    pub fn fetch_artist(&self, id: String) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        let epoch = self.browse_epoch.load(Ordering::Acquire);
        self.rt.spawn(async move {
            let result = if id.starts_with("spotify:") {
                crate::spotify::artist(&id).await
            } else {
                api.get_artist(&id).await
            };
            let event = match result {
                Ok(artist) => Event::ArtistLoaded { id, artist },
                Err(e) => Event::ArtistFailed {
                    id,
                    error: format!("{e:#}"),
                },
            };
            Self::emit_browse(&tx, &ctx, epoch, event);
        });
    }

    pub fn fetch_album(&self, id: String) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        let epoch = self.browse_epoch.load(Ordering::Acquire);
        self.rt.spawn(async move {
            let result = if id.starts_with("spotify:") {
                crate::spotify::album(&id).await
            } else {
                api.get_album(&id).await
            };
            let event = match result {
                Ok(album) => Event::AlbumLoaded { id, album },
                Err(e) => Event::AlbumFailed {
                    id,
                    error: format!("{e:#}"),
                },
            };
            Self::emit_browse(&tx, &ctx, epoch, event);
        });
    }

    /// An album card's own play button: start playing it without opening its page. Whatever
    /// the first page of tracks turns out to be is what plays — the same as the album/playlist
    /// page's own Play button, which never waits for pagination either.
    pub fn play_album(&self, id: String) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        let epoch = self.browse_epoch.load(Ordering::Acquire);
        self.rt.spawn(async move {
            let result = if id.starts_with("spotify:") {
                crate::spotify::album(&id).await
            } else {
                api.get_album(&id).await
            };
            match result {
                Ok(album) => Self::emit_browse(&tx, &ctx, epoch,
                    Event::CardTracksReady {
                        id,
                        tracks: album.tracks,
                    },
                ),
                Err(e) => {
                    tracing::warn!(%id, error = %format!("{e:#}"), "could not load album to play it")
                }
            }
        });
    }

    /// [`Self::play_album`], for a playlist card.
    pub fn play_playlist(&self, id: String) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        let epoch = self.browse_epoch.load(Ordering::Acquire);
        self.rt.spawn(async move {
            let result = if id.starts_with("spotify:") {
                crate::spotify::playlist(&id).await
            } else {
                api.playlist(&id).await
            };
            match result {
                Ok(playlist) => Self::emit_browse(&tx, &ctx, epoch,
                    Event::CardTracksReady {
                        id,
                        tracks: playlist.tracks.items,
                    },
                ),
                Err(e) => {
                    tracing::warn!(%id, error = %format!("{e:#}"), "could not load playlist to play it")
                }
            }
        });
    }

    pub(crate) fn cancel_library_songs(&mut self) {
        self.library_songs_request.cancel();
    }

    pub fn fetch_library(
        &mut self,
        sort: crate::api::LibrarySortParam,
        epoch: u64,
        songs_generation: u64,
        youtube: bool,
        minimum_spotify_songs: usize,
    ) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.library_songs_request
            .spawn(self.rt.handle(), async move {
                let event = match crate::providers::library(
                    &api,
                    sort,
                    youtube,
                    crate::spotify::is_signed_in(),
                    minimum_spotify_songs,
                )
                .await
                {
                    Ok(loaded) => Event::LibraryLoaded {
                        loaded,
                        epoch,
                        songs_generation,
                    },
                    Err(e) => Event::LibraryFailed {
                        error: format!("{e:#}"),
                        epoch,
                        songs_generation,
                    },
                };
                Self::emit(&tx, &ctx, event);
            });
    }

    pub(crate) fn retry_library_provider(
        &mut self,
        provider: Provider,
        sort: crate::api::LibrarySortParam,
        epoch: u64,
        request: u64,
    ) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        let load = async move {
            let result = crate::providers::retry_library_provider(&api, provider, sort)
                .await
                .map_err(|error| format!("{error:#}"));
            Self::emit(
                &tx,
                &ctx,
                Event::LibraryProviderRetried {
                    epoch,
                    request,
                    provider,
                    result,
                },
            );
        };
        if provider == Provider::Spotify {
            self.library_songs_request.spawn(self.rt.handle(), load);
        } else {
            self.rt.spawn(load);
        }
    }

    /// Page Liked Music into `Event::LikedPage`s, one page per event, ending with
    /// `Event::LikedScanDone`.
    ///
    /// `full` reads the playlist to its end; `false` refreshes only the first page — the newest
    /// likes — which is what every launch does. A full scan happens only when the cache is
    /// missing or old (see `crate::liked::MAX_AGE`), because it is dozens of continuation
    /// requests on a large library. Continuations are retried like `fetch_playlist_more`'s: a
    /// flaky body read halfway down a 5,000-row playlist must not end the scan.
    pub fn fetch_liked(&self, epoch: u64, full: bool) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let mut page = match api.playlist("VLLM").await {
                Ok(p) => p.tracks,
                Err(e) => {
                    tracing::warn!(error = %format!("{e:#}"), "liked songs could not be read");
                    Self::emit(
                        &tx,
                        &ctx,
                        Event::LikedScanDone {
                            complete: false,
                            epoch,
                        },
                    );
                    return;
                }
            };
            loop {
                let done = page.next.is_none() || !full;
                let complete = page.next.is_none();
                let tracks: Vec<crate::model::Track> = std::mem::take(&mut page.items);
                Self::emit(&tx, &ctx, Event::LikedPage { tracks, epoch });
                if done {
                    Self::emit(&tx, &ctx, Event::LikedScanDone { complete, epoch });
                    return;
                }
                // A short breather between pages: this is background work, and the playlist is
                // a long chain of requests that would otherwise look like a scrape.
                tokio::time::sleep(std::time::Duration::from_millis(120)).await;
                let token = page.next.take().expect("checked above");
                const ATTEMPTS: u32 = 3;
                let mut last_err = None;
                for attempt in 0..ATTEMPTS {
                    if attempt > 0 {
                        tokio::time::sleep(std::time::Duration::from_millis(
                            300 * 3u64.pow(attempt - 1),
                        ))
                        .await;
                    }
                    match api.playlist_more(token.clone()).await {
                        Ok(more) => {
                            last_err = None;
                            page = crate::model::Paged::new(
                                more.items
                                    .iter()
                                    .filter_map(|e| e.track().cloned())
                                    .collect(),
                                more.next,
                            );
                            break;
                        }
                        Err(e) => last_err = Some(e),
                    }
                }
                if let Some(e) = last_err {
                    tracing::warn!(error = %format!("{e:#}"), "liked songs scan stopped");
                    Self::emit(
                        &tx,
                        &ctx,
                        Event::LikedScanDone {
                            complete: false,
                            epoch,
                        },
                    );
                    return;
                }
            }
        });
    }

    pub fn fetch_liked_music(
        &self,
        provider: Provider,
        token: Option<String>,
        epoch: u64,
        generation: u64,
    ) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let token = token.or_else(|| {
                (provider == Provider::Spotify).then(|| {
                    moosik_spotify::library_start_cursor(moosik_spotify::LibrarySection::Songs)
                })
            });
            let result: anyhow::Result<Paged<Track>> = async {
                let page = match (provider, token.as_deref()) {
                    (Provider::YouTubeMusic, None) => {
                        return Ok(api.playlist("VLLM").await?.tracks);
                    }
                    (Provider::YouTubeMusic, Some(token)) => {
                        api.playlist_more(token.to_owned()).await?
                    }
                    (Provider::Spotify, Some(token)) => {
                        crate::spotify::library_more(crate::api::LibrarySection::Songs, token)
                            .await?
                    }
                    _ => anyhow::bail!("Liked Music is unavailable for {}", provider.name()),
                };
                anyhow::ensure!(
                    page.next
                        .as_deref()
                        .is_none_or(|next| { !next.is_empty() && Some(next) != token.as_deref() }),
                    "Liked Music continuation did not advance"
                );
                let items: Vec<_> = page
                    .items
                    .into_iter()
                    .filter_map(|entry| match entry {
                        Entry::Song(track) | Entry::Video(track) => Some(track),
                        _ => None,
                    })
                    .collect();
                anyhow::ensure!(
                    provider != Provider::YouTubeMusic || !items.is_empty() || page.next.is_some(),
                    "YouTube Music returned an empty Liked Music continuation"
                );
                Ok(Paged::new(items, page.next))
            }
            .await;
            Self::emit(
                &tx,
                &ctx,
                Event::LikedMusicPage {
                    provider,
                    epoch,
                    generation,
                    result: result.map_err(|error| format!("{error:#}")),
                },
            );
        });
    }

    /// The next page of a playlist's tracks.
    ///
    /// Retried a couple of times on failure, unlike every other single-shot fetch in this file:
    /// a long playlist's "load everything, then sort" chain (`App::sort_playlist`) is dozens of
    /// these continuation requests back to back, one token depending on the last, so there is no
    /// way to parallelise it — and at that length, one of them occasionally drops with a
    /// transient body-read error that a bare retry clears right up. Without this, that single
    /// flaky page killed the whole chain and the sort silently never happened.
    pub fn fetch_playlist_more(&self, id: String, token: String, revision: u64) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        let epoch = self.browse_epoch.load(Ordering::Acquire);
        self.rt.spawn(async move {
            const ATTEMPTS: u32 = 3;
            let mut last_err = None;
            let mut page = None;
            for attempt in 0..ATTEMPTS {
                if attempt > 0 {
                    // 300ms, then 900ms — long enough to clear a transient hiccup, short
                    // enough that even a fully-retried page barely shows in a chain this long.
                    tokio::time::sleep(std::time::Duration::from_millis(
                        300 * 3u64.pow(attempt - 1),
                    ))
                    .await;
                }
                let result = if id.starts_with("spotify:") {
                    crate::spotify::playlist_more(&token).await
                } else {
                    api.playlist_more(token.clone()).await
                };
                match result {
                    Ok(p) => {
                        page = Some(p);
                        break;
                    }
                    Err(e) => {
                        warn!(attempt, %id, error = %format!("{e:#}"), "playlist continuation failed, retrying");
                        last_err = Some(e);
                    }
                }
            }
            let event = match page {
                Some(page) => Event::PlaylistMore { id, revision, page },
                None => Event::PlaylistMoreFailed {
                    id,
                    revision,
                    error: format!("{:#}", last_err.expect("loop always sets this on failure")),
                },
            };
            Self::emit_browse(&tx, &ctx, epoch, event);
        });
    }

    /// The Suggestions under one of your playlists — the first batch, or a Refresh.
    pub fn fetch_playlist_suggestions(&self, id: String, token: String) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let suggestions = match api.playlist_suggestions(token).await {
                Ok(s) => s,
                Err(e) => {
                    warn!(%id, error = %format!("{e:#}"), "could not load playlist suggestions");
                    None
                }
            };
            Self::emit(&tx, &ctx, Event::PlaylistSuggestions { id, suggestions });
        });
    }

    /// Ask whether the signed-in account holds YouTube Premium, which downloads need.
    pub fn check_premium(&self, epoch: u64) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let premium = match api.is_premium().await {
                Ok(p) => Some(p),
                Err(e) => {
                    warn!(error = %format!("{e:#}"), "could not check for YouTube Premium");
                    None
                }
            };
            Self::emit(&tx, &ctx, Event::PremiumChecked { premium, epoch });
        });
    }

    /// Is YouTube Music reachable again? Asked every few seconds while the app believes it is
    /// offline — one small request, answered by `Event::Connection`.
    pub fn probe_connection(&self) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let online = match reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(5))
                .build()
            {
                Ok(client) => client
                    .head("https://music.youtube.com/")
                    .send()
                    .await
                    .is_ok(),
                Err(_) => false,
            };
            Self::emit(&tx, &ctx, Event::Connection { online });
        });
    }

    /// The first page of your playlists, for the sidebar.
    pub fn fetch_library_playlists(&self, epoch: u64, youtube: bool) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let event = match crate::providers::sidebar_playlists(
                &api,
                youtube,
                crate::spotify::is_signed_in(),
            )
            .await
            {
                Ok(loaded) => {
                    for message in loaded.warnings {
                        Self::emit(&tx, &ctx, Event::ProviderBrowseWarning { message, epoch });
                    }
                    Event::SidebarPlaylists {
                        page: loaded.value,
                        epoch,
                    }
                }
                Err(e) => Event::SidebarPlaylistsFailed {
                    error: format!("{e:#}"),
                    epoch,
                },
            };
            Self::emit(&tx, &ctx, event);
        });
    }

    /// The next page of one library section.
    pub fn fetch_library_more(
        &mut self,
        section: crate::api::LibrarySection,
        token: String,
        epoch: u64,
        songs_generation: u64,
        minimum_spotify_songs: usize,
    ) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        let load = async move {
            let event =
                match crate::providers::library_more(&api, section, &token, minimum_spotify_songs)
                    .await
                {
                    Ok(page) => Event::LibraryMore {
                        section,
                        page,
                        epoch,
                        songs_generation,
                    },
                    Err(e) => Event::LibraryMoreFailed {
                        epoch,
                        songs_generation,
                        section,
                        error: format!("{e:#}"),
                    },
                };
            Self::emit(&tx, &ctx, event);
        };
        if section == crate::api::LibrarySection::Songs {
            self.library_songs_request.spawn(self.rt.handle(), load);
        } else {
            self.rt.spawn(load);
        }
    }

    pub(crate) fn folder_tracks(
        &self,
        playlists: Vec<(String, String)>,
        mut tracks: Vec<Track>,
        rules: Vec<(String, crate::local_playlists::SmartRule)>,
        request: u64,
        epoch: u64,
    ) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let mut incomplete = Vec::new();
            if !rules.is_empty() {
                let (titles, rules): (Vec<_>, Vec<_>) = rules.into_iter().unzip();
                let smart = tokio::task::spawn_blocking(move || -> anyhow::Result<Vec<Track>> {
                    let db = rusqlite::Connection::open_with_flags(
                        crate::listening::path()?,
                        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
                    )?;
                    let report = crate::listening::report::build(
                        &db,
                        &crate::ui::history::all_time_query(),
                    )?;
                    Ok(rules.iter().flat_map(|rule| rule.tracks(&report)).collect())
                })
                .await
                .map_err(anyhow::Error::from)
                .and_then(|r| r);
                match smart {
                    Ok(songs) => tracks.extend(songs),
                    Err(error) => {
                        warn!(%error, "loading folder smart playlists");
                        incomplete.extend(titles);
                    }
                }
            }
            let api = &api;
            incomplete.extend(
                collect_folder_pages(
                    playlists,
                    &mut tracks,
                    |id| async move {
                        Ok(if id.starts_with("spotify:playlist:") {
                            crate::spotify::playlist(&id).await?.tracks
                        } else {
                            api.playlist(&id).await?.tracks
                        })
                    },
                    |id, token| async move {
                        let page = if id.starts_with("spotify:playlist:") {
                            crate::spotify::playlist_more(&token).await?
                        } else {
                            api.playlist_more(token).await?
                        };
                        Ok(crate::model::Paged::new(
                            page.items
                                .into_iter()
                                .filter_map(|e| e.track().cloned())
                                .collect(),
                            page.next,
                        ))
                    },
                )
                .await,
            );
            let mut seen = std::collections::HashSet::new();
            tracks.retain(|t| seen.insert(t.video_id.clone()));
            Self::emit(
                &tx,
                &ctx,
                Event::FolderTracks {
                    request,
                    epoch,
                    tracks,
                    incomplete,
                },
            );
        });
    }

    pub fn fetch_playlist(&self, id: String) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        let epoch = self.browse_epoch.load(Ordering::Acquire);
        self.rt.spawn(async move {
            let result = if id.starts_with("spotify:") {
                crate::spotify::playlist(&id).await
            } else {
                api.playlist(&id).await
            };
            let event = match result {
                Ok(playlist) => Event::PlaylistLoaded { id, playlist },
                Err(e) => Event::PlaylistFailed {
                    id,
                    error: format!("{e:#}"),
                },
            };
            Self::emit_browse(&tx, &ctx, epoch, event);
        });
    }

    /// Expand one of an artist's shelf previews (Albums, Videos, Playlists, ...) into its full
    /// list. `browse_id` is whatever id that shelf's own "more" button carries — the artist's
    /// channel id only coincidentally, not by rule — paired with that shelf's `params`.
    /// Expand one artist shelf, `title` naming the shelf so the response can be narrowed to its
    /// own section — see [`crate::api::Api::artist_albums`].
    pub fn fetch_artist_albums(&self, browse_id: String, params: String, title: String) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        let epoch = self.browse_epoch.load(Ordering::Acquire);
        self.rt.spawn(async move {
            let event = match api.artist_albums(&browse_id, &params, &title).await {
                Ok(items) => Event::ArtistAlbumsLoaded {
                    artist_id: browse_id,
                    items,
                },
                Err(e) => Event::ArtistAlbumsFailed {
                    artist_id: browse_id,
                    error: format!("{e:#}"),
                },
            };
            Self::emit_browse(&tx, &ctx, epoch, event);
        });
    }

    /// The home feed, as YouTube would serve it — optionally through a mood-bar filter.
    /// One-way feedback: "don't recommend this artist". There is nothing to report back but a
    /// failure, and the toast has already gone up.
    pub fn send_feedback(&self, token: String) {
        let api = Arc::clone(&self.api);
        self.rt.spawn(async move {
            if let Err(e) = api.feedback(&token).await {
                tracing::warn!(error = %format!("{e:#}"), "feedback refused");
            }
        });
    }

    /// Follow or unfollow an artist.
    pub fn set_subscribed(&self, channel_id: String, subscribe: bool, params: Option<Arc<str>>) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let event = match api
                .set_subscribed(&channel_id, subscribe, params.as_deref())
                .await
            {
                Ok(()) => Event::SubscriptionChanged {
                    channel_id,
                    subscribed: subscribe,
                },
                Err(e) => Event::SubscriptionFailed {
                    channel_id,
                    previous: !subscribe,
                    error: format!("{e:#}"),
                },
            };
            Self::emit(&tx, &ctx, event);
        });
    }

    /// Play whatever YouTube handed over as a target — an artist's shuffle or mix.
    pub fn play_target(&self, seed: String, target: crate::model::WatchTarget) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let event = match api.watch(&target).await {
                Ok(queue) => Event::MixLoaded { seed, queue },
                Err(e) => Event::MixFailed {
                    seed,
                    error: format!("{e:#}"),
                },
            };
            Self::emit(&tx, &ctx, event);
        });
    }

    /// The Explore landing feed. Works signed out.
    pub fn fetch_explore(&self) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let event = match api.explore().await {
                Ok(feed) => Event::ExploreLoaded {
                    shelves: feed.shelves,
                    links: feed.links,
                },
                Err(e) => Event::ExploreFailed {
                    error: format!("{e:#}"),
                },
            };
            Self::emit(&tx, &ctx, event);
        });
    }

    pub fn fetch_new_releases(&self, youtube: bool, spotify: bool) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        let epoch = self.browse_epoch.load(Ordering::Acquire);
        self.rt.spawn(async move {
            let event = match crate::providers::new_releases(&api, youtube, spotify).await {
                Ok(loaded) => Event::ReleasesLoaded {
                    shelves: loaded.value,
                    warnings: loaded.warnings,
                },
                Err(e) => Event::ReleasesFailed {
                    error: format!("{e:#}"),
                },
            };
            Self::emit_browse(&tx, &ctx, epoch, event);
        });
    }

    /// Charts, behind Explore's second button. `params` is what the Explore feed sent with
    /// its Charts button, and a reply for params since changed is stale. Works signed out.
    pub fn fetch_charts(&self, params: Option<String>) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let event = match api.charts(params.clone()).await {
                Ok(feed) => Event::ChartsLoaded { params, feed },
                Err(e) => Event::ChartsFailed {
                    params,
                    error: format!("{e:#}"),
                },
            };
            Self::emit(&tx, &ctx, event);
        });
    }

    /// Every mood category, behind Explore's third button. Works signed out.
    pub fn fetch_moods(&self) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let event = match api.moods().await {
                Ok(sections) => Event::MoodsLoaded { sections },
                Err(e) => Event::MoodsFailed {
                    error: format!("{e:#}"),
                },
            };
            Self::emit(&tx, &ctx, event);
        });
    }

    /// What you played, in dated shelves. Signed in only — the page gates, not the call.
    /// `epoch` is the visit this serves, echoed back so a superseded refresh is dropped.
    pub fn fetch_history(&self, epoch: u64) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let event = match api.history().await {
                Ok(shelves) => Event::HistoryLoaded { shelves, epoch },
                Err(e) => Event::HistoryFailed {
                    error: format!("{e:#}"),
                    epoch,
                },
            };
            Self::emit(&tx, &ctx, event);
        });
    }

    /// Create a playlist on the account, then reload the rail so it appears.
    pub fn create_playlist(&self, title: String) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let event = match api.create_playlist(&title).await {
                Ok(()) => Event::PlaylistCreated { title },
                Err(e) => Event::PlaylistCreateFailed {
                    error: format!("{e:#}"),
                },
            };
            Self::emit(&tx, &ctx, event);
        });
    }

    pub fn fetch_home(
        &self,
        filter: Option<String>,
        epoch: u64,
        request: u64,
        fetch: crate::model::HomeFetch,
        sources: crate::providers::HomeSources,
    ) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let event = match crate::providers::home(&api, filter.as_deref(), &fetch, sources).await
            {
                Ok(loaded) => {
                    let feed = loaded.value;
                    Event::HomeLoaded {
                        filter,
                        shelves: feed.shelves,
                        chips: feed.chips,
                        next: feed.next,
                        epoch,
                        request,
                        warnings: loaded.warnings,
                    }
                }
                Err(e) => Event::HomeFailed {
                    filter,
                    error: format!("{e:#}"),
                    epoch,
                    request,
                },
            };
            Self::emit(&tx, &ctx, event);
        });
    }

    /// The next page of the home feed; see `Api::home_more`.
    pub fn fetch_home_more(&self, token: String, filter: Option<String>, epoch: u64, request: u64) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let event = match api.home_more(token).await {
                Ok((shelves, next)) => Event::HomeMore {
                    filter,
                    shelves,
                    next,
                    epoch,
                    request,
                },
                Err(e) => Event::HomeMoreFailed {
                    filter,
                    error: format!("{e:#}"),
                    epoch,
                    request,
                },
            };
            Self::emit(&tx, &ctx, event);
        });
    }

    /// The full list behind a Home shelf's "Show all". The request is the one an artist shelf's
    /// "Show all" makes — `Api::artist_albums` takes any shelf's (browse id, params) pair and
    /// picks that shelf's own section out of whatever page answers.
    pub fn fetch_home_shelf(&self, browse_id: String, params: String, title: String, request: u64) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        let epoch = self.browse_epoch.load(Ordering::Acquire);
        self.rt.spawn(async move {
            let event = match api.artist_albums(&browse_id, &params, &title).await {
                Ok(items) => Event::HomeShelfLoaded {
                    title,
                    items,
                    request,
                },
                Err(e) => Event::HomeShelfFailed {
                    title,
                    error: format!("{e:#}"),
                    request,
                },
            };
            Self::emit_browse(&tx, &ctx, epoch, event);
        });
    }

    pub fn fetch_mood_playlists(&self, params: String) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let event = match api.mood_playlists(&params).await {
                Ok(mood) => Event::MoodPlaylistsLoaded { params, mood },
                Err(e) => Event::MoodPlaylistsFailed {
                    params,
                    error: format!("{e:#}"),
                },
            };
            Self::emit(&tx, &ctx, event);
        });
    }

    pub fn tune_mix(&self, request: u64, filter: crate::innertube::MixFilter) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let result = api
                .watch(&filter.target)
                .await
                .map_err(|e| format!("{e:#}"));
            Self::emit(
                &tx,
                &ctx,
                Event::MixTuned {
                    request,
                    label: filter.label,
                    result,
                },
            );
        });
    }

    /// Radio for a song: the `next` endpoint's watch queue.
    pub fn start_mix(&self, video_id: String) {
        if crate::model::is_spotify_id(&video_id) {
            return;
        }
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let event = match api.mix(&video_id).await {
                Ok(queue) => Event::MixLoaded {
                    seed: video_id,
                    queue,
                },
                Err(e) => Event::MixFailed {
                    seed: video_id,
                    error: format!("{e:#}"),
                },
            };
            Self::emit(&tx, &ctx, event);
        });
    }

    pub fn fetch_queued_mix(&self, seed: String, request: u64) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let tracks = api
                .mix(&seed)
                .await
                .map(|queue| queue.tracks)
                .map_err(|err| format!("{err:#}"));
            Self::emit(&tx, &ctx, Event::QueuedMix { request, tracks });
        });
    }

    /// Radio for a playlist or album: the same `next` watch queue as [`start_mix`], seeded by
    /// the playlist rather than a song.
    pub fn start_playlist_mix(&self, playlist_id: String) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let event = match api.mix_playlist(&playlist_id).await {
                Ok(queue) => Event::MixLoaded {
                    seed: playlist_id,
                    queue,
                },
                Err(e) => Event::MixFailed {
                    seed: playlist_id,
                    error: format!("{e:#}"),
                },
            };
            Self::emit(&tx, &ctx, event);
        });
    }

    /// The first page of a hand-picked queue's autoplay tail: radio for its last track,
    /// appended rather than replacing what is playing. The same `next` call as `start_mix`,
    /// with a landing the app can tell apart.
    pub fn seed_mix(&self, seed: String) {
        if crate::model::is_spotify_id(&seed) {
            return;
        }
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let event = match api.mix(&seed).await {
                Ok(queue) => Event::MixSeeded { seed, queue },
                Err(e) => Event::MixSeedFailed {
                    seed,
                    error: format!("{e:#}"),
                },
            };
            Self::emit(&tx, &ctx, event);
        });
    }

    /// The next ~50 tracks of a radio river. `reseed` is the video id playing now: a dead
    /// token is never retried, `next` is re-seeded from it instead, and either way the new
    /// tracks come back through the same event for the app to append.
    pub fn extend_mix(
        &self,
        token: String,
        reseed: String,
        tuned: Option<crate::model::WatchTarget>,
    ) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let event = match api.mix_more(&token).await {
                Ok(queue) => Event::MixMore { token, queue },
                Err(follow_error) => match if let Some(target) = tuned {
                    api.watch(&target).await
                } else {
                    api.mix(&reseed).await
                } {
                    Ok(queue) => Event::MixMore { token, queue },
                    Err(e) => Event::MixMoreFailed {
                        token,
                        error: format!("follow failed: {follow_error:#}; reseed failed: {e:#}"),
                    },
                },
            };
            Self::emit(&tx, &ctx, event);
        });
    }

    /// Rate a song. The app updates optimistically — a thumb that waits for a round trip feels
    /// broken — so only the refusal comes back, with the state to revert to. `previous` is the
    /// rating YouTube still holds, read by the app before it paints the new one.
    pub fn rate(
        &self,
        video_id: String,
        status: crate::model::LikeStatus,
        previous: crate::model::LikeStatus,
    ) {
        if crate::model::is_spotify_id(&video_id) {
            return;
        }
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        let search_cache = Arc::clone(&self.search_cache);
        self.rt.spawn(async move {
            let event = match api.rate(&video_id, status).await {
                Ok(()) => {
                    search_cache.invalidate();
                    return;
                }
                Err(e) => Event::RatingFailed {
                    video_id,
                    attempted: status,
                    previous,
                    error: format!("{e:#}"),
                },
            };
            Self::emit(&tx, &ctx, event);
        });
    }

    /// Flip a page's (album or playlist header) library membership. Same optimistic rule as
    /// a song toggle — the reply carries what to revert — but the write depends on what the
    /// header offered: albums ride the like endpoint, playlist headers (where they carry a
    /// bookmark at all) ride `feedback` like rows do.
    pub fn toggle_page_library(&self, album: bool, write: PageWrite, in_library: bool) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let result = match &write {
                PageWrite::Feedback(token) => api.feedback(token).await,
                PageWrite::LikePlaylist(id) => {
                    let status = if in_library {
                        crate::model::LikeStatus::Like
                    } else {
                        crate::model::LikeStatus::Indifferent
                    };
                    api.rate_playlist(id, status).await
                }
            };
            let event = match result {
                Ok(()) => Event::PageLibraryToggled { album, in_library },
                Err(e) => Event::PageLibraryFailed {
                    album,
                    previous: !in_library,
                    error: format!("{e:#}"),
                },
            };
            Self::emit(&tx, &ctx, event);
        });
    }

    /// Rename a playlist and/or set its description. Optimistic: the app repaints first and a
    /// failure puts the old text back.
    pub fn update_playlist(&self, id: String, title: String, description: String) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let edit = crate::api::PlaylistEdit::SetMeta {
                title: (!title.is_empty()).then(|| title.clone()),
                description: Some(description),
            };
            let event = match api.edit_playlist(&id, edit).await {
                Ok(()) => Event::PlaylistEdited { id },
                Err(e) => Event::PlaylistEditFailed {
                    id,
                    error: format!("{e:#}"),
                },
            };
            Self::emit(&tx, &ctx, event);
        });
    }

    /// Delete one of your own playlists.
    pub fn delete_playlist(&self, id: String) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let event = match api.delete_playlist(&id).await {
                Ok(()) => Event::PlaylistDeleted { id },
                Err(e) => Event::PlaylistDeleteFailed {
                    id,
                    error: format!("{e:#}"),
                },
            };
            Self::emit(&tx, &ctx, event);
        });
    }

    /// Remove a saved (someone else's) playlist from the library by unliking it.
    pub fn unsave_playlist(&self, id: String) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let event = match api
                .rate_playlist(&id, crate::model::LikeStatus::Indifferent)
                .await
            {
                Ok(()) => Event::PlaylistLibraryChanged { id, saved: false },
                Err(e) => Event::PlaylistLibraryFailed {
                    id,
                    error: format!("{e:#}"),
                },
            };
            Self::emit(&tx, &ctx, event);
        });
    }

    /// Save several videos to one playlist with a single summary event. One `add_to_playlist`
    /// per song would toast per song; a page saves dozens, so the page gets one verdict.
    pub fn add_many_to_playlist(&self, playlist_id: String, video_ids: Vec<String>) {
        let video_ids: Vec<String> = video_ids
            .into_iter()
            .filter(|id| !crate::model::is_spotify_id(id))
            .collect();
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let total = video_ids.len();
            let mut dated_items = Vec::new();
            let (mut added, mut duplicates) = (0, 0);
            // A song the playlist already has is skipped, not asked about: a page saves dozens,
            // and a dialog per song would be worse than the summary saying how many were there.
            for video_id in &video_ids {
                match api.add_to_playlist(&playlist_id, video_id, false).await {
                    Ok(crate::innertube::EditReply::Done(uid)) => {
                        added += 1;
                        if let Some(uid) = uid {
                            dated_items.push((uid, chrono::Utc::now().timestamp_millis()));
                        }
                    }
                    Ok(crate::innertube::EditReply::Duplicate(_)) => duplicates += 1,
                    Ok(crate::innertube::EditReply::Refused(m)) => {
                        tracing::warn!(%playlist_id, video_id = %video_id, message = %m,
                            "bulk save refused a song");
                    }
                    Err(e) => tracing::warn!(%playlist_id, video_id = %video_id,
                        error = %format!("{e:#}"), "bulk save refused a song"),
                }
            }
            Self::emit(
                &tx,
                &ctx,
                Event::PlaylistBulkSaved {
                    playlist_id,
                    added,
                    dated_items,
                    duplicates,
                    total,
                },
            );
        });
    }

    /// Flip a song's library membership with its own bookmark token. `in_library` is the state
    /// being asked for, so the reply can revert to `!in_library` on refusal.
    pub fn toggle_library(&self, token: String, video_id: String, in_library: bool) {
        if crate::model::is_spotify_id(&video_id) {
            return;
        }
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        let search_cache = Arc::clone(&self.search_cache);
        self.rt.spawn(async move {
            let event = match api.feedback(&token).await {
                Ok(()) => {
                    search_cache.invalidate();
                    Event::LibraryToggled {
                        video_id,
                        in_library,
                    }
                }
                Err(e) => Event::LibraryToggleFailed {
                    video_id,
                    previous: !in_library,
                    error: format!("{e:#}"),
                },
            };
            Self::emit(&tx, &ctx, event);
        });
    }

    pub fn set_spotify_liked(&self, track: Track, liked: bool) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        let epoch = self.browse_epoch.load(Ordering::Acquire);
        let search_cache = Arc::clone(&self.search_cache);
        self.rt.spawn(async move {
            let result = crate::spotify::set_track_liked(&track.video_id, liked).await;
            if result.is_ok() {
                search_cache.invalidate();
            }
            let event = Event::SpotifyTrackLiked {
                track,
                liked,
                result: result.map_err(|e| format!("{e:#}")),
            };
            Self::emit_browse(&tx, &ctx, epoch, event);
        });
    }

    pub fn fetch_editable_playlists(&self, provider: Provider, video_id: String) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        let epoch = self.browse_epoch.load(Ordering::Acquire);
        self.rt.spawn(async move {
            let result = match provider {
                Provider::YouTubeMusic => api.editable_playlists(&video_id).await,
                Provider::Spotify => crate::spotify::editable_playlists(&video_id).await,
                Provider::Local => Err(anyhow::anyhow!("Local tracks have no account playlists")),
            }
            .map_err(|e| format!("{e:#}"));
            Self::emit_browse(
                &tx,
                &ctx,
                epoch,
                Event::EditablePlaylists { video_id, result },
            );
        });
    }

    pub fn add_spotify_to_playlist(&self, playlist_id: String, video_id: String) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        let epoch = self.browse_epoch.load(Ordering::Acquire);
        self.rt.spawn(async move {
            let event = match crate::spotify::add_playlist_item(&playlist_id, &video_id).await {
                Ok(()) => Event::PlaylistSaved {
                    item_id: None,
                    playlist_id,
                    video_id,
                },
                Err(e) => Event::PlaylistSaveFailed {
                    playlist_id,
                    video_id,
                    error: format!("{e:#}"),
                },
            };
            Self::emit_browse(&tx, &ctx, epoch, event);
        });
    }

    /// Save a video to one of your playlists. A song already there comes back as
    /// `PlaylistDuplicate` rather than being added twice, unless `allow_duplicate`.
    pub fn add_to_playlist(&self, playlist_id: String, video_id: String, allow_duplicate: bool) {
        if crate::model::is_spotify_id(&video_id) {
            return;
        }
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let reply = api
                .add_to_playlist(&playlist_id, &video_id, allow_duplicate)
                .await;
            let event = match reply {
                Ok(crate::innertube::EditReply::Done(item_id)) => Event::PlaylistSaved {
                    item_id,
                    playlist_id,
                    video_id,
                },
                Ok(crate::innertube::EditReply::Duplicate(message)) => Event::PlaylistDuplicate {
                    playlist_id,
                    video_id,
                    message,
                },
                Ok(crate::innertube::EditReply::Refused(m)) => Event::PlaylistSaveFailed {
                    playlist_id,
                    video_id,
                    error: format!("refused: {m}"),
                },
                Err(e) => Event::PlaylistSaveFailed {
                    playlist_id,
                    video_id,
                    error: format!("{e:#}"),
                },
            };
            Self::emit(&tx, &ctx, event);
        });
    }

    /// Remove a video from one of your playlists, by its playlist item id.
    pub fn remove_from_playlist(
        &self,
        playlist_id: String,
        video_id: String,
        set_video_id: String,
    ) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        let epoch = self.browse_epoch.load(Ordering::Acquire);
        self.rt.spawn(async move {
            let spotify = playlist_id.starts_with("spotify:playlist:");
            let result = if spotify {
                crate::spotify::remove_playlist_item(&playlist_id, &set_video_id).await
            } else {
                let edit = crate::api::PlaylistEdit::RemoveVideo {
                    video_id: video_id.clone(),
                    set_video_id: set_video_id.clone(),
                };
                api.edit_playlist(&playlist_id, edit).await
            };
            let event = match result {
                Ok(()) => Event::PlaylistRemoved {
                    item_id: set_video_id,
                    playlist_id,
                    video_id,
                },
                Err(e) => Event::PlaylistRemoveFailed {
                    playlist_id,
                    video_id,
                    error: format!("{e:#}"),
                },
            };
            if spotify {
                Self::emit_browse(&tx, &ctx, epoch, event);
            } else {
                Self::emit(&tx, &ctx, event);
            }
        });
    }

    /// Move a track within one of your playlists to sit immediately before another — a
    /// drag-to-reorder in the track list itself. Both ids are playlist item ids
    /// (`setVideoId`s), not video ids.
    pub fn move_playlist_item(
        &self,
        playlist_id: String,
        set_video_id: String,
        before_set_video_id: String,
    ) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let edit = crate::api::PlaylistEdit::MoveVideo {
                set_video_id,
                before_set_video_id,
            };
            let event = match api.edit_playlist(&playlist_id, edit).await {
                Ok(()) => Event::PlaylistMoved { playlist_id },
                Err(e) => Event::PlaylistMoveFailed {
                    playlist_id,
                    error: format!("{e:#}"),
                },
            };
            Self::emit(&tx, &ctx, event);
        });
    }

    // ------------------------------------------------------------------------------------------
    // Sign-in
    // ------------------------------------------------------------------------------------------

    /// Confirm a stored session at startup, so the UI never asserts a sign-in it has not checked.
    pub fn verify_session(&self) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let event = match api.verify_session().await {
                Ok(Some(account)) => Event::AuthChanged(AuthState::SignedIn { account }),
                // YouTube answered and does not know us: the session is genuinely dead.
                Ok(None) => {
                    // Not deleted: a rotated credential whose refresh failed looks identical to a
                    // dead one, and the next run may well recover it.
                    api.forget_session().await;
                    Self::emit(&tx, &ctx, Event::AuthChanged(AuthState::SignedOut));
                    Event::SessionExpired
                }
                // We could not ask. Keep the session — being offline is not being signed out.
                Err(e) => {
                    tracing::warn!(error = %format!("{e:#}"), "could not check the saved session");
                    Event::AuthChanged(AuthState::Failed(format!(
                        "could not check your saved session: {e:#}"
                    )))
                }
            };
            Self::emit(&tx, &ctx, event);
        });
    }

    /// Sign in by importing cookies from a browser you are already signed into.
    ///
    /// The path that actually works: a cookie copied from the DevTools console cannot include the
    /// HttpOnly session cookies, so it authenticates nothing.
    pub fn sign_in_from_browser(&self, browser: String) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let event = match api.sign_in_from_browser(&browser).await {
                Ok(account) => {
                    Self::forget_legacy_token();
                    Event::AuthChanged(AuthState::SignedIn { account })
                }
                Err(e) => Event::SignInFailed {
                    error: format!("{e:#}"),
                },
            };
            Self::emit(&tx, &ctx, event);
        });
    }

    /// Sign in with a `Cookie` header pasted from a browser's developer tools.
    ///
    /// No source is stored with it: there is nowhere to renew a pasted session from, so when it
    /// expires the user is told and pastes again.
    pub fn sign_in_with_cookie(&self, raw: String) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let event = match api.install_cookie(raw, None).await {
                Ok(account) => {
                    Self::forget_legacy_token();
                    Event::AuthChanged(AuthState::SignedIn { account })
                }
                Err(e) => Event::SignInFailed {
                    error: format!("{e:#}"),
                },
            };
            Self::emit(&tx, &ctx, event);
        });
    }

    /// Sign in through the app's own sign-in window (Windows' WebView2, Linux's WebKitGTK).
    ///
    /// The path for a machine whose only browser is a modern Chromium, and on Linux simply the
    /// one that needs no browser at all: the window owns the session it creates.
    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
    pub fn sign_in_from_window(&self) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let event = match api.sign_in_from_window().await {
                Ok(account) => {
                    Self::forget_legacy_token();
                    Event::AuthChanged(AuthState::SignedIn { account })
                }
                Err(e) => {
                    tracing::warn!(error = %format!("{e:#}"), "the sign-in window failed");
                    Event::SignInFailed {
                        error: format!("{e:#}"),
                    }
                }
            };
            Self::emit(&tx, &ctx, event);
        });
    }

    /// Only one credential at a time: signing in with a cookie drops any OAuth token.
    fn forget_legacy_token() {
        let _ = auth::delete_oauth();
    }

    /// Forget the cookie and the signed-in session.
    pub fn sign_out(&self) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let state = match api.sign_out().await {
                Ok(()) => AuthState::SignedOut,
                Err(e) => AuthState::Failed(format!("Could not remove the saved session: {e:#}")),
            };
            Self::emit(&tx, &ctx, Event::AuthChanged(state));
        });
    }

    /// Resolve a track to a stream URL and start playing it.
    /// Browse as a different channel, then reload what depended on the old one.
    pub fn switch_account(&self, page_id: Option<String>) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let event = match api.switch_account(page_id).await {
                Ok(()) => match api.verify_session().await {
                    Ok(Some(account)) => Event::AuthChanged(AuthState::SignedIn { account }),
                    Ok(None) => Event::AuthChanged(AuthState::SignedOut),
                    Err(e) => Event::AuthChanged(AuthState::Failed(format!("{e:#}"))),
                },
                Err(e) => Event::AuthChanged(AuthState::Failed(format!("{e:#}"))),
            };
            Self::emit(&tx, &ctx, event);
        });
    }

    /// The channels this account can browse as.
    pub fn fetch_accounts(&self, epoch: u64) {
        let (api, tx, ctx) = (Arc::clone(&self.api), self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            match api.accounts().await {
                Ok(accounts) => {
                    Self::emit(&tx, &ctx, Event::AccountsLoaded { accounts, epoch })
                }
                // Not an error the user can act on — the chip falls back to an initial — but a
                // silent swallow is how a chip with no picture looks exactly like a chip whose
                // picture has not arrived yet.
                Err(e) => {
                    tracing::warn!(error = %format!("{e:#}"), "could not list the account's channels")
                }
            }
        });
    }

    /// Ask `yt-dlp` for a different format from now on, and drop cached URLs resolved under the
    /// old one so the change takes effect on the next track rather than eventually.
    pub fn set_audio_quality(&self, format: &'static str) {
        self.resolver.inner().set_format(format);
        self.resolver.clear();
    }

    /// Returns the generation this attempt was started under — see `App::play_generation`'s own
    /// doc comment for why the caller needs it. `upcoming_spotify` is what a Spotify track is
    /// followed by.
    pub fn play(
        &self,
        track: Track,
        handle: crate::player::PlaybackHandle,
        volume: f64,
        normalise: bool,
        start_at: Option<f64>,
        upcoming_spotify: Vec<String>,
    ) -> u64 {
        let (mpv, filters) = match handle {
            crate::player::PlaybackHandle::Spotify(handle) => {
                return self.play_spotify(track, handle, volume, start_at, upcoming_spotify);
            }
            crate::player::PlaybackHandle::Mpv(mpv, filters) => (mpv, filters),
        };
        let downloads = Arc::clone(&self.downloads);
        let audio_prefetch = self
            .audio_prefetch
            .lock()
            .unwrap()
            .as_ref()
            .filter(|prefetch| track.wide && prefetch.video_id == track.video_id)
            .cloned();
        let (resolver, api, tx, ctx) = (
            Arc::clone(&self.resolver),
            Arc::clone(&self.api),
            self.tx.clone(),
            self.ctx.clone(),
        );
        // A new play supersedes any scrobble task still running for the old track, and — via the
        // `generation` stamped on every event below — any `Resolving`/`Playing`/`PlaybackFailed`
        // reply still in flight for a previous, now-superseded `play`/`play_video` call.
        let generation = self.cancel_play();
        let scrobble = Scrobble {
            api: Arc::clone(&self.api),
            http: self.tracking_http.clone(),
            generation: Arc::clone(&self.scrobble_generation),
        };
        Self::emit(
            &self.tx,
            &self.ctx,
            Event::Resolving(track.clone(), generation),
        );
        let proxy = self.proxy.clone();

        self.rt.spawn(async move {
            // A downloaded track plays from disk without the resolver — offline, and without the
            // yt-dlp latency. Unlike a local file it is still a real YouTube play, so it goes
            // through the same scrobble tail below.
            // `is_file`: an index entry whose file was moved or deleted must fall through to the
            // resolver, not hand mpv a path that cannot open.
            let downloaded = downloads
                .lock()
                .ok()
                .and_then(|guard| guard.get(&track.video_id).cloned())
                .filter(|path| path.is_file());
            if scrobble.generation.load(Ordering::SeqCst) != generation {
                return;
            }
            if let Some(path) = downloaded {
                let event = match filters.load(
                    &mpv,
                    &path.to_string_lossy(),
                    volume,
                    None,
                    normalise,
                    start_at,
                ) {
                    Ok(()) => Event::Playing(track, generation),
                    Err(e) => Event::PlaybackFailed {
                        track,
                        error: format!("{e:#}"),
                        generation,
                    },
                };
                if let Event::Playing(ref track, _) = event {
                    scrobble.maybe_start(track.clone(), Arc::clone(&mpv), generation);
                }
                Self::emit(&tx, &ctx, event);
                return;
            }
            // A local file bypasses the resolver entirely — mpv's `loadfile` takes a plain
            // filesystem path exactly as it takes a URL, and there is nothing to scrobble
            // (YouTube's watch-history endpoint has no idea what this path is).
            if let Some(path) = track.local_path.clone() {
                let event = match filters.load(
                    &mpv,
                    &path.to_string_lossy(),
                    volume,
                    None,
                    normalise,
                    start_at,
                ) {
                    Ok(()) => Event::Playing(track, generation),
                    Err(e) => Event::PlaybackFailed {
                        track,
                        error: format!("{e:#}"),
                        generation,
                    },
                };
                Self::emit(&tx, &ctx, event);
                return;
            }
            // A single/album track can hand back a music-video id with no audio-only
            // alternative at all — that's just what YouTube's own album metadata carries for
            // it, and there's nothing to substitute. But when an audio match does exist, it's
            // what you actually meant by pressing play on an album track, so look for one and
            // resolve/scrobble it instead. `track` itself (row, title, thumbnail, album link)
            // stays exactly the album track throughout; only the id handed to the resolver
            // changes.
            let id = if let Some(prefetch) = audio_prefetch {
                prefetch.resolve_id(audio_alternative(&api, &track)).await
            } else if track.wide {
                VideoId::new(
                    audio_alternative(&api, &track)
                        .await
                        .ok()
                        .flatten()
                        .unwrap_or_else(|| track.video_id.clone()),
                )
            } else {
                VideoId::new(&track.video_id)
            };
            let id = match id {
                Ok(id) => id,
                Err(e) => {
                    Self::emit(
                        &tx,
                        &ctx,
                        Event::PlaybackFailed {
                            track,
                            error: format!("{e:#}"),
                            generation,
                        },
                    );
                    return;
                }
            };

            let event = match resolver.resolve(&id).await {
                Ok(stream) => {
                    if scrobble.generation.load(Ordering::SeqCst) != generation {
                        return;
                    }
                    let url = playable_url(proxy.as_deref(), &id, &stream);
                    match filters.load(
                        &mpv,
                        url.as_str(),
                        volume,
                        stream.loudness_db,
                        normalise,
                        start_at,
                    ) {
                        Ok(()) => Event::Playing(track, generation),
                        Err(e) => Event::PlaybackFailed {
                            track,
                            error: format!("{e:#}"),
                            generation,
                        },
                    }
                }
                Err(e) => {
                    warn!(video_id = %track.video_id, error = %format!("{e:#}"), "resolve failed");
                    Event::PlaybackFailed {
                        track,
                        error: format!("{e:#}"),
                        generation,
                    }
                }
            };
            if let Event::Playing(ref track, _) = event {
                scrobble.maybe_start(track.clone(), Arc::clone(&mpv), generation);
            }
            Self::emit(&tx, &ctx, event);
        });
        generation
    }

    fn play_spotify(
        &self,
        track: Track,
        handle: crate::spotify_drm::Handle,
        volume: f64,
        start_at: Option<f64>,
        upcoming: Vec<String>,
    ) -> u64 {
        let generation = self.cancel_play();
        let (tx, ctx, current) = (
            self.tx.clone(),
            self.ctx.clone(),
            Arc::clone(&self.scrobble_generation),
        );
        Self::emit(&tx, &ctx, Event::Resolving(track.clone(), generation));
        self.rt.spawn(async move {
            let superseded = async {
                while current.load(Ordering::SeqCst) == generation {
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
            };
            let result = tokio::select! {
                result = crate::spotify::play(&track.video_id, handle.clone(), volume, start_at, &upcoming) => result,
                _ = superseded => { handle.stop(); return; }
            };
            if current.load(Ordering::SeqCst) != generation {
                handle.stop();
                return;
            }
            let event = match result {
                Ok(()) => Event::Playing(track, generation),
                Err(error) => Event::PlaybackFailed { track, error: error.to_string(), generation },
            };
            Self::emit(&tx, &ctx, event);
        });
        generation
    }

    /// Play a music video. Unlike `play`, mpv fetches the video itself through its yt-dlp hook —
    /// the resolver only returns audio-only streams. `track` is `wide`, so its id is the video's.
    ///
    /// Shares `play`'s generation counter — it races the exact same "what should mpv have loaded
    /// last" question `Event::Playing`'s staleness guard exists for (the video toggle can fire a
    /// `play_video` right as a new track's own `play` is still resolving).
    pub fn play_video(
        &self,
        track: Track,
        mpv: Arc<Mpv>,
        volume: f64,
        start_at: Option<f64>,
        paused: bool,
    ) -> u64 {
        let generation = self.cancel_play();
        if track.is_spotify() {
            Self::emit(
                &self.tx,
                &self.ctx,
                Event::PlaybackFailed {
                    track,
                    error: "Spotify video playback is unavailable".to_owned(),
                    generation,
                },
            );
            return generation;
        }
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        let resolver = Arc::clone(&self.video_resolver);
        let scrobble = Scrobble {
            api: Arc::clone(&self.api),
            http: self.tracking_http.clone(),
            generation: Arc::clone(&self.scrobble_generation),
        };
        // The video path spends seconds inside yt-dlp before a frame exists; `Resolving` is
        // what tells the bar (and the video view's placeholder) to say so instead of looking
        // stuck on the previous track.
        Self::emit(&tx, &ctx, Event::Resolving(track.clone(), generation));
        self.rt.spawn(async move {
            // The cached direct URLs first — prefetched for the next track, or resolved earlier
            // in the session. mpv's yt-dlp hook stays the fallback: it re-extracts on every
            // load, which is exactly the seconds this path exists to avoid.
            let direct = match VideoId::new(track.video_id.clone()) {
                Ok(id) => resolver.resolve_video(&id).await,
                Err(e) => Err(e),
            };
            if scrobble.generation.load(Ordering::SeqCst) != generation {
                return;
            }
            let load = match &direct {
                Ok(stream) => player::load_video(
                    &mpv,
                    stream.video.as_str(),
                    stream.audio.as_ref().map(|a| a.as_str()),
                    volume,
                    start_at,
                    paused,
                ),
                Err(e) => {
                    warn!(
                        video_id = %track.video_id,
                        error = %format!("{e:#}"),
                        "video resolve failed; falling back to mpv's yt-dlp hook"
                    );
                    player::load_video(
                        &mpv,
                        &format!("https://www.youtube.com/watch?v={}", track.video_id),
                        None,
                        volume,
                        start_at,
                        paused,
                    )
                }
            };
            let event = match load {
                Ok(()) => Event::Playing(track, generation),
                Err(e) => Event::PlaybackFailed {
                    track,
                    error: format!("{e:#}"),
                    generation,
                },
            };
            if matches!(event, Event::Playing(..)) {
                let tracks = direct.map(|stream| stream.captions).unwrap_or_default();
                Self::emit(&tx, &ctx, Event::VideoCaptions { generation, tracks });
            }
            // A music video is a real YouTube play like any other; the tracker reads mpv's own
            // position, which is the same handle the video runs on.
            if let Event::Playing(ref track, _) = event {
                scrobble.maybe_start(track.clone(), Arc::clone(&mpv), generation);
            }
            Self::emit(&tx, &ctx, event);
        });
        generation
    }

    /// Fetch only the selected captions off-thread. The UI checks the play and selection
    /// generations before attaching this local file, so a late response cannot affect Next.
    pub fn load_caption(&self, url: url::Url, generation: u64, request: u64) {
        let http = self.http.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        self.rt.spawn(async move {
            let result = async {
                use std::io::Write;
                let mut response = http
                    .get(url)
                    .timeout(std::time::Duration::from_secs(20))
                    .send()
                    .await?
                    .error_for_status()?;
                let mut file = tempfile::Builder::new().suffix(".vtt").tempfile()?;
                let mut size = 0;
                while let Some(bytes) = response.chunk().await? {
                    size += bytes.len();
                    anyhow::ensure!(size <= 4 * 1024 * 1024, "caption file is too large");
                    file.write_all(&bytes)?;
                }
                anyhow::ensure!(size > 0, "caption file is empty");
                file.flush()?;
                anyhow::Ok(file)
            }
            .await
            .map_err(|e| format!("{e:#}"));
            Self::emit(
                &tx,
                &ctx,
                Event::CaptionLoaded {
                    generation,
                    request,
                    result,
                },
            );
        });
    }

    /// Warm the video resolver's cache for a track the queue is about to reach, so Next in the
    /// video view starts on the cached URLs instead of paying yt-dlp at that moment.
    pub fn prefetch_video(&self, track: Track) {
        if track.is_spotify() {
            return;
        }
        let resolver = Arc::clone(&self.video_resolver);
        self.rt.spawn(async move {
            if let Ok(id) = VideoId::new(track.video_id) {
                let _ = resolver.resolve_video(&id).await;
            }
        });
    }

    /// Resolve a track without playing it, so the URL is cached before it is needed.
    ///
    /// With yt-dlp at ~2-3s per resolve this is what makes the *next* track start instantly, and
    /// it is a prerequisite for gapless: mpv needs the next URL before the current track ends.
    pub fn prefetch(&self, track: Track) {
        if track.is_spotify() || track.local_path.is_some() {
            return;
        }
        // On disk already: there is nothing to resolve, and with no yt-dlp that futile call is
        // the only thing it would log.
        if self
            .downloads
            .lock()
            .ok()
            .is_some_and(|guard| guard.contains_key(&track.video_id))
        {
            return;
        }
        let audio_prefetch = if track.wide {
            let mut slot = self.audio_prefetch.lock().unwrap();
            if slot
                .as_ref()
                .is_some_and(|prefetch| prefetch.video_id == track.video_id)
            {
                return;
            }
            let prefetch = Arc::new(AudioPrefetch {
                video_id: track.video_id.clone(),
                alternative: tokio::sync::OnceCell::new(),
            });
            *slot = Some(Arc::clone(&prefetch));
            Some(prefetch)
        } else {
            None
        };
        let api = Arc::clone(&self.api);
        let resolver = Arc::clone(&self.resolver);
        let proxy = self.proxy.clone();
        self.rt.spawn(async move {
            let id = if let Some(prefetch) = audio_prefetch {
                prefetch.resolve_id(audio_alternative(&api, &track)).await
            } else {
                VideoId::new(track.video_id)
            };
            let Ok(id) = id else {
                return;
            };
            // Resolved, and for a ranged stream its first 256 KiB fetched too, so the switch
            // starts from memory over a connection that is already open.
            if let Ok(stream) = resolver.resolve(&id).await
                && stream.needs_ranged
                && let Some(proxy) = proxy
                && playable_url(Some(&proxy), &id, &stream) != stream.url
            {
                proxy.warm(&id).await;
            }
        });
    }

    // -- scrobble ----------------------------------------------------------------------------
    //
    // Fetching bytes from a stream URL is invisible to YouTube's accounting: what counts a play
    // on your account is beaconing the `player` response's tracking URLs. The playback URL fires
    // once per play (that GET writes the history item); the watchtime base gets the position
    // every ten seconds while the track runs, plus one last segment when it plays out.
    //
    // Everything is fire-and-forget off the UI thread, and every failure only logs: a refused
    // beacon must never disturb audio. Anonymous plays never get here — `playback_tracking`
    // is `None` with no session — and the settings toggle is read per track, so flipping it
    // takes effect on the next song, not mid-song.

    /// Fetch lyrics for `track`: LRCLIB's synced text first, InnerTube's plain text as fallback.
    pub fn fetch_lyrics(&self, track: Track) {
        let (tx, ctx, http, api) = (
            self.tx.clone(),
            self.ctx.clone(),
            self.http.clone(),
            Arc::clone(&self.api),
        );
        self.rt.spawn(async move {
            let video_id = track.video_id.clone();
            let lyrics = match lrclib(&http, &track).await {
                Some(lyrics) => Some(lyrics),
                None if track.is_spotify() => None,
                None => api.lyrics(&track.video_id).await.unwrap_or(None),
            };
            let event = match lyrics {
                Some(lyrics) => Event::LyricsLoaded { video_id, lyrics },
                None => Event::LyricsFailed {
                    video_id,
                    error: "No lyrics found".to_owned(),
                },
            };
            Self::emit(&tx, &ctx, event);
        });
    }

    /// Fetch and decode a cover.
    ///
    /// `key` is the original URL, which is what the UI looks up; `url` is the size-rewritten one
    /// we actually request. Decoding and the dominant-colour pass both happen here, off the UI
    /// thread — only the texture upload has to happen on it.
    pub fn fetch_image(&self, key: Arc<str>, url: String, px: u32, wide: bool) {
        let (tx, ctx, http) = (self.tx.clone(), self.ctx.clone(), self.http.clone());
        self.rt.spawn(async move {
            let alternate = moosik_spotify::sized_artwork_url(&key, px);
            let loaded = if let Some(alternate) = alternate {
                match fetch_cover(&http, &alternate, px).await {
                    Ok(cover) => Ok(cover),
                    Err(_) => fetch_cover(&http, &url, px).await,
                }
            } else {
                fetch_cover(&http, &url, px).await
            };
            let event = match loaded {
                Ok((image, dominant)) => Event::ImageReady(Box::new(images::Loaded {
                    url: key,
                    px,
                    wide,
                    image,
                    dominant,
                })),
                Err(e) => {
                    debug!(%url, error = %e, "cover load failed");
                    Event::ImageFailed(key, px, wide)
                }
            };
            Self::emit(&tx, &ctx, event);
        });
    }

    /// Take everything that finished since the last frame. Never blocks.
    pub fn drain(&self) -> Vec<Event> {
        self.rx.try_iter().collect()
    }
}

// ---------------------------------------------------------------------------------------------
// Scrobble: reporting plays to the signed-in account's watch history.
// ---------------------------------------------------------------------------------------------

/// One watchtime ping per ten seconds, matching the web client's early cadence. Songs are
/// short; a sparser tail would leave most of a track unattributed.
const SCROBBLE_TICK_SECS: u64 = 10;
/// Twenty minutes of ticks. Past any song, so a stuck task dies instead of beaconing forever.
const SCROBBLE_MAX_TICKS: u32 = 120;

/// What one track's tracker carries. Cloned per play; the generation it was born with is
/// checked every tick against the live one.
#[derive(Clone)]
struct Scrobble {
    api: Arc<Api>,
    http: reqwest::Client,
    generation: Arc<AtomicU64>,
}

impl Scrobble {
    /// Fire-and-forget per play. Reads the toggle here so flipping it takes effect on the
    /// next track; the anonymous gate lives one layer down, in `playback_tracking`.
    fn maybe_start(&self, track: Track, mpv: Arc<Mpv>, generation: u64) {
        if track.is_spotify() {
            return;
        }
        if !crate::settings::load().scrobble {
            return;
        }
        let scrobble = self.clone();
        tokio::spawn(async move { scrobble.run(track, mpv, generation).await });
    }

    async fn run(&self, track: Track, mpv: Arc<Mpv>, generation: u64) {
        let current = || self.generation.load(Ordering::SeqCst);
        let tracking = match self.api.playback_tracking(&track.video_id).await {
            Ok(tracking) => tracking,
            Err(e) => {
                debug!(video_id = %track.video_id, error = %format!("{e:#}"),
                    "player lookup for the scrobble failed");
                None
            }
        };
        let Some(tracking) = tracking else { return };
        match self.api.report_playback(&tracking.playback_url).await {
            Ok(()) => info!(video_id = %track.video_id, title = %track.title, "play reported"),
            Err(e) => debug!(video_id = %track.video_id, error = %format!("{e:#}"),
                "playback beacon refused"),
        }
        // The playback beacon rides the InnerTube client; the watchtime pings are plain GETs,
        // so they carry the cookie themselves. An OAuth session has no cookie to carry, and
        // keeps the playback beacon only.
        let Some(cookie) = self.api.session_cookie().await else {
            debug!("no cookie for the watchtime pings; playback beacon only");
            return;
        };
        let cpn = scrobble_nonce();
        let started = std::time::Instant::now();
        let mut seg_start = 0.0;
        for _ in 0..SCROBBLE_MAX_TICKS {
            tokio::time::sleep(std::time::Duration::from_secs(SCROBBLE_TICK_SECS)).await;
            if current() != generation {
                // Superseded — the new track's tracker owns mpv now. No final ping: mpv may
                // already be reading the next file, and its position must never be reported
                // against this video id.
                return;
            }
            let pos: f64 = mpv.get_property("time-pos").unwrap_or(seg_start);
            let dur: f64 = mpv.get_property("duration").unwrap_or(0.0);
            // A seek back starts a fresh segment; clamping would invent watched seconds.
            let (st, et) = if pos >= seg_start {
                (seg_start, pos)
            } else {
                (pos, pos)
            };
            let paused: bool = mpv.get_property("pause").unwrap_or(false);
            let tick = Tick {
                rt: started.elapsed().as_secs_f64(),
                st,
                et,
                paused,
                volume: mpv_volume(&mpv),
                len: dur,
            };
            send_watchtime(&self.http, &cookie, &tracking.watchtime_base, &cpn, &tick).await;
            seg_start = pos;
            if dur > 0.0 && pos >= dur - 2.0 {
                // Played out — mpv advances next, whose tracker takes over.
                return;
            }
        }
    }
}

/// mpv's volume property, which is what the site reports. Falls back to silence rather than
/// failing the ping: the position is the point, not the level.
fn mpv_volume(mpv: &Mpv) -> f64 {
    mpv.get_property("volume").unwrap_or(0.0)
}

/// One tick's playback progress, for the watchtime beacon: wall seconds since the track
/// started, the watched segment this tick covers (its end is the position), and the player
/// state the server attributes it with.
struct Tick {
    rt: f64,
    st: f64,
    et: f64,
    paused: bool,
    volume: f64,
    /// Duration, 0.0 when mpv does not know it yet.
    len: f64,
}

async fn send_watchtime(http: &reqwest::Client, cookie: &str, base: &str, cpn: &str, tick: &Tick) {
    let Ok(base) = crate::trusted_requests::tracking_url(base) else {
        warn!("blocked an untrusted playback reporting URL");
        return;
    };
    let url = watchtime_url(base.as_str(), cpn, tick);
    match http
        .get(&url)
        .header(reqwest::header::COOKIE, cookie.to_owned())
        .send()
        .await
    {
        Ok(response) => debug!(status = %response.status(), "watchtime ping"),
        Err(_) => debug!("watchtime ping failed"),
    }
}

/// This tick's progress appended to a `videostatsWatchtimeUrl` base. What YouTube baked in —
/// session, client, video — is left alone; the per-tick fields are always ours. `cpn` is added
/// once: a base that already carries one keeps it.
fn watchtime_url(base: &str, cpn: &str, tick: &Tick) -> String {
    let sep = if base.contains('?') { '&' } else { '?' };
    let state = if tick.paused { "paused" } else { "playing" };
    let mut url = format!(
        "{base}{sep}rt={:.3}&st={:.3}&et={:.3}&cmt={:.3}\
         &state={state}&volume={:.0}&len={:.3}",
        tick.rt, tick.st, tick.et, tick.et, tick.volume, tick.len
    );
    if !base.contains("cpn=") {
        url.push_str("&cpn=");
        url.push_str(cpn);
    }
    url
}

/// A `cpn`: 16 hex chars from time, pid and a counter. The server treats it as an opaque
/// session nonce — uniqueness per play is what matters, not the alphabet.
fn scrobble_nonce() -> String {
    static N: AtomicU64 = AtomicU64::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() ^ u64::from(d.subsec_nanos()))
        .unwrap_or(0x9e3779b9);
    let pid = u64::from(std::process::id());
    format!(
        "{:016x}",
        t.wrapping_mul(0x9e3779b97f4a7c15)
            .wrapping_add(n)
            .wrapping_add(pid.rotate_left(32))
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn replacing_a_library_songs_request_cancels_its_pending_page() {
        use tokio::sync::oneshot;

        let runtime = tokio::runtime::Handle::current();
        let mut request = LibrarySongsRequest::default();
        let (started, first_page) = oneshot::channel();
        let (mut release_page, pending_page) = oneshot::channel::<()>();
        request.spawn(&runtime, async move {
            started.send(()).unwrap();
            let _ = pending_page.await;
        });
        first_page.await.unwrap();

        let (finished, replacement) = oneshot::channel();
        request.spawn(&runtime, async move {
            finished.send(()).unwrap();
        });
        tokio::time::timeout(std::time::Duration::from_secs(1), release_page.closed())
            .await
            .expect("superseded request should drop its pending page");
        replacement.await.unwrap();
    }

    #[tokio::test]
    async fn prefetch_and_play_share_the_audio_alternative_lookup() {
        let prefetch = AudioPrefetch {
            video_id: "original001".into(),
            alternative: tokio::sync::OnceCell::new(),
        };
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let lookup = || async {
            calls.fetch_add(1, Ordering::Relaxed);
            tokio::task::yield_now().await;
            Ok(Some("alternate01".into()))
        };
        let (warm, play) =
            tokio::join!(prefetch.resolve_id(lookup()), prefetch.resolve_id(lookup()));
        assert_eq!(warm.unwrap().as_str(), "alternate01");
        assert_eq!(play.unwrap().as_str(), "alternate01");
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn a_failed_prefetch_does_not_hold_the_fallback_for_playback() {
        let prefetch = AudioPrefetch {
            video_id: "original001".into(),
            alternative: tokio::sync::OnceCell::new(),
        };
        let warm = prefetch
            .resolve_id(async { Err(anyhow::anyhow!("temporary error")) })
            .await;
        assert_eq!(warm.unwrap().as_str(), "original001");
        let play = prefetch
            .resolve_id(async { Ok(Some("alternate01".into())) })
            .await;
        assert_eq!(play.unwrap().as_str(), "alternate01");
    }

    #[test]
    fn search_provider_changes_track_membership_without_reordering_invalidations() {
        let mut sources = SearchProviders::default();
        assert_eq!(sources.allowed, [Provider::YouTubeMusic]);
        assert!(!sources.replace(vec![Provider::YouTubeMusic, Provider::YouTubeMusic]));
        assert_eq!(sources.revision, 0);
        let captured = sources.allowed.clone();
        assert!(sources.replace(vec![Provider::Spotify]));
        assert_eq!(sources.allowed, [Provider::Spotify]);
        assert_eq!(sources.revision, 1);
        assert_eq!(captured, [Provider::YouTubeMusic]);
        assert!(sources.replace(vec![
            Provider::Local,
            Provider::Spotify,
            Provider::YouTubeMusic
        ]));
        assert!(!sources.replace(vec![
            Provider::Spotify,
            Provider::YouTubeMusic,
            Provider::Local,
            Provider::Spotify
        ]));
        assert_eq!(sources.allowed, Provider::ALL);
        assert_eq!(sources.revision, 2);
    }

    #[test]
    fn all_search_uses_only_available_sources_and_supported_scopes() {
        assert_eq!(
            search_candidates(&[Provider::Spotify], None, SearchScope::All, true).unwrap(),
            [Provider::Spotify]
        );
        assert_eq!(
            search_candidates(&[Provider::Local], None, SearchScope::Songs, false).unwrap(),
            [Provider::Local]
        );
        assert_eq!(
            search_candidates(&[Provider::YouTubeMusic], None, SearchScope::All, true).unwrap(),
            [Provider::YouTubeMusic]
        );
        assert!(
            search_candidates(
                &[Provider::Spotify, Provider::Local],
                None,
                SearchScope::Videos,
                true
            )
            .unwrap()
            .is_empty()
        );
        assert!(
            search_candidates(&[], None, SearchScope::All, true)
                .unwrap()
                .is_empty()
        );
        let error = search_candidates(
            &[Provider::Spotify],
            Some(Provider::YouTubeMusic),
            SearchScope::All,
            true,
        )
        .unwrap_err();
        assert!(error.to_string().contains("YouTube Music is not available"));
    }

    fn search_rows(ids: &[&str]) -> SearchResults {
        SearchResults {
            items: ids
                .iter()
                .map(|id| {
                    Entry::Song(
                        crate::listening::Metadata {
                            id: (*id).to_owned(),
                            title: "Same song".to_owned(),
                            ..Default::default()
                        }
                        .to_track(),
                    )
                })
                .collect(),
            no_results: ids.is_empty(),
            ..Default::default()
        }
    }

    #[test]
    fn all_search_interleaves_sources_without_dropping_matching_songs() {
        let (results, warnings) = merge_search_results(vec![
            (
                Provider::YouTubeMusic,
                Ok(search_rows(&["yt-1", "yt-2", "yt-3"])),
            ),
            (
                Provider::Spotify,
                Ok(search_rows(&["spotify:track:3TO7bbrUKrOSPGRTB5MeCz"])),
            ),
            (Provider::Local, Ok(search_rows(&["local-1", "local-2"]))),
        ])
        .unwrap();
        let ids: Vec<_> = results
            .items
            .iter()
            .filter_map(Entry::track)
            .map(|track| track.video_id.as_str())
            .collect();
        assert_eq!(
            ids,
            [
                "yt-1",
                "spotify:track:3TO7bbrUKrOSPGRTB5MeCz",
                "local-1",
                "yt-2",
                "local-2",
                "yt-3"
            ]
        );
        assert!(warnings.is_empty());
        assert!(!results.no_results);
    }

    #[test]
    fn partial_search_keeps_healthy_rows_and_names_failed_sources() {
        let (results, warnings) = merge_search_results(vec![
            (
                Provider::YouTubeMusic,
                Err(anyhow::anyhow!("network unavailable")),
            ),
            (
                Provider::Spotify,
                Ok(search_rows(&["spotify:track:3TO7bbrUKrOSPGRTB5MeCz"])),
            ),
        ])
        .unwrap();
        assert_eq!(results.items.len(), 1);
        assert_eq!(warnings, ["YouTube Music: network unavailable"]);
        let (empty, warnings) = merge_search_results(vec![
            (
                Provider::YouTubeMusic,
                Err(anyhow::anyhow!("network unavailable")),
            ),
            (Provider::Local, Ok(search_rows(&[]))),
        ])
        .unwrap();
        assert!(empty.items.is_empty());
        assert!(!empty.no_results);
        assert_eq!(warnings.len(), 1);
        assert!(
            merge_search_results(vec![(
                Provider::Spotify,
                Err(anyhow::anyhow!("signed out"))
            )])
            .is_err()
        );
    }

    /// yt-dlp's progress lines, and only those, read as a percentage.
    #[test]
    fn download_progress_lines_parse() {
        assert_eq!(
            parse_progress("[download]  42.3% of 3.20MiB at 1.00MiB/s"),
            Some(42.3)
        );
        assert_eq!(
            parse_progress("[download] 100% of 3.20MiB in 00:03"),
            Some(100.0)
        );
        assert_eq!(parse_progress("[download] Destination: /x/y.webm"), None);
        assert_eq!(
            parse_progress("/home/user/Music/moosik/Creep [id].webm"),
            None
        );
    }

    /// LRC stamps: two-digit fractions are hundredths, three are milliseconds, and a malformed
    /// stamp is skipped rather than dropping the whole lyric set.
    #[test]
    fn lrc_times_parse_in_both_fraction_widths() {
        assert_eq!(lrc_time_ms("00:12.34"), Some(12_340));
        assert_eq!(lrc_time_ms("01:02.345"), Some(62_345));
        assert_eq!(lrc_time_ms("02:00"), Some(120_000));
        assert_eq!(lrc_time_ms("not a stamp"), None);
    }

    #[test]
    fn lrc_lines_are_sorted_and_timed() {
        let lines = parse_lrc("[00:20.00] second\nnoise\n[00:10.50] first\n");
        assert_eq!(lines.len(), 2, "the header-less line is skipped");
        assert_eq!(lines[0].text, "first");
        assert_eq!(lines[0].at_ms, 10_500);
        assert_eq!(lines[1].text, "second");
    }

    /// The tick fields land on the base, the session the base carries is untouched, and a base
    /// without a query still gets one.
    #[test]
    fn watchtime_url_appends_the_tick() {
        let url = watchtime_url(
            "https://www.youtube.com/api/stats/watchtime?ns=yt&docid=abc",
            "deadbeefdeadbeef",
            &Tick {
                rt: 20.0,
                st: 10.0,
                et: 19.5,
                paused: false,
                volume: 70.0,
                len: 213.0,
            },
        );
        assert!(
            url.starts_with(
                "https://www.youtube.com/api/stats/watchtime?ns=yt&docid=abc&rt=20.000"
            )
        );
        for piece in [
            "st=10.000",
            "et=19.500",
            "cmt=19.500",
            "state=playing",
            "volume=70",
            "len=213.000",
            "cpn=deadbeefdeadbeef",
        ] {
            assert!(url.contains(piece), "missing {piece} in {url}");
        }
    }

    /// A base that already carries a nonce keeps it — two `cpn` keys would leave which one
    /// counts up to server whim.
    #[test]
    fn watchtime_url_keeps_an_existing_cpn() {
        let url = watchtime_url(
            "https://example.com/watchtime?cpn=aaaabbbbccccdddd",
            "eeeeffffgggghhhh",
            &Tick {
                rt: 1.0,
                st: 0.0,
                et: 1.0,
                paused: true,
                volume: 0.0,
                len: 10.0,
            },
        );
        assert_eq!(url.matches("cpn=").count(), 1);
        assert!(url.contains("cpn=aaaabbbbccccdddd"));
        assert!(url.contains("state=paused"));
    }

    /// Fresh, 16 hex chars, every call — a reused nonce would merge two plays into one session.
    #[test]
    fn scrobble_nonces_are_unique_hex() {
        let a = scrobble_nonce();
        let b = scrobble_nonce();
        assert_eq!(a.len(), 16);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }
}

#[cfg(test)]
mod folder_tests {
    use super::collect_folder_pages;
    use crate::model::Paged;

    #[tokio::test]
    async fn unavailable_playlists_and_pages_preserve_every_successful_track() {
        let lists = ["deleted", "partial", "good"]
            .map(|s| (s.to_owned(), s.to_owned()))
            .to_vec();
        let mut tracks = vec!["private"];
        let incomplete = collect_folder_pages(
            lists,
            &mut tracks,
            |id: String| async move {
                match id.as_str() {
                    "partial" => Ok(Paged::new(vec!["first page"], Some("broken".into()))),
                    "good" => Ok(Paged::new(vec!["last playlist"], None)),
                    _ => anyhow::bail!("unavailable"),
                }
            },
            |_, _| async { anyhow::bail!("bad continuation") },
        )
        .await;
        assert_eq!(tracks, ["private", "first page", "last playlist"]);
        assert_eq!(incomplete, ["deleted", "partial"]);
    }
    #[tokio::test]
    async fn mixed_folder_continuations_keep_their_playlist_source() {
        let mut tracks = Vec::new();
        let incomplete = collect_folder_pages(
            vec![
                ("youtube-list".to_owned(), "YouTube".to_owned()),
                ("spotify:playlist:test".to_owned(), "Spotify".to_owned()),
            ],
            &mut tracks,
            |id| async move { Ok(Paged::new(vec![id], Some("next".to_owned()))) },
            |id, token| async move {
                assert_eq!(token, "next");
                Ok(Paged::new(vec![format!("{id}:continued")], None))
            },
        )
        .await;
        assert!(incomplete.is_empty());
        assert_eq!(
            tracks,
            [
                "youtube-list",
                "youtube-list:continued",
                "spotify:playlist:test",
                "spotify:playlist:test:continued"
            ]
        );
    }
}
