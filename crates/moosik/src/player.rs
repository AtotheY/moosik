//! Audio playback through libmpv.
//!
//! mpv runs the whole network and decode path: ranged chunked reads, reconnection, seeking inside
//! a remote stream, Opus decode and gapless transitions. We only hand it URLs and read back state.
//!
//! State is *polled* rather than delivered through mpv's event context. We already repaint a few
//! times a second while playing, so a handful of property reads on those frames is cheaper and far
//! simpler than running an event thread and a second channel. The same frames drain mpv's event
//! queue without waiting, for one thing only: its own error messages, which go to the log.

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use libmpv2::Mpv;

use crate::model::Track;

mod equalizer;

const MPV_REUSE_GRACE: Duration = Duration::from_secs(5);

/// A snapshot of what mpv is doing, read once per frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PlayerState {
    pub position: f64,
    pub duration: f64,
    pub paused: bool,
    /// True when mpv has nothing loaded — used to advance the queue.
    pub idle: bool,
}

#[derive(Clone)]
pub enum PlaybackHandle {
    Mpv(Arc<Mpv>, PlaybackFilters),
    Spotify(crate::spotify_drm::Handle),
}

#[derive(Clone, Default)]
pub struct PlaybackFilters(Arc<std::sync::Mutex<equalizer::Processing>>);

impl PlaybackFilters {
    pub(crate) fn state(&self) -> std::sync::MutexGuard<'_, equalizer::Processing> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn load(
        &self,
        mpv: &Mpv,
        url: &str,
        volume: f64,
        loudness_db: Option<f32>,
        normalise: bool,
        start_at: Option<f64>,
    ) -> Result<()> {
        self.state()
            .set_normalization(mpv, gain_db(normalise, loudness_db));
        load(mpv, url, volume, loudness_db, normalise, start_at)
    }
}

pub struct Player {
    /// Built on the first `handle()`, not at startup. An idle mpv context still maps libav*
    /// and runs its own playloop/demuxer/ao threads (~10–15 MB); a session that only browses
    /// never needs any of it. With no context, `state()` reports idle.
    mpv: Option<Arc<Mpv>>,
    mpv_idle_since: Option<Instant>,
    active: Option<PlaybackHandle>,
    pub(crate) equalizer: PlaybackFilters,
    reported_error: Option<String>,
    volume: f64,
    youtube_cache_enabled: bool,
    youtube_cache_limit_mb: u64,
    seek_serial: std::sync::atomic::AtomicU64,
    /// Set if the last libmpv init attempt failed. Surfaced exactly where an eager failure was —
    /// `App::player_error` and the sidebar's "audio unavailable" note — just at first play
    /// instead of at startup. Not latched: a later play tries again, so a transient failure
    /// (an OOM, a locale another library moved) does not kill playback for the whole session.
    init_error: Option<String>,
}

impl Default for Player {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Player {
    /// One line for the exit log: destroying the mpv core waits for its playloop, and a stream
    /// stuck on the network is the one thing that can make that wait long. If a quit drags and
    /// the log stops here, this is the drop to bound.
    fn drop(&mut self) {
        self.stop();
        tracing::info!("player: dropping");
    }
}

impl Player {
    pub fn new() -> Self {
        Self {
            mpv: None,
            mpv_idle_since: None,
            active: None,
            equalizer: Default::default(),
            reported_error: None,
            volume: 70.0,
            youtube_cache_enabled: true,
            youtube_cache_limit_mb: 32,
            seek_serial: std::sync::atomic::AtomicU64::new(0),
            init_error: None,
        }
    }

