//! Worker side of a render: run Blender for one chunk of frames.
//!
//! The coordinator ([`crate::schedule`]) sends a `job` message for each chunk
//! (scene hash, frame range, render settings). The worker uses its cached copy
//! of the scene or pulls it from the coordinator ([`crate::transfer`]), runs
//! headless Blender on its GPU, then answers `job_done` with the frame file
//! names or the error. The coordinator then pulls the frames.
//!
//! The coordinator renders its own chunks with the same [`run_blender`].

use std::collections::HashMap;
use std::ffi::OsString;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
#[cfg(test)]
use mesh_llm_plugin::json_channel_message;
use mesh_llm_plugin::proto;
use mesh_llm_plugin::{PluginContext, json_reply_channel_message};
use serde::{Deserialize, Serialize};

#[cfg(test)]
use crate::render::CHANNEL;
use crate::render::{log, now_ms, short};
use crate::settings::RenderSettings;
use crate::transfer;
use crate::worker::{self, blender_exe, gpu_backend};

pub const KIND_JOB: &str = "job";
pub const KIND_JOB_DONE: &str = "job_done";
pub const KIND_CANCEL: &str = "cancel";
/// Most frames one chunk may ask for.
pub const MAX_CHUNK_FRAMES: u32 = 10_000;
/// A worker keeps rendered frames this long for the coordinator to fetch.
const KEEP_RUNS: Duration = Duration::from_secs(3600);

/// Coordinator → worker: stop rendering this job (another copy won, or the
/// job was cancelled).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Cancel {
    pub job_id: String,
}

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
    /// Blender version the job needs, e.g. "5.3.1"; a worker with another
    /// version refuses the job, so every frame comes from the same Blender.
    #[serde(default)]
    pub blender_version: Option<String>,
    /// The job's secret: the worker shows it to fetch the scene, and serves
    /// the frames only to whoever shows it.
    #[serde(default)]
    pub token: String,
}

/// `frame_0060.png`: the name Blender gives frame 60 with `frame_####`.
pub fn frame_name(frame: u32) -> String {
    format!("frame_{frame:04}.png")
}

/// Every frame name a chunk `start..=end` must produce, in order.
pub fn expected_frames(start: u32, end: u32) -> Vec<String> {
    (start..=end).map(frame_name).collect()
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

pub(crate) fn new_id(prefix: &str) -> String {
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
pub(crate) fn output_root() -> PathBuf {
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
        // Never run Python embedded in a received .blend, whatever the
        // worker's Blender preferences say.
        "--disable-autoexec".into(),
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

/// One Blender at a time per machine: chunks for different jobs (or this
/// node's own) queue here instead of sharing the GPU.
fn gpu_slot() -> &'static tokio::sync::Semaphore {
    static SLOT: OnceLock<tokio::sync::Semaphore> = OnceLock::new();
    SLOT.get_or_init(|| tokio::sync::Semaphore::new(1))
}

/// Render `job`'s frames of `scene` into `dir` (which must be new).
/// Cancel by dropping the future: Blender is killed with it.
pub(crate) async fn run_blender(job: &Job, scene: &Path, dir: &Path) -> Result<Vec<String>> {
    if job.end < job.start {
        bail!("end frame {} is before start frame {}", job.end, job.start);
    }
    let count = u64::from(job.end) - u64::from(job.start) + 1;
    if count > u64::from(MAX_CHUNK_FRAMES) {
        bail!("{count} frames in one chunk; the limit is {MAX_CHUNK_FRAMES}");
    }
    if let Err(error) = job.settings.validate() {
        bail!("bad render settings: {error}");
    }
    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    let _slot = gpu_slot().acquire().await.context("GPU slot")?;
    let exe = blender_exe();
    let output = tokio::process::Command::new(&exe)
        .args(blender_args(
            &scene.to_string_lossy(),
            dir,
            job.start,
            job.end,
            &gpu_backend(),
            &job.settings,
        ))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        // Dropping the future (on cancel) kills Blender.
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("start Blender at {}", exe.display()))?
        .wait_with_output()
        .await
        .context("wait for Blender")?;
    let mut log_text = output.stdout;
    log_text.extend_from_slice(&output.stderr);
    let _ = std::fs::write(dir.join("blender.log"), &log_text);
    let frames = rendered_frames(dir);
    let expected = expected_frames(job.start, job.end);
    if !output.status.success() || frames != expected {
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
            "Blender exited with {} and wrote {}/{} expected frames: {tail}",
            output.status,
            frames.iter().filter(|f| expected.contains(f)).count(),
            expected.len(),
        );
    }
    Ok(frames)
}

