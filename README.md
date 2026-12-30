# Lumen

A fast, calm viewer and editor for pictures, video and sound on Windows.

- **Browse** folders as a thumbnail grid, in tabs or two folders side by side. Each folder remembers its own sorting, and can be split by day or month. Folders are found by name in the search and can be marked together with files. Saved thumbnails and video previews are encrypted for your Windows account.
- **View** JPEG, PNG, WEBP, GIF, BMP, AVIF, HEIC and JPEG XL pictures, and play video and audio. Every picture opens with all of it on screen. Holding an arrow key flips through large photos without waiting: each one shows at a lower resolution first and sharpens where you stop.
- **Continue watching** films you left partway, from the start screen. Subtitles (SRT, VTT, ASS and SSA) are found next to the film or in its `Subs` folder, and the sound language you picked last is remembered.
- **Films** play with an optional engine, [mpv](https://mpv.io): 10- and 12-bit video, HDR10, Dolby Vision, picture subtitles, chapters, repeat between two points and speeds up to 8x. Without it a simpler player is used.
- **Music** goes from song to song without a pause, at an even loudness if you want, with an equalizer.
- **Small player** that floats above other windows, and "Skip intro" for series.
- **On a TV:** send a film to a Chromecast or a smart TV on your network. This has so far been tested only with simulated TVs.
- **Text in pictures** can be marked and copied, and **photos with a position** can be shown on a map.
- **Subtitles from speech**, an optional add-on, writes what is said in a film. It runs on your own computer.
- **Edit** pictures: crop, straighten, rotate, light and colour, for one picture or many. The original is not overwritten unless you ask for it. JPEGs can be cropped and rotated without re-encoding.
- **Edit** video and sound: trim, cut and save a copy.
- **Organise** with ratings, tags, batch rename, copy and move, and find duplicates. Many small files are copied several at a time between solid-state disks and network drives.
- **Cloud folders** such as OneDrive: browsing does not download files that are only online. They are downloaded when you open them.

The design and the reasons behind it are in [PRODUCT.md](PRODUCT.md) and [DESIGN.md](DESIGN.md).

## What you need

- Windows with WebView2, which Windows 11 includes.
- [FFmpeg](https://ffmpeg.org) for some video formats and for editing video. Lumen does not include it. It looks for `ffmpeg.exe` and `ffprobe.exe` next to `lumen.exe`, on `PATH` and in winget's links folder.
- The film engine (30 MB) and subtitles from speech (589 MB) are add-ons. Lumen downloads them when you choose them in Settings, and can remove them again.
- The HEIF Image Extensions from the Microsoft Store for HEIC pictures.

## Build

Install [Node.js](https://nodejs.org), [Rust](https://rustup.rs) with the MSVC toolchain, Visual Studio 2022 or its Build Tools with the C++ workload, and [CMake](https://cmake.org). Then run:

```powershell
npm ci
npm run tauri build
```

The first build takes a while, because it also builds the picture libraries. For development, use `npm run tauri dev`.

To play films with mpv in a development build, run `powershell -File scripts/fetch-mpv.ps1` first.

## Test

```powershell
npm run test:all
```

This checks the types and runs the web and Rust tests. Run `npm test` or `npm run test:rust` for one part.

## Start from the command line

```powershell
lumen.exe "D:\Film\holiday.mp4" --start=90.5
```

This opens the file at 90.5 seconds. A folder can be opened the same way, without `--start`.

## Licence

Lumen is under the [MIT licence](LICENSE). It is built with software by others, listed with their licences in [THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt). Run `npm run licenses` to write that list again after a dependency changes.