    fn init() -> Result<Mpv> {
        // GTK — which the tray brings up on its own thread (`tray.rs`) — calls
        // `setlocale(LC_ALL, "")` when it initialises, moving `LC_NUMERIC` off the "C" locale.
        // libmpv refuses to create a context unless it is "C": `mpv_create` returns NULL, mpv
        // prints "Non-C locale detected" to stderr, and playback can never start. The tray comes
        // up during startup, before any play, so this is the `setlocale(LC_NUMERIC, "C")` mpv
        // asks its embedders for, put back before the context is created.
        //
        // macOS makes the same call. mpv has the same requirement there, and the call is harmless
        // when the locale is already "C", so it is made unconditionally rather than depending on
        // which framework last touched the locale.
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        restore_c_locale();
        let mpv = Mpv::with_initializer(|init| {
            // Audio only: never spend bandwidth or decode time on video.
            init.set_property("vid", "no")?;
            init.set_property("audio-display", "no")?;
            // Gapless needs the next file appended before the current one ends.
            init.set_property("gapless-audio", "yes")?;
            // Let mpv buffer ahead. It reads in ranged chunks by default, which YouTube
            // requires — a whole-file request is refused outright, and 1MiB ranges are too.
            init.set_property("cache", "yes")?;
            init.set_property("demuxer-max-bytes", "32MiB")?;
            // Already-played audio mpv keeps around for a backward seek. The default is
            // ~47 MiB held for the life of the file; a music player seeks back rarely and a
            // miss just re-reads from the network, which the forward cache already does past
            // its own edge. 4 MiB is a few minutes of Opus — plenty for a scrub-back.
            init.set_property("demuxer-max-back-bytes", "4MiB")?;
            // We resolve stream URLs ourselves via moosik-resolve, so mpv must not invoke
            // yt-dlp for them — direct `googlevideo.com` URLs never match ytdl_hook's
            // `youtube.com` patterns, so enabling the hook costs nothing there. The in-app
            // music video *does* need it, and mpv reads `ytdl` and the hook's own path only
            // here, at init: setting them later is silently ignored, which is exactly why the
            // video view never started until the hook was armed once, up front.
            init.set_property("ytdl", "yes")?;
            init.set_property(
                "script-opts",
                format!("ytdl_hook-ytdl_path={}", crate::backend::yt_dlp_program()),
            )?;
            init.set_property("terminal", "no")?;
            // mpv's PipeWire output asks for the graph's own step, 1024 samples (21 ms), and is
            // woken for every one: about 47 times a second per thread for as long as a song
            // plays, and a window the sound server cannot make bigger on its own. Asking for
            // 45 ms halves those wakeups (118 to 70 a second for the whole process, measured) and
            // costs 24 ms of latency, which a pause, a seek or the volume slider never shows.
            // The step is ours to bound: a bigger ask (250) is granted in full on a stock
            // PipeWire and would make those controls lag. mpv built without PipeWire, or
            // playing through PulseAudio, has no such option, and the failure is the answer.
            #[cfg(target_os = "linux")]
            let _ = init.set_property("pipewire-buffer", "45");
            // Diagnostic hatch for the video path, whose failures mpv reports only in its own
            // log: point `MOOSIK_MPV_LOG` at a file to capture it.
            if let Ok(path) = std::env::var("MOOSIK_MPV_LOG") {
                let _ = init.set_property("log-file", path);
                let _ = init.set_property("msg-level", "all=v");
            }
            // A test aid for debug builds: `MOOSIK_MPV_OPTS="pipewire-buffer=200,audio-buffer=0.4"`
            // sets those mpv options, to try an audio setting without a rebuild.
            #[cfg(debug_assertions)]
            for pair in std::env::var("MOOSIK_MPV_OPTS")
                .unwrap_or_default()
                .split(',')
                .filter(|p| !p.is_empty())
            {
                if let Some((name, value)) = pair.split_once('=') {
                    let set = init.set_property(name, value);
                    tracing::info!(name, value, ok = set.is_ok(), "MOOSIK_MPV_OPTS");
                }
            }
            Ok(())
        })
        .context("could not initialise libmpv")?;
        // A stream that loads and then goes idle without a sound leaves nothing in our own log;
        // mpv's error-level messages say why. libmpv2 does not wrap this call.
        // SAFETY: `ctx` is the live handle `mpv` owns, and the level is a static C string.
        unsafe {
            libmpv2_sys::mpv_request_log_messages(mpv.ctx.as_ptr(), c"error".as_ptr());
        }
        Ok(mpv)
    }

    /// A handle safe to move into a background task, initialising libmpv on the first call.
    /// `Mpv` is `Send + Sync`, so playback can be started from whichever thread finished
    /// resolving. `None` (with [`Self::init_error`] set) if libmpv could not be brought up;
    /// a later call retries rather than latching that first failure.
    pub fn handle(&mut self) -> Option<Arc<Mpv>> {
        if self.mpv.is_none() {
            match Self::init() {
                Ok(mpv) => {
                    self.equalizer.state().start(&mpv);
                    self.mpv = Some(Arc::new(mpv));
                    self.init_error = None;
                    self.apply_youtube_cache();
                }
                Err(e) => {
                    let msg = format!("{e:#}");
                    tracing::error!(error = %msg, "libmpv initialisation failed");
                    self.init_error = Some(msg);
                }
            }
        }
        self.mpv.clone()
    }

    pub fn set_youtube_cache(&mut self, enabled: bool, limit_mb: u64) {
        self.youtube_cache_enabled = enabled;
        self.youtube_cache_limit_mb = limit_mb.clamp(
            crate::settings::YOUTUBE_CACHE_MIN_MIB,
            crate::settings::YOUTUBE_CACHE_MAX_MIB,
        );
        self.apply_youtube_cache();
    }

    fn apply_youtube_cache(&self) {
        if let Some(mpv) = &self.mpv {
            let _ = mpv.set_property(
                "cache",
                if self.youtube_cache_enabled {
                    "yes"
                } else {
                    "no"
                },
            );
            let _ = mpv.set_property(
                "demuxer-max-bytes",
                format!("{}MiB", self.youtube_cache_limit_mb),
            );
            let _ = mpv.set_property(
                "demuxer-max-back-bytes",
                if self.youtube_cache_enabled {
                    "4MiB"
                } else {
                    "0"
                },
            );
        }
    }

