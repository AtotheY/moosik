//! The dealer WebSocket, shared by everything that needs Spotify's push channel.
//!
//! Spotify pushes the playback state machine for a play command and any remote
//! control command another device or app sends to this one over one connection per
//! access token. Sharing it means a persistent remote listener and the per-play
//! manifest watch see the same stream instead of racing two sockets for the same
//! device registration.

use std::{io::Read as _, time::Duration};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures_util::{SinkExt, StreamExt};
use reqwest::header::HeaderValue;
use serde_json::Value;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, protocol::WebSocketConfig};

use crate::{Error, Result};

const LIMIT: usize = 16 * 1024 * 1024;

/// One decoded push message: the dealer uri it arrived on and its payload as JSON.
#[derive(Clone, Debug)]
pub struct DealerMessage {
    pub uri: String,
    pub payload: Value,
}

pub(crate) struct Dealer {
    task: JoinHandle<()>,
    connection: tokio::sync::watch::Receiver<Option<String>>,
    /// Only the socket task holds the sender, so its end closes every subscriber.
    events: tokio::sync::broadcast::WeakSender<DealerMessage>,
}

impl Dealer {
    /// A dealer that never runs: for tests that only need the shape.
    #[cfg(test)]
    pub(crate) fn detached() -> Self {
        Self {
            task: tokio::spawn(std::future::pending()),
            connection: tokio::sync::watch::channel(None).1,
            events: tokio::sync::broadcast::channel(1).0.downgrade(),
        }
    }

    /// Opens the dealer connection. When the socket drops, subscribers see their channel
    /// close and the owning [`crate::Transport`] dials a new one on next use.
    pub(crate) async fn connect(access_token: &str, user_agent: &HeaderValue) -> Result<Self> {
        let mut url = url::Url::parse("wss://dealer.spotify.com/")
            .map_err(|_| Error::Invalid("Dealer URL"))?;
        url.query_pairs_mut()
            .append_pair("access_token", access_token);
        let mut request = url
            .as_str()
            .into_client_request()
            .map_err(|_| Error::Invalid("Dealer request"))?;
        request.headers_mut().insert(
            "origin",
            HeaderValue::from_static("https://open.spotify.com"),
        );
        request
            .headers_mut()
            .insert("user-agent", user_agent.clone());
        let mut config = WebSocketConfig::default();
        config.max_message_size = Some(LIMIT);
        let (socket, _) = tokio::time::timeout(
            Duration::from_secs(12),
            tokio_tungstenite::connect_async_with_config(request, Some(config), false),
        )
        .await
        .map_err(|_| Error::Timeout("Dealer connect"))?
        .map_err(|error| match error {
            tokio_tungstenite::tungstenite::Error::Http(response) => Error::Http {
                stage: "Dealer connect",
                status: response.status().as_u16(),
            },
            _ => Error::Network("Dealer connect"),
        })?;
        let (connection_tx, connection) = tokio::sync::watch::channel(None);
        let (events, _) = tokio::sync::broadcast::channel(256);
        let weak = events.downgrade();
        let task = tokio::spawn(pushes(socket, connection_tx, events));
        Ok(Self {
            task,
            connection,
            events: weak,
        })
    }

    /// The connection id Spotify assigned this socket, once it arrives.
    pub(crate) fn connection(&self) -> tokio::sync::watch::Receiver<Option<String>> {
        self.connection.clone()
    }

    /// Every decoded push from here on. Closes when the socket does, at once if it
    /// already has.
    pub(crate) fn subscribe(&self) -> tokio::sync::broadcast::Receiver<DealerMessage> {
        match self.events.upgrade() {
            Some(events) => events.subscribe(),
            None => tokio::sync::broadcast::channel(1).1,
        }
    }

    pub(crate) fn running(&self) -> bool {
        !self.task.is_finished()
    }
}

impl Drop for Dealer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn pushes(
    socket: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    connection_tx: tokio::sync::watch::Sender<Option<String>>,
    events: tokio::sync::broadcast::Sender<DealerMessage>,
) {
    use tokio_tungstenite::tungstenite::protocol::Message as WsMessage;

    let (mut output, mut input) = socket.split();
    let mut heartbeat = tokio::time::interval(Duration::from_secs(15));
    heartbeat.tick().await;
    loop {
        tokio::select! {
            _ = heartbeat.tick() => {
                if output
                    .send(WsMessage::Text(
                        serde_json::json!({"type": "ping"}).to_string().into(),
                    ))
                    .await
                    .is_err()
                {
                    break;
                }
            }
            incoming = input.next() => {
                let text = match incoming {
                    Some(Ok(WsMessage::Text(text))) => text,
                    Some(Ok(WsMessage::Ping(payload))) => {
                        if output.send(WsMessage::Pong(payload)).await.is_err() {
                            break;
                        }
                        continue;
                    }
                    Some(Ok(_)) => continue,
                    Some(Err(_)) | None => break,
                };
                let Some(reply) = handle_frame(&text, &connection_tx, &events) else {
                    break;
                };
                if let Some(reply) = reply
                    && output
                        .send(WsMessage::Text(reply.to_string().into()))
                        .await
                        .is_err()
                {
                    break;
                }
            }
        }
    }
}