/// Run `work` until it ends or `cancel` arrives for `key`; a cancel drops
/// the work (killing its Blender). A second run with a key that is still
/// running is refused.
pub(crate) async fn cancellable<T>(key: &str, work: impl Future<Output = Result<T>>) -> Result<T> {
    let Some(cancelled) = worker::register(key) else {
        bail!("{key} is already running");
    };
    let result = tokio::select! {
        result = work => result,
        () = cancelled.notified() => Err(anyhow::anyhow!("cancelled")),
    };
    worker::unregister(key);
    result
}

// ------------------------------------------------------------------ worker runs

/// (job id, token) → folder with the frames, and when it finished.
type Runs = HashMap<(String, String), (PathBuf, Instant)>;

/// Rendered frames kept for the coordinator.
fn runs() -> &'static Mutex<Runs> {
    static RUNS: OnceLock<Mutex<Runs>> = OnceLock::new();
    RUNS.get_or_init(Default::default)
}

/// The folder holding a finished job's frames, if `token` is that job's.
pub(crate) fn run_dir(job_id: &str, token: &str) -> Option<PathBuf> {
    runs()
        .lock()
        .unwrap()
        .get(&(job_id.to_string(), token.to_string()))
        .map(|(dir, _)| dir.clone())
}

/// A fresh folder for one render; never shared with another job.
pub(crate) fn new_run_dir() -> PathBuf {
    work_root().join("runs").join(new_id("r-"))
}

/// Forget runs older than [`KEEP_RUNS`] and delete their frames.
fn sweep_runs() {
    let old: Vec<PathBuf> = {
        let mut runs = runs().lock().unwrap();
        let expired: Vec<(String, String)> = runs
            .iter()
            .filter(|(_, (_, at))| at.elapsed() > KEEP_RUNS)
            .map(|(key, _)| key.clone())
            .collect();
        expired
            .into_iter()
            .filter_map(|key| runs.remove(&key).map(|(dir, _)| dir))
            .collect()
    };
    for dir in old {
        let _ = std::fs::remove_dir_all(dir);
    }
}

// ------------------------------------------------------------------ worker

/// Why this node won't render `job`, if it won't.
pub(crate) fn refuse(job: &Job, me: &worker::WorkerInfo) -> Result<()> {
    if !me.worker {
        bail!("this node is not a render worker (set worker = true in its [plugin.settings])");
    }
    if let Some(wanted) = &job.blender_version
        && wanted != &me.blender_version
    {
        bail!(
            "job needs Blender {wanted}, this node has {}",
            if me.blender_version.is_empty() {
                "none"
            } else {
                &me.blender_version
            }
        );
    }
    Ok(())
}

