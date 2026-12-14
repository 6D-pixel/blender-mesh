//! blender-mesh: splits Blender animation renders across GPUs on a Mesh LLM
//! mesh.
//!
//! Phase 1 (messaging between nodes): the plugin declares the `render` mesh
//! channel, logs peers as they come up and go down, and pings each new peer
//! (see [`render`]). It also binds a loopback HTTP health server that answers
//! host health checks.
//!
//! Phases 2-4 (rendering): the `render` tool splits a frame range into chunks
//! and hands them to every worker, this node included ([`schedule`]). Workers
//! pull the scene (cached by hash), run headless Blender ([`job`]) and stream
//! the frames back ([`transfer`]); ffmpeg joins them into a video.
//!
//! Phase 5: a node renders only with `[plugin.settings] worker = true`, and
//! reports its Blender version and GPUs to peers; jobs only go to workers on
//! the same Blender, and stale or cancelled chunks are stopped ([`worker`]).

pub mod job;
pub mod render;
pub mod schedule;
mod server;
pub mod settings;
pub mod transfer;
pub mod worker;

use std::time::Duration;

use anyhow::{Context, Result};
use clap::Parser;
use mesh_llm_plugin::{
    Plugin, PluginError, PluginMetadata, PluginRuntime, PluginStartupPolicy, SimplePlugin, mcp,
    package_manifest_json, plugin_server_info,
};

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Parser)]
struct Args {
    /// Greeting the health endpoint answers with. Useful as a template for
    /// plugin-specific configuration supplied by environment or arguments.
    #[arg(
        long,
        env = "BLENDER_MESH_GREETING",
        default_value = "hello from blender-mesh"
    )]
    greeting: String,

    /// Print the package manifest (mesh-llm calls this to validate
    /// `[plugin.settings]`) and exit.
    #[arg(long)]
    print_package_manifest: bool,
}

/// The plugin with every hook and tool; `health_url` is the loopback health
/// endpoint the health check calls.
fn build_plugin(health_url: String) -> SimplePlugin {
    mesh_llm_plugin::plugin! {
        metadata: PluginMetadata::new(
            "blender-mesh", VERSION,
            plugin_server_info(
                "blender-mesh", VERSION, "Blender Mesh",
                "Splits Blender animation renders across GPUs on the mesh.",
                Some("Point [[plugin]].command at the blender-mesh binary in your Mesh configuration."),
            ),
        ),
        startup_policy: PluginStartupPolicy::Any,
        config: [worker::config_schema_manifest()],
        web_ui: [
            mesh_llm_plugin::web_ui()
                .bundle(mesh_llm_plugin::web_ui_bundle("main", "bundle"))
                .page(
                    mesh_llm_plugin::web_ui_page("jobs", "Render jobs", "jobs", "register-mesh-plugin-ui.js")
                        .bundle_id("main")
                        .primary_placement(),
                ),
        ],
        mesh: [
            mesh_llm_plugin::mesh::channel(render::CHANNEL),
        ],
        events: [
            mesh_llm_plugin::events::peer_up(),
            mesh_llm_plugin::events::peer_down(),
        ],
        mcp: [
            mcp::tool("render")
                .description("Render a frame range of a .blend scene split across every machine running blender-mesh (this one included), then join the frames into video.mp4.")
                .input::<schedule::RenderArgs>()
                .handle(|args, context| Box::pin(schedule::start_render(args, context))),
            mcp::tool("cancel_render")
                .description("Stop a render job started from this machine, and every Blender still rendering it.")
                .input::<schedule::CancelArgs>()
                .handle(|args, _context| Box::pin(async move { schedule::cancel_render(args) })),
            mcp::tool("workers")
                .description("List this machine and every peer running blender-mesh: Blender version, GPUs, and whether it renders jobs.")
                .handle(|_args, _context| Box::pin(async move { Ok(schedule::workers().await) })),
            mcp::tool("render_status")
                .description("Show render jobs started from this machine and the frames saved so far.")
                .input::<schedule::StatusArgs>()
                .handle(|args, _context| Box::pin(async move { Ok(schedule::status(args)) })),
        ],
        health: move |_context| {
            let health_url = health_url.clone();
            Box::pin(async move {
                let response = reqwest::Client::builder()
                    .timeout(Duration::from_secs(2))
                    .build()?
                    .get(health_url)
                    .send()
                    .await?
                    .error_for_status()?;
                Ok(format!("blender-mesh HTTP status {}", response.status()))
            })
        },
        on_channel_message: render::on_channel_message,
        on_mesh_event: render::on_mesh_event,
    }
    .on_initialize(|request, _context| {
        Box::pin(async move {
            worker::apply_settings(&request.settings_json)
                .map_err(|error| PluginError::startup_disabled(format!("{error:#}")))?;
            // Probe Blender now, so the first ping doesn't wait for it.
            tokio::spawn(worker::local_info());
            Ok(())
        })
    })
    .on_open_stream(|request, _context| Box::pin(transfer::serve(request)))
}

async fn run_async(args: Args) -> Result<()> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .context("bind blender-mesh health listener")?;
    let address = listener.local_addr()?;
    let url = format!("http://{address}");
    tokio::spawn(async move {
        if let Err(error) = axum::serve(
            listener,
            server::router(server::ServerState {
                greeting: args.greeting,
            }),
        )
        .await
        {
            tracing::error!(%error, "blender-mesh HTTP server stopped");
        }
    });
    let plugin = build_plugin(format!("{url}/health"));
    PluginRuntime::run(plugin).await
}

pub fn run() -> Result<()> {
    let args = Args::parse();
    if args.print_package_manifest {
        let manifest = build_plugin(String::new())
            .manifest()
            .context("blender-mesh manifest")?;
        println!("{}", package_manifest_json(&manifest)?);
        return Ok(());
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(run_async(args))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_manifest_declares_the_settings() {
        // The packaged manifest carries only what mesh-llm needs before the
        // plugin starts: the settings schema it validates config against.
        let manifest = build_plugin(String::new()).manifest().unwrap();
        let json: serde_json::Value =
            serde_json::from_str(&package_manifest_json(&manifest).unwrap()).unwrap();
        let keys: Vec<&str> = json["config_schema"]["settings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|setting| setting["key"].as_str().unwrap())
            .collect();
        assert_eq!(keys, ["worker", "blender", "gpu"]);
        assert_eq!(json["web_ui"]["pages"][0]["route"], "jobs");
        assert!(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("bundle/register-mesh-plugin-ui.js")
                .is_file(),
            "the page's entry script must ship in bundle/"
        );
    }
}
