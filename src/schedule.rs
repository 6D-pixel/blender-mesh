//! Phase 4: split one render job across every worker, the coordinator included.
//!
//! The coordinator cuts the frame range into chunks and keeps each worker busy
//! with exactly one chunk at a time. When a worker finishes, it gets the next
//! waiting chunk at once, so faster workers end up rendering more chunks; no
//! speed estimate is needed.
//!
//! - Workers are this node ("local") plus peers that answered our ping, which
//!   proves they run blender-mesh.
//! - A chunk whose worker leaves the mesh, reports an error or runs past the
//!   chunk timeout goes back to waiting. A worker that fails twice is dropped.
//! - Endgame: when nothing is waiting, an idle worker that is measurably
//!   faster than the one running a chunk renders that chunk too. The first
//!   copy to finish wins; the other is ignored.
//! - When every chunk is in, ffmpeg joins the frames into `video.mp4`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use mesh_llm_plugin::{PluginContext, PluginError, PluginResult, json_channel_message};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::job::{Job, JobDone, KIND_JOB, new_id, output_root, run_blender, safe_frame_name};
use crate::render::{CHANNEL, log, short};
use crate::settings::RenderSettings;
use crate::transfer::{self, Want};

/// The coordinator's own worker name.
pub const LOCAL: &str = "local";
const MAX_WORKER_FAILURES: u32 = 2;
const MAX_CHUNK_FAILURES: u32 = 3;

// ------------------------------------------------------------------ tool inputs

/// Input of the `render` tool.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct RenderArgs {
    /// Path of the .blend file on this machine; it is sent to the workers.
    pub scene: String,
    /// First frame to render.
    pub start: u32,
    /// Last frame to render; defaults to `start`.
    pub end: Option<u32>,
    /// Frames per chunk (default 4). Smaller chunks balance better, larger
    /// chunks pay Blender's start-up cost less often.
    pub chunk_size: Option<u32>,
    /// Peer ids to use; defaults to every peer running blender-mesh.
    pub workers: Option<Vec<String>>,
    /// Also render on this machine (default true).
    pub use_local: Option<bool>,
    /// Give a chunk to someone else after this many seconds (default 1800).
    pub chunk_timeout_secs: Option<u64>,
    /// Frames per second of the joined video (default 24).
    pub fps: Option<u32>,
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

#[derive(Debug, Clone, PartialEq)]
enum ChunkState {
    Waiting,
    Running,
    Done { by: String },
}

#[derive(Debug, Clone)]
struct Chunk {
    start: u32,
    end: u32,
    state: ChunkState,
    failures: u32,
}

impl Chunk {
    fn frames(&self) -> u32 {
        self.end - self.start + 1
    }
}

#[derive(Debug, Clone)]
struct Attempt {
    job_id: String,
    chunk: usize,
    worker: String,
    started: Instant,
    /// Frames were rendered and are being fetched; don't time this out.
    fetching: bool,
}

#[derive(Debug, Default, Clone, Serialize)]
struct WorkerStats {
    chunks: u32,
    frames: u32,
    render_seconds: f64,
    failures: u32,
    dropped: bool,
}

impl WorkerStats {
    fn seconds_per_frame(&self) -> Option<f64> {
        (self.frames > 0).then(|| self.render_seconds / f64::from(self.frames))
    }
}

#[derive(Debug)]
struct RunJob {
    scene: PathBuf,
    scene_sha256: String,
    scene_name: String,
    settings: RenderSettings,
    fps: u32,
    first: u32,
    chunk_timeout: Duration,
    chunks: Vec<Chunk>,
    workers: BTreeMap<String, WorkerStats>,
    started: Instant,
    finished: Option<Duration>,
    state: String,
    video: Option<PathBuf>,
    error: Option<String>,
}

impl RunJob {
    fn active(&self) -> bool {
        self.state == "running"
    }
}

#[derive(Default)]
struct Scheduler {
    jobs: BTreeMap<String, RunJob>,
    /// Attempt id (also the worker-side job id) → attempt.
    attempts: BTreeMap<String, Attempt>,
    /// Peers that answered a ping, so they run blender-mesh.
    capable: BTreeSet<String>,
}

