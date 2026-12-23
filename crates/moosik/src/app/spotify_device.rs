//! Another of the listener's Spotify devices, while it is the one playing: the player bar
//! shows its song and controls it instead of Moosik's own.
use super::*;
use moosik_spotify::{DeviceCommand, DevicePlayback, RemoteCommand};

/// How long a volume set here is kept over what Spotify reports, which trails it.
const VOLUME_SETTLES: Duration = Duration::from_millis(1500);
/// Past this many seconds Previous restarts the song, on every Spotify device.
const PREVIOUS_RESTARTS: f64 = 3.0;

pub(crate) struct SpotifyDevice {
    playback: DevicePlayback,
    pub(crate) track: Track,
    /// When `playback.position` was true.
    since: Instant,
    account: u64,
    /// Whether the player bar is this device's rather than Moosik's.
    shown: bool,
    volume_set: Option<Instant>,
    /// The volume to come back to from mute.
    pub(crate) unmute_to: f64,
}

/// A control used on another device's player bar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum DeviceAction {
    Toggle,
    Skip(isize),
    Seek(f64),
    Volume(f64),
    /// Back to Moosik's own player bar.
    Hide,
}

/// What Moosik itself is doing when another device starts playing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Here {
    Idle,
    /// Playing from Spotify, which only plays on one device at a time.
    Spotify,
    /// Playing something else, or still loading a song.
    Busy,
}

/// Whether `next` is a device starting to play, rather than more of what it was playing.
fn starts_playing(previous: Option<&DevicePlayback>, next: &DevicePlayback) -> bool {
    !next.paused
        && previous.is_none_or(|previous| previous.paused || previous.device_id != next.device_id)
}

/// Whether the player bar is the device's after an update: it moves there when the device
/// starts playing, unless Moosik is busy, and otherwise stays where it is.
fn takes_the_bar(starts: bool, shown: bool, here: Here) -> bool {
    shown || (starts && here != Here::Busy)
}

/// What a song Spotify puts on this device means for Moosik.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Request {
    /// The song already playing: its pause state and position.
    Current,
    /// The song Spotify is still on while Moosik plays one Spotify does not have.
    PauseOnly,
    /// Next, from the song Spotify was on.
    Next,
    Song,
}

/// Reads a request against the song playing here and the ones Spotify last had this device
/// on. Those differ while Moosik plays a song from elsewhere, or one queued after Spotify
/// was told what comes next.
fn request(
    track: &str,
    follows: Option<&str>,
    picked: bool,
    current: Option<&Track>,
    selected: &[String],
) -> Request {
    let playing = current.map(|current| current.video_id.as_str());
    let steps = follows.is_some_and(|from| {
        playing == Some(from) || selected.iter().any(|selected| selected == from)
    });
    if steps && follows == Some(track) {
        Request::Next
    } else if playing == Some(track) {
        Request::Current
    } else if !picked
        && current.is_some_and(|current| !current.is_spotify())
        && selected.first().is_some_and(|selected| selected == track)
    {
        Request::PauseOnly
    } else if steps {
        Request::Next
    } else {
        Request::Song
    }
}

impl SpotifyDevice {
    pub(crate) fn name(&self) -> &str {
        &self.playback.device_name
    }

    pub(crate) fn playback(&self) -> &DevicePlayback {
        &self.playback
    }

    pub(crate) fn position(&self) -> f64 {
        let elapsed = if self.playback.paused {
            0.0
        } else {
            self.since.elapsed().as_secs_f64()
        };
        let position = self.playback.position + elapsed;
        match self.duration() {
            duration if duration > 0.0 => position.min(duration),
            _ => position,
        }
    }

    pub(crate) fn duration(&self) -> f64 {
        self.playback.track.duration_ms.unwrap_or_default() as f64 / 1000.0
    }

    fn move_to(&mut self, position: f64) {
        self.playback.position = position;
        self.since = Instant::now();
    }

