//! What the listener's other Spotify devices are playing, and how to control them.
//!
//! Spotify keeps one "cluster" per account: the devices signed in to it, which one is
//! active, and that one's player state. A client that registers as an observer gets the
//! cluster back and a push every time it changes. This module reads it; [`crate::Transport`]
//! does the asking.

use reqwest::Method;
use serde_json::{Value, json};

use crate::{TrackMetadata, transport::unsigned_number};

/// Longest observer id Spotify accepts.
const OBSERVER_ID_LEN: usize = 40;

/// Playback on a device other than this one.
#[derive(Clone, Debug, PartialEq)]
pub struct DevicePlayback {
    pub device_id: String,
    pub device_name: String,
    pub track: TrackMetadata,
    pub paused: bool,
    /// Seconds into the track when the cluster was read.
    pub position: f64,
    /// Percent 0-100; `None` when the device's volume can only be set on the device.
    pub volume: Option<f64>,
    pub controllable: bool,
    pub can_skip_next: bool,
    pub can_skip_previous: bool,
    pub can_seek: bool,
}

/// A control for another device.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DeviceCommand {
    Pause,
    Resume,
    Next,
    Previous,
    /// Jump to a position, in seconds.
    Seek(f64),
    /// Set the volume, in percent 0-100.
    Volume(f64),
}

impl DeviceCommand {
    /// Whether sending this makes `earlier` pointless: a slider being dragged only needs
    /// its latest value sent.
    pub fn replaces(&self, earlier: &Self) -> bool {
        matches!(
            (self, earlier),
            (Self::Seek(_), Self::Seek(_)) | (Self::Volume(_), Self::Volume(_))
        )
    }

    /// The method, the route's kind and the body that send this command.
    pub(crate) fn request(self, command_id: &str) -> (Method, &'static str, Value) {
        let endpoint = match self {
            Self::Volume(percent) => {
                let volume = (percent.clamp(0.0, 100.0) * 655.35).round() as u64;
                return (Method::PUT, "connect/volume", json!({"volume": volume}));
            }
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::Next => "skip_next",
            Self::Previous => "skip_prev",
            Self::Seek(_) => "seek_to",
        };
        let mut command = json!({
            "endpoint": endpoint,
            "logging_params": {"command_id": command_id},
        });
        if let Self::Seek(seconds) = self {
            command["value"] = json!((seconds.max(0.0) * 1000.0).round() as u64);
        }
        (Method::POST, "player/command", json!({"command": command}))
    }
}

/// Whether a dealer uri carries the account's cluster.
pub fn is_cluster_uri(uri: &str) -> bool {
    uri.ends_with("connect-state/v1/cluster")
}

/// The hidden device a client observes the cluster as.
pub(crate) fn observer_id(device_id: &str) -> String {
    let mut id = format!("hobs_{device_id}");
    id.truncate(OBSERVER_ID_LEN);
    id
}

/// Whether a device id is safe to put in a request path.
pub(crate) fn valid_device_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b':'))
}

