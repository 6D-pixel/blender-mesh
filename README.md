# blender-mesh

A [Mesh](https://github.com/Mesh-LLM/mesh-llm) plugin that splits Blender
animation renders across GPUs on a mesh. It started from the Mesh example
plugin.

Phase 1 (current): the plugin declares the `render` mesh channel, logs peers
as they come up and go down (with `peer_id` and `vram_bytes`), and pings each
new peer; a peer running blender-mesh answers with a pong. Logs go to the
stderr of `mesh-llm serve`.

The same guidance is published as a browsable site in [docs-site](docs-site/)
(Nextra, the same docs framework Skippy uses): `npm run dev` from that
directory serves it locally and `npm run build` produces the static output.

## Layout

- `plugin.toml` — plugin manifest: name, version, description and the command
  the host launches.
- `src/lib.rs` — plugin entrypoint: argument parsing, the loopback HTTP
  server, the `plugin!` manifest declaration (mesh channel, peer event
  subscriptions, health hook) and the host runtime loop.
- `src/render.rs` — the `render` channel: ping/pong messages and the mesh
  event and channel message hooks.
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

The plugin's only configuration in this template is the greeting the health
endpoint returns, set with `--greeting` or `BLENDER_MESH_GREETING`.

## Release

Push a `v*` tag (or dispatch the Release workflow against an existing tag).
The workflow builds and tests on Linux (x86-64 and ARM64), macOS and Windows
(x86-64 and ARM64), packages `plugin.toml` and this README next to the
binary, and publishes both a
stable-named archive (`blender-mesh-<target>.tar.gz` or `.zip`) and a
versioned one (`blender-mesh-<version>-<target>.…`) to the GitHub release.
