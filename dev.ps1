# ava-app one-shot dev launcher (Windows / PowerShell)
#
# Usage (run under ava/):
#   .\dev.ps1                  # build sidecar + set AVA_HOME + tauri dev
#   .\dev.ps1 -SkipBuild       # skip sidecar build (reuse existing artifacts)
#   .\dev.ps1 -Port 8765       # sidecar port (default 8765)
#
# Notes:
#   - Data root is pinned to <repo>\.ava-test (project rules section 8), isolated from production ~/.ava-ai.
#   - Builds ava-server sidecar and copies it into src-tauri/resources so tauri dev can spawn it.
#   - Launches ava-app via npm run tauri dev; sidecar is spawned by the Tauri shell (src-tauri/src/sidecar.rs).

param(
    [switch]$SkipBuild = $false,
    [int]$Port = 8765,
    # Data root override (default: project rules section 8)
    [string]$DataDir = ""
)

$ErrorActionPreference = "Stop"

# Repo root: this script lives at <repo>/ava/dev.ps1
$Root   = $PSScriptRoot                            # ava/
$AppDir = Join-Path $Root "ava-app"
$WsRoot = $Root
$TauriRes = Join-Path $AppDir "src-tauri\resources"

# Dev data root (project rules section 8; override with -DataDir)
$DataHome = if ($DataDir) { $DataDir } else { Join-Path $Root ".ava-test" }

function Write-Step([string]$msg) { Write-Host "`n==> $msg" -ForegroundColor Cyan }

# ---- 0. Environment checks ----
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { throw "cargo not found" }
if (-not (Get-Command npm -ErrorAction SilentlyContinue))    { throw "npm not found" }

# ---- 1. Build sidecar (skip with -SkipBuild; copy always runs) ----
if (-not $SkipBuild) {
    Write-Step "1/3 build sidecar (debug)"
    Push-Location $WsRoot
    try {
        cargo build -p ava-server
        if ($LASTEXITCODE -ne 0) { throw "cargo build ava-server failed" }
        cargo build -p ava-browser-daemon
        if ($LASTEXITCODE -ne 0) { throw "cargo build ava-browser-daemon failed" }
    } finally {
        Pop-Location
    }
} else {
    Write-Step "1/3 skip sidecar build (-SkipBuild)"
}

Write-Step "copy sidecar to src-tauri/resources"
if (-not (Test-Path $TauriRes)) { New-Item -ItemType Directory -Path $TauriRes -Force | Out-Null }
# 内容未变化时跳过拷贝：cargo 增量构建 / 重复运行都会更新 exe 的 mtime，
# 无条件 Copy-Item 会触发 tauri dev 的文件监听（bundle.resources 也纳入 watch）
# 导致应用无谓重建重启（重启竞态下边车端口/单实例 mutex 可能踩到异常退出）。
function Copy-SidecarIfChanged([string]$Src, [string]$Dst) {
    if (-not (Test-Path $Src)) { throw "sidecar not found: $Src" }
    if ((Test-Path $Dst) -and (Get-FileHash $Src).Hash -eq (Get-FileHash $Dst).Hash) {
        Write-Host "unchanged, skip copy: $(Split-Path $Dst -Leaf)"
        return
    }
    Copy-Item $Src $Dst -Force
    Write-Host "copied $(Split-Path $Dst -Leaf) -> $TauriRes"
}
Copy-SidecarIfChanged (Join-Path $WsRoot "target\debug\ava-server.exe") (Join-Path $TauriRes "ava-server.exe")
Copy-SidecarIfChanged (Join-Path $WsRoot "target\debug\ava-daemon.exe") (Join-Path $TauriRes "ava-daemon.exe")

# sherpa-onnx 为静态链接（.cargo/config.toml 的 +crt-static 与预编译 /MT 静态库
# 匹配），ava-server.exe 无任何 sherpa/onnxruntime DLL 依赖，无需拷贝。

# ---- 2. Dev environment variables ----
Write-Step "2/3 dev env vars"
$env:AVA_HOME = $DataHome
$env:AVA_SERVER_PORT = "$Port"
# Sidecar debug logs (OTLP exporter / batch processor); remove after investigation.
$env:RUST_LOG = "debug"
Write-Host "AVA_HOME        = $env:AVA_HOME"
Write-Host "AVA_SERVER_PORT = $env:AVA_SERVER_PORT"

# ---- 3. Launch tauri dev ----
Write-Step "3/3 start ava-app (npm run tauri dev)"
Push-Location $AppDir
try {
    npm run tauri dev
} finally {
    Pop-Location
}