    pub fn playback_handle(
        &mut self,
        spotify: bool,
        ctx: egui::Context,
        volume: f64,
    ) -> Option<PlaybackHandle> {
        self.stop();
        self.active = None;
        self.reported_error = None;
        let handle = if spotify {
            self.init_error = None;
            if let Some(mpv) = &self.mpv {
                self.equalizer.state().detach(mpv);
                self.mpv_idle_since.get_or_insert_with(Instant::now);
            }
            PlaybackHandle::Spotify(crate::spotify_drm::Handle::new(ctx))
        } else {
            self.mpv_idle_since = None;
            crate::spotify_drm::retire_idle_renderer();
            if let Some(mpv) = &self.mpv {
                self.equalizer.state().start(mpv);
            }
            PlaybackHandle::Mpv(self.handle()?, self.equalizer.clone())
        };
        self.volume = volume.clamp(0.0, 100.0);
        self.active = Some(handle.clone());
        Some(handle)
    }

    pub(crate) fn sync_equalizer(
        &mut self,
        sound: crate::equalizer::Sound,
        preview: Option<crate::equalizer::Sound>,
        playing: bool,
        meter: bool,
        genres: Option<&str>,
    ) -> bool {
        let mut eq = self.equalizer.state();
        if let Some(PlaybackHandle::Mpv(mpv, _)) = &self.active {
            eq.sync(mpv, sound, preview, playing, meter, genres);
            meter && !eq.spectrum_failed && !eq.failed
        } else {
            eq.saved = sound;
            false
        }
    }

    pub(crate) fn take_idle_mpv(&mut self, ctx: &egui::Context) -> Option<Arc<Mpv>> {
        let remaining = MPV_REUSE_GRACE.saturating_sub(self.mpv_idle_since?.elapsed());
        if !remaining.is_zero() {
            ctx.request_repaint_after(remaining);
            return None;
        }
        if self
            .mpv
            .as_ref()
            .is_some_and(|mpv| Arc::strong_count(mpv) > 1)
        {
            ctx.request_repaint_after(Duration::from_secs(1));
            return None;
        }
        self.mpv_idle_since = None;
        self.mpv.take()
    }

    pub fn take_error(&mut self) -> Option<String> {
        let Some(PlaybackHandle::Spotify(handle)) = &self.active else {
            return None;
        };
        let error = handle.last_error()?;
        if self.reported_error.is_some() {
            return None;
        }
        self.reported_error = Some(error.clone());
        Some(error)
    }

    pub(crate) fn spotify_recovery_state(&self) -> Option<(f64, bool)> {
        match &self.active {
            Some(PlaybackHandle::Spotify(handle)) => handle.recovery_state(),
            _ => None,
        }
    }

    /// The message from a failed one-time init, if any.
    pub fn init_error(&self) -> Option<&str> {
        self.init_error.as_deref()
    }

    pub fn state(&self) -> PlayerState {
        if let Some(PlaybackHandle::Spotify(handle)) = &self.active {
            let state = handle.state();
            return PlayerState {
                position: state.position,
                duration: state.duration,
                paused: state.paused,
                idle: state.idle && handle.last_error().is_none(),
            };
        }
        if let Some(mpv) = &self.mpv {
            drain_events(mpv);
        }
        let Some(mpv) = &self.mpv else {
            // Nothing loaded — idle, so the queue-advance check behaves as it did before a
            // context was created eagerly.
            return PlayerState {
                idle: true,
                ..PlayerState::default()
            };
        };
        PlayerState {
            position: mpv.get_property("time-pos").unwrap_or(0.0),
            duration: mpv.get_property("duration").unwrap_or(0.0),
            paused: mpv.get_property("pause").unwrap_or(false),
            idle: mpv.get_property("idle-active").unwrap_or(true),
        }
    }

    /// The loaded video's display size, in pixels. `None` for audio, or before the first frame
    /// has reported one. The software renderer draws at this size so mpv does no scaling.
    pub fn video_size(&self) -> Option<(usize, usize)> {
        if matches!(self.active, Some(PlaybackHandle::Spotify(_))) {
            return None;
        }
        let mpv = self.mpv.as_ref()?;
        let w: i64 = mpv.get_property("dwidth").ok()?;
        let h: i64 = mpv.get_property("dheight").ok()?;
        (w > 0 && h > 0).then_some((w as usize, h as usize))
    }

