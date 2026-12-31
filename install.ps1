# pixsqueeze installer for Windows (PowerShell)
$ErrorActionPreference="Stop"; $Repo="Aarush1137/pixsqueeze"; $Bin="pixsqueeze"
$Dest=Join-Path $env:LOCALAPPDATA "Programs\$Bin"; New-Item -ItemType Directory -Force $Dest | Out-Null
try { $Url="https://github.com/$Repo/releases/latest/download/$Bin-x86_64-pc-windows-msvc.zip"
 Invoke-WebRequest $Url -OutFile "$env:TEMP\$Bin.zip"; Expand-Archive "$env:TEMP\$Bin.zip" $Dest -Force; Write-Host "Installed to $Dest" }
catch { Write-Host "No release binary yet, using cargo"; cargo install --git "https://github.com/$Repo" --locked }
