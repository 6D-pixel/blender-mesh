//! Render jobs: Phase 2 (one remote render) and Phase 3 (the scene is sent
//! automatically, cached by hash).
//!
//! 1. Someone calls the `render` tool on the coordinator
//!    (`mesh-llm plugins call blender-mesh render --input '{...}'`) with a
//!    `.blend` on the coordinator. The coordinator hashes it (SHA-256), offers
//!    it for download, and sends a `job` message (hash, frame range) to one
//!    worker on the `render` channel.
//! 2. The worker uses its cached copy of that hash, or pulls the scene from the
//!    coordinator over a mesh stream (see [`crate::transfer`]). It starts
//!    headless Blender for the range on its GPU, then answers `job_done` (the
//!    frame file names, or the error).
//! 3. The coordinator pulls each frame over a mesh stream and saves it under
//!    its output folder.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use mesh_llm_plugin::proto;
use mesh_llm_plugin::{
    PluginContext, PluginError, PluginResult, json_channel_message, json_reply_channel_message,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::render::{CHANNEL, log, now_ms, short};
use crate::settings::RenderSettings;
use crate::transfer::{self, Want};

pub const KIND_JOB: &str = "job";
pub const KIND_JOB_DONE: &str = "job_done";

// ------------------------------------------------------------------ messages

/// Coordinator → worker: render these frames of a scene.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Job {
    pub job_id: String,
    /// SHA-256 of the .blend; the worker pulls it from the coordinator unless cached.
    pub scene_sha256: String,
    /// File name, for logs only.
    pub scene_name: String,
    pub start: u32,
    pub end: u32,
    /// Overrides for the scene's render settings, the same for every worker.
    #[serde(default)]
    pub settings: RenderSettings,
}

/// Worker → coordinator: the job finished or failed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobDone {
    pub job_id: String,
    pub ok: bool,
    /// File names of the rendered frames, e.g. `frame_0060.png`.
    pub frames: Vec<String>,
    pub seconds: f64,
    pub error: Option<String>,
    /// "cached" or "fetched N MB in M ms".
    #[serde(default)]
    pub scene_transfer: Option<String>,
}

/// Input of the `render` tool.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct RenderArgs {
    /// Path of the .blend file on this machine; it is sent to the worker.
    pub scene: String,
    /// First frame to render.
    pub start: u32,
    /// Last frame to render; defaults to `start`.
    pub end: Option<u32>,
    /// Worker peer id; defaults to the only connected peer.
    pub peer_id: Option<String>,
    /// Override render settings (engine, samples, resolution, denoise);
    /// anything left out keeps the scene's own value.
    pub settings: Option<RenderSettings>,
}

/// Input of the `render_status` tool.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct StatusArgs {
    /// Show one job; all jobs when empty.
    pub job_id: Option<String>,
}

// ------------------------------------------------------------------ state

#[derive(Debug, Clone, Serialize)]
pub struct JobStatus {
    pub peer_id: String,
    pub scene: String,
    pub start: u32,
    pub end: u32,
    pub state: String,
    pub settings: RenderSettings,
    pub scene_transfer: Option<String>,
    pub render_seconds: Option<f64>,
    pub saved: Vec<String>,
    pub error: Option<String>,
}

fn peers() -> &'static Mutex<BTreeSet<String>> {
    static PEERS: OnceLock<Mutex<BTreeSet<String>>> = OnceLock::new();
    PEERS.get_or_init(Default::default)
}

fn jobs() -> &'static Mutex<BTreeMap<String, JobStatus>> {
    static JOBS: OnceLock<Mutex<BTreeMap<String, JobStatus>>> = OnceLock::new();
    JOBS.get_or_init(Default::default)
}

pub fn peer_up(peer_id: &str) {
    peers().lock().unwrap().insert(peer_id.to_string());
}

pub fn peer_down(peer_id: &str) {
    peers().lock().unwrap().remove(peer_id);
}

fn update_job(job_id: &str, change: impl FnOnce(&mut JobStatus)) {
    if let Some(status) = jobs().lock().unwrap().get_mut(job_id) {
        change(status);
    }
}