/// Worker side of `cancel`.
pub fn on_cancel(message: &proto::ChannelMessage) -> Result<()> {
    let cancel: Cancel = serde_json::from_slice(&message.body)?;
    // Keyed by sender: a peer can only stop jobs it sent.
    let was_running = worker::cancel(&format!("{}/{}", message.source_peer_id, cancel.job_id));
    log(format!(
        "cancel {} <- {}{}",
        cancel.job_id,
        short(&message.source_peer_id),
        if was_running { "" } else { " (not running)" }
    ));
    Ok(())
}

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
    sweep_runs();
    let key = format!("{}/{}", message.source_peer_id, job.job_id);
    tokio::spawn(async move {
        let started = Instant::now();
        let mut scene_transfer = None;
        let dir = new_run_dir();
        let result = cancellable(&key, async {
            if !safe_job_id(&job.job_id) || !transfer::safe_token(&job.token) {
                bail!("bad job id or token");
            }
            refuse(&job, &worker::local_info().await)?;
            let (scene, how) = transfer::ensure_scene(
                &mut context.owned(),
                &message.source_peer_id,
                &job.scene_sha256,
                &job.token,
            )
            .await?;
            scene_transfer = Some(how);
            run_blender(&job, &scene, &dir).await
        })
        .await;
        match &result {
            Ok(_) => {
                runs().lock().unwrap().insert(
                    (job.job_id.clone(), job.token.clone()),
                    (dir, Instant::now()),
                );
            }
            Err(_) => {
                let _ = std::fs::remove_dir_all(&dir);
            }
        }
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
        // Embedded Python stays off: the flag comes before the scene loads.
        assert_eq!(&args[..3], ["-b", "--disable-autoexec", "/s/scene.blend"]);
        assert!(args[6].contains("compute_device_type = 'CUDA'"));
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(args[8], format!("/w/job-1{sep}frame_####"));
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
        assert_eq!(args[7], "--python-expr");
        assert!(args[8].contains("s.cycles.samples = 16"));
        assert_eq!(args[9], "-o");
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
            blender_version: Some("5.3.1".into()),
            token: "ab".repeat(32),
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

    #[test]
    fn worker_refuses_when_not_opted_in_or_on_another_blender() {
        let job = Job {
            job_id: "j".into(),
            scene_sha256: String::new(),
            scene_name: String::new(),
            start: 1,
            end: 1,
            settings: RenderSettings::default(),
            blender_version: Some("5.3.1".into()),
            token: "ab".repeat(32),
        };
        let mut me = worker::WorkerInfo {
            worker: false,
            blender_version: "5.3.1".into(),
            ..Default::default()
        };
        assert!(
            refuse(&job, &me)
                .unwrap_err()
                .to_string()
                .contains("not a render worker")
        );
        me.worker = true;
        assert!(refuse(&job, &me).is_ok());
        me.blender_version = "5.2.0".into();
        let error = refuse(&job, &me).unwrap_err().to_string();
        assert!(
            error.contains("needs Blender 5.3.1") && error.contains("5.2.0"),
            "{error}"
        );
        // a job that names no version runs on any Blender
        let any = Job {
            blender_version: None,
            ..job
        };
        assert!(refuse(&any, &me).is_ok());
    }

    #[test]
    fn expected_frames_match_blenders_names() {
        assert_eq!(
            expected_frames(9, 11),
            ["frame_0009.png", "frame_0010.png", "frame_0011.png"]
        );
        assert_eq!(frame_name(12345), "frame_12345.png");
    }

    #[test]
    fn huge_or_reversed_chunks_are_refused_before_blender_runs() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut job = Job {
            job_id: "j".into(),
            scene_sha256: String::new(),
            scene_name: String::new(),
            start: 0,
            end: u32::MAX,
            settings: RenderSettings::default(),
            blender_version: None,
            token: String::new(),
        };
        let error = rt
            .block_on(run_blender(&job, Path::new("/none.blend"), dir.path()))
            .unwrap_err();
        assert!(error.to_string().contains("limit"), "{error}");
        job.start = 5;
        job.end = 4;
        assert!(
            rt.block_on(run_blender(&job, Path::new("/none.blend"), dir.path()))
                .is_err()
        );
    }

    #[test]
    fn frames_are_served_only_with_the_jobs_token() {
        let dir = PathBuf::from("/w/r-1");
        runs()
            .lock()
            .unwrap()
            .insert(("job-a".into(), "t1".into()), (dir.clone(), Instant::now()));
        assert_eq!(run_dir("job-a", "t1"), Some(dir));
        assert_eq!(run_dir("job-a", "t2"), None);
        assert_eq!(run_dir("job-b", "t1"), None);
    }
}
