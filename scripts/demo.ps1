# Interactive auto-typing demo script for recording a clean README GIF / video!
# Start your screen recorder (Win + Shift + R or OBS), focus this terminal, and run:
#   powershell -ExecutionPolicy Bypass -File .\scripts\demo.ps1

param(
    [string]$DemoDir = (Join-Path $env:TEMP "git-unveil-demo")
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $PSScriptRoot
$BinDir = Join-Path $RepoRoot "target\release"
$CargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
$env:PATH = "$BinDir;$CargoBin;$env:PATH"

function Type-And-Run {
    param([string]$Cmd, [int]$PauseMs = 1800)
    Write-Host -NoNewline "`n$ " -ForegroundColor Cyan
    foreach ($ch in $Cmd.ToCharArray()) {
        Write-Host -NoNewline $ch -ForegroundColor White
        Start-Sleep -Milliseconds 38
    }
    Start-Sleep -Milliseconds 350
    Write-Host ""
    Invoke-Expression $Cmd
    Start-Sleep -Milliseconds $PauseMs
}

Clear-Host
Set-Location $DemoDir

# Reset git-unveil config cleanly so the "BEFORE" shot shows Git's default binary message
git unveil uninstall 2>$null | Out-Null
Remove-Item -Force -ErrorAction SilentlyContinue ".gitattributes", ".gitattributes.bak"

Clear-Host
Write-Host "# 1. Default Git on Excel & SQLite files:" -ForegroundColor DarkGray
Type-And-Run "git diff budget.xlsx" 1800

Write-Host "`n# 2. Wire up git-unveil in ONE command:" -ForegroundColor DarkGray
Type-And-Run "git unveil install" 1400

Write-Host "`n# 3. Now run the exact same git diff:" -ForegroundColor DarkGray
Type-And-Run "git diff budget.xlsx" 2400

Write-Host "`n# 4. Rich semantic SQLite diff (zero external tools):" -ForegroundColor DarkGray
Type-And-Run "git unveil diff .demo_v1/app.sqlite app.sqlite --color always" 2800

Write-Host "`n# 5. Drop-in GitHub PR Markdown diff:" -ForegroundColor DarkGray
Type-And-Run "git unveil diff .demo_v1/budget.xlsx budget.xlsx --format markdown" 2500
