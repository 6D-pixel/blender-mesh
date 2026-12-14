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
//!
//! The host does not tell us who opened a stream, so every request carries
//! the job's secret token: the coordinator puts a random token in each `job`
//! message (signed, sent only to that worker), serves a scene only for a
//! token it issued for that scene, and a worker serves frames only to the
//! token of the job that rendered them. Files stream in pieces with a size
//! cap, straight to disk; a received scene is checked against its hash.
//! Scenes are cached on the worker under `<work>/scenes/<sha256>.blend`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, bail};
use mesh_llm_plugin::proto::{self, StreamMode, StreamPurpose};
use mesh_llm_plugin::{PluginContext, PluginError, PluginResult, bind_side_stream};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::job::{run_dir, safe_frame_name, safe_job_id, work_root};
use crate::render::{CHANNEL, log, now_ms, short};

const PLUGIN_NAME: &str = "blender-mesh";
/// Largest scene accepted (big scenes with packed textures fit).
pub const MAX_SCENE_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// Largest frame accepted.
pub const MAX_FRAME_BYTES: u64 = 512 * 1024 * 1024;
const PIECE: usize = 256 * 1024;
/// How long a stream we serve may wait for the other side to connect.
const ACCEPT_TIMEOUT: Duration = Duration::from_secs(60);

/// What a stream opener wants: sent as the stream's `metadata_json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Want {
    Frame {
        job_id: String,
        frame: String,
        token: String,
    },
    Scene {
        sha256: String,
        token: String,
    },
}

/// A fresh random token (256 bits, hex).
pub fn new_token() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("system random source");
    hex(&bytes)
}

pub fn safe_token(token: &str) -> bool {
    token.len() == 64 && token.chars().all(|c| c.is_ascii_hexdigit())
}

// ------------------------------------------------------------------ scenes

struct Offer {
    path: PathBuf,
    tokens: BTreeSet<String>,
}

/// Scenes this node offered for jobs: SHA-256 → path and the tokens allowed
/// to fetch it.
fn offered() -> &'static Mutex<BTreeMap<String, Offer>> {
    static OFFERED: OnceLock<Mutex<BTreeMap<String, Offer>>> = OnceLock::new();
    OFFERED.get_or_init(Default::default)
}

/// Let workers holding `token` fetch the scene with this hash.
pub fn offer_scene(sha256: &str, path: &Path, token: &str) {
    let mut offered = offered().lock().unwrap();
    let offer = offered.entry(sha256.to_string()).or_insert_with(|| Offer {
        path: path.to_path_buf(),
        tokens: BTreeSet::new(),
    });
    offer.path = path.to_path_buf();
    offer.tokens.insert(token.to_string());
}

/// The job using `token` ended: stop serving the scene for it.
pub fn withdraw_scene(sha256: &str, token: &str) {
    let mut offered = offered().lock().unwrap();
    if let Some(offer) = offered.get_mut(sha256) {
        offer.tokens.remove(token);
        if offer.tokens.is_empty() {
            offered.remove(sha256);
        }
    }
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

/// Path → (size, modification time, SHA-256).
type Verified = HashMap<PathBuf, (u64, SystemTime, String)>;

/// Files whose hash we checked, by size and modification time, so an
/// unchanged file isn't hashed again for every chunk.
fn verified() -> &'static Mutex<Verified> {
    static VERIFIED: OnceLock<Mutex<Verified>> = OnceLock::new();
    VERIFIED.get_or_init(Default::default)
}

/// SHA-256 of a file, reusing an earlier result while it is unchanged.
/// Hashes off the async threads.
pub async fn sha256_file_cached(path: &Path) -> Result<String> {
    let meta = tokio::fs::metadata(path)
        .await
        .with_context(|| format!("stat {}", path.display()))?;
    let key = (meta.len(), meta.modified()?);
    if let Some((len, modified, hash)) = verified().lock().unwrap().get(path)
        && (*len, *modified) == key
    {
        return Ok(hash.clone());
    }
    let owned = path.to_path_buf();
    let hash = tokio::task::spawn_blocking(move || sha256_file(&owned)).await??;
    verified()
        .lock()
        .unwrap()
        .insert(path.to_path_buf(), (key.0, key.1, hash.clone()));
    Ok(hash)
}

