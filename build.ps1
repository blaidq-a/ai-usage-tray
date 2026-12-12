$ErrorActionPreference = "Stop"

foreach ($procName in @("AIUsageTray", "AIUsageTray_v2", "AIUsageTray_v3")) {
    Get-Process -Name $procName -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
}
Start-Sleep -Milliseconds 300

Write-Host "Building native Rust + Win32 release binary..." -ForegroundColor Cyan
# cargo writes progress/warnings to stderr; don't let "Stop" turn them into errors when redirected.
$ErrorActionPreference = "Continue"
cargo build --release
$ErrorActionPreference = "Stop"
if ($LASTEXITCODE -ne 0) {
    throw "Cargo build failed (exit code: $LASTEXITCODE)"
}

$srcExe = Join-Path $PSScriptRoot "target\release\AIUsageTray.exe"
$outExe = Join-Path $PSScriptRoot "AIUsageTray.exe"
Copy-Item -Force $srcExe $outExe

$kb = [math]::Round((Get-Item $outExe).Length / 1KB, 1)
Write-Host "Build succeeded: $outExe ($kb KB)" -ForegroundColor Green