    /// Shows what `action` does without waiting for Spotify, and returns the command that
    /// does it. `None` when the device does not allow it.
    fn act(&mut self, action: DeviceAction) -> Option<DeviceCommand> {
        if !self.playback.controllable {
            return None;
        }
        match action {
            DeviceAction::Toggle => {
                let position = self.position();
                self.move_to(position);
                self.playback.paused = !self.playback.paused;
                Some(if self.playback.paused {
                    DeviceCommand::Pause
                } else {
                    DeviceCommand::Resume
                })
            }
            DeviceAction::Skip(delta) if delta > 0 => {
                self.playback.can_skip_next.then_some(DeviceCommand::Next)
            }
            DeviceAction::Skip(_)
                if self.playback.can_skip_previous
                    && (self.position() < PREVIOUS_RESTARTS || !self.playback.can_seek) =>
            {
                Some(DeviceCommand::Previous)
            }
            DeviceAction::Skip(_) => self.act(DeviceAction::Seek(0.0)),
            DeviceAction::Seek(seconds) => self.playback.can_seek.then(|| {
                self.move_to(seconds);
                DeviceCommand::Seek(seconds)
            }),
            DeviceAction::Volume(volume) => {
                let volume = volume.clamp(0.0, 100.0);
                self.playback.volume.as_mut().map(|shown| *shown = volume)?;
                self.volume_set = Some(Instant::now());
                if volume > 0.5 {
                    self.unmute_to = volume;
                }
                Some(DeviceCommand::Volume(volume))
            }
            DeviceAction::Hide => None,
        }
    }
}

impl App {
    /// The device whose player bar is on screen.
    pub(crate) fn shown_device(&self) -> Option<&SpotifyDevice> {
        self.other_device().filter(|device| device.shown)
    }

    /// Another Spotify device with something playing or paused on it.
    pub(crate) fn other_device(&self) -> Option<&SpotifyDevice> {
        self.spotify_device
            .as_ref()
            .filter(|device| device.account == crate::spotify::account())
    }

    pub(crate) fn show_device(&mut self, shown: bool) {
        if let Some(device) = &mut self.spotify_device {
            device.shown = shown;
        }
    }

    pub(super) fn note_spotify_device(&mut self, playback: Option<DevicePlayback>, account: u64) {
        if account != crate::spotify::account() {
            return;
        }
        let previous = self.spotify_device.take();
        let Some(mut playback) = playback else {
            return;
        };
        let here = if self.now.resolving {
            Here::Busy
        } else if !self.playback_started || self.now.paused {
            Here::Idle
        } else if self.q.current_track().is_some_and(Track::is_spotify) {
            Here::Spotify
        } else {
            Here::Busy
        };
        let starts = starts_playing(previous.as_ref().map(|device| &device.playback), &playback);
        if starts && here == Here::Spotify {
            self.set_media_paused(true);
        }
        let shown = previous.as_ref().is_some_and(|device| device.shown);
        let same = previous.filter(|device| device.playback.device_id == playback.device_id);
        let volume_set = same
            .as_ref()
            .and_then(|device| device.volume_set)
            .filter(|set| set.elapsed() < VOLUME_SETTLES);
        if volume_set.is_some()
            && let Some(device) = &same
        {
            playback.volume = device.playback.volume;
        }
        self.spotify_device = Some(SpotifyDevice {
            track: crate::spotify::track(playback.track.clone()),
            since: Instant::now(),
            account,
            shown: takes_the_bar(starts, shown, here),
            volume_set,
            unmute_to: playback
                .volume
                .filter(|volume| *volume > 0.5)
                .or(same.map(|device| device.unmute_to))
                .unwrap_or(50.0),
            playback,
        });
    }

    pub(super) fn spotify_device_failed(&mut self, account: u64) {
        if let Some(device) = self
            .other_device()
            .filter(|device| device.account == account)
        {
            let message = format!("Couldn’t control {}", device.name());
            self.toast_error(&message);
        }
    }

    pub(crate) fn control_device(&mut self, action: DeviceAction) {
        if action == DeviceAction::Hide {
            self.show_device(false);
            return;
        }
        let Some(device) = &mut self.spotify_device else {
            return;
        };
        if let Some(command) = device.act(action) {
            let id = device.playback.device_id.clone();
            self.backend.control_spotify_device(id, command);
        }
    }