fn scheduler() -> &'static Mutex<Scheduler> {
    static SCHEDULER: OnceLock<Mutex<Scheduler>> = OnceLock::new();
    SCHEDULER.get_or_init(Default::default)
}

/// A host connection usable outside a hook, saved at the first `render` call.
fn context() -> Option<PluginContext<'static>> {
    saved_context().lock().unwrap().as_ref().map(|c| c.owned())
}

fn saved_context() -> &'static Mutex<Option<PluginContext<'static>>> {
    static CONTEXT: OnceLock<Mutex<Option<PluginContext<'static>>>> = OnceLock::new();
    CONTEXT.get_or_init(Default::default)
}

/// A peer answered our ping or pinged us: it runs blender-mesh.
pub fn peer_has_plugin(peer_id: &str) {
    scheduler()
        .lock()
        .unwrap()
        .capable
        .insert(peer_id.to_string());
}

/// A peer left the mesh: requeue whatever it was rendering.
pub fn peer_down(peer_id: &str) {
    let lost: Vec<String> = {
        let mut sched = scheduler().lock().unwrap();
        sched.capable.remove(peer_id);
        sched
            .attempts
            .iter()
            .filter(|(_, attempt)| attempt.worker == peer_id)
            .map(|(id, _)| id.clone())
            .collect()
    };
    for attempt_id in lost {
        attempt_failed(&attempt_id, "worker left the mesh", true);
    }
    dispatch_all();
}

// ------------------------------------------------------------------ planning

/// Cut `start..=end` into chunks of `size` frames.
fn plan_chunks(start: u32, end: u32, size: u32) -> Vec<Chunk> {
    let size = size.max(1);
    let mut chunks = Vec::new();
    let mut first = start;
    while first <= end {
        let last = first.saturating_add(size - 1).min(end);
        chunks.push(Chunk {
            start: first,
            end: last,
            state: ChunkState::Waiting,
            failures: 0,
        });
        if last == u32::MAX {
            break;
        }
        first = last + 1;
    }
    chunks
}

/// What to start next: (attempt id, worker, job id, chunk index).
type Assignment = (String, String, String, usize);

/// Give every idle worker of every running job one chunk.
fn assign(sched: &mut Scheduler) -> Vec<Assignment> {
    let mut out = Vec::new();
    let job_ids: Vec<String> = sched.jobs.keys().cloned().collect();
    for job_id in job_ids {
        loop {
            let busy: BTreeSet<String> = sched
                .attempts
                .values()
                .filter(|a| !a.fetching)
                .map(|a| a.worker.clone())
                .collect();
            let job = sched.jobs.get(&job_id).expect("job");
            if !job.active() {
                break;
            }
            let Some(worker) = job
                .workers
                .iter()
                .find(|(name, stats)| !stats.dropped && !busy.contains(*name))
                .map(|(name, _)| name.clone())
            else {
                break;
            };
            let next = job
                .chunks
                .iter()
                .position(|c| c.state == ChunkState::Waiting)
                .or_else(|| endgame_chunk(sched, &job_id, &worker));
            let Some(chunk) = next else {
                break;
            };
            let attempt_id = new_id(&format!("{job_id}-c{chunk}-"));
            let job = sched.jobs.get_mut(&job_id).expect("job");
            job.chunks[chunk].state = ChunkState::Running;
            sched.attempts.insert(
                attempt_id.clone(),
                Attempt {
                    job_id: job_id.clone(),
                    chunk,
                    worker: worker.clone(),
                    started: Instant::now(),
                    fetching: false,
                },
            );
            out.push((attempt_id, worker, job_id.clone(), chunk));
        }
    }
    out
}

/// Nothing is waiting: should `worker` also render a chunk someone slower is on?
fn endgame_chunk(sched: &Scheduler, job_id: &str, worker: &str) -> Option<usize> {
    let job = &sched.jobs[job_id];
    let mine = job.workers.get(worker)?.seconds_per_frame()?;
    sched
        .attempts
        .values()
        .filter(|a| a.job_id == job_id && !a.fetching && a.worker != worker)
        .filter(|a| {
            // Only one copy running so far.
            sched
                .attempts
                .values()
                .filter(|b| b.job_id == job_id && b.chunk == a.chunk)
                .count()
                == 1
        })
        .filter(|a| {
            let theirs = job
                .workers
                .get(&a.worker)
                .and_then(WorkerStats::seconds_per_frame);
            theirs.is_none_or(|theirs| mine < theirs * 0.8)
        })
        .min_by_key(|a| a.started)
        .map(|a| a.chunk)
}

