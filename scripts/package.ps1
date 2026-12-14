# Build an installable blender-mesh package (Windows):
#   .\scripts\package.ps1   -> target\blender-mesh-<version>-local.zip
#   mesh-llm plugins install --archive target\blender-mesh-<version>-local.zip --name blender-mesh --version <version>
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..")
$version = (Select-String -Path plugin.toml -Pattern '^version = "(.*)"').Matches[0].Groups[1].Value
cargo build --release
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
$root = "target\package\blender-mesh"
Remove-Item -Recurse -Force target\package -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force "$root\bundle" | Out-Null
Copy-Item target\release\blender-mesh.exe "$root\blender-mesh.exe"
Copy-Item plugin.toml "$root\plugin.toml"
Copy-Item bundle\register-mesh-plugin-ui.js "$root\bundle\register-mesh-plugin-ui.js"
& target\release\blender-mesh.exe --print-package-manifest | Set-Content -Encoding utf8 "$root\plugin-manifest.json"
$archive = "target\blender-mesh-$version-local.zip"
Compress-Archive -Path $root -DestinationPath $archive -Force
$archive