fn new_id(prefix: &str) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    format!(
        "{prefix}{:x}-{}",
        now_ms(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

// ------------------------------------------------------------------ paths and Blender

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map_or_else(std::env::temp_dir, PathBuf::from)
}

/// Where the coordinator saves frames: `BLENDER_MESH_OUTPUT` or `~/blender-mesh-output`.
fn output_root() -> PathBuf {
    std::env::var_os("BLENDER_MESH_OUTPUT")
        .map_or_else(|| home().join("blender-mesh-output"), PathBuf::from)
}

/// Where the worker renders: `BLENDER_MESH_WORK` or `<temp>/blender-mesh-jobs`.
pub(crate) fn work_root() -> PathBuf {
    std::env::var_os("BLENDER_MESH_WORK").map_or_else(
        || std::env::temp_dir().join("blender-mesh-jobs"),
        PathBuf::from,
    )
}

/// `BLENDER_MESH_BLENDER`, or where Blender 5.3 installs on each OS.
fn blender_exe() -> PathBuf {
    if let Some(path) = std::env::var_os("BLENDER_MESH_BLENDER") {
        return path.into();
    }
    if cfg!(target_os = "macos") {
        "/Applications/Blender.app/Contents/MacOS/Blender".into()
    } else if cfg!(windows) {
        r"C:\Program Files\Blender Foundation\Blender 5.3\blender.exe".into()
    } else {
        "blender".into()
    }
}

/// `BLENDER_MESH_GPU` (METAL, CUDA, OPTIX, HIP, ONEAPI), else METAL on macOS and CUDA elsewhere.
fn gpu_backend() -> String {
    std::env::var("BLENDER_MESH_GPU").unwrap_or_else(|_| {
        if cfg!(target_os = "macos") {
            "METAL"
        } else {
            "CUDA"
        }
        .to_string()
    })
}

/// Only plain ids and `frame_<digits>.png` names may name files on disk.
pub(crate) fn safe_job_id(job_id: &str) -> bool {
    !job_id.is_empty()
        && job_id.len() <= 64
        && job_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

pub(crate) fn safe_frame_name(name: &str) -> bool {
    name.strip_prefix("frame_")
        .and_then(|rest| rest.strip_suffix(".png"))
        .is_some_and(|digits| !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()))
}

/// Python run inside Blender after the scene loads: render on this machine's GPU.
fn gpu_python(backend: &str) -> String {
    format!(
        "import bpy; p = bpy.context.preferences.addons['cycles'].preferences; \
         p.compute_device_type = '{backend}'; p.refresh_devices(); \
         [setattr(d, 'use', d.type == '{backend}') for d in p.devices]; \
         [setattr(s.cycles, 'device', 'GPU') for s in bpy.data.scenes]"
    )
}

/// Arguments for `blender`: open the scene headless, switch to the GPU, apply
/// the job's render settings, render frames `start..=end` as PNGs into
/// `out_dir/frame_####.png`.
pub fn blender_args(
    scene: &str,
    out_dir: &Path,
    start: u32,
    end: u32,
    backend: &str,
    settings: &RenderSettings,
) -> Vec<OsString> {
    let mut pattern = out_dir.as_os_str().to_owned();
    pattern.push(std::path::MAIN_SEPARATOR_STR);
    pattern.push("frame_####");
    let mut args: Vec<OsString> = vec![
        "-b".into(),
        scene.into(),
        "--python-exit-code".into(),
        "1".into(),
        "--python-expr".into(),
        gpu_python(backend).into(),
    ];
    if let Some(python) = settings.python() {
        args.push("--python-expr".into());
        args.push(python.into());
    }
    args.extend::<[OsString; 11]>([
        "-o".into(),
        pattern,
        "-F".into(),
        "PNG".into(),
        "-x".into(),
        "1".into(),
        "-s".into(),
        start.to_string().into(),
        "-e".into(),
        end.to_string().into(),
        "-a".into(),
    ]);
    args
}

fn rendered_frames(dir: &Path) -> Vec<String> {
    let mut frames: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| safe_frame_name(name))
        .collect();
    frames.sort();
    frames
}

