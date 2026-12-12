param(
    [switch]$Build   # rebuild AIUsageTray.exe with build.ps1 first
)
$ErrorActionPreference = "Stop"

if ($Build) { & (Join-Path $PSScriptRoot "build.ps1") }

$exe = Join-Path $PSScriptRoot "AIUsageTray.exe"
if (-not (Test-Path $exe)) { throw "AIUsageTray.exe not found. Run with -Build." }

$cargo = Get-Content (Join-Path $PSScriptRoot "Cargo.toml") -Raw
if ($cargo -notmatch '(?m)^version\s*=\s*"([^"]+)"') { throw "Version not found in Cargo.toml" }
$version = $Matches[1]

$iscc = @(
    "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe",
    "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
    "$env:ProgramFiles\Inno Setup 6\ISCC.exe"
) | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $iscc) { throw "Inno Setup 6 not found. Install: winget install JRSoftware.InnoSetup" }

Write-Host "Building installer for v$version..." -ForegroundColor Cyan
& $iscc "/DAppVersion=$version" (Join-Path $PSScriptRoot "installer\AIUsageTray.iss")
if ($LASTEXITCODE -ne 0) { throw "ISCC failed (exit code: $LASTEXITCODE)" }

$out = Join-Path $PSScriptRoot "dist\AIUsageTray-Setup-$version.exe"
$kb = [math]::Round((Get-Item $out).Length / 1KB, 1)
Write-Host "Installer ready: $out ($kb KB)" -ForegroundColor Green