    /// Whether the window's transport shortcuts act on the other device: they follow the
    /// player bar, which the fullscreen player covers.
    fn device_has_keys(&self) -> bool {
        !self.fs.open && self.shown_device().is_some()
    }

    pub(super) fn press_play_pause(&mut self) {
        if self.device_has_keys() {
            self.control_device(DeviceAction::Toggle);
        } else {
            self.toggle_playback();
        }
    }

    pub(super) fn press_skip(&mut self, delta: isize) {
        if self.device_has_keys() {
            self.control_device(DeviceAction::Skip(delta));
        } else {
            self.skip(delta);
        }
    }

    pub(super) fn press_volume(&mut self, step: f64) {
        match self.shown_device().map(|device| device.playback.volume) {
            Some(volume) if self.device_has_keys() => {
                if let Some(volume) = volume {
                    self.control_device(DeviceAction::Volume(volume + step));
                }
            }
            _ => self.nudge_volume(step),
        }
    }

    pub(super) fn press_mute(&mut self) {
        match self
            .shown_device()
            .map(|device| (device.playback.volume, device.unmute_to))
        {
            Some((volume, unmute_to)) if self.device_has_keys() => {
                if let Some(volume) = volume {
                    let volume = if volume > 0.5 { 0.0 } else { unmute_to };
                    self.control_device(DeviceAction::Volume(volume));
                }
            }
            _ => self.toggle_mute(),
        }
    }

    /// A control another Spotify app sent this device. A song that is a step on from the
    /// one playing is Next, and what comes next is up to Moosik's queue. Any other song
    /// already in the queue is played there, and only one that is not replaces it. A
    /// command that arrived for an account since signed out of is dropped.
    pub(super) fn apply_spotify_remote(&mut self, command: RemoteCommand, account: u64) {
        if !crate::spotify::is_signed_in() || account != crate::spotify::account() {
            return;
        }
        match command {
            RemoteCommand::Pause(paused) => {
                if self.q.current_track().is_some_and(Track::is_spotify) {
                    self.set_media_paused(paused);
                }
            }
            RemoteCommand::Seek(seconds) => {
                if let Some(player) = &self.player {
                    player.seek(seconds);
                }
            }
            RemoteCommand::Volume(percent) => self.set_user_volume(percent.clamp(0.0, 100.0)),
            RemoteCommand::Play {
                track,
                paused,
                start,
                follows,
                picked,
            } => {
                let track = crate::spotify::track(track);
                let request = request(
                    &track.video_id,
                    follows.as_deref(),
                    picked,
                    self.q.current_track(),
                    &self.spotify_selected,
                );
                self.play_for_spotify(track, request, paused, start);
            }
        }
    }

    fn play_for_spotify(
        &mut self,
        track: Track,
        request: Request,
        paused: bool,
        start: Option<f64>,
    ) {
        self.note_spotify_selected(&track.video_id);
        match request {
            Request::Current => {
                self.set_media_paused(paused);
                if let Some(start) = start
                    && let Some(player) = &self.player
                {
                    player.seek(start);
                }
                return;
            }
            Request::PauseOnly => {
                self.set_media_paused(paused);
                return;
            }
            Request::Next => {
                self.next_for_spotify(track);
                self.pause_on_start = paused;
                return;
            }
            Request::Song => {}
        }
        self.choose_personal_playback();
        let found = self.q.find(
            &track.video_id,
            self.repeat,
            self.radio.as_ref().map(|radio| &radio.chosen),
        );
        let index = found.unwrap_or(0);
        if found.is_some() {
            self.q.remember_current();
        } else {
            let tracks = vec![track];
            let radio = Radio::pending(&tracks);
            self.replace_queue(tracks, 0, radio);
        }
        self.spotify_pause = SpotifyPause::None;
        self.q.set_resume(
            start
                .filter(|start| *start > 0.0)
                .map(|start| (index, start)),
        );
        self.play_index_restore(index);
        self.pause_on_start = paused;
    }

