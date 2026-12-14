# blender-mesh

A [Mesh](https://github.com/Mesh-LLM/mesh-llm) plugin that splits Blender
animation renders across GPUs on a mesh. It started from the Mesh example
plugin.

The machine you submit a job from cuts the frame range into chunks and hands
one chunk at a time to every worker, itself included, so faster GPUs take
more chunks. Workers fetch the `.blend` (cached by hash), render headless
with Blender on their GPU and stream the frames back; ffmpeg joins them into
`video.mp4`. A chunk whose worker leaves, fails or times out is rendered by
someone else. Logs go to the stderr of `mesh-llm serve`.

The same guidance is published as a browsable site in [docs-site](docs-site/)
(Nextra, the same docs framework Skippy uses): `npm run dev` from that
directory serves it locally and `npm run build` produces the static output.

## Layout

- `plugin.toml` — plugin manifest: name, version, description and the command
  the host launches.
- `src/lib.rs` — plugin entrypoint: argument parsing, the loopback HTTP
  server, the `plugin!` manifest declaration (mesh channel, peer event
  subscriptions, health hook) and the host runtime loop.
- `src/render.rs` — the `render` channel: ping/pong (carrying each node's
  Blender version and GPUs) and the mesh event and channel message hooks.
- `src/schedule.rs` — the coordinator: chunk queue, worker selection,
  retries, endgame copies, cancel, ffmpeg, and the `render`,
  `render_status`, `cancel_render` and `workers` tools.
- `src/job.rs` — the worker side: run Blender for one chunk, refuse jobs it
  shouldn't take, stop Blender on `cancel`.
- `src/worker.rs` — this node's settings, the Blender/GPU probe and the
  cancel registry.
- `src/transfer.rs` — mesh streams for the scene and the frames.
- `src/settings.rs` — per-job render settings (engine, samples, resolution,
  denoise).
- `bundle/register-mesh-plugin-ui.js` — the console page.
- `scripts/package.sh`, `scripts/package.ps1` — build an installable package.
- `src/server.rs` — the plugin's HTTP surface with its unit tests.
- `.github/workflows/ci.yml` — formatting, Clippy, tests and build on Linux
  (x86-64 and ARM64), macOS and Windows (x86-64 and ARM64).
- `.github/workflows/release.yml` — tagged release builds publishing
  `tar.gz` archives for Linux (x86-64, ARM64) and macOS, and `zip` archives
  for Windows (x86-64, ARM64).

## Build and test

```sh
cargo build
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --all -- --check
```

## Install into Mesh

Build or download the binary, then reference it from your Mesh
configuration:

```toml
[[plugin]]
name = "blender-mesh"
command = "/absolute/path/to/blender-mesh"
```

A node renders only when it opts in. Settings go under the plugin entry;
mesh-llm validates them by running the binary with `--print-package-manifest`:

```toml
[plugin.settings]
worker = true                 # render jobs on this node (default false)
# blender = "/path/to/blender" # default: the usual install location
# gpu = "CUDA"                 # METAL, CUDA, OPTIX, HIP or ONEAPI
```

Every machine in one job must run the same Blender version (by default the
submitting machine's); the `render` tool lists anyone it left out and why.

## Console page

Installed as a package (not as a `[[plugin]]` command), the plugin adds a
**Render jobs** page to the mesh-llm console at
`http://127.0.0.1:3131/plugins/blender-mesh/jobs`: every machine with its
Blender and GPU, and each job's progress, per-worker speed and a Cancel
button. Build and install the package, then drop `command` from the plugin
entry:

```sh
scripts/package.sh        # Windows: .\scripts\package.ps1
mesh-llm plugins install --archive target/blender-mesh-0.1.0-local.tar.gz --name blender-mesh --version 0.1.0
```

## Use

The tools are on the local mesh-llm API, through the CLI or
`POST http://127.0.0.1:3131/api/plugins/blender-mesh/tools/<tool>`:

```sh
mesh-llm plugins call blender-mesh workers
mesh-llm plugins call blender-mesh render --input '{"scene":"/path/scene.blend","start":1,"end":120}'
mesh-llm plugins call blender-mesh render_status --input '{"job_id":"job-..."}'
mesh-llm plugins call blender-mesh cancel_render --input '{"job_id":"job-..."}'
```

`render` also takes `chunk_size` (default 4), `fps` (24), `workers` (peer
ids), `use_local`, `chunk_timeout_secs` (1800), `blender_version` and
`settings` (`engine`, `samples`, `resolution_x`, `resolution_y`,
`resolution_percent`, `denoise`). Frames and the video land in
`~/blender-mesh-output/<job_id>/`.

## Release

Push a `v*` tag (or dispatch the Release workflow against an existing tag).
The workflow builds and tests on Linux (x86-64 and ARM64), macOS and Windows
(x86-64 and ARM64), packages `plugin.toml` and this README next to the
binary, and publishes both a
stable-named archive (`blender-mesh-<target>.tar.gz` or `.zip`) and a
versioned one (`blender-mesh-<version>-<target>.…`) to the GitHub release.
