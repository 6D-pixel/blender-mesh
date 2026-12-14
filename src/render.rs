//! Messaging between nodes on the `render` mesh channel.
//!
//! Phase 1 is ping/pong; Phase 2 job messages are handled in [`crate::job`].
//!
//! On every `PeerUp` the plugin logs the peer and sends it a `ping`. A plugin
//! receiving a `ping` answers with a `pong`; the sender logs the round trip.
//! Peers that don't run blender-mesh drop the ping (the host only delivers a
//! channel message to a plugin with the same name that declares the channel).
//!
//! Logs go to stderr, which `mesh-llm serve` inherits. Stdout carries the
//! plugin protocol, so never print to it.

use std::future::Future;
use std::pin::Pin;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use mesh_llm_plugin::proto::{self, mesh_event::Kind};
use mesh_llm_plugin::{PluginContext, json_channel_message, json_reply_channel_message};
use serde::{Deserialize, Serialize};

pub const CHANNEL: &str = "render";
pub const KIND_PING: &str = "ping";
pub const KIND_PONG: &str = "pong";

type HookFuture<'a> = Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ping {
    pub sent_at_ms: u64,
    /// The sender's Blender, GPUs and whether it renders jobs.
    #[serde(default)]
    pub info: Option<crate::worker::WorkerInfo>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pong {
    /// Echoed from the ping, so the sender can work out the round trip.
    pub ping_sent_at_ms: u64,
    #[serde(default)]
    pub info: Option<crate::worker::WorkerInfo>,
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

pub(crate) fn short(peer_id: &str) -> &str {
    peer_id.get(..10).unwrap_or(peer_id)
}

pub(crate) fn log(line: impl AsRef<str>) {
    eprintln!("[blender-mesh] {}", line.as_ref());
}

/// The ping to send to `peer_id`.
pub fn ping_message(
    peer_id: &str,
    sent_at_ms: u64,
    info: Option<crate::worker::WorkerInfo>,
) -> Result<proto::ChannelMessage> {
    Ok(json_channel_message(
        CHANNEL,
        peer_id,
        KIND_PING,
        &Ping { sent_at_ms, info },
    )?)
}

/// " (worker, Blender 5.3.1, GTX 1050 Ti)" for logs.
fn describe(info: Option<&crate::worker::WorkerInfo>) -> String {
    let Some(info) = info else {
        return String::new();
    };
    format!(
        " ({}, Blender {}, {})",
        if info.worker {
            "worker"
        } else {
            "not a worker"
        },
        if info.blender_version.is_empty() {
            "?"
        } else {
            &info.blender_version
        },
        if info.gpus.is_empty() {
            "no GPU found".to_string()
        } else {
            info.gpus.join(" + ")
        },
    )
}

/// What to send back for an incoming channel message, if anything.
pub fn reply_to(
    message: &proto::ChannelMessage,
    info: Option<crate::worker::WorkerInfo>,
) -> Result<Option<proto::ChannelMessage>> {
    if message.channel != CHANNEL || message.message_kind != KIND_PING {
        return Ok(None);
    }
    let ping: Ping = serde_json::from_slice(&message.body)?;
    let pong = Pong {
        ping_sent_at_ms: ping.sent_at_ms,
        info,
    };
    Ok(Some(json_reply_channel_message(message, KIND_PONG, &pong)?))
}

/// `on_mesh_event` hook: log peers coming and going, and ping each new peer.
pub fn on_mesh_event<'a>(
    event: proto::MeshEvent,
    context: &'a mut PluginContext<'_>,
) -> HookFuture<'a> {
    Box::pin(async move {
        let kind = Kind::try_from(event.kind).unwrap_or(Kind::Unspecified);
        let Some(peer) = event.peer else {
            return Ok(());
        };
        match kind {
            Kind::PeerUp => {
                log(format!(
                    "peer up: {} vram={:.1} GiB role={:?} version={}",
                    peer.peer_id,
                    peer.vram_bytes as f64 / (1u64 << 30) as f64,
                    peer.role,
                    peer.version,
                ));
                if peer.peer_id.is_empty() || peer.peer_id == event.local_peer_id {
                    return Ok(());
                }
                // Probing Blender can take a while the first time; don't hold the hook.
                let mut context = context.owned();
                tokio::spawn(async move {
                    let info = crate::worker::local_info().await;
                    let sent = match ping_message(&peer.peer_id, now_ms(), Some(info)) {
                        Ok(message) => context.send_channel_message(message).await,
                        Err(error) => Err(error),
                    };
                    match sent {
                        Ok(()) => log(format!("ping -> {}", short(&peer.peer_id))),
                        Err(error) => log(format!(
                            "ping -> {} failed: {error:#}",
                            short(&peer.peer_id)
                        )),
                    }
                });
            }
            Kind::PeerDown => {
                crate::schedule::peer_down(&peer.peer_id);
                log(format!("peer down: {}", peer.peer_id));
            }
            _ => {}
        }
        Ok(())
    })
}