/// What the active device is playing, unless that is `own_device` or nothing. `now_ms` is
/// used to place the track when the cluster does not say when it was sent.
pub(crate) fn playback(cluster: &Value, own_device: &str, now_ms: u64) -> Option<DevicePlayback> {
    let device_id = cluster["active_device_id"]
        .as_str()
        .filter(|id| valid_device_id(id) && *id != own_device)?;
    let device = cluster["devices"].get(device_id)?;
    let capabilities = &device["capabilities"];
    let able = |name: &str| capabilities[name].as_bool().unwrap_or(false);
    if !able("is_observable") {
        return None;
    }
    let state = &cluster["player_state"];
    let track = track(state)?;
    let paused = state["is_paused"].as_bool().unwrap_or(false)
        || !state["is_playing"].as_bool().unwrap_or(false);
    let mut position =
        unsigned_number(&state["position_as_of_timestamp"]).unwrap_or_default() as f64;
    if !paused && let Some(at) = unsigned_number(&state["timestamp"]) {
        let sent = unsigned_number(&cluster["server_timestamp_ms"]).unwrap_or(now_ms);
        let speed = state["playback_speed"]
            .as_f64()
            .filter(|speed| *speed > 0.0)
            .unwrap_or(1.0);
        position += sent.saturating_sub(at) as f64 * speed;
    }
    if let Some(duration) = track.duration_ms {
        position = position.min(duration as f64);
    }
    let allowed = |action: &str| {
        state["restrictions"][format!("disallow_{action}_reasons")]
            .as_array()
            .is_none_or(Vec::is_empty)
    };
    let controllable = able("is_controllable") && allowed("remote_control");
    Some(DevicePlayback {
        device_id: device_id.to_owned(),
        device_name: device["name"]
            .as_str()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or("another device")
            .to_owned(),
        paused,
        position: position / 1000.0,
        volume: (controllable && !able("disable_volume"))
            .then(|| unsigned_number(&device["volume"]).unwrap_or_default() as f64 / 655.35),
        controllable,
        can_skip_next: controllable && allowed("skipping_next"),
        can_skip_previous: controllable && allowed("skipping_prev"),
        can_seek: controllable && allowed("seeking"),
        track,
    })
}

