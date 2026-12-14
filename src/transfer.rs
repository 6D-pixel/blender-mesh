//! Moving files between nodes over mesh streams (Phases 2 and 3).
//!
//! The side that wants a file opens a mesh stream to the peer that has it and
//! says which file in the stream's `metadata_json` (a [`Want`]). The peer's
//! host hands the stream to this plugin ([`serve`]), which writes an 8-byte
//! length and then the bytes. Mesh streams are one-way by default: bytes flow
//! from the side that accepts the stream to the side that opened it.
//!
//! - Frames: the coordinator pulls each rendered PNG from the worker.
//! - Scenes: the worker pulls the `.blend` from the coordinator, by SHA-256.
//!   The coordinator only serves scenes it offered for a job ([`offer_scene`]),
//!   and the worker checks the hash before using the file. Scenes are cached
//!   on the worker under `<work>/scenes/<sha256>.blend`, so each scene crosses
//!   the mesh once.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use mesh_llm_plugin::proto::{self, StreamMode, StreamPurpose};
use mesh_llm_plugin::{PluginContext, PluginError, PluginResult, bind_side_stream};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::job::{safe_frame_name, safe_job_id, work_root};
use crate::render::{CHANNEL, log, now_ms, short};

const PLUGIN_NAME: &str = "blender-mesh";
/// Refuse anything larger than this (big scenes with packed textures fit).
const MAX_BYTES: u64 = 4 * 1024 * 1024 * 1024;

/// What a stream opener wants: sent as the stream's `metadata_json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Want {
    Frame { job_id: String, frame: String },
    Scene { sha256: String },
}

// ------------------------------------------------------------------ scenes

/// Scenes this node offered for jobs: SHA-256 → path on this machine.
fn offered() -> &'static Mutex<BTreeMap<String, PathBuf>> {
    static OFFERED: OnceLock<Mutex<BTreeMap<String, PathBuf>>> = OnceLock::new();
    OFFERED.get_or_init(Default::default)
}

pub fn offer_scene(sha256: &str, path: &Path) {
    offered()
        .lock()
        .unwrap()
        .insert(sha256.to_string(), path.to_path_buf());
}