/// `on_channel_message` hook: answer pings, log pongs, hand job messages to [`crate::job`].
pub fn on_channel_message<'a>(
    message: proto::ChannelMessage,
    context: &'a mut PluginContext<'_>,
) -> HookFuture<'a> {
    Box::pin(async move {
        match message.message_kind.as_str() {
            KIND_PING => {
                let ping: Ping = serde_json::from_slice(&message.body)?;
                log(format!(
                    "ping <- {}{}",
                    short(&message.source_peer_id),
                    describe(ping.info.as_ref())
                ));
                crate::schedule::peer_has_plugin(&message.source_peer_id, ping.info);
                let mut context = context.owned();
                tokio::spawn(async move {
                    let info = crate::worker::local_info().await;
                    let sent = match reply_to(&message, Some(info)) {
                        Ok(Some(reply)) => context.send_channel_message(reply).await,
                        Ok(None) => Ok(()),
                        Err(error) => Err(error),
                    };
                    if let Err(error) = sent {
                        log(format!(
                            "pong -> {} failed: {error:#}",
                            short(&message.source_peer_id)
                        ));
                    }
                });
            }
            KIND_PONG => {
                let pong: Pong = serde_json::from_slice(&message.body)?;
                log(format!(
                    "pong <- {} rtt={} ms{}",
                    short(&message.source_peer_id),
                    now_ms().saturating_sub(pong.ping_sent_at_ms),
                    describe(pong.info.as_ref()),
                ));
                crate::schedule::peer_has_plugin(&message.source_peer_id, pong.info);
            }
            crate::job::KIND_CANCEL => crate::job::on_cancel(&message)?,
            crate::job::KIND_JOB => crate::job::on_job(message, context.owned())?,
            crate::job::KIND_JOB_DONE => {
                let done: crate::job::JobDone = serde_json::from_slice(&message.body)?;
                crate::schedule::on_job_done(done, message.source_peer_id.clone());
            }
            other => log(format!(
                "ignoring {CHANNEL} message kind {other:?} from {}",
                short(&message.source_peer_id)
            )),
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ping_targets_one_peer_on_render_channel() {
        let ping = ping_message("abc123", 42, None).unwrap();
        assert_eq!(ping.channel, CHANNEL);
        assert_eq!(ping.target_peer_id, "abc123");
        assert_eq!(ping.message_kind, KIND_PING);
        let body: Ping = serde_json::from_slice(&ping.body).unwrap();
        assert_eq!(
            body,
            Ping {
                sent_at_ms: 42,
                info: None
            }
        );
    }

    #[test]
    fn ping_gets_pong_addressed_back_to_sender() {
        let mut ping = ping_message("me", 1234, None).unwrap();
        ping.source_peer_id = "sender".into();
        ping.correlation_id = "c1".into();
        let pong = reply_to(&ping, None).unwrap().expect("a pong");
        assert_eq!(pong.channel, CHANNEL);
        assert_eq!(pong.target_peer_id, "sender");
        assert_eq!(pong.correlation_id, "c1");
        assert_eq!(pong.message_kind, KIND_PONG);
        let body: Pong = serde_json::from_slice(&pong.body).unwrap();
        assert_eq!(body.ping_sent_at_ms, 1234);
    }

    #[test]
    fn non_ping_gets_no_reply() {
        let mut pong = ping_message("x", 1, None).unwrap();
        pong.message_kind = KIND_PONG.into();
        assert!(reply_to(&pong, None).unwrap().is_none());
    }

    #[test]
    fn old_pings_without_info_still_parse() {
        let ping: Ping = serde_json::from_str(r#"{"sent_at_ms":5}"#).unwrap();
        assert_eq!(ping.info, None);
        let info = crate::worker::WorkerInfo {
            worker: true,
            blender_version: "5.3.1".into(),
            gpus: vec!["Apple M2".into()],
            ..Default::default()
        };
        let back: Ping =
            serde_json::from_slice(&ping_message("p", 5, Some(info.clone())).unwrap().body)
                .unwrap();
        assert_eq!(back.info, Some(info));
    }
}