async fn run_blender(job: &Job, scene: &Path) -> Result<Vec<String>> {
    if !safe_job_id(&job.job_id) {
        bail!("bad job id {:?}", job.job_id);
    }
    if job.end < job.start {
        bail!("end frame {} is before start frame {}", job.end, job.start);
    }
    if let Err(error) = job.settings.validate() {
        bail!("bad render settings: {error}");
    }
    let dir = work_root().join(&job.job_id);
    std::fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
    let exe = blender_exe();
    let output = tokio::process::Command::new(&exe)
        .args(blender_args(
            &scene.to_string_lossy(),
            &dir,
            job.start,
            job.end,
            &gpu_backend(),
            &job.settings,
        ))
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .with_context(|| format!("start Blender at {}", exe.display()))?;
    let mut log_text = output.stdout;
    log_text.extend_from_slice(&output.stderr);
    let _ = std::fs::write(dir.join("blender.log"), &log_text);
    let frames = rendered_frames(&dir);
    let expected = (job.end - job.start + 1) as usize;
    if !output.status.success() || frames.len() != expected {
        let tail: String = String::from_utf8_lossy(&log_text)
            .lines()
            .rev()
            .take(6)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join(" | ");
        bail!(
            "Blender exited with {} and wrote {}/{} frames; log {}: {tail}",
            output.status,
            frames.len(),
            expected,
            dir.join("blender.log").display()
        );
    }
    Ok(frames)
}

// ------------------------------------------------------------------ coordinator

/// `render` tool: send a job to a worker. Returns at once; the frames arrive later.
pub async fn start_render(
    args: RenderArgs,
    context: &mut PluginContext<'_>,
) -> PluginResult<serde_json::Value> {
    let end = args.end.unwrap_or(args.start);
    if end < args.start {
        return Err(PluginError::invalid_params("end must not be before start"));
    }
    let peer_id = match args.peer_id {
        Some(peer) => peer,
        None => {
            let peers = peers().lock().unwrap();
            match peers.len() {
                1 => peers.iter().next().cloned().unwrap_or_default(),
                0 => return Err(PluginError::invalid_params("no worker is connected")),
                _ => {
                    return Err(PluginError::invalid_params(format!(
                        "several peers are connected, pass peer_id: {:?}",
                        *peers
                    )));
                }
            }
        }
    };
    let settings = args.settings.unwrap_or_default();
    settings.validate().map_err(PluginError::invalid_params)?;
    let scene = PathBuf::from(&args.scene);
    let hash_path = scene.clone();
    let sha256 = tokio::task::spawn_blocking(move || transfer::sha256_file(&hash_path))
        .await
        .map_err(|error| PluginError::internal(error.to_string()))?
        .map_err(|error| PluginError::invalid_params(format!("{error:#}")))?;
    transfer::offer_scene(&sha256, &scene);
    let job = Job {
        job_id: new_id("job-"),
        scene_sha256: sha256,
        scene_name: scene
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
        start: args.start,
        end,
        settings,
    };
    jobs().lock().unwrap().insert(
        job.job_id.clone(),
        JobStatus {
            peer_id: peer_id.clone(),
            scene: args.scene.clone(),
            start: job.start,
            end: job.end,
            state: "sent".into(),
            settings: job.settings.clone(),
            scene_transfer: None,
            render_seconds: None,
            saved: Vec::new(),
            error: None,
        },
    );
    let message = json_channel_message(CHANNEL, &peer_id, KIND_JOB, &job)
        .map_err(|error| PluginError::internal(error.to_string()))?;
    context.send_channel_message(message).await?;
    log(format!(
        "job {} -> {}: {} ({}) frames {}-{}",
        job.job_id,
        short(&peer_id),
        job.scene_name,
        &job.scene_sha256[..12],
        job.start,
        job.end
    ));
    Ok(serde_json::json!({
        "job_id": job.job_id,
        "worker": peer_id,
        "frames": format!("{}-{}", job.start, job.end),
        "scene_sha256": job.scene_sha256,
        "settings": job.settings,
        "output": output_root().join(&job.job_id).display().to_string(),
        "next": "check progress with the render_status tool",
    }))
}

