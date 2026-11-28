$ErrorActionPreference = "Stop"

$csc = "C:\Windows\Microsoft.NET\Framework64\v4.0.30319\csc.exe"
if (-not (Test-Path $csc)) {
    throw ".NET Framework C# compiler bulunamadi: $csc"
}

$fwDir = "C:\Windows\Microsoft.NET\Framework64\v4.0.30319"
$wpfDir = Join-Path $fwDir "WPF"

foreach ($procName in @("AIUsageTray", "AIUsageTray_v2", "AIUsageTray_v3")) {
    Get-Process -Name $procName -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
}
Start-Sleep -Milliseconds 300

$outExe = Join-Path $PSScriptRoot "AIUsageTray.exe"
if (Test-Path $outExe) {
    try {
        $fs = [System.IO.File]::Open($outExe, 'Open', 'Write', 'None')
        $fs.Close()
    }
    catch {
        $outExe = Join-Path $PSScriptRoot "AIUsageTray_new.exe"
        Write-Host "AIUsageTray.exe su an acik oldugu icin $outExe olarak derleniyor..." -ForegroundColor Yellow
    }
}

$sources = @(
    (Join-Path $PSScriptRoot "src\Localization.cs"),
    (Join-Path $PSScriptRoot "src\Models.cs"),
    (Join-Path $PSScriptRoot "src\HiddenProcessRunner.cs"),
    (Join-Path $PSScriptRoot "src\LocalUsageScanner.cs"),
    (Join-Path $PSScriptRoot "src\AuthHelper.cs"),
    (Join-Path $PSScriptRoot "src\ClaudeUsageService.cs"),
    (Join-Path $PSScriptRoot "src\AntigravityUsageService.cs"),
    (Join-Path $PSScriptRoot "src\OtherProviders.cs"),
    (Join-Path $PSScriptRoot "src\ThemeControls.cs"),
    (Join-Path $PSScriptRoot "src\SettingsWindow.cs"),
    (Join-Path $PSScriptRoot "src\TrayIconHelper.cs"),
    (Join-Path $PSScriptRoot "src\FlyoutWindow.cs"),
    (Join-Path $PSScriptRoot "src\Program.cs")
)

$refs = @(
    (Join-Path $wpfDir "PresentationFramework.dll"),
    (Join-Path $wpfDir "PresentationCore.dll"),
    (Join-Path $wpfDir "WindowsBase.dll"),
    (Join-Path $fwDir "System.Xaml.dll"),
    (Join-Path $fwDir "System.Windows.Forms.dll"),
    (Join-Path $fwDir "System.Drawing.dll"),
    (Join-Path $fwDir "System.Net.Http.dll"),
    (Join-Path $fwDir "System.Security.dll"),
    (Join-Path $fwDir "System.Web.Extensions.dll"),
    (Join-Path $fwDir "System.Core.dll")
)

$argsList = @(
    "/nologo",
    "/target:winexe",
    "/optimize+",
    "/utf8output",
    "/out:$outExe"
)

# Embed official PNG icons + app icon into the single .exe
$iconDir = Join-Path $PSScriptRoot "assets\icons"
$appIco = Join-Path $iconDir "app.ico"
if (Test-Path $appIco) {
    $argsList += "/win32icon:$appIco"
}
foreach ($id in @("app", "claude", "antigravity", "codex", "gemini", "copilot", "cursor", "openrouter")) {
    $iconPath = Join-Path $iconDir ($id + ".png")
    if (Test-Path $iconPath) {
        $argsList += "/resource:$iconPath,icon_$id.png"
    }
}

foreach ($r in $refs) {
    $argsList += "/reference:$r"
}
foreach ($s in $sources) {
    $argsList += $s
}

Write-Host "Derleniyor: $outExe" -ForegroundColor Cyan
& $csc @argsList

if ($LASTEXITCODE -ne 0) {
    throw "Derleme basarisiz oldu (exit code: $LASTEXITCODE)"
}

Write-Host "Derleme basarili: $outExe" -ForegroundColor Green