/// Where the worker keeps a scene with this hash.
pub fn cached_scene_path(sha256: &str) -> PathBuf {
    work_root().join("scenes").join(format!("{sha256}.blend"))
}

/// A temp name next to `path` no other task uses.
fn partial_path(path: &Path) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    path.with_extension(format!(
        "part-{:x}-{}",
        now_ms(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ))
}

/// Worker: make sure the scene is on disk, fetching it from the coordinator
/// when it isn't cached. Returns the path and how it got there.
pub async fn ensure_scene(
    context: &mut PluginContext<'static>,
    coordinator: &str,
    sha256: &str,
    token: &str,
) -> Result<(PathBuf, String)> {
    if !safe_sha256(sha256) {
        bail!("bad scene hash {sha256:?}");
    }
    let path = cached_scene_path(sha256);
    if path.is_file() && sha256_file_cached(&path).await? == sha256 {
        log(format!("scene {} cached, no upload", &sha256[..12]));
        return Ok((path, "cached".into()));
    }
    let started = Instant::now();
    tokio::fs::create_dir_all(path.parent().expect("cache dir")).await?;
    let partial = partial_path(&path);
    let want = Want::Scene {
        sha256: sha256.to_string(),
        token: token.to_string(),
    };
    let fetched = fetch_to_file(context, coordinator, &want, &partial, MAX_SCENE_BYTES).await;
    let (bytes, got) = match fetched {
        Ok(ok) => ok,
        Err(error) => {
            let _ = tokio::fs::remove_file(&partial).await;
            return Err(error.context("fetch scene"));
        }
    };
    if got != sha256 {
        let _ = tokio::fs::remove_file(&partial).await;
        bail!("scene hash mismatch: wanted {sha256}, got {got}");
    }
    // Another chunk may have cached it meanwhile; Windows can't rename over
    // an existing file, so replace it only if it is wrong.
    if path.is_file() && sha256_file_cached(&path).await.ok().as_deref() == Some(sha256) {
        let _ = tokio::fs::remove_file(&partial).await;
    } else {
        let _ = tokio::fs::remove_file(&path).await;
        if let Err(error) = tokio::fs::rename(&partial, &path).await {
            let _ = tokio::fs::remove_file(&partial).await;
            return Err(error).context("store scene");
        }
    }
    let how = format!(
        "fetched {:.1} MB in {} ms",
        bytes as f64 / 1e6,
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

/// Open a mesh stream to `peer` and write the file it sends for `want` to
/// `dest`, in pieces, refusing more than `max` bytes. Returns the size and
/// SHA-256. On error `dest` may be left partly written.
pub async fn fetch_to_file(
    context: &mut PluginContext<'static>,
    peer: &str,
    want: &Want,
    dest: &Path,
    max: u64,
) -> Result<(u64, String)> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let stream_id = format!(
        "xfer-{:x}-{}",
        now_ms(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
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
    if len > max {
        bail!("peer announced {len} bytes, the limit is {max}");
    }
    let mut file = tokio::fs::File::create(dest)
        .await
        .with_context(|| format!("create {}", dest.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; PIECE];
    let mut left = len;
    while left > 0 {
        let want_now = left.min(PIECE as u64) as usize;
        let got = read
            .read(&mut buffer[..want_now])
            .await
            .context("read bytes")?;
        if got == 0 {
            bail!("stream ended {left} bytes early");
        }
        hasher.update(&buffer[..got]);
        file.write_all(&buffer[..got]).await?;
        left -= got as u64;
    }
    file.flush().await?;
    Ok((len, hex(&hasher.finalize())))
}

/// Which local file answers `want`, if this node may send it. Errors are
/// sent to the peer, so they name no local paths.
fn file_for(want: &Want) -> std::result::Result<PathBuf, String> {
    match want {
        Want::Frame {
            job_id,
            frame,
            token,
        } => {
            if !safe_job_id(job_id) || !safe_frame_name(frame) || !safe_token(token) {
                return Err("bad job id, frame name or token".into());
            }
            run_dir(job_id, token)
                .map(|dir| dir.join(frame))
                .ok_or_else(|| format!("no frames for job {job_id} with that token"))
        }
        Want::Scene { sha256, token } => offered()
            .lock()
            .unwrap()
            .get(sha256)
            .filter(|offer| offer.tokens.contains(token))
            .map(|offer| offer.path.clone())
            .ok_or_else(|| format!("scene {sha256} is not offered for that token")),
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
            serde_json::from_str(json).map_err(|_| PluginError::invalid_params("bad request"))
        })?;
    let path = file_for(&want).map_err(PluginError::invalid_params)?;
    let (max, label) = match &want {
        Want::Frame { frame, .. } => (MAX_FRAME_BYTES, frame.clone()),
        Want::Scene { sha256, .. } => (MAX_SCENE_BYTES, format!("scene {}", &sha256[..12])),
    };
    let meta = tokio::fs::metadata(&path).await.map_err(|error| {
        log(format!("{label}: {}: {error}", path.display()));
        PluginError::invalid_params(format!("{label} is not available"))
    })?;
    if meta.len() > max {
        return Err(PluginError::invalid_params(format!("{label} is too large")));
    }
    if let Want::Scene { sha256, .. } = &want {
        let hash = sha256_file_cached(&path).await.map_err(|error| {
            log(format!("{label}: {error:#}"));
            PluginError::invalid_params(format!("{label} is not available"))
        })?;
        if hash != *sha256 {
            log(format!(
                "{label}: {} changed since it was offered",
                path.display()
            ));
            return Err(PluginError::invalid_params(format!(
                "{label} changed since it was offered"
            )));
        }
    }
    let listener = bind_side_stream(PLUGIN_NAME, &request.stream_id)
        .await
        .map_err(|error| PluginError::internal(error.to_string()))?;
    let response = listener.open_stream_response(&request);
    tokio::spawn(async move {
        let result: Result<u64> = async {
            let stream = tokio::time::timeout(ACCEPT_TIMEOUT, listener.accept())
                .await
                .context("peer never connected")??;
            let (_read, mut write) = stream.into_split();
            let mut file = tokio::fs::File::open(&path).await?;
            let len = file.metadata().await?.len();
            write.write_u64(len).await?;
            let mut buffer = vec![0; PIECE];
            let mut left = len;
            while left > 0 {
                let got = file
                    .read(&mut buffer[..left.min(PIECE as u64) as usize])
                    .await?;
                if got == 0 {
                    bail!("file shrank while sending");
                }
                write.write_all(&buffer[..got]).await?;
                left -= got as u64;
            }
            write.shutdown().await?;
            Ok(len)
        }
        .await;
        match result {
            Ok(len) => log(format!("{label} -> sent ({} KB)", len / 1024)),
            Err(error) => log(format!("{label} send failed: {error:#}")),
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
    fn scenes_are_served_only_for_their_tokens() {
        let hash = sha256_bytes(b"not offered");
        let token = new_token();
        let scene = |token: &str| {
            file_for(&Want::Scene {
                sha256: hash.clone(),
                token: token.into(),
            })
        };
        assert!(scene(&token).is_err());
        offer_scene(&hash, Path::new("/tmp/x.blend"), &token);
        assert_eq!(scene(&token).unwrap(), Path::new("/tmp/x.blend"));
        assert!(scene(&new_token()).is_err(), "another token gets nothing");
        withdraw_scene(&hash, &token);
        assert!(scene(&token).is_err(), "withdrawn when the job ends");
        assert!(
            file_for(&Want::Frame {
                job_id: "../x".into(),
                frame: "frame_1.png".into(),
                token: token.clone(),
            })
            .is_err()
        );
    }

    #[test]
    fn tokens_are_random_and_hex() {
        let (a, b) = (new_token(), new_token());
        assert_ne!(a, b);
        assert!(safe_token(&a) && safe_token(&b));
        assert!(!safe_token("short"));
    }

    #[test]
    fn want_is_tagged_json() {
        let json = serde_json::to_string(&Want::Scene {
            sha256: "ab".into(),
            token: "t".into(),
        })
        .unwrap();
        assert_eq!(json, r#"{"kind":"scene","sha256":"ab","token":"t"}"#);
    }
}