    /// Detailed playback state sampled once per second for the private listening ledger.
    pub fn listening_sample(&self) -> crate::listening::Sample {
        if let Some(PlaybackHandle::Spotify(handle)) = &self.active {
            let state = handle.state();
            return crate::listening::Sample {
                position: state.position,
                duration: state.duration,
                paused: state.paused,
                idle: state.idle && handle.last_error().is_none(),
                buffering: state.buffering,
                seeking: state.seeking,
                speed: state.rate,
                volume: self.volume,
                muted: self.volume == 0.0 || state.muted,
                seek_serial: self.seek_serial.load(std::sync::atomic::Ordering::Relaxed),
            };
        }
        let state = self.state();
        let mpv = self.mpv.as_ref();
        crate::listening::Sample {
            position: state.position,
            duration: state.duration,
            paused: state.paused,
            idle: state.idle,
            buffering: mpv
                .and_then(|m| m.get_property("paused-for-cache").ok())
                .unwrap_or(false),
            seeking: mpv
                .and_then(|m| m.get_property("seeking").ok())
                .unwrap_or(false),
            speed: mpv
                .and_then(|m| m.get_property("speed").ok())
                .unwrap_or(1.0),
            volume: self.volume,
            muted: self.volume == 0.0
                || mpv
                    .and_then(|m| m.get_property("mute").ok())
                    .unwrap_or(false),
            seek_serial: self.seek_serial.load(std::sync::atomic::Ordering::Relaxed),
        }
    }

    pub fn set_paused(&self, paused: bool) {
        if let Some(PlaybackHandle::Spotify(handle)) = &self.active {
            handle.set_paused(paused);
            return;
        }
        if let Some(mpv) = &self.mpv {
            let _ = mpv.set_property("pause", paused);
        }
    }

    pub fn toggle_pause(&self) {
        self.set_paused(!self.state().paused);
    }

    /// Unload whatever is playing. mpv keeps the outgoing file until the next one loads, so a
    /// track that never loads would otherwise leave the previous song playing under it.
    pub fn stop(&self) {
        self.set_sync_speed(1.0);
        if let Some(PlaybackHandle::Spotify(handle)) = &self.active {
            handle.stop();
        }
        if let Some(mpv) = &self.mpv {
            let _ = mpv.command("stop", &[]);
        }
    }

    pub fn suspend_spotify(&self) {
        if let Some(PlaybackHandle::Spotify(handle)) = &self.active {
            handle.suspend();
        }
    }

    pub fn seek(&self, seconds: f64) {
        self.seek_serial
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Some(PlaybackHandle::Spotify(handle)) = &self.active {
            handle.seek(seconds);
            return;
        }
        if let Some(mpv) = &self.mpv {
            let _ = mpv.command("seek", &[&format!("{seconds:.3}"), "absolute"]);
        }
    }

    pub fn volume(&self) -> f64 {
        self.volume
    }

    /// A small local clock correction for Watch Together, never a shared playback setting.
    pub fn set_sync_speed(&self, speed: f64) {
        if let Some(mpv) = &self.mpv {
            let speed = speed.clamp(0.98, 1.02);
            if mpv
                .get_property::<f64>("speed")
                .is_ok_and(|old| old == speed || (speed != 1.0 && (old - speed).abs() < 0.001))
            {
                return;
            }
            let _ = mpv.set_property("speed", speed);
        }
    }

    pub fn seek_exact(&self, seconds: f64) {
        self.seek_serial
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Some(mpv) = &self.mpv {
            let _ = mpv.command("seek", &[&format!("{seconds:.3}"), "absolute+exact"]);
        }
    }

    pub fn hide_captions(&self) {
        if let Some(mpv) = &self.mpv {
            let _ = mpv.set_property("sub-visibility", false);
        }
    }

    pub fn show_captions(&self, path: &std::path::Path, label: &str, language: &str) -> Result<()> {
        let mpv = self.mpv.as_ref().context("video player unavailable")?;
        // Only our selected external subtitle is loaded at a time.
        if let Ok(sid) = mpv.get_property::<i64>("sid") {
            let _ = mpv.command("sub-remove", &[&sid.to_string()]);
        }
        mpv.command(
            "sub-add",
            &[
                path.to_str().context("invalid caption path")?,
                "select",
                label,
                language,
            ],
        )
        .context("could not open captions")?;
        mpv.set_property("sub-visibility", true)
            .context("could not show captions")
    }

