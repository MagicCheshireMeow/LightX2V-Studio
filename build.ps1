# LightX2V Studio · 一键构建脚本
# 用法（在项目根目录）：powershell -ExecutionPolicy Bypass -File .\build.ps1
#   可选参数：-SkipTests  跳过 cargo test --lib
param([switch]$SkipTests)

$ErrorActionPreference = "Stop"
$root = $PSScriptRoot
$tauriDir = Join-Path $root "src-tauri"
$distDir = Join-Path $root "dist"
$outExe = Join-Path $distDir "LightX2V Studio.exe"
$runtimeArchive = Join-Path $tauriDir "resources\python312-runtime.tar.xz"
$runtimeUrl = "https://github.com/MagicCheshireMeow/LightX2V-Studio/releases/download/v2.8.2/python312-runtime-3.12.16-trimA-v1.tar.xz"
$runtimeSize = 9980896
$runtimeSha256 = "E4EADAA41B7E30490FD5B22C20F9E044ADC44F98B371A9D5A244E2BD1139D11C"

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Write-Host "[build] 未找到 cargo，请先安装 Rust（https://rustup.rs）。" -ForegroundColor Red
    exit 1
}

# 2.8.2 单元测试需要校验精简 Python 运行时归档；仓库不保存大二进制，缺失时从 Release 下载并固定校验
if (-not (Test-Path -LiteralPath $runtimeArchive)) {
    Write-Host "[build] 下载精简 Python 运行时归档 ..."
    $tmp = "$runtimeArchive.download"
    if (Test-Path -LiteralPath $tmp) { Remove-Item -LiteralPath $tmp -Force }
    try {
        & curl.exe -L --fail --silent --show-error --connect-timeout 15 --max-time 300 -o $tmp $runtimeUrl
        if ($LASTEXITCODE -ne 0) { throw "curl 下载失败（exit $LASTEXITCODE）" }
        $len = (Get-Item -LiteralPath $tmp).Length
        if ($len -ne $runtimeSize) { throw "运行时归档大小不符：期望 $runtimeSize，实际 $len" }
        $sha = (Get-FileHash -LiteralPath $tmp -Algorithm SHA256).Hash
        if ($sha -ne $runtimeSha256) { throw "运行时归档 SHA-256 校验失败：$sha" }
        Move-Item -LiteralPath $tmp -Destination $runtimeArchive -Force
        Write-Host "[build] 运行时归档校验通过：$runtimeArchive"
    } catch {
        if (Test-Path -LiteralPath $tmp) { Remove-Item -LiteralPath $tmp -Force }
        Write-Host "[build] 下载精简 Python 运行时失败：$($_.Exception.Message)" -ForegroundColor Red
        Write-Host "[build] 可手动从 Releases 下载 python312-runtime-3.12.16-trimA-v1.tar.xz 并放到 $runtimeArchive" -ForegroundColor Red
        exit 1
    }
} else {
    $len = (Get-Item -LiteralPath $runtimeArchive).Length
    $sha = (Get-FileHash -LiteralPath $runtimeArchive -Algorithm SHA256).Hash
    if (($len -ne $runtimeSize) -or ($sha -ne $runtimeSha256)) {
        Write-Host "[build] 现有运行时归档校验失败（大小 $len，SHA-256 $sha），请删除后重试。" -ForegroundColor Red
        exit 1
    }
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