/// `render_status` tool.
pub fn status(args: StatusArgs) -> serde_json::Value {
    let jobs = jobs().lock().unwrap();
    match args.job_id {
        Some(id) => serde_json::to_value(jobs.get(&id)).unwrap_or_default(),
        None => serde_json::to_value(&*jobs).unwrap_or_default(),
    }
}

/// Coordinator side of `job_done`: fetch every frame over a mesh stream.
pub fn on_job_done(done: JobDone, worker: String, context: PluginContext<'static>) {
    if !done.ok {
        log(format!(
            "job {} failed on {}: {}",
            done.job_id,
            short(&worker),
            done.error.as_deref().unwrap_or("unknown error")
        ));
        update_job(&done.job_id, |job| {
            job.state = "failed".into();
            job.error = done.error.clone();
            job.scene_transfer = done.scene_transfer.clone();
        });
        return;
    }
    log(format!(
        "job {} rendered on {} in {:.1} s (scene {}): {} frames, fetching",
        done.job_id,
        short(&worker),
        done.seconds,
        done.scene_transfer.as_deref().unwrap_or("?"),
        done.frames.len()
    ));
    update_job(&done.job_id, |job| {
        job.state = "fetching".into();
        job.scene_transfer = done.scene_transfer.clone();
        job.render_seconds = Some(done.seconds);
    });
    tokio::spawn(async move {
        let mut context = context;
        let mut failed = None;
        for frame in &done.frames {
            match fetch_frame(&mut context, &worker, &done.job_id, frame).await {
                Ok(path) => update_job(&done.job_id, |job| {
                    job.saved.push(path.display().to_string())
                }),
                Err(error) => {
                    log(format!(
                        "frame {frame} of {} failed: {error:#}",
                        done.job_id
                    ));
                    failed = Some(format!("{frame}: {error:#}"));
                    break;
                }
            }
        }
        update_job(&done.job_id, |job| match failed {
            Some(error) => {
                job.state = "failed".into();
                job.error = Some(error);
            }
            None => job.state = "done".into(),
        });
        if let Some(job) = jobs().lock().unwrap().get(&done.job_id) {
            log(format!(
                "job {} {}: {} frames saved",
                done.job_id,
                job.state,
                job.saved.len()
            ));
        }
    });
}

async fn fetch_frame(
    context: &mut PluginContext<'static>,
    worker: &str,
    job_id: &str,
    frame: &str,
) -> Result<PathBuf> {
    if !safe_job_id(job_id) || !safe_frame_name(frame) {
        bail!("refusing unsafe name {job_id}/{frame}");
    }
    let started = Instant::now();
    let want = Want::Frame {
        job_id: job_id.to_string(),
        frame: frame.to_string(),
    };
    let bytes = transfer::fetch(context, worker, &want).await?;
    let dir = output_root().join(job_id);
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(frame);
    std::fs::write(&path, &bytes)?;
    log(format!(
        "frame {frame} <- {}: {} KB in {} ms -> {}",
        short(worker),
        bytes.len() / 1024,
        started.elapsed().as_millis(),
        path.display()
    ));
    Ok(path)
}

// ------------------------------------------------------------------ worker