    pub fn set_volume(&mut self, volume: f64) {
        self.volume = volume.clamp(0.0, 100.0);
        if let Some(PlaybackHandle::Spotify(handle)) = &self.active {
            handle.set_volume(self.volume);
            return;
        }
        if let Some(mpv) = &self.mpv {
            let _ = mpv.set_property("volume", mpv_volume(self.volume));
        }
    }
}

pub(crate) fn volume_gain(volume: f64) -> f64 {
    const RANGE_DB: f64 = 60.0;
    let fraction = volume.clamp(0.0, 100.0) / 100.0;
    if fraction > 0.0 {
        10f64.powf((fraction - 1.0) * RANGE_DB / 20.0)
    } else {
        0.0
    }
}

fn mpv_volume(volume: f64) -> f64 {
    // mpv cubes its volume property before applying it to audio samples.
    volume_gain(volume).cbrt() * 100.0
}

/// Log mpv's error messages and empty its event queue, without waiting. Only the UI thread calls
/// this, through [`Player::state`]: mpv allows one reader per handle, and nothing else reads it.
fn drain_events(mpv: &Mpv) {
    use libmpv2::events::Event;
    let mut home = None;
    while let Some(event) = mpv.wait_event(0.0) {
        match event {
            Ok(Event::LogMessage { prefix, text, .. }) => {
                let home = home.get_or_insert_with(|| {
                    directories::BaseDirs::new()
                        .map(|dirs| dirs.home_dir().to_string_lossy().into_owned())
                        .unwrap_or_default()
                });
                tracing::warn!(source = prefix, "mpv: {}", redact(text.trim_end(), home));
            }
            // A file that ended with an error comes back this way, as mpv's bare error code.
            Err(libmpv2::Error::Raw(code)) => {
                // SAFETY: mpv returns a static string for every code, known or not.
                let reason =
                    unsafe { std::ffi::CStr::from_ptr(libmpv2_sys::mpv_error_string(code)) };
                tracing::warn!(reason = %reason.to_string_lossy(), "mpv: playback ended with an error");
            }
            Err(e) => tracing::warn!(error = %e, "mpv: playback ended with an error"),
            Ok(_) => {}
        }
    }
}

/// An mpv message made fit for a log people paste into bug reports. A direct stream URL carries
/// the listener's IP address and a signature in its query (`ip=`, `sig=`), and mpv prints the
/// whole URL when it fails to open one, so every query is cut to `?…`; the home folder, which
/// names the user, becomes `~`.
fn redact(text: &str, home: &str) -> String {
    let text = if home.len() > 1 {
        text.replace(home, "~")
    } else {
        text.to_owned()
    };
    text.split(' ')
        .map(|word| match word.split_once('?') {
            Some((before, _)) => format!("{before}?…"),
            None => word.to_owned(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Put `LC_NUMERIC` back to "C" — see `Player::init` for why. Declared here rather than through
/// `libc` so this stays a single, dependency-free call.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn restore_c_locale() {
    use std::os::raw::{c_char, c_int};
    // glibc and musl number the locale categories identically; `LC_NUMERIC` is 1 in both.
    // Darwin's libc orders them differently: `LC_NUMERIC` is 4.
    #[cfg(target_os = "linux")]
    const LC_NUMERIC: c_int = 1;
    #[cfg(target_os = "macos")]
    const LC_NUMERIC: c_int = 4;
    unsafe extern "C" {
        fn setlocale(category: c_int, locale: *const c_char) -> *mut c_char;
    }
    unsafe {
        setlocale(LC_NUMERIC, c"C".as_ptr());
    }
}

/// The correction, in dB, that brings a song to YouTube's loudness target: its figure is how far
/// above the target it sits, so the gain is the negative of it. Held to −12…+6 dB so a bad figure
/// can never mute a song or blow one out; zero when the normaliser is off or there is no figure.
fn gain_db(normalise: bool, loudness_db: Option<f32>) -> f64 {
    match (normalise, loudness_db) {
        (true, Some(db)) => (-f64::from(db)).clamp(-12.0, 6.0),
        _ => 0.0,
    }
}

/// Hand a resolved URL to mpv and start playing it.
///
/// Separate from `Player` so it can be called from a background task that owns only a handle.
pub fn load(
    mpv: &Mpv,
    url: &str,
    volume: f64,
    loudness_db: Option<f32>,
    normalise: bool,
    start_at: Option<f64>,
) -> Result<()> {
    let _ = mpv.set_property("speed", 1.0);
    // Apply YouTube's own loudness measurement so tracks don't jump in level. It rides mpv's
    // `volume-gain` (dB, on top of `volume`), so the slider, mute and media keys can set `volume`
    // later without dropping this song's correction.
    let volume = mpv_volume(volume);
    let gain = gain_db(normalise, loudness_db);
    if mpv.set_property("volume-gain", gain).is_ok() {
        let _ = mpv.set_property("volume", volume.clamp(0.0, 130.0));
    } else {
        // An mpv too old to have `volume-gain`: fold the correction into the percentage instead.
        let folded = volume * 10f64.powf(gain / 60.0);
        let _ = mpv.set_property("volume", folded.clamp(0.0, 130.0));
    }
    let _ = mpv.set_property("pause", false);
    // Audio-only again, in case the video view just handed playback back. `vo` stays `libmpv`
    // from the video path, but with `vid=no` there is no video for it to initialise.
    let _ = mpv.set_property("vid", "no");
    set_start(mpv, start_at);
    mpv.command("loadfile", &[url, "replace"])
        .context("mpv refused the stream URL")
}

/// Apply a resume position as a per-file `start`, or clear it (`none`) for a fresh play.
///
/// At load time mpv takes the position after the whole file is opened, which is the only point
/// at which an externally attached audio stream exists to be seeked along with the video.
/// Seeking after the load instead moved the video and left the audio at zero — the two then
/// drifted apart for the rest of the track.
fn set_start(mpv: &Mpv, start_at: Option<f64>) {
    let start = start_at.map_or_else(|| "none".to_owned(), |s| format!("+{s:.3}"));
    let _ = mpv.set_property("start", start.as_str());
}

/// Load a music video.
///
/// `video_url` is normally a direct stream the app resolved itself, with `audio_url` its
/// separate adaptive audio track when YouTube served one — mpv plays the pair as a single file.
/// When `video_url` is instead a watch page, mpv's yt-dlp hook fetches it (armed once in
/// [`Player::init`], since mpv ignores `ytdl` set any later); that is the fallback when
/// resolving failed.
pub fn load_video(
    mpv: &Mpv,
    video_url: &str,
    audio_url: Option<&str>,
    volume: f64,
    start_at: Option<f64>,
    paused: bool,
) -> Result<()> {
    let _ = mpv.set_property("speed", 1.0);
    let _ = mpv.set_property("sid", "no");
    let _ = mpv.set_property("sub-visibility", false);
    // The software render context was created before this call, and `libmpv` is the vo that
    // hands frames to it. Without this the file plays into nothing and every frame is black.
    let _ = mpv.set_property("vo", "libmpv");
    let _ = mpv.set_property("vid", "auto");
    let _ = mpv.set_property("audio-display", "no");
    // A video carries no loudness figure, and the song before it may have set a gain.
    let _ = mpv.set_property("volume-gain", 0.0);
    let _ = mpv.set_property("volume", mpv_volume(volume));
    let _ = mpv.set_property("pause", paused);
    // Decode on the GPU when the platform can, copying frames back into the software surface;
    // mpv falls back to software decoding when it cannot. The buffer is what makes this
    // affordable, not the renderer.
    let _ = mpv.set_property("hwdec", "auto-safe");
    // The hook fallback (a watch page) must ask yt-dlp for the same capped format the direct
    // resolver uses, or it picks whatever is best — a 4K AV1 stream the software path cannot
    // afford. The direct path never consults this.
    let _ = mpv.set_property("ytdl-format", moosik_resolve::VIDEO_FORMAT);
    // Insurance for the frames that do get scaled — the native-size path normally avoids the
    // scaler entirely, and bilinear is a fraction of Lanczos' cost when it cannot.
    let _ = mpv.set_property("sws-scaler", "bilinear");
    set_start(mpv, start_at);
    // A direct audio URL is a single per-file option even if its query contains commas.
    // mpv 0.38 inserted a playlist index before the options. Older system libraries reject
    // that argument before loading anything; retry their three-argument form.
    let load = if let Some(audio) = audio_url {
        let option = format!("audio-files-append=%{}%{audio}", audio.len());
        mpv.command("loadfile", &[video_url, "replace", "-1", &option])
            .or_else(|error| match error {
                libmpv2::Error::Raw(-4) => {
                    mpv.command("loadfile", &[video_url, "replace", &option])
                }
                other => Err(other),
            })
    } else {
        mpv.command("loadfile", &[video_url, "replace"])
    };
    load.context("mpv refused the video URL")
}

/// What the player bar shows about the track currently loaded.
#[derive(Clone, Debug, Default)]
pub struct NowPlaying {
    pub track: Option<Track>,
    /// Set while we are resolving, so the UI can say so instead of looking frozen.
    pub resolving: bool,
    pub error: Option<String>,
    /// Kept in sync every frame from `PlayerState::paused` (see `App::ui`'s per-frame poll) —
    /// carried on `NowPlaying` rather than queried separately so every row/card that already
    /// takes `&NowPlaying` can tell "is my track the current one, and is it actually playing"
    /// without a second parameter threaded everywhere `now` already reaches.
    pub paused: bool,
    /// The playlist a card most recently started playing, and the video ids it fetched to do
    /// so. An album card can tell it's the one playing from `Track::album_id` alone — every
    /// track already carries it — but a playlist has no such back-reference on its tracks (the
    /// same song can sit in many playlists), so this is the only way a playlist card knows.
    /// Self-correcting the same way `App::queue_matches` already is: once `track` is no longer
    /// one of these ids, nothing checks this as a match, so it is never explicitly cleared —
    /// only ever replaced by the next card played this way. Carried forward (not reset) across
    /// every other `NowPlaying` rebuild, since it describes the queue's source, not this one
    /// track.
    pub playlist_playing: Option<(String, Vec<String>)>,
}

#[cfg(test)]
mod tests {
    use super::{
        Arc, Instant, MPV_REUSE_GRACE, Player, gain_db, load, load_video, mpv_volume, redact,
        volume_gain,
    };

    #[test]
    fn volume_gain_preserves_silence_and_full_volume() {
        for volume in [-100.0, 0.0, f64::NEG_INFINITY, f64::NAN] {
            assert_eq!(volume_gain(volume), 0.0);
        }
        for volume in [100.0, 150.0, f64::INFINITY] {
            assert_eq!(volume_gain(volume), 1.0);
        }
    }

    #[test]
    fn volume_steps_have_equal_decibel_spacing() {
        for (volume, expected_db) in [(1.0, -59.4), (25.0, -45.0), (50.0, -30.0), (75.0, -15.0)] {
            let db = 20.0 * volume_gain(volume).log10();
            assert!((db - expected_db).abs() < 1e-10, "{volume}: {db}");
        }
        let mut previous = 0.0;
        for step in 1..=1000 {
            let gain = volume_gain(f64::from(step) / 10.0);
            assert!(gain > previous && gain <= 1.0);
            previous = gain;
        }
    }

    #[test]
    fn mpv_and_linear_outputs_apply_the_same_volume_gain() {
        for step in 0..=100 {
            let volume = f64::from(step);
            let mpv_gain = (mpv_volume(volume) / 100.0).powi(3);
            assert!((mpv_gain - volume_gain(volume)).abs() < 1e-12);
        }
    }

    #[test]
    fn spotify_listening_samples_keep_slider_volume_through_mute() {
        let mut player = Player::new();
        player
            .playback_handle(true, egui::Context::default(), 2.0)
            .unwrap();
        assert_eq!(player.listening_sample().volume, 2.0);
        player.set_volume(1.0);
        let quiet = player.listening_sample();
        assert_eq!(quiet.volume, 1.0);
        assert!(!quiet.muted);
        player.set_volume(0.0);
        let silent = player.listening_sample();
        assert_eq!(silent.volume, 0.0);
        assert!(silent.muted);
    }

    #[test]
    fn spotify_retires_mpv_after_the_reuse_window_and_pending_jobs() {
        let mut player = Player::new();
        let ctx = egui::Context::default();
        let first = Arc::downgrade(&player.handle().unwrap());

        player.playback_handle(true, ctx.clone(), 70.0).unwrap();
        assert!(player.take_idle_mpv(&ctx).is_none());
        player.playback_handle(false, ctx.clone(), 70.0).unwrap();
        assert!(Arc::ptr_eq(
            player.mpv.as_ref().unwrap(),
            &first.upgrade().unwrap()
        ));

        player.playback_handle(true, ctx.clone(), 70.0).unwrap();
        let due = Instant::now() - MPV_REUSE_GRACE;
        player.mpv_idle_since = Some(due);
        player.playback_handle(true, ctx.clone(), 70.0).unwrap();
        assert_eq!(player.mpv_idle_since, Some(due));

        let pending = first.upgrade().unwrap();
        assert!(player.take_idle_mpv(&ctx).is_none());
        drop(pending);

        let retired = player.take_idle_mpv(&ctx).unwrap();
        assert!(Arc::ptr_eq(&retired, &first.upgrade().unwrap()));
        assert!(player.take_idle_mpv(&ctx).is_none());
        player.playback_handle(false, ctx, 70.0).unwrap();
        assert!(!Arc::ptr_eq(player.mpv.as_ref().unwrap(), &retired));
    }

    #[test]
    fn mpv_volume_curve_survives_load_adjustment_and_video_switch() {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        super::restore_c_locale();
        let mpv = std::sync::Arc::new(
            libmpv2::Mpv::with_initializer(|init| {
                init.set_property("ao", "null")?;
                init.set_property("vid", "no")?;
                init.set_property("terminal", "no")
            })
            .unwrap(),
        );
        let mut player = Player::new();
        player.mpv = Some(mpv.clone());
        let supports_gain = mpv.get_property::<f64>("volume-gain").is_ok();
        for volume in [0.0, 1.0, 25.0, 50.0, 75.0, 100.0] {
            player
                .playback_handle(false, egui::Context::default(), volume)
                .unwrap();
            load(&mpv, "av://lavfi:anullsrc", volume, Some(6.0), true, None).unwrap();
            let sample = player.listening_sample();
            assert_eq!(sample.volume, volume);
            assert_eq!(sample.muted, volume == 0.0);
            let loaded: f64 = mpv.get_property("volume").unwrap();
            let expected = mpv_volume(volume);
            let expected_load = if supports_gain {
                expected
            } else {
                expected * 10f64.powf(-6.0 / 60.0)
            };
            assert!((loaded - expected_load).abs() < 1e-5);
            if supports_gain {
                assert_eq!(mpv.get_property::<f64>("volume-gain").unwrap(), -6.0);
            }

            player.set_volume(100.0);
            player.set_volume(volume);
            assert_eq!(player.listening_sample().volume, volume);
            assert!((mpv.get_property::<f64>("volume").unwrap() - expected).abs() < 1e-5);
            if supports_gain {
                assert_eq!(mpv.get_property::<f64>("volume-gain").unwrap(), -6.0);
            }

            load_video(&mpv, "av://lavfi:anullsrc", None, volume, None, false).unwrap();
            assert!((mpv.get_property::<f64>("volume").unwrap() - expected).abs() < 1e-5);
            if supports_gain {
                assert_eq!(mpv.get_property::<f64>("volume-gain").unwrap(), 0.0);
            }
        }
    }

    #[test]
    fn split_video_load_selects_the_external_audio_even_with_a_comma_in_its_url() {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        super::restore_c_locale();
        let mpv = libmpv2::Mpv::with_initializer(|init| {
            init.set_property("ao", "null")?;
            init.set_property("terminal", "no")
        })
        .unwrap();
        let audio = "av://lavfi:sine=frequency=440,volume=0.1";
        load_video(&mpv, "av://lavfi:anullsrc", Some(audio), 0.0, None, true).unwrap();
        let until = Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let count = mpv.get_property::<i64>("track-list/count").unwrap_or(0);
            if (0..count).any(|i| {
                let prop = |name: &str| format!("track-list/{i}/{name}");
                mpv.get_property::<String>(&prop("external-filename"))
                    .ok()
                    .as_deref()
                    == Some(audio)
                    && mpv.get_property::<bool>(&prop("selected")).unwrap_or(false)
            }) {
                break;
            }
            assert!(
                Instant::now() < until,
                "mpv did not select the separate audio URL"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// The lines mpv really prints for a stream it cannot open and a missing local file: no IP,
    /// no signature and no username may survive into the log.
    #[test]
    fn mpv_messages_lose_the_ip_signature_and_home_folder() {
        let stream = redact(
            "Failed to open https://rr1---sn-x.googlevideo.com/videoplayback?expire=1&ip=203.0.113.7&sig=SECRET.",
            "/home/iv",
        );
        assert_eq!(
            stream,
            "Failed to open https://rr1---sn-x.googlevideo.com/videoplayback?…"
        );
        let hook = redact(
            "ERROR: [generic] videoplayback?expire=1&ip=203.0.113: Unable to download webpage",
            "/home/iv",
        );
        assert!(!hook.contains("203.0.113"), "{hook}");
        let file = redact(
            "Cannot open file '/home/iv/Music/song.flac': No such file or directory",
            "/home/iv",
        );
        assert_eq!(
            file,
            "Cannot open file '~/Music/song.flac': No such file or directory"
        );
        // A message with nothing to hide comes through untouched.
        assert_eq!(
            redact("Failed to recognize file format.", "/home/iv"),
            "Failed to recognize file format."
        );
    }

    /// Loudness normalisation must never mute a track or blow one out, whatever YouTube reports.
    #[test]
    fn loudness_gain_stays_within_sane_bounds() {
        for db in [-40.0f32, -12.0, -3.0, 0.0, 6.0, 40.0] {
            let gain = gain_db(true, Some(db));
            assert!(
                (-12.0..=6.0).contains(&gain),
                "db {db} produced gain {gain}"
            );
        }
    }

    #[test]
    fn a_quiet_track_is_boosted_and_a_loud_one_cut() {
        assert!(gain_db(true, Some(-6.0)) > 0.0);
        assert!(gain_db(true, Some(6.0)) < 0.0);
    }

    #[test]
    fn no_gain_without_the_setting_or_a_figure() {
        assert_eq!(gain_db(false, Some(6.0)), 0.0);
        assert_eq!(gain_db(true, None), 0.0);
    }

    /// The tray's GTK init calls `setlocale(LC_ALL, "")` in-process, which is exactly how
    /// playback once died with "could not initialise libmpv: Null". Creating a context must
    /// survive a non-C locale being in force.
    #[cfg(target_os = "linux")]
    #[test]
    fn libmpv_initialises_with_a_non_c_locale_in_force() {
        use std::os::raw::{c_char, c_int};
        const LC_ALL: c_int = 6;
        unsafe extern "C" {
            fn setlocale(category: c_int, locale: *const c_char) -> *mut c_char;
        }
        // What GTK does when it comes up: take the environment's locale wholesale.
        unsafe {
            setlocale(LC_ALL, c"".as_ptr());
        }
        assert!(
            super::Player::init().is_ok(),
            "libmpv must create a context after another library moved the locale"
        );
        // Leave the process as the rest of the suite expects it.
        super::restore_c_locale();
    }
}
