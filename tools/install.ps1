<#
.SYNOPSIS
  Builds ox-office in release mode, installs it for the current user and adds a desktop shortcut.

.DESCRIPTION
  Installs to %LOCALAPPDATA%\Programs\ox-office (no admin rights needed) so rebuilding the repo
  never breaks the shortcut. Re-run after pulling changes to update. Doesn't touch file
  associations: .docx files keep opening in whatever app they open in now. You can drag a .docx
  onto the shortcut or use File > Open.

.EXAMPLE
  pwsh tools/install.ps1
#>
param([switch]$NoBuild)
$ErrorActionPreference = 'Stop'
$repo = Resolve-Path "$PSScriptRoot\.."

if (-not $NoBuild) {
    Push-Location $repo
    try {
        cargo build --release -p ox-native
        if ($LASTEXITCODE -ne 0) { throw "build failed" }
    } finally { Pop-Location }
}

$dest = Join-Path $env:LOCALAPPDATA 'Programs\ox-office'
New-Item -ItemType Directory -Force $dest | Out-Null
$exe = Join-Path $dest 'ox-office.exe'
if (Get-Process ox-office -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe }) {
    throw "ox-office is running from $dest; close it and run this again."
}
Copy-Item (Join-Path $repo 'target\release\ox-office.exe') $exe -Force

$desktop = [Environment]::GetFolderPath('Desktop')
$lnk = Join-Path $desktop 'ox-office.lnk'
$shell = New-Object -ComObject WScript.Shell
$s = $shell.CreateShortcut($lnk)
$s.TargetPath = $exe
$s.WorkingDirectory = [Environment]::GetFolderPath('MyDocuments')
$s.IconLocation = "$exe,0"
$s.Description = 'ox-office: fast .docx editor'
$s.Save()

Write-Host "Installed $exe ($([math]::Round((Get-Item $exe).Length / 1MB, 1)) MB)"
Write-Host "Shortcut:  $lnk"
