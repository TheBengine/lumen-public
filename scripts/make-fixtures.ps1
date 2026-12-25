# Generates binary test fixtures that cannot be produced in-test. Requires ffmpeg on PATH.
# Run from the repo root: powershell -File scripts/make-fixtures.ps1
$ErrorActionPreference = 'Stop'
$dir = Join-Path $PSScriptRoot '..\src-tauri\tests\fixtures'
New-Item -ItemType Directory -Force $dir | Out-Null
$out = Join-Path $dir 'sample.avif'
# 640x480 test pattern, single still AV1 frame in an AVIF container (small: low quality, fast preset).
ffmpeg -y -loglevel error -f lavfi -i "testsrc=size=640x480:rate=1" -frames:v 1 `
  -c:v libaom-av1 -still-picture 1 -crf 40 -cpu-used 8 $out
if ($LASTEXITCODE -ne 0) { throw "ffmpeg failed ($LASTEXITCODE)" }
Write-Host "Wrote $out ($((Get-Item $out).Length) bytes)"