/// Worker side of `job`: render in the background, then answer `job_done`.
pub fn on_job(message: proto::ChannelMessage, mut context: PluginContext<'static>) -> Result<()> {
    let job: Job = serde_json::from_slice(&message.body)?;
    log(format!(
        "job {} <- {}: {} ({}) frames {}-{}",
        job.job_id,
        short(&message.source_peer_id),
        job.scene_name,
        job.scene_sha256.get(..12).unwrap_or(""),
        job.start,
        job.end
    ));
    tokio::spawn(async move {
        let started = Instant::now();
        let mut scene_transfer = None;
        let result = async {
            let (scene, how) =
                transfer::ensure_scene(&mut context, &message.source_peer_id, &job.scene_sha256)
                    .await?;
            scene_transfer = Some(how);
            run_blender(&job, &scene).await
        }
        .await;
        let seconds = started.elapsed().as_secs_f64();
        let done = match result {
            Ok(frames) => {
                log(format!(
                    "job {} rendered {} frames in {seconds:.1} s",
                    job.job_id,
                    frames.len()
                ));
                JobDone {
                    job_id: job.job_id.clone(),
                    ok: true,
                    frames,
                    seconds,
                    error: None,
                    scene_transfer: scene_transfer.clone(),
                }
            }
            Err(error) => {
                log(format!("job {} failed: {error:#}", job.job_id));
                JobDone {
                    job_id: job.job_id.clone(),
                    ok: false,
                    frames: Vec::new(),
                    seconds,
                    error: Some(format!("{error:#}")),
                    scene_transfer: scene_transfer.clone(),
                }
            }
        };
        let reply = match json_reply_channel_message(&message, KIND_JOB_DONE, &done) {
            Ok(reply) => reply,
            Err(error) => return log(format!("job {}: cannot build reply: {error}", job.job_id)),
        };
        if let Err(error) = context.send_channel_message(reply).await {
            log(format!(
                "job {}: cannot send job_done: {error:#}",
                job.job_id
            ));
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blender_args_render_range_on_gpu() {
        let args = blender_args(
            "/s/scene.blend",
            Path::new("/w/job-1"),
            5,
            9,
            "CUDA",
            &RenderSettings::default(),
        );
        let args: Vec<String> = args.into_iter().map(|a| a.into_string().unwrap()).collect();
        assert_eq!(&args[..2], ["-b", "/s/scene.blend"]);
        assert!(args[5].contains("compute_device_type = 'CUDA'"));
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(args[7], format!("/w/job-1{sep}frame_####"));
        assert_eq!(&args[args.len() - 5..], ["-s", "5", "-e", "9", "-a"]);
    }

    #[test]
    fn settings_add_a_second_python_step_before_output() {
        let settings = RenderSettings {
            samples: Some(16),
            ..Default::default()
        };
        let args = blender_args("/s.blend", Path::new("/w"), 1, 1, "METAL", &settings);
        let args: Vec<String> = args.into_iter().map(|a| a.into_string().unwrap()).collect();
        assert_eq!(args[6], "--python-expr");
        assert!(args[7].contains("s.cycles.samples = 16"));
        assert_eq!(args[8], "-o");
    }

    #[test]
    fn only_plain_names_reach_the_disk() {
        assert!(safe_frame_name("frame_0060.png"));
        assert!(!safe_frame_name("frame_.png"));
        assert!(!safe_frame_name("../frame_1.png"));
        assert!(!safe_frame_name("frame_1.png.exe"));
        assert!(safe_job_id("job-18f3a-0"));
        assert!(!safe_job_id("../x"));
        assert!(!safe_job_id(""));
    }

    #[test]
    fn job_messages_round_trip() {
        let job = Job {
            job_id: "job-1".into(),
            scene_sha256: "ab".repeat(32),
            scene_name: "s.blend".into(),
            start: 1,
            end: 3,
            settings: RenderSettings {
                samples: Some(8),
                ..Default::default()
            },
        };
        let message = json_channel_message(CHANNEL, "worker", KIND_JOB, &job).unwrap();
        assert_eq!(message.target_peer_id, "worker");
        assert_eq!(message.message_kind, KIND_JOB);
        assert_eq!(serde_json::from_slice::<Job>(&message.body).unwrap(), job);
    }

    #[test]
    fn rendered_frames_lists_only_frames_in_order() {
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "frame_0002.png",
            "frame_0001.png",
            "blender.log",
            "frame_x.png",
        ] {
            std::fs::write(dir.path().join(name), b"x").unwrap();
        }
        assert_eq!(
            rendered_frames(dir.path()),
            ["frame_0001.png", "frame_0002.png"]
        );
    }
}