/// The playing track. Its title is empty when the cluster only names the uri.
fn track(state: &Value) -> Option<TrackMetadata> {
    let track = &state["track"];
    let uri = track["uri"].as_str().filter(|uri| !uri.is_empty())?;
    let metadata = &track["metadata"];
    let text = |key: &str| {
        metadata[key]
            .as_str()
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    Some(TrackMetadata {
        uri: uri.to_owned(),
        title: text("title").unwrap_or_default(),
        artist_names: text("artist_name").into_iter().collect(),
        album: text("album_title"),
        duration_ms: unsigned_number(&state["duration"]).filter(|duration| *duration > 0),
        cover_url: text("image_large_url")
            .or_else(|| text("image_url"))
            .and_then(|url| match url.strip_prefix("spotify:image:") {
                Some(id) => Some(format!("https://i.scdn.co/image/{id}")),
                None => url.starts_with("https://").then_some(url),
            }),
        explicit: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cluster() -> Value {
        json!({
            "active_device_id": "phone",
            "server_timestamp_ms": "1700000030000",
            "player_state": {
                "timestamp": "1700000000000",
                "position_as_of_timestamp": "5000",
                "duration": "210000",
                "playback_speed": 1.0,
                "is_playing": true,
                "is_paused": false,
                "track": {
                    "uri": "spotify:track:3TO7bbrUKrOSPGRTB5MeCz",
                    "metadata": {
                        "title": "Song", "artist_name": "Artist", "album_title": "Album",
                        "image_url": "spotify:image:cover",
                    },
                },
                "restrictions": {"disallow_skipping_prev_reasons": ["no_prev_track"]},
            },
            "devices": {
                "phone": {
                    "device_id": "phone", "name": "Pixel", "volume": 32768,
                    "capabilities": {"is_observable": true, "is_controllable": true},
                },
            },
        })
    }

    #[test]
    fn another_devices_song_is_placed_by_the_time_since_its_last_update() {
        let playback = playback(&cluster(), "moosik", 0).unwrap();
        assert_eq!(playback.device_id, "phone");
        assert_eq!(playback.device_name, "Pixel");
        assert_eq!(playback.track.title, "Song");
        assert_eq!(playback.track.artist_names, ["Artist"]);
        assert_eq!(playback.track.duration_ms, Some(210_000));
        assert_eq!(
            playback.track.cover_url.as_deref(),
            Some("https://i.scdn.co/image/cover")
        );
        assert!(!playback.paused);
        assert!((playback.position - 35.0).abs() < 0.001);
        assert!((playback.volume.unwrap() - 50.0).abs() < 0.01);
        assert!(playback.can_skip_next && playback.can_seek);
        assert!(!playback.can_skip_previous);
    }

    #[test]
    fn a_paused_song_stays_where_it_was_and_a_finished_one_stops_at_its_end() {
        let mut paused = cluster();
        paused["player_state"]["is_paused"] = json!(true);
        let paused = playback(&paused, "moosik", 0).unwrap();
        assert!(paused.paused);
        assert!((paused.position - 5.0).abs() < 0.001);

        let mut ended = cluster();
        ended["server_timestamp_ms"] = json!("1700009999000");
        assert!((playback(&ended, "moosik", 0).unwrap().position - 210.0).abs() < 0.001);
    }

    #[test]
    fn this_device_and_idle_or_private_ones_are_not_another_device() {
        assert!(playback(&cluster(), "phone", 0).is_none());

        let mut idle = cluster();
        idle["active_device_id"] = json!("");
        assert!(playback(&idle, "moosik", 0).is_none());

        let mut empty = cluster();
        empty["player_state"] = json!({});
        assert!(playback(&empty, "moosik", 0).is_none());

        let mut private = cluster();
        private["devices"]["phone"]["capabilities"]["is_observable"] = json!(false);
        assert!(playback(&private, "moosik", 0).is_none());
    }

    #[test]
    fn a_device_that_refuses_control_only_shows_what_it_plays() {
        let mut locked = cluster();
        locked["devices"]["phone"]["capabilities"]["is_controllable"] = json!(false);
        let locked = playback(&locked, "moosik", 0).unwrap();
        assert!(!locked.controllable && !locked.can_skip_next && !locked.can_seek);
        assert_eq!(locked.volume, None);

        let mut fixed = cluster();
        fixed["devices"]["phone"]["capabilities"]["disable_volume"] = json!(true);
        let fixed = playback(&fixed, "moosik", 0).unwrap();
        assert!(fixed.controllable);
        assert_eq!(fixed.volume, None);
    }

    #[test]
    fn commands_use_spotifys_routes_and_units() {
        let (method, route, body) = DeviceCommand::Next.request("id");
        assert_eq!((method, route), (Method::POST, "player/command"));
        assert_eq!(body["command"]["endpoint"], "skip_next");
        assert_eq!(body["command"]["logging_params"]["command_id"], "id");

        let (_, _, body) = DeviceCommand::Seek(61.5).request("id");
        assert_eq!(body["command"]["endpoint"], "seek_to");
        assert_eq!(body["command"]["value"], 61_500);

        let (method, route, body) = DeviceCommand::Volume(100.0).request("id");
        assert_eq!((method, route), (Method::PUT, "connect/volume"));
        assert_eq!(body, json!({"volume": 65535}));
    }

    #[test]
    fn only_a_newer_slider_value_replaces_a_waiting_command() {
        assert!(DeviceCommand::Volume(2.0).replaces(&DeviceCommand::Volume(1.0)));
        assert!(DeviceCommand::Seek(2.0).replaces(&DeviceCommand::Seek(1.0)));
        assert!(!DeviceCommand::Next.replaces(&DeviceCommand::Next));
        assert!(!DeviceCommand::Seek(2.0).replaces(&DeviceCommand::Volume(1.0)));
    }

    #[test]
    fn observer_ids_fit_and_device_ids_cannot_escape_the_path() {
        let id = observer_id(&"a".repeat(40));
        assert_eq!(id.len(), OBSERVER_ID_LEN);
        assert!(id.starts_with("hobs_aaa"));
        assert!(valid_device_id("0d1841b0976bae2a3a310dd74c0f3df354899bc8"));
        assert!(!valid_device_id("../logout"));
        assert!(!valid_device_id(""));
        assert!(is_cluster_uri("hm://connect-state/v1/cluster"));
        assert!(!is_cluster_uri("hm://track-playback/v1/command"));
    }
}