// ------------------------------------------------------------------ starting work

fn dispatch_all() {
    let assignments = assign(&mut scheduler().lock().unwrap());
    for assignment in assignments {
        start_attempt(assignment);
    }
}

fn start_attempt((attempt_id, worker, job_id, chunk): Assignment) {
    let (job, scene) = {
        let sched = scheduler().lock().unwrap();
        let run = &sched.jobs[&job_id];
        let c = &run.chunks[chunk];
        (
            Job {
                job_id: attempt_id.clone(),
                scene_sha256: run.scene_sha256.clone(),
                scene_name: run.scene_name.clone(),
                start: c.start,
                end: c.end,
                settings: run.settings.clone(),
            },
            run.scene.clone(),
        )
    };
    log(format!(
        "{job_id}: frames {}-{} -> {}",
        job.start,
        job.end,
        if worker == LOCAL {
            LOCAL.to_string()
        } else {
            short(&worker).to_string()
        }
    ));
    if worker == LOCAL {
        tokio::spawn(async move {
            let started = Instant::now();
            let result = run_blender(&job, &scene).await;
            let seconds = started.elapsed().as_secs_f64();
            match result {
                Ok(frames) => {
                    let dir = crate::job::work_root().join(&attempt_id);
                    let copied: Result<()> = frames.iter().try_for_each(|frame| {
                        let dest = output_root().join(&job_id);
                        std::fs::create_dir_all(&dest)?;
                        std::fs::copy(dir.join(frame), dest.join(frame))?;
                        Ok(())
                    });
                    match copied {
                        Ok(()) => attempt_done(&attempt_id, frames.len() as u32, seconds),
                        Err(error) => attempt_failed(&attempt_id, &format!("{error:#}"), false),
                    }
                }
                Err(error) => attempt_failed(&attempt_id, &format!("{error:#}"), false),
            }
            dispatch_all();
            finish_if_complete(&job_id).await;
        });
        return;
    }
    tokio::spawn(async move {
        let sent = async {
            let mut ctx = context().context("no host connection yet")?;
            let message = json_channel_message(CHANNEL, &worker, KIND_JOB, &job)?;
            ctx.send_channel_message(message).await
        }
        .await;
        if let Err(error) = sent {
            attempt_failed(&attempt_id, &format!("send job: {error:#}"), false);
            dispatch_all();
        }
    });
}

// ------------------------------------------------------------------ results

/// A worker answered `job_done` for one attempt.
pub fn on_job_done(done: JobDone, worker: String) {
    let attempt_id = done.job_id.clone();
    let known = scheduler()
        .lock()
        .unwrap()
        .attempts
        .contains_key(&attempt_id);
    if !known {
        log(format!(
            "ignoring late result {attempt_id} from {}",
            short(&worker)
        ));
        return;
    }
    if !done.ok {
        let error = done.error.unwrap_or_else(|| "unknown error".into());
        log(format!(
            "{attempt_id} failed on {}: {error}",
            short(&worker)
        ));
        attempt_failed(&attempt_id, &error, false);
        dispatch_all();
        return;
    }
    // The worker is free again while we fetch its frames.
    if let Some(attempt) = scheduler().lock().unwrap().attempts.get_mut(&attempt_id) {
        attempt.fetching = true;
    }
    dispatch_all();
    tokio::spawn(async move {
        let job_id = match scheduler().lock().unwrap().attempts.get(&attempt_id) {
            Some(attempt) => attempt.job_id.clone(),
            None => return,
        };
        let fetched = fetch_frames(&worker, &attempt_id, &job_id, &done.frames).await;
        match fetched {
            Ok(()) => attempt_done(&attempt_id, done.frames.len() as u32, done.seconds),
            Err(error) => attempt_failed(&attempt_id, &format!("fetch frames: {error:#}"), false),
        }
        dispatch_all();
        finish_if_complete(&job_id).await;
    });
}

