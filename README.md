# blender-mesh

**Turn the computers you already own into a Blender render farm.**

[![CI](https://github.com/6D-pixel/blender-mesh/actions/workflows/ci.yml/badge.svg)](https://github.com/6D-pixel/blender-mesh/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/6D-pixel/blender-mesh)](https://github.com/6D-pixel/blender-mesh/releases/latest)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue)](LICENSE)
![Platforms](https://img.shields.io/badge/platforms-macOS%20%7C%20Windows%20%7C%20Linux-lightgrey)

One command renders a Blender animation on every GPU you have (a MacBook, a
gaming laptop, a desktop) and hands you back a finished `video.mp4`.

![120 frames of a Christmas scene being shared between a MacBook and an old laptop, then the finished animation](docs/images/demo.webp)

*A real render, sped up: 120 frames at 1080p in 26 min 55 s. The MacBook (M2)
rendered 100 frames and an old laptop (GTX 1050 Ti) the other 20. At its
measured 16 s per frame, the MacBook alone would need about 32 minutes. The
closer your GPUs are in speed, the more you gain. The scene is built by
[`demo/christmas.py`](demo/christmas.py).*

- **Scene sent once**: the scene file is sent to each machine once and cached.
- **Fast and slow GPUs mix**: frames are handed out in small chunks, so faster
  GPUs simply take more of them.
- **Machines can drop out**: if a machine leaves, its chunk goes to another one.
- **Mac, Windows and Linux**: Metal, CUDA, OptiX, HIP and oneAPI.
- **Live progress** in the mesh-llm console.

blender-mesh is a plugin for [mesh-llm](https://github.com/Mesh-LLM/mesh-llm),
which connects your machines into a private mesh.

## How it works

```mermaid
flowchart LR
    you["Your machine<br/>(starts the job, renders too)"]
    q[["Frame queue<br/>1-4 · 5-8 · 9-12 · …"]]
    a["Laptop GPU"]
    b["Desktop GPU"]
    v(["video.mp4"])
    you --> q
    q -- "chunk + scene (once)" --> a
    q -- "chunk + scene (once)" --> b
    q -- chunk --> you
    a -- PNG frames --> you
    b -- PNG frames --> you
    you -- ffmpeg --> v
```

1. You run `render` with a `.blend` file and a frame range.
2. The frames are split into chunks of 4. Each machine with `worker = true`
   takes a chunk, renders it with headless Blender, and asks for the next one.
3. The scene travels over the mesh once per machine; the rendered PNGs stream
   back to you.
4. When every frame is in, ffmpeg joins them into `video.mp4`.

## What you need

On **every** machine:

| | macOS | Windows |
|---|---|---|
| mesh-llm 0.81+ | `brew install mesh-llm/tap/mesh-llm` | `irm https://meshllm.cloud/install.ps1 \| iex` |
| Blender (same version everywhere) | `brew install --cask blender` | `winget install BlenderFoundation.Blender` |

Rust is only needed if you build the plugin yourself (`brew install rustup` /
`winget install Rustlang.Rustup`).

On the machine you start renders from, also install **ffmpeg**
(`brew install ffmpeg` / `winget install Gyan.FFmpeg`) to join the frames into a video.

Keep the clocks of all machines in sync (automatic time on): mesh-llm drops
messages from a machine whose clock is more than a couple of minutes off.

## Setup

**1. Install the plugin** (on every machine):

```sh
mesh-llm plugins install 6D-pixel/blender-mesh
```

This downloads the [latest release](https://github.com/6D-pixel/blender-mesh/releases)
for macOS (Apple Silicon), Linux (x86-64, ARM64) or Windows (x86-64, ARM64).

<details>
<summary>Or build it yourself (Intel Macs, or the latest code)</summary>

```sh
git clone https://github.com/6D-pixel/blender-mesh
cd blender-mesh
scripts/package.sh            # Windows: .\scripts\package.ps1
mesh-llm plugins install --archive target/blender-mesh-0.1.0-local.tar.gz --name blender-mesh --version 0.1.0
```

On Windows the archive is `target\blender-mesh-0.1.0-local.zip`.
</details>

**2. Let the machine render**: add this to `~/.mesh-llm/config.toml`
(Windows: `C:\Users\<you>\.mesh-llm\config.toml`):

```toml
[[plugin]]
name = "blender-mesh"

[plugin.settings]
worker = true                   # render jobs on this machine (default: false)
# blender = "/path/to/blender"  # only if Blender is not in the usual place
# gpu = "CUDA"                  # METAL, CUDA, OPTIX, HIP or ONEAPI
```

Check it with `mesh-llm config validate`.

**3. Connect the machines.** On your main machine:

```sh
mesh-llm serve
```

It prints an invite token (`Invite created for mesh …: <token>`). On every
other machine:

```sh
mesh-llm serve --join <token>
```

The token lets anyone join your mesh, so share it only with your own machines.

## Render a video

See which machines can render:

```sh
mesh-llm plugins call blender-mesh workers
```

The easiest way is the **Render jobs** page in the mesh-llm console,
**http://127.0.0.1:3131/plugins/blender-mesh/jobs**: it lists every machine
that can render, and you start a job by filling in the scene path and frames
and pressing **Render**. Progress shows live on the same page:

![The Render jobs page in the mesh-llm console](docs/images/console.png)

Or start it from a terminal (frames 1 to 48 of a scene on this machine):

```sh
mesh-llm plugins call blender-mesh render --input '{"scene":"/path/to/scene.blend","start":1,"end":48}'
```

When it is done, the frames and `video.mp4` are in
`~/blender-mesh-output/<job_id>/`:

```sh
open ~/blender-mesh-output/      # Windows: explorer %USERPROFILE%\blender-mesh-output
```

Other commands:

```sh
mesh-llm plugins call blender-mesh render_status                              # progress of every job
mesh-llm plugins call blender-mesh cancel_render --input '{"job_id":"job-…"}' # stop a job
```

### Render options

Add any of these to the `render` input:

| Option | What it does | Default |
|---|---|---|
| `settings` | overrides the scene's render settings on every machine: `samples`, `resolution_percent`, `resolution_x`, `resolution_y`, `engine` (`CYCLES`, `BLENDER_EEVEE`, `BLENDER_WORKBENCH`), `denoise` | the scene's own |
| `workers` | only these peer IDs (`[]` = this machine only) | every worker |
| `use_local` | let this machine render too | its `worker` setting |
| `chunk_size` | frames per chunk | 4 |
| `fps` | frame rate of the video | 24 |

A quick preview, for example:

```sh
mesh-llm plugins call blender-mesh render --input '{"scene":"/path/to/scene.blend","start":1,"end":48,"settings":{"samples":16,"resolution_percent":50}}'
```

## Troubleshooting

- **A machine is missing from `workers`**: it needs `worker = true`, the same
  Blender version as yours, and a running `mesh-llm serve` joined with your
  token. The `render` reply lists every machine it left out and why.
- **Nothing arrives from a machine that is connected**: check its clock.
- **No video, only frames**: install ffmpeg on the machine that started the job.
- **Logs**: the plugin writes `[blender-mesh] …` lines to the output of
  `mesh-llm serve`.

## Safety

- Blender runs with `--disable-autoexec`, so a scene received from another
  machine can never run the Python scripts stored in it.
- Each job carries a random secret: only the machine given a chunk can download
  the scene, and only the machine that started the job can collect its frames.
- Machines render only if you set `worker = true`.

## For developers

```sh
cargo build
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --all -- --check
```

| File | What it does |
|---|---|
| `src/lib.rs` | plugin entry: manifest, tools, settings, console page |
| `src/schedule.rs` | the machine that starts a job: chunk queue, retries, cancel, ffmpeg |
| `src/job.rs` | the rendering machine: runs Blender for one chunk |
| `src/transfer.rs` | sends the scene and the frames over mesh streams |
| `src/worker.rs` | this machine's settings and Blender/GPU check |
| `src/render.rs` | ping/pong between machines |
| `src/settings.rs` | per-job render settings |
| `bundle/register-mesh-plugin-ui.js` | the Render jobs page |
| `scripts/package.sh`, `.ps1` | build the installable package |

Without installing a package, a `[[plugin]]` entry can also point at the
binary with `command = "/path/to/blender-mesh"` (no console page then).
Releases: push a `v*` tag; the Release workflow builds archives for Linux,
macOS and Windows.
