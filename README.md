# blender-mesh

Render a Blender animation on several computers at once.

blender-mesh is a plugin for [mesh-llm](https://github.com/Mesh-LLM/mesh-llm).
You start a render on one machine; it splits the frames into small chunks,
every machine on the mesh (including yours) renders chunks on its GPU, and the
frames come back to you as a finished `video.mp4`. Faster GPUs simply take more
chunks, and if a machine drops out its chunk is rendered by someone else.

![A frame from the test scene](docs/images/frame.jpg)

*A frame of the test scene, rendered by a MacBook (M2) and a Windows laptop
(GTX 1050 Ti) together: 48 frames in 4 min 36 s.*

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

Start a render (frames 1 to 48 of a scene on this machine):

```sh
mesh-llm plugins call blender-mesh render --input '{"scene":"/path/to/scene.blend","start":1,"end":48}'
```

Watch it live at **http://127.0.0.1:3131/plugins/blender-mesh/jobs**:

![The Render jobs page in the mesh-llm console](docs/images/console.png)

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
