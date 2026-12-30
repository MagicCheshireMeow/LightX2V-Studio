# LightX2V Studio · 一键构建脚本
# 用法（在项目根目录）：powershell -ExecutionPolicy Bypass -File .\build.ps1
#   可选参数：-SkipTests  跳过 cargo test --lib
param([switch]$SkipTests)

$ErrorActionPreference = "Stop"
$root = $PSScriptRoot
$tauriDir = Join-Path $root "src-tauri"
$distDir = Join-Path $root "dist"
$outExe = Join-Path $distDir "LightX2V Studio.exe"

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Write-Host "[build] 未找到 cargo，请先安装 Rust（https://rustup.rs）。" -ForegroundColor Red
    exit 1
}

Push-Location $tauriDir
try {
    if (-not $SkipTests) {
        Write-Host "[build] cargo test --lib ..."
        cargo test --lib
        if ($LASTEXITCODE -ne 0) { throw "单元测试失败（exit $LASTEXITCODE）" }
    }
    Write-Host "[build] cargo build --release --features custom-protocol ..."
    cargo build --release --features custom-protocol
    if ($LASTEXITCODE -ne 0) { throw "构建失败（exit $LASTEXITCODE）" }
} finally {
    Pop-Location
}

$built = Join-Path $tauriDir "target\release\lightx2v-studio.exe"
if (-not (Test-Path -LiteralPath $built)) { throw "未找到构建产物：$built" }

if (-not (Test-Path -LiteralPath $distDir)) { New-Item -ItemType Directory -Path $distDir -Force | Out-Null }
Copy-Item -LiteralPath $built -Destination $outExe -Force

# 2.1：外挂语言包（frontend/locales -> dist/locales/*.json.br，Brotli）；有 Node 时自动重新压缩
if (-not $SkipTests) {
    $brotli = Join-Path $root "tools\brotli_locales.cjs"
    if ((Test-Path -LiteralPath $brotli) -and (Get-Command node -ErrorAction SilentlyContinue)) {
        try { & node $brotli } catch { Write-Host "[build] 语言包压缩跳过：$($_.Exception.Message)" }
    }
}

$exe = Get-Item -LiteralPath $outExe
$sha = (Get-FileHash -LiteralPath $outExe -Algorithm SHA256).Hash
Write-Host ""
Write-Host "[build] 完成：$($exe.FullName)"
Write-Host "[build] 大小：$($exe.Length) 字节（$([math]::Round($exe.Length / 1MB, 2)) MB）"
Write-Host "[build] SHA-256：$sha"