    /// Next from another Spotify app. Spotify's own pick only plays once the queue has
    /// nothing left, and then after it rather than in place of it.
    fn next_for_spotify(&mut self, pick: Track) {
        let chosen = self.radio.as_ref().map(|radio| &radio.chosen);
        if self.repeat != RepeatMode::Off
            || self.room_snapshot().is_some()
            || self.q.peek_next(self.repeat, chosen).is_some()
        {
            self.skip(1);
        } else {
            self.note_playback_choice();
            self.play_after_queue(pick);
        }
    }

    /// Remembers the song Spotify has this device on. The one before is kept too, for a
    /// control sent before Spotify heard of Moosik's latest play.
    pub(super) fn note_spotify_selected(&mut self, id: &str) {
        if self
            .spotify_selected
            .first()
            .is_none_or(|first| first != id)
        {
            self.spotify_selected.insert(0, id.to_owned());
            self.spotify_selected.truncate(2);
        }
    }

    pub(super) fn play_after_queue(&mut self, track: Track) {
        let index = self.q.len();
        self.q.insert(
            index,
            track,
            Slot::Next(0),
            self.radio.as_ref().map(|radio| &radio.chosen),
        );
        self.play_index(index);
        self.q.trim_played_prefix();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn playing(device: &str) -> DevicePlayback {
        DevicePlayback {
            device_id: device.to_owned(),
            device_name: device.to_owned(),
            track: moosik_spotify::TrackMetadata {
                uri: "spotify:track:a".to_owned(),
                title: "Song".to_owned(),
                artist_names: vec!["Artist".to_owned()],
                album: None,
                duration_ms: Some(200_000),
                cover_url: None,
                explicit: false,
            },
            paused: false,
            position: 10.0,
            volume: Some(40.0),
            controllable: true,
            can_skip_next: true,
            can_skip_previous: true,
            can_seek: true,
        }
    }

    fn device(playback: DevicePlayback) -> SpotifyDevice {
        SpotifyDevice {
            track: crate::spotify::track(playback.track.clone()),
            playback,
            since: Instant::now(),
            account: 0,
            shown: true,
            volume_set: None,
            unmute_to: 40.0,
        }
    }

    #[test]
    fn a_device_takes_the_bar_when_it_starts_and_not_with_every_song() {
        let phone = playing("phone");
        assert!(starts_playing(None, &phone));
        assert!(!starts_playing(Some(&phone), &phone));
        assert!(starts_playing(Some(&playing("laptop")), &phone));
        let paused = DevicePlayback {
            paused: true,
            ..playing("phone")
        };
        assert!(starts_playing(Some(&paused), &phone));
        assert!(!starts_playing(None, &paused));

        assert!(takes_the_bar(true, false, Here::Idle));
        assert!(takes_the_bar(true, false, Here::Spotify));
        assert!(!takes_the_bar(true, false, Here::Busy));
        assert!(!takes_the_bar(false, false, Here::Idle));
        assert!(takes_the_bar(false, true, Here::Idle));
        assert!(takes_the_bar(true, true, Here::Busy));
    }

    fn song(id: &str) -> Track {
        crate::listening::Metadata {
            id: id.to_owned(),
            ..Default::default()
        }
        .to_track()
    }

    fn uri(id: &str) -> String {
        format!("spotify:track:{}", id.repeat(22))
    }

    #[test]
    fn next_is_read_from_the_song_spotify_was_on() {
        let (a, b, c) = (uri("a"), uri("b"), uri("c"));
        let from = |id: &String| Some(id.clone());
        let read = |track: &str, follows: Option<String>, current: &str, selected: &[&String]| {
            let selected: Vec<_> = selected.iter().map(|id| (*id).clone()).collect();
            request(
                track,
                follows.as_deref(),
                false,
                Some(&song(current)),
                &selected,
            )
        };
        assert_eq!(read(&b, from(&a), &a, &[&a]), Request::Next);
        assert_eq!(read(&b, from(&a), "youtube", &[&a]), Request::Next);
        assert_eq!(read(&c, from(&b), "youtube", &[&b, &a]), Request::Next);
        assert_eq!(read(&c, from(&b), &a, &[&a, &b]), Request::Next);
        assert_eq!(read(&a, from(&a), &a, &[&a]), Request::Next);
        assert_eq!(read(&a, from(&a), "youtube", &[&a]), Request::Next);
    }

    #[test]
    fn pausing_the_song_spotify_is_on_does_not_change_the_one_playing() {
        let (a, b) = (uri("a"), uri("b"));
        let selected = [b.clone(), a.clone()];
        let read = |track: &str, current: Option<&Track>| {
            request(track, Some(a.as_str()), false, current, &selected)
        };
        assert_eq!(read(&b, Some(&song("youtube"))), Request::PauseOnly);
        assert_eq!(read(&b, Some(&song(&b))), Request::Current);
    }

    #[test]
    fn a_song_picked_in_spotify_is_a_request() {
        let (a, b) = (uri("a"), uri("b"));
        let selected = [a.clone()];
        let read = |track: &str, follows: Option<&str>, picked, current: Option<&Track>| {
            request(track, follows, picked, current, &selected)
        };
        assert_eq!(read(&b, None, false, Some(&song(&a))), Request::Song);
        assert_eq!(
            read(&b, Some(&uri("z")), false, Some(&song(&a))),
            Request::Song
        );
        assert_eq!(read(&b, None, false, None), Request::Song);

        let youtube = song("youtube");
        assert_eq!(read(&a, None, true, Some(&youtube)), Request::Song);
        assert_eq!(read(&a, None, false, Some(&youtube)), Request::PauseOnly);
    }

    #[test]
    fn controls_show_at_once_and_name_the_command_to_send() {
        let mut phone = device(playing("phone"));
        assert_eq!(phone.act(DeviceAction::Toggle), Some(DeviceCommand::Pause));
        assert!(phone.playback.paused);
        assert_eq!(phone.act(DeviceAction::Toggle), Some(DeviceCommand::Resume));
        assert_eq!(
            phone.act(DeviceAction::Seek(90.0)),
            Some(DeviceCommand::Seek(90.0))
        );
        assert!((phone.position() - 90.0).abs() < 1.0);
        assert_eq!(
            phone.act(DeviceAction::Volume(0.0)),
            Some(DeviceCommand::Volume(0.0))
        );
        assert_eq!(phone.unmute_to, 40.0);
        assert_eq!(phone.act(DeviceAction::Skip(1)), Some(DeviceCommand::Next));
    }

    #[test]
    fn previous_restarts_a_song_that_is_underway() {
        let mut phone = device(playing("phone"));
        assert_eq!(
            phone.act(DeviceAction::Skip(-1)),
            Some(DeviceCommand::Seek(0.0))
        );
        assert_eq!(
            phone.act(DeviceAction::Skip(-1)),
            Some(DeviceCommand::Previous)
        );
        phone.playback.can_skip_previous = false;
        assert_eq!(
            phone.act(DeviceAction::Skip(-1)),
            Some(DeviceCommand::Seek(0.0))
        );

        let mut speaker = device(DevicePlayback {
            can_seek: false,
            ..playing("speaker")
        });
        assert_eq!(
            speaker.act(DeviceAction::Skip(-1)),
            Some(DeviceCommand::Previous)
        );
    }

    #[test]
    fn a_device_that_refuses_control_is_left_alone() {
        let mut locked = device(DevicePlayback {
            controllable: false,
            volume: None,
            ..playing("speaker")
        });
        for action in [
            DeviceAction::Toggle,
            DeviceAction::Skip(1),
            DeviceAction::Seek(5.0),
            DeviceAction::Volume(5.0),
        ] {
            assert_eq!(locked.act(action), None);
        }
        assert!(!locked.playback.paused);
    }

    #[test]
    fn the_clock_stops_at_the_end_of_the_song() {
        let mut phone = device(playing("phone"));
        phone.playback.position = 500.0;
        assert_eq!(phone.position(), 200.0);
    }
}