async fn fetch_frames(
    worker: &str,
    attempt_id: &str,
    job_id: &str,
    frames: &[String],
) -> Result<()> {
    let mut ctx = context().context("no host connection yet")?;
    let dest = output_root().join(job_id);
    std::fs::create_dir_all(&dest)?;
    for frame in frames {
        if !safe_frame_name(frame) {
            bail!("refusing frame name {frame:?}");
        }
        let want = Want::Frame {
            job_id: attempt_id.to_string(),
            frame: frame.clone(),
        };
        let bytes = transfer::fetch(&mut ctx, worker, &want).await?;
        std::fs::write(dest.join(frame), &bytes)?;
    }
    Ok(())
}

fn attempt_done(attempt_id: &str, frames: u32, seconds: f64) {
    let mut sched = scheduler().lock().unwrap();
    let Some(attempt) = sched.attempts.remove(attempt_id) else {
        return;
    };
    // Drop the other copy of this chunk, if the endgame started one.
    sched
        .attempts
        .retain(|_, a| !(a.job_id == attempt.job_id && a.chunk == attempt.chunk));
    let Some(job) = sched.jobs.get_mut(&attempt.job_id) else {
        return;
    };
    let stats = job.workers.entry(attempt.worker.clone()).or_default();
    stats.chunks += 1;
    stats.frames += frames;
    stats.render_seconds += seconds;
    let chunk = &mut job.chunks[attempt.chunk];
    if matches!(chunk.state, ChunkState::Done { .. }) {
        return;
    }
    chunk.state = ChunkState::Done {
        by: attempt.worker.clone(),
    };
    let (first, last) = (chunk.start, chunk.end);
    let done = job
        .chunks
        .iter()
        .filter(|c| matches!(c.state, ChunkState::Done { .. }))
        .count();
    log(format!(
        "{}: frames {first}-{last} done by {} in {seconds:.1} s ({done}/{} chunks)",
        attempt.job_id,
        short(&attempt.worker),
        job.chunks.len()
    ));
}

/// An attempt failed or was lost. `worker_gone` drops the worker at once.
fn attempt_failed(attempt_id: &str, error: &str, worker_gone: bool) {
    let mut sched = scheduler().lock().unwrap();
    let Some(attempt) = sched.attempts.remove(attempt_id) else {
        return;
    };
    let other_copy_running = sched
        .attempts
        .values()
        .any(|a| a.job_id == attempt.job_id && a.chunk == attempt.chunk);
    let Some(job) = sched.jobs.get_mut(&attempt.job_id) else {
        return;
    };
    let stats = job.workers.entry(attempt.worker.clone()).or_default();
    stats.failures += 1;
    if worker_gone || stats.failures >= MAX_WORKER_FAILURES {
        stats.dropped = true;
        log(format!(
            "{}: dropping worker {} ({error})",
            attempt.job_id,
            short(&attempt.worker)
        ));
    }
    let chunk = &mut job.chunks[attempt.chunk];
    if matches!(chunk.state, ChunkState::Done { .. }) || other_copy_running {
        return;
    }
    chunk.failures += 1;
    chunk.state = ChunkState::Waiting;
    log(format!(
        "{}: frames {}-{} back in the queue ({error})",
        attempt.job_id, chunk.start, chunk.end
    ));
    if chunk.failures >= MAX_CHUNK_FAILURES {
        job.state = "failed".into();
        job.error = Some(format!(
            "frames {}-{} failed {} times; last error: {error}",
            chunk.start, chunk.end, chunk.failures
        ));
    } else if job.workers.values().all(|w| w.dropped) {
        job.state = "failed".into();
        job.error = Some(format!("no workers left; last error: {error}"));
    }
}

