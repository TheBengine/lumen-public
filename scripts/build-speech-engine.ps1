# Builds the engine of the "Subtitles from speech" add-on: whisper.cpp 1.9.6 with Vulkan, as one
# whisper-cli.exe without other files. Only needed for a new engine; Lumen fetches the finished one
# (src-tauri/src/addons.rs, SPEECH). whisper.cpp has no ready Windows build with Vulkan.
#
#   scripts\build-speech-engine.ps1 -Source <unpacked whisper.cpp-1.9.6> -VulkanSdk <folder> -Out <folder>
#
# Needs Visual Studio 2022 (C++), CMake, Ninja and the Vulkan SDK. Afterwards: upload the zip as a
# release, and write its address, sizes and SHA-256 into addons.rs.
param(
  [Parameter(Mandatory)] [string] $Source,
  [Parameter(Mandatory)] [string] $VulkanSdk,
  [Parameter(Mandatory)] [string] $Out
)
$ErrorActionPreference = 'Stop'
$Source = (Resolve-Path $Source).Path
$VulkanSdk = (Resolve-Path $VulkanSdk).Path
$Out = (New-Item -ItemType Directory -Force $Out).FullName

# The speech finder computes 31 tiny graphs a second of sound. With four threads each one starts
# and ends its threads: 92 s for 5 minutes of sound on a busy computer, 1.4 s with one.
$file = Join-Path $Source 'src\whisper.cpp'
$four = '/*.n_thread                = */ 4,'
$one = '/*.n_thread                = */ 1,'
$text = [IO.File]::ReadAllText($file)
if ($text.Contains($four)) { [IO.File]::WriteAllText($file, $text.Replace($four, $one)) }
elseif (-not $text.Contains($one)) { throw 'This whisper.cpp is not the expected version' }

$vs = & "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe" -latest -products '*' -property installationPath
$bat = Join-Path $Out 'build.bat'
@"
@echo off
call "$vs\VC\Auxiliary\Build\vcvars64.bat" || exit /b 1
set VULKAN_SDK=$VulkanSdk
set PATH=$VulkanSdk\Bin;%PATH%
cmake -S "$Source" -B "$Out\build" -G Ninja -DCMAKE_BUILD_TYPE=Release -DBUILD_SHARED_LIBS=OFF -DGGML_VULKAN=ON -DGGML_NATIVE=OFF -DGGML_AVX2=ON -DGGML_FMA=ON -DGGML_F16C=ON -DGGML_OPENMP=OFF -DWHISPER_BUILD_TESTS=OFF -DWHISPER_BUILD_SERVER=OFF -DCMAKE_POLICY_DEFAULT_CMP0091=NEW -DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded || exit /b 1
cmake --build "$Out\build" --target whisper-cli || exit /b 1
"@ | Set-Content -Encoding ascii $bat
cmd /c "`"$bat`""
if ($LASTEXITCODE -ne 0) { throw "The build failed ($LASTEXITCODE)" }

Copy-Item "$Out\build\bin\whisper-cli.exe" $Out -Force
Copy-Item "$Source\LICENSE" "$Out\LICENSE-whisper.cpp.txt" -Force
& "$env:SystemRoot\System32\tar.exe" -a -cf "$Out\speech-engine.zip" -C $Out whisper-cli.exe LICENSE-whisper.cpp.txt
if ($LASTEXITCODE -ne 0) { throw "tar failed ($LASTEXITCODE)" }
foreach ($f in 'speech-engine.zip', 'whisper-cli.exe') {
  $i = Get-Item (Join-Path $Out $f)
  "$f  $($i.Length)  $((Get-FileHash $i.FullName).Hash.ToLower())"
}
