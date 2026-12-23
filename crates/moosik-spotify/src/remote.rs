//! Turning Spotify's dealer pushes into player commands for Moosik.
//!
//! Another Spotify app — the phone, the desktop client, a third-party tool speaking
//! Spotify's API — controls Moosik by sending this device Connect commands. They
//! arrive on the dealer as `track-playback/v1/command` messages: a `replace_state`
//! that says which track to have in which state, and a `set_volume` that carries a
//! 0-65535 volume. This module reads those payloads; the app decides what each means
//! for its own queue.

use serde_json::Value;

use crate::{TrackMetadata, transport::unsigned_number};

/// A command another Spotify client sent to this device.
#[derive(Clone, Debug, PartialEq)]
pub enum RemoteCommand {
    /// Pause or resume whatever is playing.
    Pause(bool),
    /// Jump to a position, in seconds.
    Seek(f64),
    /// Set the volume, in percent 0-100.
    Volume(f64),
    /// Play this track, with an optional start position in seconds. The app decides
    /// whether that means switching tracks or just applying the pause state to the
    /// track it already has. `follows` is the uri of the track this one comes after when
    /// it is a step through the songs Moosik gave Spotify, or the radio Spotify adds to
    /// them; a request for something else has none. It is the same uri when the song is in
    /// the list twice in a row. `picked` is a song chosen from an album, a playlist or the
    /// like in a Spotify app.
    Play {
        track: TrackMetadata,
        paused: bool,
        start: Option<f64>,
        follows: Option<String>,
        picked: bool,
    },
}

/// The player commands inside one dealer payload; anything else is ignored.
pub fn commands(payload: &Value) -> Vec<RemoteCommand> {
    match payload["type"].as_str() {
        Some("set_volume") => volume(payload).into_iter().collect(),
        Some("replace_state") => replace_state(payload),
        _ => Vec::new(),
    }
}

/// Which dealer uris carry remote commands, for the listener's filter.
pub fn is_command_uri(uri: &str) -> bool {
    uri == "hm://track-playback/v1/command"
}

fn volume(payload: &Value) -> Option<RemoteCommand> {
    let raw = payload["volume"].as_u64()?;
    Some(RemoteCommand::Volume(raw as f64 / 655.35))
}

fn replace_state(payload: &Value) -> Vec<RemoteCommand> {
    let Some(state_ref) = payload.pointer("/state_ref") else {
        // No state to be in: playback was taken by another device.
        return vec![RemoteCommand::Pause(true)];
    };
    let parsed = (|| {
        let state_index = state_ref["state_index"].as_u64()?;
        let paused = state_ref
            .get("paused")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let start = unsigned_number(&payload["seek_to"])
            .filter(|ms| *ms < 86_400_000)
            .map(|ms| ms as f64 / 1000.0);
        let state_index = usize::try_from(state_index).ok()?;
        let states = payload.pointer("/state_machine/states")?.as_array()?;
        let state = states.get(state_index)?;
        let track_index = usize::try_from(state["track"].as_u64()?).ok()?;
        let tracks = payload.pointer("/state_machine/tracks")?.as_array()?;
        let selected = tracks.get(track_index)?;
        let track = track_metadata(selected)?;
        let picked = picked_context(selected);
        let follows = (!picked)
            .then(|| previous_track(states, tracks, state))
            .flatten()
            .filter(|previous| {
                *previous != track.uri || (start.is_none() && enters_state(payload, state))
            });
        Some(RemoteCommand::Play {
            track,
            paused,
            start,
            follows,
            picked,
        })
    })();
    parsed.into_iter().collect()
}

/// Whether a track plays from something picked in a Spotify app. Moosik only ever hands
/// Spotify single tracks and plain lists of them.
fn picked_context(track: &Value) -> bool {
    track
        .pointer("/metadata/context_uri")
        .and_then(Value::as_str)
        .and_then(|uri| uri.strip_prefix("spotify:")?.split(':').next())
        .is_some_and(|kind| {
            matches!(
                kind,
                "album" | "artist" | "collection" | "playlist" | "show" | "user"
            )
        })
}

/// Whether the command moves the device to `state` rather than changing the song it is
/// already on there. The only way to tell two copies of a song in a row apart.
fn enters_state(payload: &Value, state: &Value) -> bool {
    payload
        .pointer("/prev_state_ref/state_id")
        .and_then(Value::as_str)
        .is_some_and(|from| state["state_id"].as_str().is_some_and(|to| to != from))
}

