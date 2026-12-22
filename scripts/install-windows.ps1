# Build and install for the current Windows user; no administrator access needed.
[CmdletBinding()]
param(
    [switch]$DebugBuild,
    [switch]$NoBuild,
    [switch]$Launch,
    [string]$Destination = (Join-Path $env:LOCALAPPDATA 'Programs\Forkyard')
)
$ErrorActionPreference = 'Stop'
if ($env:OS -ne 'Windows_NT') { throw 'This installer requires Windows.' }
$forkyardRoot = Split-Path $PSScriptRoot -Parent
$forkyardProfile = if ($DebugBuild) { 'debug' } else { 'release' }
$forkyardDestination = [IO.Path]::GetFullPath($Destination)
$forkyardExecutable = Join-Path $forkyardDestination 'forkyard.exe'
# Never stop Forkyard or overwrite a binary that is hosting agents.
$forkyardRunning = Get-Process -Name forkyard -ErrorAction SilentlyContinue | Where-Object {
    $_.Path -and [StringComparer]::OrdinalIgnoreCase.Equals($_.Path, $forkyardExecutable)
}
if ($forkyardRunning) { throw 'Quit this Forkyard installation after its sessions finish, then run the installer again.' }
if (-not $NoBuild) {
    Push-Location $forkyardRoot
    try {
        $forkyardBuildArgs = @('build', '--locked', '-p', 'forkyard-desktop', '--bin', 'forkyard', '--target-dir', (Join-Path $forkyardRoot 'target'))
        if (-not $DebugBuild) { $forkyardBuildArgs += '--release' }
        & cargo @forkyardBuildArgs
        if ($LASTEXITCODE -ne 0) { throw 'Forkyard build failed.' }
    } finally { Pop-Location }
}
$forkyardBinary = Join-Path $forkyardRoot "target\$forkyardProfile\forkyard.exe"
if (-not (Test-Path -LiteralPath $forkyardBinary -PathType Leaf)) { throw 'Build Forkyard before using -NoBuild.' }
New-Item -ItemType Directory -Path $forkyardDestination -Force | Out-Null
Copy-Item -LiteralPath $forkyardBinary -Destination $forkyardExecutable -Force
$forkyardPrograms = [Environment]::GetFolderPath('Programs')
$forkyardShortcut = (New-Object -ComObject WScript.Shell).CreateShortcut((Join-Path $forkyardPrograms 'Forkyard.lnk'))
$forkyardShortcut.TargetPath = $forkyardExecutable
$forkyardShortcut.WorkingDirectory = $forkyardDestination
$forkyardShortcut.Description = 'Forkyard coding sessions'
$forkyardShortcut.Save()
Write-Host "Installed $forkyardExecutable"
Write-Host 'Open Forkyard from the Start menu. Session data stays in %LOCALAPPDATA%\Forkyard.'
if ($Launch) { Start-Process -FilePath $forkyardExecutable }
