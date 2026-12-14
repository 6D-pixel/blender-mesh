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

pub mod job;
pub mod render;
pub mod schedule;
mod server;
pub mod settings;
pub mod transfer;

use std::time::Duration;

use anyhow::{Context, Result};
use clap::Parser;
use mesh_llm_plugin::{
    PluginMetadata, PluginRuntime, PluginStartupPolicy, mcp, plugin_server_info,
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
    let health_url = format!("{url}/health");
    let plugin = mesh_llm_plugin::plugin! {
        metadata: PluginMetadata::new(
            "blender-mesh", VERSION,
            plugin_server_info(
                "blender-mesh", VERSION, "Blender Mesh",
                "Splits Blender animation renders across GPUs on the mesh.",
                Some("Point [[plugin]].command at the blender-mesh binary in your Mesh configuration."),
            ),
        ),
        startup_policy: PluginStartupPolicy::Any,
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
    .on_open_stream(|request, _context| Box::pin(transfer::serve(request)));
    PluginRuntime::run(plugin).await
}

pub fn run() -> Result<()> {
    let args = Args::parse();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(run_async(args))
}