/// The uri of the track before `state`, by the state machine's own way back.
fn previous_track(states: &[Value], tracks: &[Value], state: &Value) -> Option<String> {
    let transitions = &state["transitions"];
    let index = ["show_prev", "skip_prev"]
        .iter()
        .find_map(|way| transitions[way]["state_index"].as_u64())?;
    let previous = states.get(usize::try_from(index).ok()?)?;
    let track = tracks.get(usize::try_from(previous["track"].as_u64()?).ok()?)?;
    track
        .pointer("/metadata/uri")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// The metadata a state machine track carries; the same shape Moosik's own play
/// commands echo back, so one reader covers both.
fn track_metadata(track: &Value) -> Option<TrackMetadata> {
    let metadata = &track["metadata"];
    let uri = metadata["uri"].as_str()?;
    let uri = crate::resource_uri(uri).filter(|uri| uri.starts_with("spotify:track:"))?;
    let title = metadata["name"]
        .as_str()
        .or_else(|| metadata["title"].as_str())
        .unwrap_or(uri.as_str());
    let artist_names = metadata["authors"]
        .as_array()
        .or_else(|| metadata["artists"].as_array())
        .map(|artists| {
            artists
                .iter()
                .filter_map(|artist| {
                    artist["name"]
                        .as_str()
                        .or_else(|| artist.as_str())
                        .map(str::to_owned)
                })
                .collect()
        })
        .unwrap_or_default();
    Some(TrackMetadata {
        uri: uri.to_owned(),
        title: title.to_owned(),
        artist_names,
        album: metadata["album_title"]
            .as_str()
            .or_else(|| metadata.pointer("/album/name").and_then(Value::as_str))
            .map(str::to_owned),
        duration_ms: metadata["duration"]
            .as_u64()
            .or_else(|| metadata["duration_ms"].as_u64()),
        cover_url: metadata["images"]
            .as_array()
            .and_then(|images| images.first())
            .and_then(|image| image["url"].as_str())
            .or_else(|| metadata["image_url"].as_str())
            .map(str::to_owned),
        explicit: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn replace_state(track_uri: &str, paused: bool) -> Value {
        json!({
            "type": "replace_state",
            "state_ref": {"state_index": 1, "paused": paused},
            "state_machine": {
                "state_machine_id": "machine",
                "states": [
                    {"state_id": "other", "track": 0},
                    {"state_id": "wanted", "track": 1},
                ],
                "tracks": [
                    {"metadata": {"uri": "spotify:track:3TO7bbrUKrOSPGRTB5MeCz"}},
                    {"metadata": {
                        "uri": track_uri, "name": "Song", "album_title": "Album",
                        "authors": [{"name": "First"}, {"name": "Second"}],
                        "duration": 210000,
                        "images": [{"url": "https://i.scdn.co/image/cover"}],
                    }},
                ],
            },
        })
    }

    #[test]
    fn a_replace_state_becomes_a_play_command() {
        let commands = commands(&replace_state(
            "spotify:track:3TO7bbrUKrOSPGRTB5MeCz",
            false,
        ));
        assert_eq!(
            commands,
            vec![RemoteCommand::Play {
                track: TrackMetadata {
                    uri: "spotify:track:3TO7bbrUKrOSPGRTB5MeCz".into(),
                    title: "Song".into(),
                    artist_names: vec!["First".into(), "Second".into()],
                    album: Some("Album".into()),
                    duration_ms: Some(210_000),
                    cover_url: Some("https://i.scdn.co/image/cover".into()),
                    explicit: false,
                },
                paused: false,
                start: None,
                follows: None,
                picked: false,
            }]
        );
    }

    #[test]
    fn the_same_track_paused_is_a_pause_with_a_seek() {
        let mut payload = replace_state("spotify:track:3TO7bbrUKrOSPGRTB5MeCz", true);
        payload["seek_to"] = json!(90_000);
        assert_eq!(
            commands(&payload),
            vec![RemoteCommand::Play {
                track: TrackMetadata {
                    uri: "spotify:track:3TO7bbrUKrOSPGRTB5MeCz".into(),
                    title: "Song".into(),
                    artist_names: vec!["First".into(), "Second".into()],
                    album: Some("Album".into()),
                    duration_ms: Some(210_000),
                    cover_url: Some("https://i.scdn.co/image/cover".into()),
                    explicit: false,
                },
                paused: true,
                start: Some(90.0),
                follows: None,
                picked: false,
            }]
        );
    }

    fn follows(payload: &Value) -> Option<String> {
        match commands(payload).remove(0) {
            RemoteCommand::Play { follows, .. } => follows,
            command => panic!("expected a play, got {command:?}"),
        }
    }

    #[test]
    fn a_skip_names_the_track_it_came_from() {
        let mut payload = replace_state("spotify:track:4uLU6hMCjMI75M1A2tKUQC", false);
        let machine = &mut payload["state_machine"];
        machine["states"][1]["transitions"] = json!({"show_prev": {"state_index": 0}});
        machine["tracks"][1]["metadata"]["context_uri"] =
            json!("spotify:internal:harmony-play-tracks");
        let from = Some("spotify:track:3TO7bbrUKrOSPGRTB5MeCz".to_owned());
        assert_eq!(follows(&payload), from);

        payload["state_machine"]["states"][1]["transitions"] =
            json!({"show_prev": null, "skip_prev": {"state_index": 0}});
        assert_eq!(follows(&payload), from);
    }

    #[test]
    fn a_song_picked_from_a_playlist_is_not_a_skip() {
        let mut payload = replace_state("spotify:track:4uLU6hMCjMI75M1A2tKUQC", false);
        let machine = &mut payload["state_machine"];
        machine["states"][1]["transitions"] = json!({"show_prev": {"state_index": 0}});
        machine["tracks"][1]["metadata"]["context_uri"] =
            json!("spotify:playlist:37i9dQZF1DXcBWIGoYBM5M");
        assert_eq!(follows(&payload), None);
        assert!(matches!(
            commands(&payload)[..],
            [RemoteCommand::Play { picked: true, .. }]
        ));
    }

    #[test]
    fn the_same_song_twice_in_a_row_follows_itself_only_when_entered() {
        let uri = "spotify:track:3TO7bbrUKrOSPGRTB5MeCz";
        let mut payload = replace_state(uri, false);
        payload["state_machine"]["states"][1]["transitions"] =
            json!({"show_prev": {"state_index": 0}});
        payload["prev_state_ref"] = json!({"state_id": "other"});
        assert_eq!(follows(&payload).as_deref(), Some(uri));

        payload["seek_to"] = json!("0");
        assert_eq!(follows(&payload), None);

        payload["seek_to"] = Value::Null;
        payload["prev_state_ref"] = json!({"state_id": "wanted"});
        assert_eq!(follows(&payload), None);
    }

    #[test]
    fn a_restarted_track_does_not_follow_itself() {
        let mut payload = replace_state("spotify:track:3TO7bbrUKrOSPGRTB5MeCz", false);
        payload["state_machine"]["states"][1]["transitions"] =
            json!({"skip_prev": {"state_index": 1}});
        assert_eq!(follows(&payload), None);
    }

    #[test]
    fn a_cleared_state_pauses_the_device() {
        let payload = json!({"type": "replace_state"});
        assert_eq!(commands(&payload), vec![RemoteCommand::Pause(true)]);
    }

    #[test]
    fn volume_scales_from_sixteen_bits() {
        let payload = json!({"type": "set_volume", "volume": 32768});
        let Some(RemoteCommand::Volume(percent)) = commands(&payload).first().cloned() else {
            panic!("expected a volume command");
        };
        assert!((percent - 32768.0 / 655.35).abs() < f64::EPSILON);
    }

    #[test]
    fn unknown_commands_are_ignored() {
        assert!(commands(&json!({"type": "logout"})).is_empty());
        assert!(commands(&json!({})).is_empty());
        assert!(
            commands(&json!({"type": "replace_state", "state_ref": {"state_index": 0}})).is_empty()
        );
    }

    #[test]
    fn only_track_uris_become_plays() {
        let mut payload = replace_state("spotify:album:3TO7bbrUKrOSPGRTB5MeCz", false);
        payload["state_machine"]["tracks"][1]["metadata"]["uri"] =
            json!("spotify:album:3TO7bbrUKrOSPGRTB5MeCz");
        assert!(commands(&payload).is_empty());
    }

    #[test]
    fn command_uris_are_recognised() {
        assert!(is_command_uri("hm://track-playback/v1/command"));
        assert!(!is_command_uri("hm://connect-state/v1/cluster"));
    }
}
