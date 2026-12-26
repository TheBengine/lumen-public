# Lumen

A fast, calm viewer and editor for pictures, video and sound on Windows.

- **Browse** folders as a thumbnail grid, in tabs or two folders side by side.
- **View** JPEG, PNG, WEBP, GIF, BMP, AVIF, HEIC and JPEG XL pictures, and play video and audio. Every picture opens with all of it on screen. Holding an arrow key flips through large photos without waiting: each one shows at a lower resolution first and sharpens where you stop.
- **Continue watching** films you left partway, from the start screen. Subtitles (SRT, VTT, ASS and SSA) are found next to the film or in its `Subs` folder, and the sound language you picked last is remembered.
- **Edit** pictures: crop, straighten, rotate, light and colour, for one picture or many. The original is not overwritten unless you ask for it. JPEGs can be cropped and rotated without re-encoding.
- **Edit** video and sound: trim, cut and save a copy.
- **Organise** with ratings, tags, batch rename, copy and move, and find duplicates. Many small files are copied several at a time between solid-state disks and network drives.
- **Cloud folders** such as OneDrive: browsing does not download files that are only online. They are downloaded when you open them.

The design and the reasons behind it are in [PRODUCT.md](PRODUCT.md) and [DESIGN.md](DESIGN.md).

## What you need

- Windows with WebView2, which Windows 11 includes.
- [FFmpeg](https://ffmpeg.org) for some video formats and for editing video. Lumen does not include it. It looks for `ffmpeg.exe` and `ffprobe.exe` next to `lumen.exe`, on `PATH` and in winget's links folder.
- The HEIF Image Extensions from the Microsoft Store for HEIC pictures.

## Build

Install [Node.js](https://nodejs.org), [Rust](https://rustup.rs) with the MSVC toolchain, Visual Studio 2022 or its Build Tools with the C++ workload, and [CMake](https://cmake.org). Then run:

```powershell
npm ci
npm run tauri build
```

The first build takes a while, because it also builds the picture libraries. For development, use `npm run tauri dev`.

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