/// Handles one frame: records the connection id, broadcasts every decoded payload,
/// and returns the reply the frame expects (if any). `None` means the frame was
/// unreadable and the connection should end.
fn handle_frame(
    text: &str,
    connection_tx: &tokio::sync::watch::Sender<Option<String>>,
    events: &tokio::sync::broadcast::Sender<DealerMessage>,
) -> Option<Option<Value>> {
    let value: Value = serde_json::from_str(text).ok()?;
    if let Some(id) = value
        .pointer("/headers/Spotify-Connection-Id")
        .or_else(|| value.pointer("/headers/x-spotify-connection-id"))
        .and_then(Value::as_str)
    {
        let _ = connection_tx.send(Some(id.to_owned()));
    }
    let reply = reply_for(&value);
    let uri = value["uri"].as_str().unwrap_or_default().to_owned();
    if let Some(payloads) = value["payloads"].as_array() {
        for payload in payloads {
            if let Some(payload) = decoded(payload) {
                let _ = events.send(DealerMessage {
                    uri: uri.clone(),
                    payload,
                });
            }
        }
    } else if let Some(payload) = decoded(&value) {
        let _ = events.send(DealerMessage { uri, payload });
    }
    Some(reply)
}

/// A payload arrives either as JSON or as a (possibly gzipped) base64 string.
fn decoded(payload: &Value) -> Option<Value> {
    if let Some(text) = payload.as_str() {
        return decode_payload(text);
    }
    if payload.is_object() || payload.is_array() {
        return Some(payload.clone());
    }
    None
}

fn decode_payload(value: &str) -> Option<Value> {
    if value.len() > LIMIT {
        return None;
    }
    if value.trim_start().starts_with('{') {
        return serde_json::from_str(value).ok();
    }
    let decoded = STANDARD.decode(value).ok()?;
    let reader: Box<dyn std::io::Read> = if decoded.starts_with(&[31, 139]) {
        Box::new(flate2::read::GzDecoder::new(decoded.as_slice()))
    } else if decoded.first() == Some(&120) {
        Box::new(flate2::read::ZlibDecoder::new(decoded.as_slice()))
    } else {
        Box::new(decoded.as_slice())
    };
    let mut bytes = Vec::new();
    reader.take(LIMIT as u64 + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() > LIMIT {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

/// The reply a dealer `request` frame expects, for tests and for the read loop.
pub(crate) fn reply_for(value: &Value) -> Option<Value> {
    match value["type"].as_str() {
        Some("ping") => Some(serde_json::json!({"type": "pong"})),
        Some("request") => value["key"].as_str().map(
            |key| serde_json::json!({"type": "reply", "key": key, "payload": {"success": true}}),
        ),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_ids_arrive_from_the_header() {
        let (tx, rx) = tokio::sync::watch::channel(None);
        let (events, _) = tokio::sync::broadcast::channel(4);
        let frame = r#"{"headers":{"Spotify-Connection-Id":"conn-1"},"type":"message"}"#;
        handle_frame(frame, &tx, &events);
        assert_eq!(*rx.borrow(), Some("conn-1".to_owned()));
    }

    #[test]
    fn payloads_are_broadcast_whether_they_arrive_json_or_encoded() {
        let (tx, _rx) = tokio::sync::watch::channel(None);
        let (events, mut reader) = tokio::sync::broadcast::channel(4);
        let plain = r#"{"payloads":[{"uri":"spotify:track:a"}],"type":"message",
            "uri":"hm://track-playback/v1/command"}"#;
        assert_eq!(handle_frame(plain, &tx, &events), Some(None));
        let encoded = r#"{"payloads":["eyJhIjoxfQ=="],"type":"message",
            "uri":"hm://connect-state/v1/cluster"}"#;
        assert_eq!(handle_frame(encoded, &tx, &events), Some(None));
        let first = reader.try_recv().unwrap();
        assert_eq!(first.uri, "hm://track-playback/v1/command");
        assert_eq!(first.payload["uri"], "spotify:track:a");
        let second = reader.try_recv().unwrap();
        assert_eq!(second.payload["a"], 1);
    }

    #[test]
    fn gzip_payloads_are_unpacked() {
        let (tx, _rx) = tokio::sync::watch::channel(None);
        let (events, mut reader) = tokio::sync::broadcast::channel(4);
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut encoder, br#"{"b":2}"#).unwrap();
        let gzipped = STANDARD.encode(encoder.finish().unwrap());
        let frame = format!(r#"{{"payloads":["{gzipped}"],"type":"message","uri":"hm://x"}}"#);
        handle_frame(&frame, &tx, &events);
        assert_eq!(reader.try_recv().unwrap().payload["b"], 2);
    }

    #[tokio::test]
    async fn subscribers_see_the_socket_close() {
        let (events, _) = tokio::sync::broadcast::channel::<DealerMessage>(4);
        let weak = events.downgrade();
        let (connection_tx, connection) = tokio::sync::watch::channel(None);
        let (end_tx, end_rx) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let _ = end_rx.await;
            drop((events, connection_tx));
        });
        let dealer = Dealer {
            task,
            connection,
            events: weak,
        };
        let mut before = dealer.subscribe();
        end_tx.send(()).unwrap();
        let closed = tokio::time::timeout(Duration::from_secs(2), before.recv()).await;
        assert!(matches!(
            closed,
            Ok(Err(tokio::sync::broadcast::error::RecvError::Closed))
        ));
        let mut after = dealer.subscribe();
        assert!(matches!(
            after.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Closed)
        ));
    }

    #[test]
    fn pings_are_answered_and_requests_are_acknowledged() {
        let ping = serde_json::json!({"type": "ping"});
        assert_eq!(reply_for(&ping), Some(serde_json::json!({"type": "pong"})));
        let request = serde_json::json!({"type": "request", "key": "k"});
        assert_eq!(
            reply_for(&request),
            Some(serde_json::json!({"type": "reply", "key": "k", "payload": {"success": true}}))
        );
        assert_eq!(reply_for(&serde_json::json!({"type": "message"})), None);
    }
}