pub fn safe_sha256(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

pub fn sha256_bytes(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let mut file = std::fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 1 << 20];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex(&hasher.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Where the worker keeps a scene with this hash.
pub fn cached_scene_path(sha256: &str) -> PathBuf {
    work_root().join("scenes").join(format!("{sha256}.blend"))
}

/// Worker: make sure the scene is on disk, fetching it from the coordinator
/// when it isn't cached. Returns the path and how it got there.
pub async fn ensure_scene(
    context: &mut PluginContext<'static>,
    coordinator: &str,
    sha256: &str,
) -> Result<(PathBuf, String)> {
    if !safe_sha256(sha256) {
        bail!("bad scene hash {sha256:?}");
    }
    let path = cached_scene_path(sha256);
    if path.is_file() && sha256_file(&path)? == sha256 {
        log(format!("scene {} cached, no upload", &sha256[..12]));
        return Ok((path, "cached".into()));
    }
    let started = Instant::now();
    let bytes = fetch(
        context,
        coordinator,
        &Want::Scene {
            sha256: sha256.to_string(),
        },
    )
    .await
    .context("fetch scene")?;
    let got = sha256_bytes(&bytes);
    if got != sha256 {
        bail!("scene hash mismatch: wanted {sha256}, got {got}");
    }
    std::fs::create_dir_all(path.parent().expect("cache dir"))?;
    let partial = path.with_extension(format!("part-{}", now_ms()));
    std::fs::write(&partial, &bytes)?;
    std::fs::rename(&partial, &path)?;
    let how = format!(
        "fetched {:.1} MB in {} ms",
        bytes.len() as f64 / 1e6,
        started.elapsed().as_millis()
    );
    log(format!(
        "scene {} <- {}: {how}",
        &sha256[..12],
        short(coordinator)
    ));
    Ok((path, how))
}

// ------------------------------------------------------------------ streams

/// Open a mesh stream to `peer` and read the file it sends for `want`.
pub async fn fetch(
    context: &mut PluginContext<'static>,
    peer: &str,
    want: &Want,
) -> Result<Vec<u8>> {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let stream_id = format!(
        "xfer-{:x}-{}",
        now_ms(),
        COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let request = proto::OpenMeshStreamRequest {
        stream_id,
        target_peer_id: peer.to_string(),
        channel: CHANNEL.to_string(),
        purpose: StreamPurpose::BulkTransfer as i32,
        mode: StreamMode::RawBytes as i32,
        bidirectional: false,
        content_type: Some("application/octet-stream".into()),
        metadata_json: Some(serde_json::to_string(want)?),
        idle_timeout_ms: Some(60_000),
        ..Default::default()
    };
    let stream = context.connect_mesh_stream(request).await?;
    let (mut read, _write) = stream.into_split();
    let len = read.read_u64().await.context("read length")?;
    if len > MAX_BYTES {
        bail!("peer announced {len} bytes");
    }
    let mut bytes = vec![0; len as usize];
    read.read_exact(&mut bytes).await.context("read bytes")?;
    Ok(bytes)
}

/// Which local file answers `want`, if this node may send it.
fn file_for(want: &Want) -> std::result::Result<PathBuf, String> {
    match want {
        Want::Frame { job_id, frame } => {
            if !safe_job_id(job_id) || !safe_frame_name(frame) {
                return Err("bad job id or frame name".into());
            }
            Ok(work_root().join(job_id).join(frame))
        }
        Want::Scene { sha256 } => offered()
            .lock()
            .unwrap()
            .get(sha256)
            .cloned()
            .ok_or_else(|| format!("scene {sha256} was not offered by this node")),
    }
}

/// `on_open_stream` hook: send the file a peer asked for.
pub async fn serve(
    request: proto::OpenStreamRequest,
) -> PluginResult<Option<proto::OpenStreamResponse>> {
    let want: Want = request
        .metadata_json
        .as_deref()
        .ok_or_else(|| PluginError::invalid_params("mesh stream has no metadata"))
        .and_then(|json| {
            serde_json::from_str(json)
                .map_err(|error| PluginError::invalid_params(error.to_string()))
        })?;
    let path = file_for(&want).map_err(PluginError::invalid_params)?;
    let bytes = std::fs::read(&path)
        .map_err(|error| PluginError::invalid_params(format!("{}: {error}", path.display())))?;
    if let Want::Scene { sha256 } = &want
        && sha256_bytes(&bytes) != *sha256
    {
        return Err(PluginError::invalid_params(format!(
            "{} changed since it was offered",
            path.display()
        )));
    }
    let listener = bind_side_stream(PLUGIN_NAME, &request.stream_id)
        .await
        .map_err(|error| PluginError::internal(error.to_string()))?;
    let response = listener.open_stream_response(&request);
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    tokio::spawn(async move {
        let result: Result<()> = async {
            let stream = listener.accept().await?;
            let (_read, mut write) = stream.into_split();
            write.write_u64(bytes.len() as u64).await?;
            write.write_all(&bytes).await?;
            write.shutdown().await?;
            Ok(())
        }
        .await;
        match result {
            Ok(()) => log(format!("{name} -> sent ({} KB)", bytes.len() / 1024)),
            Err(error) => log(format!("{name} send failed: {error:#}")),
        }
    });
    Ok(Some(response))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_match_for_file_and_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scene.blend");
        std::fs::write(&path, b"BLENDER-v503").unwrap();
        let hash = sha256_file(&path).unwrap();
        assert_eq!(hash, sha256_bytes(b"BLENDER-v503"));
        assert!(safe_sha256(&hash));
        assert!(!safe_sha256("../etc/passwd"));
        assert!(!safe_sha256(&hash.to_uppercase()));
    }

    #[test]
    fn only_offered_scenes_are_served() {
        let hash = sha256_bytes(b"not offered");
        assert!(
            file_for(&Want::Scene {
                sha256: hash.clone()
            })
            .is_err()
        );
        offer_scene(&hash, Path::new("/tmp/x.blend"));
        assert_eq!(
            file_for(&Want::Scene { sha256: hash }).unwrap(),
            Path::new("/tmp/x.blend")
        );
        assert!(
            file_for(&Want::Frame {
                job_id: "../x".into(),
                frame: "frame_1.png".into()
            })
            .is_err()
        );
    }

    #[test]
    fn want_is_tagged_json() {
        let json = serde_json::to_string(&Want::Scene {
            sha256: "ab".into(),
        })
        .unwrap();
        assert_eq!(json, r#"{"kind":"scene","sha256":"ab"}"#);
    }
}
