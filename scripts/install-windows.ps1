# Build and install for the current Windows user; no administrator access needed.
[CmdletBinding()]
param(
    [switch]$DebugBuild,
    [switch]$NoBuild,
    [switch]$Launch,
    [string]$Destination = (Join-Path $env:LOCALAPPDATA 'Programs\Agency')
)
$ErrorActionPreference = 'Stop'
if ($env:OS -ne 'Windows_NT') { throw 'This installer requires Windows.' }
$agencyRoot = Split-Path $PSScriptRoot -Parent
$agencyProfile = if ($DebugBuild) { 'debug' } else { 'release' }
$agencyDestination = [IO.Path]::GetFullPath($Destination)
$agencyExecutable = Join-Path $agencyDestination 'agency.exe'
# Never stop Agency or overwrite a binary that is hosting agents.
$agencyRunning = Get-Process -Name agency -ErrorAction SilentlyContinue | Where-Object {
    $_.Path -and [StringComparer]::OrdinalIgnoreCase.Equals($_.Path, $agencyExecutable)
}
if ($agencyRunning) { throw 'Quit this Agency installation after its sessions finish, then run the installer again.' }
if (-not $NoBuild) {
    Push-Location $agencyRoot
    try {
        $agencyBuildArgs = @('build', '--locked', '-p', 'agency-desktop', '--bin', 'agency', '--target-dir', (Join-Path $agencyRoot 'target'))
        if (-not $DebugBuild) { $agencyBuildArgs += '--release' }
        & cargo @agencyBuildArgs
        if ($LASTEXITCODE -ne 0) { throw 'Agency build failed.' }
    } finally { Pop-Location }
}
$agencyBinary = Join-Path $agencyRoot "target\$agencyProfile\agency.exe"
if (-not (Test-Path -LiteralPath $agencyBinary -PathType Leaf)) { throw 'Build Agency before using -NoBuild.' }
New-Item -ItemType Directory -Path $agencyDestination -Force | Out-Null
Copy-Item -LiteralPath $agencyBinary -Destination $agencyExecutable -Force
$agencyPrograms = [Environment]::GetFolderPath('Programs')
$agencyShortcut = (New-Object -ComObject WScript.Shell).CreateShortcut((Join-Path $agencyPrograms 'Agency.lnk'))
$agencyShortcut.TargetPath = $agencyExecutable
$agencyShortcut.WorkingDirectory = $agencyDestination
$agencyShortcut.Description = 'Agency coding sessions'
$agencyShortcut.Save()
Write-Host "Installed $agencyExecutable"
Write-Host 'Open Agency from the Start menu. Session data stays in %LOCALAPPDATA%\Agency.'
if ($Launch) { Start-Process -FilePath $agencyExecutable }
