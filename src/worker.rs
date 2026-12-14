//! Phase 5: this node as a render worker.
//!
//! - **Opt-in:** a node renders only when `[plugin.settings] worker = true`
//!   is set in its mesh-llm config. Without it, the node can still submit
//!   jobs to other workers, but never renders itself.
//! - **What it reports:** Blender version and GPU names, probed once by
//!   running Blender, sent to peers inside the ping and pong.
//! - **Cancelling:** every running Blender is registered by job id, so a
//!   `cancel` message can stop it.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use mesh_llm_plugin::{
    PluginConfigSchemaBuilder, config_boolean, config_enum, config_path, config_schema,
    config_setting,
};
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, OnceCell};

use crate::render::log;

/// GPU back ends Cycles knows.
pub const BACKENDS: [&str; 5] = ["METAL", "CUDA", "OPTIX", "HIP", "ONEAPI"];

/// `[plugin.settings]` of blender-mesh.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeSettings {
    /// Render jobs on this node (default false).
    #[serde(default)]
    pub worker: bool,
    /// Path of the Blender executable.
    #[serde(default)]
    pub blender: Option<PathBuf>,
    /// Cycles GPU back end.
    #[serde(default)]
    pub gpu: Option<String>,
}

impl NodeSettings {
    pub fn parse(json: &str) -> Result<Self> {
        let settings: Self = serde_json::from_str(json).context("parse [plugin.settings]")?;
        if let Some(gpu) = &settings.gpu
            && !BACKENDS.contains(&gpu.as_str())
        {
            bail!("gpu must be one of {BACKENDS:?}, got {gpu:?}");
        }
        Ok(settings)
    }
}

fn settings_cell() -> &'static Mutex<NodeSettings> {
    static SETTINGS: OnceLock<Mutex<NodeSettings>> = OnceLock::new();
    SETTINGS.get_or_init(Default::default)
}

/// Store the settings the host sent at initialize.
pub fn apply_settings(json: &str) -> Result<()> {
    let settings = NodeSettings::parse(json)?;
    log(format!(
        "settings: worker={} blender={} gpu={}",
        settings.worker,
        settings
            .blender
            .as_ref()
            .map_or_else(|| "default".to_string(), |p| p.display().to_string()),
        settings.gpu.as_deref().unwrap_or("default"),
    ));
    *settings_cell().lock().unwrap() = settings;
    Ok(())
}

pub fn is_worker() -> bool {
    settings_cell().lock().unwrap().worker
}

