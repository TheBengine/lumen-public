# Puts the film engine (libmpv, LGPL build) where development builds and the tests look for it.
# Run from the repo root: powershell -File scripts/fetch-mpv.ps1. The installed Lumen fetches it itself (addons.rs).
# Without it Lumen still builds; films then play in the webview.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$url = 'https://github.com/TheBengine/lumen-public/releases/download/film-engine-1/mpv-dev-lgpl-x86_64-20261226-git-b7b815eabe.7z'
$archiveSha = '9919897592937602b174658177b70ed88b73a6a713ea44fcf805cb611222b18c'
$dllSha = 'abcd1fdba5c1e58f076c9740a3fb1f907344215a6db7583ad45342253ca298ee'

$dir = Join-Path $PSScriptRoot '..\src-tauri\vendor\mpv'
$dll = Join-Path $dir 'libmpv-2.dll'
if ((Test-Path $dll) -and (Get-FileHash $dll).Hash -eq $dllSha) { Write-Host 'libmpv-2.dll is already in place'; exit }

$work = Join-Path ([IO.Path]::GetTempPath()) ('lumen-mpv-' + [Guid]::NewGuid())
New-Item -ItemType Directory $work | Out-Null
try {
  $archive = Join-Path $work 'mpv.7z'
  Invoke-WebRequest $url -OutFile $archive -UseBasicParsing
  if ((Get-FileHash $archive).Hash -ne $archiveSha) { throw 'The downloaded archive is not the expected one' }
  # Windows' own tar reads 7z.
  & "$env:SystemRoot\System32\tar.exe" -xf $archive -C $work libmpv-2.dll
  if ($LASTEXITCODE -ne 0) { throw "tar failed ($LASTEXITCODE)" }
  $new = Join-Path $work 'libmpv-2.dll'
  if ((Get-FileHash $new).Hash -ne $dllSha) { throw 'libmpv-2.dll is not the expected one' }
  New-Item -ItemType Directory -Force $dir | Out-Null
  Copy-Item $new $dll -Force
  Write-Host "Wrote $dll"
} finally {
  Remove-Item -Recurse -Force $work
}