/// Every chunk is in: join the frames into a video.
async fn finish_if_complete(job_id: &str) {
    let ready = {
        let mut sched = scheduler().lock().unwrap();
        let Some(job) = sched.jobs.get_mut(job_id) else {
            return;
        };
        if !job.active()
            || !job
                .chunks
                .iter()
                .all(|c| matches!(c.state, ChunkState::Done { .. }))
        {
            return;
        }
        job.state = "joining".into();
        (job.first, job.fps)
    };
    let dir = output_root().join(job_id);
    let video = join_video(&dir, ready.0, ready.1).await;
    let mut sched = scheduler().lock().unwrap();
    let Some(job) = sched.jobs.get_mut(job_id) else {
        return;
    };
    job.finished = Some(job.started.elapsed());
    match video {
        Ok(path) => {
            job.state = "done".into();
            job.video = Some(path);
        }
        Err(error) => {
            job.state = "done".into();
            job.error = Some(format!("frames are saved, but the video failed: {error:#}"));
        }
    }
    log(format!(
        "{job_id} {} in {:.1} s: {}",
        job.state,
        job.started.elapsed().as_secs_f64(),
        job.video
            .as_ref()
            .map_or_else(|| dir.display().to_string(), |v| v.display().to_string())
    ));
}

fn ffmpeg_exe() -> PathBuf {
    if let Some(path) = std::env::var_os("BLENDER_MESH_FFMPEG") {
        return path.into();
    }
    ["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg"]
        .iter()
        .map(PathBuf::from)
        .find(|path| path.is_file())
        .unwrap_or_else(|| "ffmpeg".into())
}

/// `ffmpeg` arguments: frame_NNNN.png from `first` → H.264 MP4.
pub fn ffmpeg_args(dir: &Path, first: u32, fps: u32) -> Vec<String> {
    vec![
        "-y".into(),
        "-loglevel".into(),
        "error".into(),
        "-framerate".into(),
        fps.to_string(),
        "-start_number".into(),
        first.to_string(),
        "-i".into(),
        dir.join("frame_%04d.png").display().to_string(),
        "-c:v".into(),
        "libx264".into(),
        "-pix_fmt".into(),
        "yuv420p".into(),
        dir.join("video.mp4").display().to_string(),
    ]
}

