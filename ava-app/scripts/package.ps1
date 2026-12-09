# ava-app 一键编译打包脚本（Windows / PowerShell）
#
# 用法：
#   .\scripts\package.ps1                     # 默认：构建 + 打包 NSIS/MSI/ZIP
#   .\scripts\package.ps1 -Version 0.2.0      # 指定版本号（同步三处 version）
#   .\scripts\package.ps1 -Targets nsis,zip   # 只打指定安装包
#   .\scripts\package.ps1 -Sign               # 打包后对产物代码签名
#   .\scripts\package.ps1 -SkipBuild          # 跳过边车 Rust 构建（复用已有产物）
#   .\scripts\package.ps1 -SkipNpm            # 跳过 npm install
#
# 说明：
#   - ava-server / ava-daemon 属于 ava/ workspace，需先构建并拷贝到 src-tauri/resources，
#     保证两者与主程序同目录（满足 browser_control.rs 的 resolve_daemon_path 同目录约束）。
#   - 打包前会统一 tauri.conf.json / package.json / src-tauri/Cargo.toml 的 version。
#   - 产物输出到 ava-app/src-tauri/target/release/bundle/。

param(
    [string]$Version = "",                    # 留空则沿用 tauri.conf.json 现有版本
    [string[]]$Targets = @("nsis", "msi"),   # 有效值仅 msi / nsis（zip 由 tauri 自动附带生成）
    [switch]$Sign = $false,                   # 是否对产物签名
    [string]$CertPath = "",                   # 签名证书 .pfx 路径（-Sign 时必填）
    [string]$CertPassword = "",               # 证书密码
    [string]$TimestampUrl = "http://timestamp.digicert.com",
    [switch]$SkipBuild = $false,              # 跳过 Rust 边车构建
    [switch]$SkipNpm = $false                 # 跳过 npm install
)

$ErrorActionPreference = "Stop"
$Root    = Split-Path -Parent $PSScriptRoot            # ava-app/
$WsRoot  = Split-Path -Parent $Root                    # ava/
$TauriRes = Join-Path $Root "src-tauri\resources"
$WsTarget = Join-Path $WsRoot "target\release"
$BundleDir = Join-Path $Root "src-tauri\target\release\bundle"

function Write-Step([string]$msg) { Write-Host "`n==> $msg" -ForegroundColor Cyan }

# ---- 0. 环境检查 ----
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { throw "未找到 cargo，请安装 Rust 工具链" }
if (-not (Get-Command npm -ErrorAction SilentlyContinue))    { throw "未找到 npm，请安装 Node.js" }

# ---- 1. 构建边车二进制 ----
if (-not $SkipBuild) {
    Write-Step "1/5 构建 ava-server 与 ava-daemon (release)"
    Push-Location $WsRoot
    try {
        cargo build -p ava-server --release
        if ($LASTEXITCODE -ne 0) { throw "cargo build ava-server 失败" }
        cargo build -p ava-browser-daemon --release
        if ($LASTEXITCODE -ne 0) { throw "cargo build ava-browser-daemon 失败" }
    } finally {
        Pop-Location
    }
} else {
    Write-Step "1/5 跳过 Rust 边车构建（-SkipBuild）"
}

# ---- 2. 拷贝边车二进制到 Tauri 资源目录 ----
# src-tauri/resources/ 为内置资源（builtin_plugins/builtin_skills/ava_chrome_extension）的
# 唯一权威源，随仓库维护，打包时直接使用，无需拷贝；仅需把 workspace 构建的边车二进制放入。
Write-Step "2/5 拷贝边车二进制到 src-tauri/resources"
if (-not (Test-Path $TauriRes)) { New-Item -ItemType Directory -Path $TauriRes -Force | Out-Null }

$serverSrc = Join-Path $WsTarget "ava-server.exe"
$daemonSrc = Join-Path $WsTarget "ava-daemon.exe"
if (-not (Test-Path $serverSrc)) { throw "未找到边车产物: $serverSrc（请先构建或去掉 -SkipBuild）" }

Copy-Item $serverSrc (Join-Path $TauriRes "ava-server.exe") -Force
# ava-daemon 以 workspace 产物为准，确保与 ava-server 同版本
if (Test-Path $daemonSrc) {
    Copy-Item $daemonSrc (Join-Path $TauriRes "ava-daemon.exe") -Force
} else {
    Write-Warning "未找到 ava-daemon 产物: $daemonSrc，沿用仓库内已有 ava-daemon.exe"
}