/// Blender: the `blender` setting, else `BLENDER_MESH_BLENDER`, else the
/// usual install location.
pub fn blender_exe() -> PathBuf {
    if let Some(path) = settings_cell().lock().unwrap().blender.clone() {
        return path;
    }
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

/// GPU back end: the `gpu` setting, else `BLENDER_MESH_GPU`, else METAL on
/// macOS and CUDA elsewhere.
pub fn gpu_backend() -> String {
    if let Some(gpu) = settings_cell().lock().unwrap().gpu.clone() {
        return gpu;
    }
    std::env::var("BLENDER_MESH_GPU")
        .ok()
        // Interpolated into Python, so only known names.
        .filter(|gpu| BACKENDS.contains(&gpu.as_str()))
        .unwrap_or_else(|| {
            if cfg!(target_os = "macos") {
                "METAL"
            } else {
                "CUDA"
            }
            .to_string()
        })
}

/// The settings schema, so mesh-llm can validate `[plugin.settings]`.
pub fn config_schema_manifest() -> PluginConfigSchemaBuilder {
    config_schema("blender-mesh")
        .setting(
            config_setting("worker", config_boolean())
                .default_value(&false)
                .description("Render jobs on this node. Off by default, so a node opts in."),
        )
        .setting(
            config_setting("blender", config_path())
                .description("Path of the Blender executable, if not in the usual place."),
        )
        .setting(
            config_setting("gpu", config_enum(BACKENDS))
                .description("Cycles GPU back end; default METAL on macOS, CUDA elsewhere."),
        )
}

// ------------------------------------------------------------------ node info

/// What a node tells its peers about itself.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WorkerInfo {
    /// The node renders jobs (`worker = true`).
    pub worker: bool,
    /// `bpy.app.version_string`, e.g. "5.3.1"; empty if Blender didn't run.
    #[serde(default)]
    pub blender_version: String,
    /// GPU names Cycles found for `backend`.
    #[serde(default)]
    pub gpus: Vec<String>,
    #[serde(default)]
    pub backend: String,
    #[serde(default)]
    pub plugin_version: String,
    #[serde(default)]
    pub os: String,
    /// Why Blender couldn't be probed, if it couldn't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Python run by the probe: print Blender's version and the GPUs Cycles sees.
fn probe_python(backend: &str) -> String {
    format!(
        "import bpy, json\n\
         p = bpy.context.preferences.addons['cycles'].preferences\n\
         try:\n    p.compute_device_type = '{backend}'\n\
         except Exception:\n    pass\n\
         p.refresh_devices()\n\
         gpus = sorted({{d.name for d in p.devices if d.type == '{backend}'}})\n\
         print('BM_INFO ' + json.dumps({{'version': bpy.app.version_string, 'gpus': gpus}}))\n"
    )
}

#[derive(Deserialize)]
struct Probe {
    version: String,
    gpus: Vec<String>,
}

/// Find the `BM_INFO {...}` line in Blender's output.
fn parse_probe(stdout: &str) -> Option<Probe> {
    stdout
        .lines()
        .find_map(|line| line.trim().strip_prefix("BM_INFO "))
        .and_then(|json| serde_json::from_str(json).ok())
}

async fn probe() -> WorkerInfo {
    let backend = gpu_backend();
    let mut info = WorkerInfo {
        worker: is_worker(),
        backend: backend.clone(),
        plugin_version: env!("CARGO_PKG_VERSION").to_string(),
        os: std::env::consts::OS.to_string(),
        ..Default::default()
    };
    let exe = blender_exe();
    let run = tokio::process::Command::new(&exe)
        .args(["-b", "--factory-startup", "--python-expr"])
        .arg(probe_python(&backend))
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(Duration::from_secs(180), run).await {
        Ok(Ok(output)) => match parse_probe(&String::from_utf8_lossy(&output.stdout)) {
            Some(probe) => {
                info.blender_version = probe.version;
                info.gpus = probe.gpus;
            }
            None => info.error = Some(format!("{} printed no version", exe.display())),
        },
        Ok(Err(error)) => info.error = Some(format!("start {}: {error}", exe.display())),
        Err(_) => info.error = Some(format!("{} took over 180 s", exe.display())),
    }
    log(format!(
        "this node: worker={} blender={} gpus={:?} backend={}{}",
        info.worker,
        if info.blender_version.is_empty() {
            "?"
        } else {
            &info.blender_version
        },
        info.gpus,
        info.backend,
        info.error
            .as_ref()
            .map_or_else(String::new, |e| format!(" ({e})")),
    ));
    info
}

/// This node's info; Blender is probed once, on first use.
pub async fn local_info() -> WorkerInfo {
    static INFO: OnceCell<WorkerInfo> = OnceCell::const_new();
    let mut info = INFO.get_or_init(probe).await.clone();
    info.worker = is_worker();
    info
}

// ------------------------------------------------------------------ cancelling

fn running() -> &'static Mutex<HashMap<String, Arc<Notify>>> {
    static RUNNING: OnceLock<Mutex<HashMap<String, Arc<Notify>>>> = OnceLock::new();
    RUNNING.get_or_init(Default::default)
}

/// Register a run under `key`; `cancel(key)` wakes the returned handle.
/// `None` if a run with that key is already registered.
pub fn register(key: &str) -> Option<Arc<Notify>> {
    let mut running = running().lock().unwrap();
    if running.contains_key(key) {
        return None;
    }
    let notify = Arc::new(Notify::new());
    running.insert(key.to_string(), notify.clone());
    Some(notify)
}

pub fn unregister(job_id: &str) {
    running().lock().unwrap().remove(job_id);
}

/// Stop the Blender rendering `job_id`, if one is. Returns whether it was running.
pub fn cancel(job_id: &str) -> bool {
    match running().lock().unwrap().get(job_id) {
        Some(notify) => {
            // Stores a permit, so a cancel that races the start still lands.
            notify.notify_one();
            true
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_default_to_not_a_worker() {
        assert_eq!(NodeSettings::parse("{}").unwrap(), NodeSettings::default());
        assert!(!NodeSettings::default().worker);
        let on = NodeSettings::parse(r#"{"worker":true,"gpu":"OPTIX"}"#).unwrap();
        assert!(on.worker);
        assert_eq!(on.gpu.as_deref(), Some("OPTIX"));
    }

    #[test]
    fn settings_reject_unknown_backends_and_keys() {
        assert!(NodeSettings::parse(r#"{"gpu":"VULKAN"}"#).is_err());
        assert!(NodeSettings::parse(r#"{"wokrer":true}"#).is_err());
    }

    #[test]
    fn probe_output_is_found_among_blender_noise() {
        let out = "Blender 5.3.1\nRead prefs\nBM_INFO {\"version\": \"5.3.1\", \"gpus\": [\"Apple M2\"]}\nBlender quit\n";
        let probe = parse_probe(out).unwrap();
        assert_eq!(probe.version, "5.3.1");
        assert_eq!(probe.gpus, ["Apple M2"]);
        assert!(parse_probe("no info here").is_none());
    }

    #[test]
    fn cancel_reaches_a_registered_run_only() {
        let notify = register("job-x").unwrap();
        assert!(
            register("job-x").is_none(),
            "a running key can't be taken twice"
        );
        assert!(cancel("job-x"));
        assert!(!cancel("job-y"));
        // the permit is stored, so the waiter wakes at once
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(1), notify.notified())
                .await
                .unwrap();
        });
        unregister("job-x");
        assert!(!cancel("job-x"));
    }
}