async fn join_video(dir: &Path, first: u32, fps: u32) -> Result<PathBuf> {
    let output = tokio::process::Command::new(ffmpeg_exe())
        .args(ffmpeg_args(dir, first, fps))
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .context("start ffmpeg")?;
    if !output.status.success() {
        bail!("ffmpeg: {}", String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(dir.join("video.mp4"))
}

/// Every few seconds: give timed-out chunks to someone else.
async fn watchdog() {
    loop {
        tokio::time::sleep(Duration::from_secs(5)).await;
        let late: Vec<(String, String)> = {
            let sched = scheduler().lock().unwrap();
            sched
                .attempts
                .iter()
                .filter(|(_, a)| !a.fetching)
                .filter(|(_, a)| {
                    sched
                        .jobs
                        .get(&a.job_id)
                        .is_some_and(|job| a.started.elapsed() > job.chunk_timeout)
                })
                .map(|(id, a)| (id.clone(), a.worker.clone()))
                .collect()
        };
        for (attempt_id, worker) in late {
            log(format!("{attempt_id} timed out on {}", short(&worker)));
            attempt_failed(&attempt_id, "timed out", true);
        }
        dispatch_all();
    }
}

// ------------------------------------------------------------------ tools

/// `render` tool: split a job across workers. Returns at once.
pub async fn start_render(
    args: RenderArgs,
    context: &mut PluginContext<'_>,
) -> PluginResult<serde_json::Value> {
    let invalid = |message: String| PluginError::invalid_params(message);
    let end = args.end.unwrap_or(args.start);
    if end < args.start {
        return Err(invalid("end must not be before start".into()));
    }
    let settings = args.settings.unwrap_or_default();
    settings.validate().map_err(invalid)?;
    let fps = args.fps.unwrap_or(24);
    if !(1..=240).contains(&fps) {
        return Err(invalid("fps must be between 1 and 240".into()));
    }
    let scene = PathBuf::from(&args.scene);
    let hash_path = scene.clone();
    let sha256 = tokio::task::spawn_blocking(move || transfer::sha256_file(&hash_path))
        .await
        .map_err(|error| PluginError::internal(error.to_string()))?
        .map_err(|error| invalid(format!("{error:#}")))?;
    transfer::offer_scene(&sha256, &scene);

    {
        let mut saved = saved_context().lock().unwrap();
        if saved.is_none() {
            *saved = Some(context.owned());
            tokio::spawn(watchdog());
        }
    }

    let job_id = new_id("job-");
    let mut workers: BTreeMap<String, WorkerStats> = BTreeMap::new();
    {
        let sched = scheduler().lock().unwrap();
        let peers: Vec<String> = match &args.workers {
            Some(list) => list.clone(),
            None => sched.capable.iter().cloned().collect(),
        };
        for peer in peers {
            workers.insert(peer, WorkerStats::default());
        }
    }
    if args.use_local.unwrap_or(true) {
        workers.insert(LOCAL.into(), WorkerStats::default());
    }
    if workers.is_empty() {
        return Err(invalid(
            "no workers: no peer runs blender-mesh and use_local is false".into(),
        ));
    }
    let chunks = plan_chunks(args.start, end, args.chunk_size.unwrap_or(4));
    let worker_names: Vec<String> = workers.keys().cloned().collect();
    let chunk_count = chunks.len();
    scheduler().lock().unwrap().jobs.insert(
        job_id.clone(),
        RunJob {
            scene_name: scene
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            scene,
            scene_sha256: sha256.clone(),
            settings,
            fps,
            first: args.start,
            chunk_timeout: Duration::from_secs(args.chunk_timeout_secs.unwrap_or(1800).max(10)),
            chunks,
            workers,
            started: Instant::now(),
            finished: None,
            state: "running".into(),
            video: None,
            error: None,
        },
    );
    log(format!(
        "{job_id}: frames {}-{end} in {chunk_count} chunks on {}",
        args.start,
        worker_names
            .iter()
            .map(|w| short(w))
            .collect::<Vec<_>>()
            .join(", ")
    ));
    dispatch_all();
    Ok(serde_json::json!({
        "job_id": job_id,
        "frames": format!("{}-{end}", args.start),
        "chunks": chunk_count,
        "workers": worker_names,
        "scene_sha256": sha256,
        "output": output_root().join(&job_id).display().to_string(),
        "next": "check progress with the render_status tool",
    }))
}

/// `render_status` tool.
pub fn status(args: StatusArgs) -> serde_json::Value {
    let sched = scheduler().lock().unwrap();
    let describe = |job_id: &String, job: &RunJob| {
        let done = job
            .chunks
            .iter()
            .filter(|c| matches!(c.state, ChunkState::Done { .. }))
            .map(Chunk::frames)
            .sum::<u32>();
        let total = job.chunks.iter().map(Chunk::frames).sum::<u32>();
        let running: Vec<String> = sched
            .attempts
            .values()
            .filter(|a| &a.job_id == job_id)
            .map(|a| {
                let c = &job.chunks[a.chunk];
                format!(
                    "{}-{} on {} ({} s)",
                    c.start,
                    c.end,
                    a.worker,
                    a.started.elapsed().as_secs()
                )
            })
            .collect();
        let workers: BTreeMap<&String, serde_json::Value> = job
            .workers
            .iter()
            .map(|(name, stats)| {
                (
                    name,
                    serde_json::json!({
                        "chunks": stats.chunks,
                        "frames": stats.frames,
                        "seconds_per_frame": stats.seconds_per_frame().map(|s| (s * 10.0).round() / 10.0),
                        "failures": stats.failures,
                        "dropped": stats.dropped,
                    }),
                )
            })
            .collect();
        serde_json::json!({
            "state": job.state,
            "frames_done": done,
            "frames_total": total,
            "running": running,
            "workers": workers,
            "elapsed_seconds": job.finished.unwrap_or_else(|| job.started.elapsed()).as_secs(),
            "scene": job.scene.display().to_string(),
            "settings": job.settings,
            "video": job.video.as_ref().map(|v| v.display().to_string()),
            "output": output_root().join(job_id).display().to_string(),
            "error": job.error,
        })
    };
    match args.job_id {
        Some(id) => sched
            .jobs
            .get(&id)
            .map_or(serde_json::Value::Null, |job| describe(&id, job)),
        None => serde_json::Value::Object(
            sched
                .jobs
                .iter()
                .map(|(id, job)| (id.clone(), describe(id, job)))
                .collect(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(workers: &[&str], start: u32, end: u32, size: u32) -> RunJob {
        RunJob {
            scene: "/s.blend".into(),
            scene_sha256: "ab".repeat(32),
            scene_name: "s.blend".into(),
            settings: RenderSettings::default(),
            fps: 24,
            first: start,
            chunk_timeout: Duration::from_secs(60),
            chunks: plan_chunks(start, end, size),
            workers: workers
                .iter()
                .map(|w| (w.to_string(), WorkerStats::default()))
                .collect(),
            started: Instant::now(),
            finished: None,
            state: "running".into(),
            video: None,
            error: None,
        }
    }

    #[test]
    fn chunks_cover_the_range_exactly() {
        let chunks = plan_chunks(1, 10, 4);
        let ranges: Vec<(u32, u32)> = chunks.iter().map(|c| (c.start, c.end)).collect();
        assert_eq!(ranges, [(1, 4), (5, 8), (9, 10)]);
        assert_eq!(plan_chunks(7, 7, 4).len(), 1);
    }

    #[test]
    fn each_worker_gets_one_chunk_then_the_next_on_completion() {
        let mut sched = Scheduler::default();
        sched
            .jobs
            .insert("j".into(), job(&["local", "peer"], 1, 12, 4));
        let first = assign(&mut sched);
        assert_eq!(first.len(), 2, "one chunk per worker");
        assert!(assign(&mut sched).is_empty(), "nobody is idle");
        // local finishes its chunk and gets the third one
        let local = first.iter().find(|a| a.1 == LOCAL).unwrap().0.clone();
        sched.attempts.remove(&local);
        let next = assign(&mut sched);
        assert_eq!(next.len(), 1);
        assert_eq!((next[0].1.as_str(), next[0].3), (LOCAL, 2));
    }

    #[test]
    fn failed_chunk_goes_back_to_waiting() {
        let mut sched = Scheduler::default();
        sched.jobs.insert("j".into(), job(&["peer"], 1, 4, 4));
        let (attempt, ..) = assign(&mut sched).remove(0);
        *scheduler().lock().unwrap() = sched;
        attempt_failed(&attempt, "boom", false);
        let sched = scheduler().lock().unwrap();
        let job = &sched.jobs["j"];
        assert_eq!(job.chunks[0].state, ChunkState::Waiting);
        assert_eq!(job.chunks[0].failures, 1);
        assert!(!job.workers["peer"].dropped, "one failure is allowed");
    }

    #[test]
    fn endgame_only_duplicates_onto_a_faster_worker() {
        let mut sched = Scheduler::default();
        let mut j = job(&["fast", "slow"], 1, 2, 1);
        j.workers.get_mut("fast").unwrap().frames = 10;
        j.workers.get_mut("fast").unwrap().render_seconds = 80.0;
        j.workers.get_mut("slow").unwrap().frames = 2;
        j.workers.get_mut("slow").unwrap().render_seconds = 70.0;
        sched.jobs.insert("j".into(), j);
        let first = assign(&mut sched);
        assert_eq!(first.len(), 2);
        // fast finishes; no chunk waits, so it takes over slow's chunk too
        let fast = first.iter().find(|a| a.1 == "fast").unwrap().0.clone();
        sched.attempts.remove(&fast);
        sched.jobs.get_mut("j").unwrap().chunks[first.iter().find(|a| a.1 == "fast").unwrap().3]
            .state = ChunkState::Done { by: "fast".into() };
        let dup = assign(&mut sched);
        assert_eq!(dup.len(), 1);
        assert_eq!(dup[0].1, "fast");
        assert_eq!(dup[0].3, first.iter().find(|a| a.1 == "slow").unwrap().3);
        // the slow worker never duplicates the fast one's work
        assert!(endgame_chunk(&sched, "j", "slow").is_none());
    }

    #[test]
    fn ffmpeg_reads_frames_from_the_first_frame() {
        let args = ffmpeg_args(Path::new("/out/job"), 60, 24);
        let joined = args.join(" ");
        assert!(joined.contains("-framerate 24 -start_number 60"));
        assert!(joined.contains("frame_%04d.png"));
        assert!(joined.ends_with("video.mp4"));
    }
}