# 校验内置资源权威源存在（缺失会导致打包后无内置内容）
foreach ($name in @("builtin_plugins", "builtin_skills", "ava_chrome_extension")) {
    if (-not (Test-Path (Join-Path $TauriRes $name))) {
        throw "缺少内置资源权威源: src-tauri/resources/$name"
    }
}
Write-Host "已拷贝边车: ava-server.exe / ava-daemon.exe；内置资源使用 src-tauri/resources/ 权威源"

# ---- 3. 同步版本号（可选）----
if ($Version) {
    Write-Step "3/5 同步版本号到 $Version"

    # tauri.conf.json
    $confPath = Join-Path $Root "src-tauri\tauri.conf.json"
    $conf = Get-Content $confPath -Raw | ConvertFrom-Json
    $conf.version = $Version
    $conf | ConvertTo-Json -Depth 20 | Set-Content $confPath -Encoding UTF8

    # package.json
    $pkgPath = Join-Path $Root "package.json"
    $pkg = Get-Content $pkgPath -Raw | ConvertFrom-Json
    $pkg.version = $Version
    $pkg | ConvertTo-Json -Depth 20 | Set-Content $pkgPath -Encoding UTF8

    # src-tauri/Cargo.toml
    $cargoPath = Join-Path $Root "src-tauri\Cargo.toml"
    $cargo = Get-Content $cargoPath -Raw
    $cargo = $cargo -replace '^version\s*=\s*"[^"]+"', "version = `"$Version`"" -replace '(?m)^version\s*=\s*"[^"]+"', "version = `"$Version`""
    Set-Content $cargoPath $cargo -Encoding UTF8

    Write-Host "已同步 version = $Version"
} else {
    Write-Step "3/5 沿用现有版本号（未指定 -Version）"
    $conf = Get-Content (Join-Path $Root "src-tauri\tauri.conf.json") -Raw | ConvertFrom-Json
    $Version = $conf.version
    Write-Host "当前版本: $Version"
}

# ---- 4. 前端依赖 + tauri build ----
if (-not $SkipNpm) {
    Write-Step "4/5 npm install（前端依赖）"
    Push-Location $Root
    try { npm install } finally { Pop-Location }
}

Write-Step "4/5 执行 tauri build（targets: $($Targets -join ', ')）"
Push-Location $Root
try {
    $tauriCli = Join-Path $Root "node_modules\.bin\tauri.cmd"
    if (-not (Test-Path $tauriCli)) { throw "未找到 tauri CLI: $tauriCli（请先 npm install）" }
    # 注意：--bundles 为多值 flag，需逐个传参，不能经 npm run 的 --（会被合并成单参数）
    & $tauriCli build --bundles @Targets
    if ($LASTEXITCODE -ne 0) { throw "tauri build 失败" }
} finally {
    Pop-Location
}

# ---- 5. 代码签名（可选）----
if ($Sign) {
    if (-not $CertPath) { throw "-Sign 需要提供 -CertPath（.pfx 证书路径）" }
    if (-not (Get-Command signtool -ErrorAction SilentlyContinue)) { throw "未找到 signtool，请安装 Windows SDK" }

    Write-Step "5/5 对产物代码签名"
    $exes = @(
        (Join-Path $BundleDir "ava-app.exe"),
        (Join-Path $BundleDir "ava-server.exe"),
        (Join-Path $BundleDir "ava-daemon.exe")
    ) | Where-Object { Test-Path $_ }

    foreach ($exe in $exes) {
        Write-Host "签名: $exe"
        & signtool sign /fd SHA256 /a /f $CertPath /p $CertPassword /tr $TimestampUrl $exe
        if ($LASTEXITCODE -ne 0) { throw "签名失败: $exe" }
    }

    # 签名安装包
    Get-ChildItem $BundleDir -Include *.exe,*.msi -Recurse | Where-Object {
        $_.Name -match "setup|installer" -or $_.Extension -eq ".msi"
    } | ForEach-Object {
        Write-Host "签名: $($_.FullName)"
        & signtool sign /fd SHA256 /a /f $CertPath /p $CertPassword /tr $TimestampUrl $_.FullName
        if ($LASTEXITCODE -ne 0) { throw "签名失败: $($_.FullName)" }
    }
} else {
    Write-Step "5/5 跳过代码签名（未指定 -Sign）"
}

Write-Host "`n==========================================" -ForegroundColor Green
Write-Host "打包完成！" -ForegroundColor Green
Write-Host "版本号: $Version" -ForegroundColor Green
Write-Host "产物目录: $BundleDir" -ForegroundColor Green
Write-Host "==========================================" -ForegroundColor Green
Get-ChildItem $BundleDir -Recurse -File | ForEach-Object {
    Write-Host ("  {0,10:N1} KB  {1}" -f ($_.Length / 1KB), $_.FullName)
}
