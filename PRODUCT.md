# Lumen — Product Decisions

Fast Windows desktop media viewer with image editing and batch tools.

- Platform: Windows desktop only, Tauri 2 (Rust core + React UI in WebView2). No browser version.
- Priority: efficiency (speed, memory, app size) while staying easy to write.
- Media: images (incl. JXL, HEIC), video and audio.
- Typical folder size: hundreds of files; must stay smooth at ~2,000.
- Layout: thumbnail grid + fullscreen viewer. A single click on a tile opens it (file → fullscreen,
  folder → enter); arrow keys move the selection, `Enter` opens.
- Ratings and tags: stored in the app database, not in files.
- Look: calm, dark, media-first.

## Roadmap

1. Core viewer
2. Image editing (rotate/flip, crop, lossless JPEG rotation, keep metadata, no overwrites,
   JXL export, crop applied to many, undo/redo, save & resume)
3. Library tools (file actions, ratings & tags, batch rename)
4. Video/audio extras (waveform, frame grab, video rotate/trim via ffmpeg)
5. Batch tools (resize & convert, duplicate finder)

## Image editing (piece 2) decisions

- Reliability and speed pass (December 2026):
  - The grid thumbnail shown while the preview loads never counts as the picture's detail, so it
    no longer fetches the full-size picture for every image stepped past. A preview (and a
    sharper one) that was left before it arrived is aborted.
  - The histogram follows a drag (one request in flight, the latest change waiting; no timer).
  - Save all goes on past a file that cannot be read (deleted, locked): that image fails with its
    own message, the others are saved, and images already known to be unreadable are left out.
  - Saving an image that is being saved right now is not dropped: it starts when the running save
    of that image ends (only if something changed since).
  - The last edit is stored before the window closes (`src/app/closeFlush.ts`), and a recipe that
    could not be stored is tried again with the next change.
  - An image whose preview or size could not be read has "Try again" instead of staying unsavable
    until the editor is reopened.
  - A tab switch keeps the editor's place: the image, the undo histories and the Format and
    Quality choice (`src/editor/editorMemory.ts`, per list of marked images).
- Output goes to a subfolder next to the source, default `Redigeret` (setting
  `edit.output_subfolder`). The source is never modified or overwritten; a name clash becomes
  `name (2).ext`, `name (3).ext`, ... Saving an image again replaces Lumen's own earlier copy
  (same subfolder and format, and still exactly as Lumen wrote it: size and modified time match);
  that copy goes to the Recycle Bin. A copy changed elsewhere is kept and a new one is numbered.
  The copy belongs to the source it was saved from (its size and modified time are stored too):
  it follows the source through a rename or move, and a different file that later takes the
  source's name (a camera reusing `IMG_0001`) never inherits it.
  The copy is remembered apart from the recipe (table `edit_copies`), so this also holds for
  saves without edits (convert, resize, metadata) and after a reset.
- Format follows the source. HEIC and AVIF are saved as JPEG, non-animated GIF as PNG; animated
  GIFs are not editable.
- Quality defaults: JPEG 92, WEBP 90, JXL 91 (distance 1.0). The user can override quality
  within 50-100.
- Lossless rule: a JPEG that is only cropped (unstraightened), rotated and/or flipped is
  transformed losslessly (no re-encode), but only when quality is not overridden and no Size is
  set. A crop's left and top edges move out to the JPEG's block grid (at most 15 px more
  picture; the save message says how far); right and bottom stay exact. If a rotation is not
  MCU-aligned (not perfect), it is re-encoded at quality 95.
- Metadata is copied to the saved file with Orientation reset to 1, the dimensions updated and
  the EXIF thumbnail dropped. XMP is copied JPEG to JPEG only; an ICC profile is copied only when
  it is an RGB profile. "Metadata" (remembered in `edit.metadata`): Keep all; Remove location
  (the GPS block and maker notes are blanked, an XMP mentioning GPS is left out); Remove all
  (only the colour profile stays; on the lossless JPEG path EXIF, XMP, IPTC and comments go).
  Removing metadata chosen in this editor makes unedited images savable, like a Format or Size.
- Editing is one image at a time (Enter = save and go to the next). Undo/redo keeps 100 steps per
  image.
- Mark mode: the Edit button or key `E` toggles mark mode. In mark mode a click toggles a mark and
  Shift+click marks a range. Outside mark mode, Ctrl+click enters mark mode with that tile marked.
- "Apply to all marked" copies the current image's recipe to the other marked images; each stays
  individually adjustable. Saving runs in parallel on max(1, cores - 1) threads.
- Recipes (the edit instructions, not pixels) are stored in the app database so an edit can be
  resumed later.
- Targets: slider / crop-handle response 60 fps; next image < 150 ms; save one 24 MP JPEG with
  crop + adjustments < 1.5 s; filmstrip with 500 marked images stays smooth. `bench` measures the
  24 MP save.
- Formats are read from the content, not the name (a WebP called .jpg is a WebP); the name only
  decides the output name. Animated WebP, APNG, AVIF sequences and JXL animations are not
  editable, like animated GIFs. A lossless WebP stays lossless unless a quality is chosen; "WEBP
  lossless" is a format choice. JXL saves use all the threads the queue gives the item.
- Replace original with a format change (HEIC, AVIF, GIF): the result takes the new extension,
  the original goes to the Recycle Bin, ratings and tags move to the new file.
- A Format, Size or Metadata chosen in this editor makes unedited images savable (convert /
  resize / strip only). Size and Metadata are remembered, but a remembered value alone applies
  only to images with edits: otherwise Enter (save and next) and Save all would write, or with
  Replace original replace, every image the user only steps through. A quality is sent
  only after the slider moved, so a rotate-only JPEG stays lossless. Unstraightened crops and Fit
  offsets snap to whole pixels (no resampling blur).
- Light: Exposure (±2 stops, linear light), Brightness, Contrast, Highlights, Shadows, Whites,
  Blacks, Vignette (±1.5 stops at the corners of the saved frame: the crop, or the Fit box with
  its borders). Color: Temperature, Tint, Vibrance, Saturation. One formula in Rust (saves) and GLSL
  (preview), pinned by shared vectors. Temperature and tint are channel gains in linear light, so
  black stays black; older recipes keep the field name `warmth` and now render with the gain.
- Curve: an RGB curve and one each for red, green and blue (up to 16 points, monotone cubic so
  it never overshoots; the ends move only up and down), applied after the sliders and before the
  vignette, in GLSL for the preview and Rust for the save. Presets and "light and color" carry it.
- Auto (`A`, or the Auto button) sets light and white balance from a 512 px proxy in Rust; it
  leaves a normal picture's exposure alone. `Shift+A` sets white balance only. One undo step.
- Before/after: hold `\` for the whole picture before its light and color edits; `Y` splits the
  stage with a draggable divider. Geometry stays as edited on both sides. Letting go of the
  physical key ends it, also when AltGr (which `\` needs on many layouts) was let go first.
- Histogram (brightness) at the top of the panel, from the same Rust render on the proxy, with
  the share of clipped pixels; `J` marks clipped highlights (--danger) and shadows (--accent) on
  the picture. Fit borders are not counted.
- Copy and paste edits: `Ctrl+C` copies, `Ctrl+V` pastes light and color, `Ctrl+Shift+V` pastes
  everything (crop mapped to the image's size). The copy lasts until Lumen closes. "Apply to all
  marked" asks what: light and color, crop and rotation, or everything.
- Crop: draw a new frame by dragging on the picture outside it; `X` swaps portrait/landscape; `O`
  cycles the overlay (thirds, grid, golden ratio, diagonals, none; remembered); the output size
  shows while dragging; Alt+arrows resize the focused frame.
- Straighten: a fine grid while the slider or Alt+wheel (0.1° a notch) moves; `L` draws a line
  along a horizon or an upright to level it (Esc leaves the tool). "Auto straighten" (Crop
  header) finds the lean of the picture's lines in Rust (edge angles on the 512 px proxy, up to
  ±15°) and says so when no line stands out instead of guessing.
- Presets (a panel section above Light): built-in Vivid, Warm, Cool, B&W, Matte, plus your own
  ("Save current…", stored in the database table `edit_presets`). A preset holds light and color
  only, never crop or rotation. Hover or focus shows it on the picture without changing anything;
  a click applies it as one undo step. Your own presets have a remove button (x) next to them;
  it, or Delete/Backspace on the focused chip, asks "Delete preset name?" first (Cancel is
  focused; Escape cancels), since a deleted preset cannot be brought back.
- The editor preview is colour-managed: a picture with another RGB profile (Display P3, Adobe
  RGB) is converted to sRGB in Rust (moxcms) before it is shown (`cm=1` on the editor's preview
  URL; the viewer's previews are not converted). The histogram proxy is converted the same way,
  so the histogram, the clipping warning (J) and Auto agree with the preview. The profile is read
  from the file's header only (JPEG segments before the scan, PNG/WebP header, WIC for HEIC/AVIF).
  Saved files are not converted (own pixels, profile embedded); light and color work on the
  file's own values, so on wide-gamut pictures non-linear edits (saturation, vibrance, curves)
  look close in the preview, not exact.
- Zoom: `Z` toggles fit and 100 % (one image pixel per screen pixel), Ctrl +/−/0 and Ctrl+wheel
  (at the pointer) up to 800 %; Space-drag or middle-drag pans (left-drag too on a Fit picture).
  Past the 2560 px preview's detail a full-size preview (up to 8192 px) loads once; the preview
  cache keeps at most 160 MB. Each image opens fitted.

## Files & tags (piece 3) decisions

- Ratings (0–5 stars), reject and tags live in the app database, never in the files. Keys: `1`–`5`
  set stars, `0` clears, `X` toggles reject, `T` opens tags; they act on the target set (marked
  visible files in mark mode, otherwise the selected tile, in fullscreen the shown file). Mark
  mode marks any media file and folders (2026-12-29); moves, copies, the clipboard, F2 and Delete
  act on both, ratings and tags on the files alone, the editor only on the images.
- Metadata follows files: Lumen's own moves and renames update the database, and files renamed or
  moved in Explorer on the same drive are relinked by their Windows file ID, but only when size
  and modified time also match (guards against FAT/exFAT ID reuse). Rows of deleted files are kept
  30 days, so a file restored from the Recycle Bin keeps its stars and tags.
- Library search (`Ctrl+Shift+F`) covers files that have a rating, reject, tag or edit; Lumen does
  not index every file it shows. Hits open as a search view in the normal grid.
- Library search also finds folders by name (every word, in the folder's own name), unless it asks
  for stars, rejected or unrated. There is no folder index: `folder_search.rs` takes the folders
  Lumen knows (recent, pinned, those of known files) and looks below the open folder, the pinned
  and recent ones and Windows' own for at most 1 s, nearest first, and the grid says when it did
  not get through them all. Network folders are looked through only when one is open. Back from a
  folder found this way returns to the search, which runs again and is shown as it was left.
- Move/copy: `M` / `C` menus with the 8 most recent targets, drag and drop onto folder tiles and
  breadcrumb segments (Ctrl copies), drops from Explorer (copy, Shift moves), `Ctrl+X/C/V` through
  the Windows clipboard, and quick folders on `Shift+1`–`9`.
- Nothing is overwritten without an explicit Replace, which sends the existing file to the
  Recycle Bin first. Cross-drive transfers copy to a hidden temp file, flush and rename. A move
  from a drive with no Recycle Bin (SD card, USB, network) deletes the source permanently only
  after the copy is published and its size verified.
- Rename: `F2` on a tile, or a template (`{name} {nr:3} {date} {time} {camera} {size} {folder}`)
  for many files with a live preview; applied in two phases so swaps never collide, rolled back
  on failure.
- `Delete` moves files to the Recycle Bin after a confirmation; on drives without a bin it asks
  for permanent deletion. Recycling never silently deletes permanently (files the shell would
  delete for good, e.g. too large or path too long, are refused and stay).
- `Ctrl+Z` / `Ctrl+Y` undo and redo the last 50 file batches (move, copy, rename, quick folder,
  Recycle Bin, new folder); undoing a copy sends the copies to the Recycle Bin (200 per shell
  operation, as Delete). The journal is kept across restarts (`file-journal` folder: a small
  index plus one file per batch, written once, read when undone; 30 days) and shown in ⋯ → File
  history…. A Ctrl+Z that can undo nothing (a permanent delete) says "Not undone: …" and why.
- Targets: rating key → tile < 50 ms; open-folder listing still < 100 ms; 100 same-drive moves or
  renames < 1 s; library search over 50 000 known files < 200 ms. `bench` measures the last three.

## Viewer, screenshots and save mode decisions

- An opened image always fills the window (small images are enlarged); a click on the
  background around it returns to the grid.
- Video keys (PotPlayer-like where they do not clash with file keys): `D`/`F` one frame
  back/forward (pauses), `Shift+←/→` 5 s, `Ctrl+←/→` 30 s, `↑/↓` volume, `-`/`+` speed,
  `Z` normal speed, `Home` start, `PageUp/PageDown` previous/next file. `←/→` stay
  previous/next file; `X`, `C`, `M` stay reject, copy, move.
- `Ctrl+E` saves a PNG screenshot to the `Screenshots` subfolder next to the file:
  a video's current frame (`<name> <hh-mm-ss.mmm>.png`) or the visible part of an image.
  Never overwrites (next free ` (n)` name).
- Saving edits has two modes, remembered (`edit.replace_original`): "Copy in subfolder"
  (default; one subfolder name for every image of a folder) or "Replace original".
  Replace keeps the format, writes the new file in full first, sends the original to the
  Recycle Bin, then takes its name; refused on drives without a Recycle Bin. The stored
  recipe is cleared afterwards (the file now is the edited image).

## Fullscreen, video conversion and thumbnail speed decisions

- Real fullscreen (no window frame or taskbar) in the viewer: `Enter`, `F11`, the overlay
  button, or a double-click on a video. `Escape` leaves fullscreen first, then the viewer;
  closing the viewer always leaves fullscreen.
- Videos the webview cannot play (AVI, WMV, MKV with unsupported codecs) are converted once to
  H.264/AAC MP4 with Windows Media Foundation (no bundled codecs) and played from
  `%LOCALAPPDATA%\Lumen\video` (8 GB cap, least recently watched pruned at start). MKV is tried
  as it is first. The original is only read. Moving on cancels a running conversion.
  Hardware transforms are off: they hang or crash without a Direct3D device manager.
- JPEG thumbnails decode with libjpeg-turbo (DCT-scaled); the pure-Rust decoder remains the
  fallback (CMYK, files turbo refuses). 500 mixed files cold: about 1.5 s (was about 2.1 s).
  Since December 2026 Windows' own build of it goes first (see "Flipping and previews").

## Private mode decision

- "Private" chip in the top bar (and `Ctrl+Shift+P` anywhere) turns on Windows capture
  protection for the window: screenshots, screen recording and screen sharing show it black.
  Remembered (`window.private`) and restored at start before anything is shown. It does not
  hide the physical screen, and Lumen's own `Ctrl+E` screenshots still work.

## Round of small viewer and file decisions

- Transparent images show on a mid-grey checkerboard (thumbnails and viewer), so dark artwork
  on a transparent background is visible. Thumbnail cache keys carry a render version.
- The volume is remembered (webview local storage, per computer). A video loops; audio stops.
- Mouse side buttons and `Alt+←/→` go back and forward through folders; in the viewer, Back
  returns to the grid. Forward history is cleared by any other navigation.
- "Copy path" is the first item of the right-click menu; `Ctrl+Shift+C` does the same.
- Dragging tiles past the window edge continues as a Windows drag into other programs
  (copy or move, as the target decides). Drops on Lumen itself are ignored while it runs.
- Private mode is an icon button in the top bar (`Ctrl+Shift+P`).

## Thumbnail robustness decisions

- The file's content decides its format, not its extension (a WebP or AVIF named .png or
  .jpeg still gets a thumbnail).
- Images up to 250 MP decode (the image library's own 512 MB cap is lifted); images above
  60 MP decode one at a time so a folder of large plots cannot exhaust memory.

## Drag and drop decision (replaces the pointer-based tile drag)

- A tile drag is a real Windows drag from the first 6 px, as in Explorer: it can be dropped on
  other programs, the desktop, the taskbar and other windows. A drop on one of Lumen's own
  folder tiles, breadcrumb segments, sidebar rows, tabs or panes follows Explorer's rules since
  round 3 (tabs): the same drive moves, another drive copies, Ctrl copies, Shift moves. A drop of Lumen's own
  files anywhere else in Lumen does nothing.
- A press with Ctrl already held never starts a file drag: it is a mark (click) or a rubber band
  (drag), see "Selecting with Ctrl + drag". To copy by dragging, press first, then hold Ctrl
  before dropping (Windows reads the key during the drag).

## Video editing decisions

- Reliability and speed pass (December 2026):
  - A re-encoded HDR video and a GIF of one are tone-mapped to SDR like Save frame and the
    previews (the frames are then always worked on as pixels; the tone map runs on the frame
    worker on all its threads).
  - A GIF of parts that lie far apart seeks over the gap, as the MP4 export does.
  - The timeline strip's ffmpeg fallback takes key frames (one accurate seek per tile before).
  - Media Foundation errors show their code; many have no text of their own.
  - Every ffmpeg Lumen starts is in a kill-on-close job: none outlives Lumen.
  - The waveform's sound analysis stops when the editor is left; the edit panel is memoised so a
    played frame does not re-render it.
  - Several parts are cut without re-encoding ("Lossless"): each part starts at the key frame at
    or before it and is copied after the one before, with picture and sound continuous at the
    joins (the sound may miss up to one AAC frame there). A cut-out piece with no key frame in it
    cannot be copied; the edit is then re-encoded and the save message says so.
  - A lossless save keeps every sound track that can be copied (AAC), in the file's order. A
    re-encode keeps every track too (since 2026-12-10): each is copied or encoded as AAC like
    the first, with the same speed, pitch choice, volume and fades; a size limit counts them all.
  - Re-encodes are H.264 High profile with CABAC and without B-frames (Windows' own default is
    Constrained Baseline). Measured on 4K at 30 Mbit/s: better picture at the same size (SSIM
    20.0 dB to 21.0 dB), 3.7 s to 4.4 s for 20 s of video. B-frames gave more still, but Windows'
    MP4 writer then shows the picture one frame late against the sound.
  - The graphics card's encoder is not used. Tried (Direct3D device manager, hardware transforms
    on the sink writer) on an AMD Radeon RX 9070 XT: the export hung with memory growing and no
    output, on both the copy and the pixel path, while the processor encodes 20 s of 4K in about
    4 s. Not worth a save that can hang.
  - An edit that asks nothing of the picture (only an end trim, a turn of 90°, sound off, volume
    or fades) copies the picture as it is, also without the Lossless choice, as long as the saved
    video starts at the first frame; only the sound is encoded again when it changes. A later
    start is copied only with Lossless, because a copy starts on a key frame. Measured: 40 s with
    a volume change and fades saves in under half a second, the picture identical to the source.
    A file whose picture can't be copied (MKV, other codecs) is re-encoded as before.
  - Lossless no longer needs AAC sound: sound that is not AAC, or whose volume changes, is
    encoded as AAC next to the copied picture. Every AAC track gets the same volume and fades.
  - A lossless end mark keeps the same frames as a re-encode (the end of the frame before the
    mark, with a quarter frame of slack for rounded time stamps).
  - A lossless cut starts on the exact frame (2026-12-10), without re-encoding anything: the
    picture is still copied from the key frame before the start, and the saved MP4's edit lists
    (`mp4_edits.rs`, one edit per track) say that it is shown from the start mark to the end
    mark. WebView2 and FFmpeg follow that exactly (checked frame by frame, also with a list of
    two edits); Windows' own reader ignores it and starts at the key frame, so the editor's note
    says that the hidden piece stays in the file. Only the first part gets this: a later part
    still shows from its key frame, because Lumen writes a single edit (Windows' reader, which
    Lumen cuts with, could not be lined up with a list of several). The same edit removes the
    empty first instant (the key frame's reorder delay) that copied videos used to start with.
    Rejected: re-encoding the frames up to the next key frame and copying the rest; the encoded
    piece and the copied one need different stream headers in one track, which players handle
    unevenly.
  - An MP4 that is shown from later than its first frame (a clip cut that way by Lumen, FFmpeg
    or a phone) is edited on the preview's timeline: `Timeline::t0` is the edit list's start
    when the video track has a single plain edit. Before, key frames, cuts and saved frames
    were off by the hidden piece for such files.
  - The playhead's time is not React state (`Playhead`): while playing, only the trim bar, the
    waveform and the time label draw again with every frame, not the whole editor.
- `E` (or the Edit button) in the viewer on a video opens the video editor: one video at a time.
- Edits: kept parts (Start here `I`, End here `O`, Split `S`, Cut out `Delete`, Keep only this
  part `Shift+Delete`; the parts are joined on save), the same recipe as images on every frame
  (crop, rotate, flip, straighten, borders, light & colour), remove sound, sound volume ±24 dB and
  half-cosine fades in/out (0–10 s; heard quieter in the preview, never louder), speed 0.25x–4x.
  At another speed the sound keeps its natural pitch by default (WSOLA time-stretch in Rust,
  40 ms windows); Pitch → Follows the speed plays it faster/slower like a tape. The preview's
  pitch does the same. Undo/redo (`Ctrl+Z`/`Ctrl+Y`, 100 steps)
  covers parts, recipe, sound and speed; Reset is one undo step.
- Marks sit on frame edges (frame rate from the file, read in Rust): the frame shown at a mark is
  kept. Handles on the timeline drag (showing the frame under them) or step one frame with the
  arrows; times can be typed (`1:05.250`, seconds, or `#120` for a frame number).
- Keyboard transport: `J`/`K`/`L` (L again plays the preview at 2x, 4x), `D`/`F` frame,
  `Shift+D`/`Shift+F` key frame, arrows 1 s (Shift 5 s, Ctrl 30 s), `Shift+I`/`Shift+O` go to the
  marks, `Ctrl+S` save, `Ctrl+E` saves the frame shown (full size, edit applied) as PNG in the
  Screenshots subfolder. A select gives the keys back once something is chosen.
- Preview: the playing video through the image editor's WebGL view, playing only the kept parts
  and looping; the playhead follows every frame. The timeline shows frames along the video (made
  in Rust, one tile per 64 px); the sound's waveform shows under it, dimmed wherever the timeline
  is (around and between kept parts). Playing moves only the waveform's playhead and played
  colour; its bars are drawn again only when the sound, the size or the parts change.
- Saved as H.264/AAC MP4 with Windows Media Foundation (no bundled codecs). Same save modes
  as images, same setting: a copy in the edit subfolder, or replace the original (written in
  full first, original to the Recycle Bin, then renamed to `<name>.mp4`; ratings follow).
  While writing, the file is a hidden `.<name>.lumen-part.mp4`: only these are left out of the
  grid and swept after an hour. Before the original goes to the Recycle Bin the new file is
  renamed to a visible `<name>.lumen-new.mp4`, so if the final rename fails the edit stays in a
  file the error names, which is shown and never swept (as the image editor's `.lumen-new` files).
- Quality: Lossless (default when the file allows it: H.264/HEVC in MP4/MOV, only cut
  and turned in 90° steps) copies the compressed video from the key frame
  at or before the start (the note says where), picture untouched (HDR too); otherwise
  re-encoded on exact frames.
- Size (Original, 1080p, 720p, 480p: the longer side) and File size limit (10/25/50/100 MB)
  re-encode; the note shows the length and, when it can be told, how big the file will be. A size
  limit only ever lowers the bit rate (the file is never bigger than with no limit), so the note
  says "at most" that size.
- Format: MP4 video, or GIF animation (longer side 320–800 px, 10–30 fps, a palette per frame,
  looping, no sound, at most 30 s; always a new file in the edit subfolder).
- HDR sources are saved as SDR when re-encoded (the note says so). A sound Windows can't convert
  is left out, and the editor says so before and after saving.
- Frames are only decoded to pixels when the picture changes; trim, mute and speed alone
  re-encode without the per-frame work. When they are, the recipe runs on a worker thread while
  the next frames decode (12 s of 1080p30 crop + colour: 2.2 s before, 1.5 s after). Video recipes
  are not stored between sessions.
- One video or sound export at a time (a panic in either frees the claim), with time left shown; Cancel stops it and removes the partial
  file; leaving the editor while it saves stops the export, and the editor is not closed under
  a running save.

## Video fill and seeking decisions

- A video fills the window above the controls (small videos are enlarged). A click on the bars
  around the picture is a background click (back to the grid); a click on the picture plays/pauses.
- Seeks never queue: while one seek runs only the newest target is kept (frame steps, jumps,
  slider, in the viewer and the video editor), so holding a key moves as fast as frames decode.

## Audio decisions

- Lumen lists, plays and edits sound: MP3, AAC/M4A/M4B, ALAC, FLAC, WAV (PCM, float, ADPCM),
  AIFF, Ogg Vorbis, Opus (Ogg/WebM), MKA, WMA, AMR, MP2, CAF. Decoding: Symphonia (pure Rust)
  plus libopus for Opus, Windows Media Foundation for the rest (WMA, AMR), then FFmpeg when it is
  installed (WavPack, APE, TTA, Musepack, TAK, DSD as 176.4 kHz PCM, AC-3, DTS; these are listed
  as sound and get a FLAC copy for listening). Without FFmpeg they say "can't be read without
  FFmpeg".
- Formats the webview can't play (WMA, AIFF, ALAC, AMR, MP2, ADPCM, ...) get a lossless FLAC copy
  at the source's own rate and bit depth in `%LOCALAPPDATA%\Lumen\audio` (4 GB cap).
- Listening view: cover art from Rust (the embedded front cover at the box's real pixel size, else
  the folder's cover/folder/front/albumart picture, else the shell thumbnail), title, "Artist —
  Album (Year)", track and disc, format line (codec, bit depth, rate, channels, bitrate, lossless),
  waveform seek bar drawn as the sound is read. Tags come from lofty (WMA: the Windows property
  store).
- The folder plays as a queue: album by album (album artist + album, in the order the albums first
  appear in the listing), each by disc and track, when every sound has a track number, else the
  listing order; track tags are read once per file version. `U` shuffles (Rust, seeded) starting
  with the sound playing, so Repeat off plays every other sound once. `L` cycles Repeat off /
  folder / this sound (both remembered per computer, buttons in the viewer bar for sounds). While a
  sound plays, the next one's FLAC copy is made when the webview can't play it; when the viewer
  reaches it the player waits for that copy instead of starting over. Videos still loop.
- No pause between sounds in the film engine: the next one is queued in it and follows to the
  sample, also when a sound repeats itself; the engine goes on first and the viewer then shows that
  file. A change of sample rate or channels opens the sound device again. A next sound that is only
  online is not fetched before its turn. In the webview player there is still a short pause.
- Even loudness (P, on by default, sound files only): every song plays at -16 LUFS, never lifted
  past a peak of -1 dBFS or by more than 15 dB. ReplayGain and R128 tags are used when there are
  any, else Lumen measures (the same levels as the waveform). An album played in order shares one
  gain, so its quiet and loud songs keep their distance; shuffled, each song has its own. A sound
  waits up to 0.9 s for its gain, and the files themselves are never changed.
- Equalizer (P, films too, off by default, remembered): one line with six ready-made settings; the
  five bands (80, 250, 1000, 4000 and 10 000 Hz, ±12 dB) show only for "My own". It is kept out of
  the viewer bar on purpose.
- `I` on a sound: every tag (album artist, track/disc, year, genre, composer, comment, pictures),
  encoder, length, size, loudness, sample and true peak, ReplayGain values, lyrics, and a
  spectrogram (Rust: 4096-point FFTs, log frequency from 20 Hz, 800 × 256 levels per file version
  in memory) with "Sound reaches 16.0 kHz of 22.1 kHz", so a lossless file made from an MP3 or an
  upsampled one shows. It is measured after the waveform, never at the same time. With FFmpeg the
  panel also lists each sound track (when there are several), the chapter count and the codec
  profile.
- Tags are edited in that panel (Edit tags): title, artist, album artist, album, track/disc with
  totals, year, genre, composer, comment; only changed fields are written (Rust, lofty, in the
  file's own tag type; an emptied field is removed), with Undo for the last save. WMA tags can't be
  written. The sound's FLAC copy and its waveform move to the new file version (the samples are
  the same), so nothing is read again. While the tags are written the player lets go of the file
  (no request reads it half written), then goes on from the same moment, speed and play state with
  the new version; the folder watcher's later report of that version reloads nothing. A sound
  changed by another program while it plays is loaded again from the same moment. The Rust command takes many files at once (each with its own undo patch); the grid does
  not offer it yet.
- Waveforms and levels are measured once per file version in Rust (512-frame min/max, 100 ms
  loudness blocks) and kept on disk in `%LOCALAPPDATA%\Lumen\waveforms` (512 MB); zoomed views,
  Normalize, silence and peaks of any part come from that without decoding again. Closing the view
  stops the reading unless the editor picks it up within 0.4 s.
- Audio editor (`E` on a sound): trim (`I`/`O`, drag handles, Shift+I/O resets), cut a marked part
  (Shift+drag, Delete; Shift+Delete keeps only it; 10 ms crossfade at each join), Trim silence
  (Shift+T, -50 dBFS, 0.1 s kept), volume ±24 dB, Normalize (EBU R128 to -14 LUFS of the kept
  parts, true peak capped at -1 dBTP; the note and the preview use the same Rust numbers as the
  saved file), "Peaks clip by N dB" when the gain pushes them over full scale, Limit peaks (a
  5 ms look-ahead limiter in Rust with 50 ms release, ceiling -1 dBFS; previewed with a hard Web
  Audio compressor), half-cosine fades
  in/out (drawn on the waveform), speed 0.25x–4x (pitch follows, high-quality sinc resampling).
  Heard live through Web Audio while playing; playing stops exactly at the end and jumps cuts.
  Zoom with +/−/0 or Ctrl+wheel down to 0.5 s across; every change is one undo step (Ctrl+Z/Y);
  Enter saves.
- Output chosen per save: Same as source (default; writes the source's format where possible,
  else FLAC for lossless and AAC for lossy sources), FLAC, WAV, MP3, AAC/M4A, Opus, with Bitrate
  (MP3 128–320, default 320; AAC 96–192, default 192, Windows' maximum; Opus 32–256, default 128
  per channel) or Bit depth (WAV 16/24/32-bit float, FLAC 16/24), Channels (mono, or stereo from
  surround for lossless) and Sample rate; the note gives length and an estimated size. Lossless
  output keeps the source's sample rate and bit depth by default (24-bit max for FLAC; float WAV
  stays float; 32-bit integer WAV stays integer); a plain trim is bit-exact; anything that changes
  samples is TPDF-dithered when written as integers. MP3/AAC/Opus are at most stereo (surround is
  downmixed by its channel layout). A plain trim of an MP3 kept as MP3 is cut without re-encoding
  (sample-exact with a LAME header); one of AAC in M4A or Opus in Ogg is cut by FFmpeg's stream
  copy when FFmpeg is installed (packet edges, about 20 ms; re-encoded when FFmpeg fails or is
  missing).
  Tags and pictures are copied into every saved sound (ReplayGain dropped when the samples change).
- Video: at 1x the original AAC sound is copied untouched into edited/converted MP4s; at other
  speeds or for other codecs it is re-encoded as AAC 192 kbit/s.

## Grid size, hidden files, default app and movie mode decisions

- Grid tiles resize freely (80–520 px) with Ctrl + mouse wheel as in Explorer, Ctrl + `+`/`-`
  (Ctrl + `0` resets) or the slider. Thumbnails are rendered at 480 px (cache version 3).
- Names always show under video and sound tiles.
- Hidden files and folders are listed by default and look like the rest; Ctrl+H or the ⋯ menu
  toggles them (remembered). Protected system items (hidden + system) never show.
- "Set Lumen as default app…" (⋯ menu) opens Windows' Default apps page on Lumen; the installer
  registers Lumen's capabilities for all its types. Windows does not allow setting it silently.
- Leaving an editor opened from the viewer returns to the viewer on that file (or on the file
  that replaced it).
- A file opened from Explorer while Lumen's viewer is open replaces what it shows (its folder
  opens behind it); the viewer stays open, one player plays at a time. While the file is being
  placed in the new folder (a rating sort or filter waits for the ratings), the viewer shows an
  empty stage and loads no other file of that folder.
- Editor previews: libjpeg-turbo encoding, 40 previews cached, the grid thumbnail is shown at
  once while the full preview loads, neighbours ±2 prefetched. Video editor uploads only frames
  the video presents, without mipmaps.
- Movie mode (Shift+Enter or the film button on a video): fullscreen, pure black, controls over
  the picture, the next video in the folder plays when one ends. Escape leaves it.
- Videos of 2 minutes or more remember where they were left (Lumen's database, keyed by path,
  size and time) and resume with a "Start over" option; finished ones start from the beginning.
- Continue watching (start screen, December 2026): the six films or episodes (15 minutes or more)
  left partway most recently, each with the frame it was left at, a progress bar and the time left;
  a click goes on from there. Removing one forgets its position. Files that are gone or were
  replaced are left out; drives are checked in parallel in Rust and one that has not answered
  after 1.5 s is listed unchecked. Clearing the recent folders does not clear it.
- The sound language picked last starts the next film too (as for subtitles), when the file has a
  track in it that is not a commentary; else the file's default track.
- Subtitles: `.srt`/`.vtt`/`.ass`/`.ssa` next to the video (`Name.srt`, `Name.da.srt`,
  `Name (English).vtt`) or in a `Subs`, `Subtitles` or `Sub` folder there (named after the video, in
  a folder named after it, or any of them when it is the folder's only video). ASS keeps its text,
  line breaks and italics, not its placing or colours. All are
  converted to WebVTT in Rust (UTF-8, UTF-16 or Windows-1252); the last chosen language comes on
  by itself. Sound tracks of a video can be chosen (WebView2 `AudioVideoTracks`). Embedded
  subtitles and chapters are read with FFmpeg since the movie player decisions below.

## Shortcut overview, folder previews, photo info and slideshow decisions

- `?` (or ⋯ → Keyboard shortcuts) lists every shortcut, grouped by where it works
  (`src/app/shortcuts.ts`, kept in step with the key handlers).
- Folder tiles show a mosaic of the folder's first 1–4 photos/videos by name (made in Rust by the
  thumbnail queue, reusing cached thumbnails; cached by folder path and change time). Folders
  without pictures keep the folder icon. The tile is drawn as a folder with the mosaic small inside
  it, so it is not mistaken for a photo or video.
- Leaving the viewer shows the file last open in it: the grid keeps its tile on screen (also when
  the window leaves fullscreen or the small player) with a ring around it, no check mark.
  Folders too: leaving a folder (Back, Up, a breadcrumb) puts the ring on its tile.
- `I` in the viewer opens a photo info panel (remembered open/closed): date taken, size and
  megapixels, file size, camera, lens, aperture/shutter/ISO, focal length (and full-frame
  equivalent), flash, GPS with "Show on map" (OpenStreetMap), software. Read from EXIF in Rust.
- `S` in the viewer starts a slideshow of the folder's photos (2–20 s per photo, 5 s default,
  wraps to the first); Escape or Stop ends it.
- Benchmark after the 480 px thumbnails and libjpeg-turbo: 500 cold thumbnails in 1.34 s.

## File operations and Explorer parity (round 2) decisions

- Copies use Windows' CopyFile2 into a hidden temp name, then flush and rename: alternate streams
  (the Mark of the Web), attributes and times are kept, NAS copies are server-side, ReFS clones.
  A cross-drive move deletes the source like Explorer after a verified copy (size, and content up
  to 64 MB); folders move, copy, rename and delete (a merge on Replace, never into themselves).
  A cross-drive folder move deletes its source only when every file and folder in it can be
  opened for deleting (one check first), so a file another program holds open keeps the whole
  folder. A merge (or move) that fails or is cancelled half way journals and follows what did
  move: the toast says "Moved part of Trip to Backup · 1 failed (…)" with Undo, and Rust says per
  call whether it journaled, so Undo always undoes exactly the batches of that toast. Labels and
  toasts count folders as folders ("Moved 1 folder", "2 items"); thumbnails follow a renamed or
  moved folder's files. Delete, undo and redo report totals, so their bar fills.
- File batches run one at a time in order: a drop, paste or delete during a long copy waits
  ("· 1 more waiting") instead of being dropped. A batch that runs over 400 ms shows the job
  strip (count, speed, time left, Cancel); cancelled files are counted apart in the toast.
- Delete: one shell operation per 200 items, journaled, so the toast's Undo and Ctrl+Z take the
  files back out of the Recycle Bin. "Don't ask again" (or ⋯ → Delete without asking) skips the
  question for Recycle Bin moves only. Shift+Delete deletes permanently on any drive and always
  asks, Cancel first; a permanent delete cannot be undone and Ctrl+Z says so.
- Drops from Explorer follow Explorer: same drive moves, another drive copies, Shift moves, Ctrl
  copies (keys read in Rust); a drop on a folder tile or breadcrumb goes into that folder. A drop
  on the viewer or the start screen opens the first item (a folder, or a file in its folder);
  the editor ignores drops.
- Quick folders also show as a strip above the grid (once one is set): drop tiles or Explorer
  files on a slot to move them there, click to open it; it folds away (remembered per computer).
- Folder tiles take F2, Delete, M/C, Ctrl+X/C, drags and a menu with Open and Paste into folder;
  ratings and tags stay file-only. Ctrl+Shift+N makes "New folder" and starts its rename;
  Move to → New folder… names one first. Alt+Enter opens Windows' Properties; the menu also has
  Open with, Copy as path (quoted, as Explorer) and Delete permanently; a right-click on empty
  grid space offers Paste, New folder, hidden files, Refresh and Properties.
- Copy image (Ctrl+Alt+C, menu) puts the photo as pixels (DIBV5 and PNG, alpha kept, EXIF
  orientation applied, at most 16 384 px a side) plus the file itself on the clipboard. Ctrl+V
  with a picture and no files saves "Pasted image <date> <time>.png" in the folder (Undo works).
- Conflicts show both files (picture size, size, date, identical) and rules for the rest of the
  batch, evaluated per file in Rust: Skip identical (others kept both), Replace if newer, Replace
  if larger (others skipped). Folder clashes are never merged by a rule. A folder clash asks
  "A folder named … already exists" and offers Merge (files there with the same name go to the
  Recycle Bin); a file and a folder of the same name offer Keep both and Skip only.
- A folder tile dragged onto itself (or onto the folder it is in) is not a drop target.
- The duplicate finder removes through the same Delete flow (drives without a bin ask) and warns
  when every copy of a group is ticked. Keep: best quality (default), largest, newest, oldest or
  shortest path; a rated or tagged copy is never ticked and is kept over the rule's pick. Rename templates also take `{name:lower|upper|title}`,
  `{date:YYYYMMDD-hhmmss}` (YYYY YY MM DD hh mm ss), `{w}` and `{h}`; MP4/MOV/3GP videos are dated
  by the movie header's recording time (local time), not by the copy's modified time.
  Rename many on one file keeps braces literal (`{{ }}`);
  an unfinished batch rename (crash, power loss) is finished or rolled back at the next start.

## Duplicates, compare and resize-on-save decisions

- ⋯ → Find duplicates… searches the open folder (and subfolders, on by default) in Rust: a
  256-bit difference hash from each photo's cached thumbnail (or a small decode), groups where
  every member is within 6 bits of the group's first photo (no chaining) and aspect ratios agree.
  Measured: re-saved/resized copies are 0–5 bits apart, different screenshots of one app 7+.
  Byte-identical copies are marked. The best (most pixels, then largest, then oldest) is kept;
  the rest are ticked for the Recycle Bin. 1,000 photos take about a second.
- Compare (K in the viewer): two photos side by side with one linked zoom/pan (same part of
  each, also at different resolutions). The active pane has the accent outline; ← → move it
  through the photos (never onto the other), Tab or a click switches side; ratings, reject and
  delete act on it. Escape or K ends comparing.
- Image editor "Size": original, 3840, 2560, 1920, 1280, 1080 px or custom (longer side; never
  enlarged; remembered in `edit.max_edge`). Lanczos3 in Rust after the render; skips the lossless
  JPEG path.

## Photo viewer decisions (round 2)

- Rust decides how a photo reaches the screen, from its content (a HEIC named .jpg works):
  JPEG/PNG/WebP/GIF/BMP/AVIF up to 1.3x the screen go to the webview as they are; larger ones and
  every HEIC/JXL get a Lanczos3 display preview at the screen's edge (PNG when transparent).
  Zooming past what that shows loads the full image (as it is, or decoded in Rust for HEIC/JXL;
  400 MB cache). The picture is always sized in real pixels, so 100 % is true 100 %.
  An AVIF's size is read from its own boxes in Rust, so it shows without the Windows AV1 codec;
  when Rust cannot make a preview of a format the webview decodes, the file is sent as it is.
- No empty frame between photos: the grid thumbnail shows at once, the previous photo stays under
  the next until it shows, and a picture is revealed only once decoded. Holding ← / → waits 90 ms
  before asking for each picture; Rust decodes newest first in a few slots and drops requests the
  user skipped (older than the newest six).
- Zoom: wheel (stops once on 100 %), `+`/`-` steps (fit is a stop), `Ctrl+0` fit, `Ctrl+1` 100 %,
  double-click fit/100 %, up to 3200 %; pixels are crisp squares from 200 %, and whole-number
  zooms land on device pixels. A zoom readout shows with the overlay. `↑`/`↓` and `Shift+←/→` pan
  when zoomed; a touchpad's two-finger scroll pans, a pinch or Ctrl+wheel zooms.
- "Enlarge small" (overlay chip, remembered on this computer) can be turned off: small images then
  open at 100 %. Every photo opens with the whole picture on screen, whatever its size or shape
  (portrait photos and very tall images too); zooming in is always the user's own step.
- `Space` next photo (pauses a slideshow instead), `Backspace` previous, `Home`/`End` first/last file.
- Animated GIF, WebP and APNG play in the webview; `Space` pauses at the frame on screen ("Frame
  12 / 48, paused") and plays again, `D`/`F` step a frame (pausing first, round both ends). The
  paused frame is composited in Rust (`/view?frame=N`, PNG; the frames around it are kept, 96 MB),
  so it looks exactly as while playing. Another file plays it again.
- `R` / `Shift+R` turn the view only (per photo, this session; "Rotated view, not saved").
- `Ctrl+E` on a photo saves the visible part from the original pixels in Rust (also in compare,
  for the active pane); `Ctrl+Shift+E` copies it to the clipboard as a picture (PNG + bitmap,
  up to 100 MP). An animated GIF / WebP / APNG gives the frame on screen (paused or playing); an
  SVG draws only the visible part, at the size it is zoomed to (past the 8192 px a whole drawing
  is limited to).
- The context menu of one image (grid or viewer) has "Copy image" (Ctrl+Alt+C, the whole
  picture; Ctrl+Shift+E copies the visible part) and adds "Set as desktop background": JPEG, PNG and BMP are
  used as they are; anything else, a turned JPEG, or a file named for another format is written
  upright as a JPEG (q95, up to 7680 px) in `%LOCALAPPDATA%\Lumen\wallpaper` (only the newest
  kept); Windows' own fit setting applies. No shortcut.
- `W` on a photo (or "Select text" in the viewer's context menu; no button, so it stays out of the
  way) finds the text in the picture: drag over it, click a word, double-click a line, `Ctrl+A` all,
  `Ctrl+C` copies (everything when nothing is selected), `Esc` ends. Read in Rust by the text
  recognition built into Windows (`ocr.rs`): on this computer, nothing downloaded, nothing stored,
  and forgotten when another photo shows. It uses the first Windows language that has recognition;
  pictures under 2600 px are doubled first, for small print, and one lying on its side is
  tried the other ways up. Not in compare; an animation is paused
  and read at that frame.
- Compare: up to four photos (`Shift+K` adds one, 2 x 2), linked zoom by default, `L` unlinks;
  the overlay arrows obey the same rule as the keys (never onto a photo already shown).
- Slideshow: a photo's time starts once it is on screen; Pause/Resume (`Space`), Shuffle; the
  display does not sleep while it runs. Starting a slideshow ends comparing. Landing on a video
  goes on to the next photo after it (in a shuffle, after the last photo shown). Each step costs
  only the files it skips, so a 20,000-photo shuffle stays instant.
- Viewer errors say why: missing HEIF extension, file gone, access denied, or undecodable.
- Info panel: sizes follow the content and only swap for EXIF orientation where the decoder
  applies it (a portrait iPhone HEIC is listed upright); GPS below sea level is negative, and a
  0, 0 fix is no place; "0.4 s" exposures are not rounded to "1/3 s".
- Info panel, fuller: a histogram at the top (red, green, blue, brightness; counted in Rust from
  a 512 px decode and handed over as SVG paths; the end values are left out of the scale and
  reported as "Clipped: shadows / highlights x %"), the content's format, modified date, colour
  profile, exposure compensation, mode / metering / white balance, a lens from LensSpecification
  when there is no lens name, description, artist and copyright, and "All details" with every
  EXIF tag of the image (maker notes left out).
- Every decoder (JPEG at full size, JXL, HEIC/AVIF via WIC) takes the "one large decode at a time"
  guard above 60 MP; WIC scales huge HEIF/AVIF while reading for thumbnails and previews.
- TIFF (all pages: `Page Up/Down` as for a video's chapters, files past the last page;
  `Ctrl+Page Up/Down` always change the file; "Page 2 / 7" in the overlay), ICO/CUR (the largest size),
  JFIF/JPE and DDS are listed and shown through the codecs Windows ships (WIC); a TIFF's first page
  follows its orientation tag. They are not editable (the editor refuses them).
- Camera RAW (CR2, CR3, NEF, NRW, ARW, DNG, ORF, RW2, RAF, PEF, SRW) is listed and shown through
  the largest JPEG the camera embedded (full size on most bodies), turned by the RAW's own
  orientation; no demosaicing, so culling a RAW folder stays as fast as JPEGs. Not editable.
  A RAW without an embedded JPEG goes to the camera codec Windows has (Raw Image Extension).
- SVG / SVGZ are drawn in Rust (resvg) at the size they are shown (thumbnails at 480 px, the
  viewer at the screen's edge), so icons stay sharp; the webview never gets the SVG itself, and a
  reference to another file or URL is ignored (only `data:` images inside the file are used).
  An SVGZ is unpacked by Lumen and refused past 64 MB unpacked (a tiny hostile file cannot fill
  memory). The limit is for the whole file, gzipped SVGs inside `data:` images included; a picture
  inside an SVG is measured before it is decoded and left out past 8192 x 8192, or once the
  pictures together pass 250 MP.
  PSD / PSB show the merged picture Photoshop stores (RGB, grey, CMYK; 8/16-bit; raw or RLE),
  transparent only when the file says the merged picture is. Neither is editable.
- Colour: pictures Rust makes (display previews, full-resolution decodes, thumbnails, Ctrl+E
  screenshots) carry the source's colour profile when it is not sRGB (Display P3 HEIC, Adobe RGB
  JPEG, wide-gamut JXL, a RAW's embedded JPEG), so WebView2 colour-manages them exactly like the
  original file, wide-gamut screens included. Pixels are not converted; sRGB sources stay as they are.

## Film engine decisions

- Videos and sound files play in libmpv (`libmpv-2.dll`, the LGPL build) when it is next to
  `lumen.exe`; sound has a player of its own without a window (`film/music.rs`, `MusicPlayer`). The webview player (`MediaPlayer`, next section) is the fallback: no
  library, the engine turned off in Settings > Viewer, or a file the engine can't play.
- Why: the webview shows Dolby Vision wrongly or not at all, has no 12-bit, 4:2:2, ProRes or
  MPEG-2, bands 10-bit video on 8-bit screens, leaves interlaced video striped, and can't show
  disc subtitles or send Dolby and DTS untouched to a receiver.
- The engine draws in a window of its own under the webview; the page is see-through while a film
  is shown (`film-on`), so every control stays Lumen's own HTML. mpv's own keys, on-screen
  controls, scripts and config files are off.
- The rules of the player are shared, not copied: `usePlayerActions` (keys), `useVolume`,
  `usePicture` (picture modes; `enginePlace` turns its box into mpv's settings) and `useResume`.
- The page may set only the properties on a fixed list, and open only files the asset scope allows.
- Subtitles are drawn by the engine, with the colours and places ASS files ask for. Picture
  subtitles (PGS, VobSub, `.sup`, `.idx`) are offered; a second track can show at the top.
- Sound device, passthrough, exclusive use and matching the screen's refresh rate are remembered
  and off by default. Passthrough turns boost, night mode and voice boost off: they need decoded
  sound. The screen's own refresh rate comes back when fullscreen or the film ends.
- "When the film ends" (sleep, shut down) is forgotten when Lumen closes, counts down 30 seconds
  with a Cancel button, and works once.
- The library is an add-on (below), not part of the installer: 104 MB, which Lumen works without.
  The simpler player offers it once ("Not now" is remembered). `scripts/fetch-mpv.ps1` puts the
  same file in place for development builds and tests. Lumen fetches a copy that lies on
  lumen-public (release `film-engine-1`, with the source), since the builder keeps files 30 days.
- No DVD or Blu-ray menus: the LGPL build leaves them out. Disc files (VOB, M2TS) play directly.

## Add-ons

- Large parts that are not Lumen's own code are fetched later, when the user asks (Settings), not
  shipped: `src-tauri/src/addons.rs`, `src/addons/`. Each file has a fixed address, size and
  SHA-256; nothing is used before it is checked. A stopped download goes on where it was.
- They lie in `%LOCALAPPDATA%\Lumen\addons\<id>` with a `NOTICE.txt` (licences, sources). "Remove"
  deletes them, what is in use goes at the next start; uninstalling Lumen deletes them all.
- Downloads use Windows' own `curl.exe` and `tar.exe`: no network code in Lumen.

## Subtitles from speech

- For films without subtitles: "From the speech" in the player's subtitle choice, in both players.
  It shows only once the add-on is fetched in Settings > Viewer. Nothing leaves the PC.
- The add-on: whisper.cpp with Vulkan (any graphics card, not only NVIDIA), the model
  large-v3-turbo (q5_0) and the Silero speech finder, 0.6 GB in all. The engine is built with
  `scripts/build-speech-engine.ps1`, since whisper.cpp offers no Windows build with Vulkan. It is a
  program of its own at below-normal priority, so a fault in it can't take Lumen down.
- It listens from where the film is shown: 30 seconds, then longer stretches. A jump to a part not
  yet heard leaves the current stretch and goes on there; the skipped parts come afterwards.
- The text is in the language spoken. Whisper translates only to English, so Lumen offers none.
- Lines are kept until Lumen closes. "Save as .srt" puts them beside the film and never overwrites.

## MPC-class movie mode decisions

- Native first: WebView2 plays H.264, HEVC 8/10-bit (also in MKV), VP9 10-bit, AV1 and HDR10 as
  they are, and AAC, Opus and FLAC up to 7.1. Dolby Digital (AC-3), Dolby Digital Plus (E-AC-3),
  DTS and TrueHD play silently there, so those are the tracks Lumen decodes itself.
- FFmpeg is an optional sidecar: `ffmpeg.exe`/`ffprobe.exe` next to `lumen.exe`, else PATH, else
  WinGet's Links folder (looked up once per run, `ffmpeg_status`). With it, `media_probe` reads
  every stream and chapter; without it, Windows' own reading (`video_info`) is the fallback and
  "This sound (…) needs FFmpeg" is said once per run.
- Sidecar sound: a silent track is decoded in Rust (`prepare_sound`) with every channel kept,
  and plays in a hidden audio element with the video as the clock. Lossy tracks (AC-3, E-AC-3,
  DTS core) are decoded whole first, into an Opus file at 128 kbit/s per channel ("Preparing …
  sound… N %", shown once it has taken half a second). Lossless tracks (TrueHD, DTS-HD MA, PCM,
  FLAC; 24-bit above 16-bit, else 16-bit) are never waited for: a two-hour TrueHD track takes a
  minute or more to decode, so it plays at once and is decoded while it plays (below).
- Lossless sidecar sound is a stream (`sound_stream.rs`): the `sound` route with `w=1` serves the
  track as one WAV of known length (WAVE_FORMAT_EXTENSIBLE with the layout's speaker mask, RF64
  past 4 GB), so every byte range is a time range and the audio element's own seek is one range
  request. No remix: the channels are FFmpeg's, in WAV's order; a layout WAV has no name for plays
  as the usual one with as many channels. Rust answers a range from, in this order: the decoder
  the player is already reading from; the store; a new FFmpeg started at that moment (`-ss`,
  about 0.1 s to the first sound, at most three per film, the least recently used stopped first).
  The store (`<key>.lsnd`: the start of the track as FLAC frames of 4096 samples with an index,
  written by Lumen's own fixed-predictor FLAC writer) is filled by one background decode from the
  start at below-normal priority, checkpointed every 2 s, gone on with the next time the film is
  opened (lined up on the stored samples, sample for sample) and complete after about the time
  the old FLAC sidecar took; from then on the film's sound needs no FFmpeg. Only the decode from
  the start is stored, so the store holds exactly a whole decode. A decoder started by a seek
  cuts at a container timestamp (Matroska: a millisecond), so its samples sit up to a millisecond
  from the stored ones; a player that reads on stays on that decoder until its next seek, and
  nothing is ever heard to jump. Leaving the film or choosing another track (`cancel_sound`, a
  newer `prepare_sound`) stops the fill and every decoder; what is stored stays. A request that
  comes after that (a second view of the film) is still answered, by decoders that end by
  themselves when nothing reads them for 30 s. FLAC sidecars made by earlier versions are played
  as they are. A film without a known length, or a track with more than 8 channels, is decoded
  whole into FLAC as before.
- The sound cache (`%LOCALAPPDATA%\Lumen\sound`, 8 GB LRU) holds the Opus and FLAC files and the
  stores, complete or not: a store counts with the bytes it has, is listed and cleared in
  Settings like the files, and is pruned least recently played first, at start, after every
  decode of a file and when a store becomes complete; what is playing stays. A track muxed with a
  delay keeps it: the delay is silence at the start of the file or stream, counted from the
  file's start. Drift is checked every 250 ms and caught up by speed (up to 5 %, pitch kept); only
  drift over 0.3 s seeks, ahead by the measured seek time (which is how a seek into a part that
  is not stored yet, a tenth of a second late, lands in step). A sound held back by a delay waits
  at its start, and one that ended (shorter than the picture) stays ended. A newer request for
  the same file cancels the older decode. The file's default track is prepared by itself when the
  webview can't play it (only while the file itself plays, not while a copy is made); a playable
  track the viewer switches away from is heard until the new one is ready.
- Atmos honesty: Lumen plays the 5.1/7.1 bed of Atmos tracks and says "Atmos (5.1/7.1 bed)";
  object rendering needs bitstream passthrough to a receiver, which a webview cannot do.
- Playable copies (files the webview can't open) keep a web-playable picture untouched
  (`-c:v copy`: 10-bit, HDR metadata and bit rate kept) and only re-encode the rest (libx265
  CRF 18 in 4:2:0, 10-bit kept, colour metadata kept). Web-playable means the codec and a profile
  Chromium decodes: H.264 8-bit 4:2:0 (not High 10 / 4:2:2 / 4:4:4), HEVC Main or Main 10, VP9
  profile 0 or 2, AV1 Main. The copy holds every sound track in the file's order (playable ones
  copied, the others decoded as for sidecars), the default staying the default. Without FFmpeg the Media Foundation H.264 path stays, its
  bit rate now follows the source up to 100 Mbit/s.
- Sound tracks are labelled "English · Dolby Digital Plus 5.1 · Atmos (5.1/7.1 bed)" (languages
  in their own words); picking one shows "Sound: Dansk · AAC stereo". The sound track and
  subtitles menus follow one rule: a small visible name before each ("Sound", "Subtitles") and
  the choices alone inside ("Off", "English (built-in)", no "Audio:" or "Subtitles:" prefix);
  the OSD keeps its prefixes. Channels are named once: "Mono", "Stereo", "5.1", "7.1",
  "2.1", "Quad", "Stereo downmix" ("5.1(side)" and "7.1(wide)" are just 5.1 and 7.1); a layout
  without a common name keeps it, with the count said once: "6 channels (hexagonal)",
  "4 channels (FL+FR+LFE+BC)". One channel is always "Mono", whatever its layout ("FC").
- Sound settings (P): boost to 300 %, night mode (a compressor: mixes to stereo), voice boost,
  audio delay −500…+2000 ms (the video's own sound only later, via a delay node). The Web Audio
  graph is built only when one of them is first used; the output keeps the device's channels.
- Subtitles: files next to the video plus text streams inside it ("English (built-in)"); picture
  subtitles (PGS, DVD) are listed in the info panel only. Reading one built-in track reads the
  whole file, so all its text tracks are read in that one pass ("Loading subtitles… %" when it
  takes a while), kept for the last 8 files, and stopped when the viewer turns them off or leaves
  the file. Lumen draws the cues itself so they stay
  on screen in Fill, 1:1 and zoomed pictures. Delay `Ctrl+F1`/`Ctrl+F2` (±100 ms), also
  with no track on (the OSD adds "· no subtitles shown"); `F2` alone is always Rename, as in
  Explorer, and a key is handled by one owner only (file keys first, then viewer keys). Size
  small/normal/large/huge is remembered.
- Picture: Fit, Fill, 1:1 pixels, forced 16:9 / 4:3 / 2.35:1 / 1.85:1 (A cycles), zoom 100–400 %
  with drag to pan, brightness / contrast / saturation; aspect, zoom and colour last the session.
- Ctrl+G goes to a time, [ ] \ set and clear A-B repeat, Page Up / Down jump chapters (files
  without chapters; Ctrl + Page Up / Down always change the file), Ctrl+M mutes, the wheel sets
  the volume, media keys work through the Media Session API. Always on top is switched off again
  when the viewer closes.
- `I` also shows video and sound details; HDR video on a screen without HDR on says so. Dolby
  Vision profile 5 is flagged (no Dolby Vision decoder in WebView2); profile 8 plays as HDR10.
  Movie mode shows badges such as 4K, HDR10, 10-bit, Atmos, 7.1. The viewer bar shows a photo's
  real pixel size.
- Pictures Lumen makes of an HDR film (seek-bar previews, the editor's timeline strip, saved
  frames, the grid's thumbnail) are tone-mapped to SDR in Rust (`tonemap.rs`), so they look like
  the film and not grey, blown out or dark: PQ or HLG back to light, BT.2020 to BT.709 in linear
  light, the BT.2390 roll-off on the largest of R, G and B, sRGB out. SDR white is 203 cd/m2 and
  the film's peak is taken as 1000 cd/m2; everything below 88 cd/m2 (sRGB 176) stays exactly as
  graded, which a filmic curve (Hable) would not do. FFmpeg hands the scaled frame over as 16-bit
  RGB, so no zscale or tonemap filter is needed and both decode paths look the same; Media
  Foundation is asked to leave the signal alone (by itself it clips PQ and darkens HLG) and its
  BT.601 reading of BT.2020 colour is undone. SDR video is read exactly as before. An HDR video's
  grid thumbnail is the frame a tenth into it instead of Windows' thumbnail (thumbnail cache
  version 5). Not tone-mapped by Lumen yet: re-encoded exports and GIFs of HDR video (Windows'
  own SDR conversion) and Dolby Vision profile 5.
- The viewer's top bar, player controls and cursor hide after 1.5 s without pointer movement, but
  never while the pointer rests on the top bar, the controls (seek preview included), the player
  settings or the slideshow note, while a select is in use (from opening it until a value is
  chosen, Esc, focus leaving or the pointer moving on) or a control has keyboard focus, or while
  a video or sound is paused (movie mode excepted: paused with the pointer over the picture, they
  still hide). Nothing counts down while they are held. When the content under a still pointer
  changes (another file, the settings or info panel opened or closed, movie mode, a resize), what
  is under it then decides: controls that went away no longer hold them up.

## Library grid and browsing decisions (round 2)

- Opening a folder returns the listing straight after the scan (directory-entry metadata, no
  extra opens per file); the watcher and the background thumbnails start afterwards. Listing
  entries say which thumbnails are cached, so a cached folder paints at once; thumbnail events
  arrive in batches (one message per 24 ms), and rows scrolled past fall back to the background.
- The watcher keeps no file-ID cache; a lost notification or a watcher error rescans the folder,
  and a folder that cannot be watched says "Live updates are off" (F5 refreshes, everywhere F5
  is swallowed so the webview never reloads).
- The selection follows a file that left the list (deleted, moved, filtered out) to the one at
  its place; marks and the selection follow Lumen's own renames. Zoom keeps the file under the
  pointer (or the selection) in place.
- Explorer keys in the grid: Shift + arrows / Home / End / Page keys mark a range, Ctrl+A marks
  all, Ctrl+Space toggles one, Page Up / Down move a screen. A rubber band dragged from the space
  between tiles marks what it touches (Ctrl adds, Esc puts the marks back); with Ctrl it starts
  anywhere (see "Selecting with Ctrl + drag").
- Places sidebar (Ctrl+B, remembered as `places.open`): pinned folders (Ctrl+D, folder tile and
  breadcrumb menus; reorder from the row menu), Pictures/Videos/Music/Downloads/Desktop, drives
  with label and free space (a slow or offline drive gets 300 ms, then is listed without them),
  recent folders. Every row takes dropped files. A pinned folder is listed only while its folder
  is there (decided in Rust: a drive letter not in use is not asked; a network or removable
  folder gets 300 ms); the pin itself is kept, so it is back when the disk is. Reordering skips
  the pins that are not listed. Places are asked again when the window gets focus (at most
  every 5 s) and when the set of drive letters changes (compared every 2 s while Lumen has
  focus, one in-memory Windows call). Below 720 px window width
  the sidebar does not squeeze the grid: Ctrl+B or the Places button opens it over the grid
  (closed again by choosing a place or toggling) without changing the remembered setting, and the
  button shows whether it is on screen. A folder tile's menu (right-click, Shift+F10 or the Menu
  key) is the file menu for folders, with "Pin to sidebar" / "Unpin from sidebar" after the paths.
- Pinned folders that are away (Settings > Places): the sidebar hides a pin whose folder is not
  there, so it could not be unpinned until the disk was back. Settings lists exactly those pins,
  the name over the full path, each with Unpin, and says "Every pinned folder is available."
  when there are none. Decision: only the unavailable ones, not every pin with reordering. The
  pins that are there already have Unpin and Move up / down in the sidebar, and a second place
  to reorder would need a second rule for the hidden ones (the sidebar's reorder skips them).
  One Rust call (`pinned_status`) returns every pin with `available`; the pins are read first
  and the database is let go before the folders are asked. Unpin does not ask (as in the
  sidebar); the row leaves at once and the sidebar follows at once (`src/places/placesEvents.ts`:
  whoever changes pins or recent folders says so, and every list on screen listens). The list is
  asked for once, when the section opens.
- Remove from recent: in the menu of the sidebar's Recent rows and of the start screen's recent
  folders (right-click, Shift+F10 or the Menu key; the start screen keeps its remove button).
  The row leaves at once, an older folder takes the free place, and the focus goes to the row
  that takes its place. Matched ignoring case (`ulower`). The taskbar jump list is rebuilt
  without it. A folder that is opened again is recent again. A folder that is no longer recent
  loses its saved view (filters, tile size, place) at the next start, unless it was opened again
  first; what it is sorted by stays (see "Sort per folder").
- Clear recent folders (Settings > Places): asks first in its row ("Clear every recent folder?",
  focus on Cancel, Esc takes the question back), then empties the list everywhere: sidebar, start
  screen, command palette and jump list. The open folder is cleared too, so when nothing is
  opened afterwards the next start shows the start screen. There is no undo.
- Address bar: Ctrl+L, Alt+D, F4 or a click beside the path. Folders complete in Rust (Tab or
  arrows, natural order, `%VAR%` expanded); a typed file path opens its folder with the file
  selected. Right-click Back lists the last 15 folders; jumping back keeps the skipped ones on
  Forward. `/` is not a search key: on Danish keyboards it is Shift+7, a quick folder.
- Enter or ↓ in the name search selects the first match and gives the grid the keys.
- Media info in Rust (migration 005): picture size, date taken (EXIF), duration (Windows
  property store), read once per file version; duration badges for video and sound, tooltips
  with size, dates and dimensions. Sort "Date taken": EXIF date, else the modified time as local
  wall clock.
- Sort per folder (table `folder_sort`, migration 014): what the user chose to sort a folder by is
  kept on its own, with nothing else about the folder. It used to sit in the saved view, which goes
  when the folder leaves the recent list, and a second tab on the folder could save its old sort
  over it. Written only when the user changes the sort; follows a folder renamed or moved in Lumen;
  not removed by Clear recent folders. A folder never sorted by hand is in name order.
- Split by date (⋯, right-click on empty space, Ctrl+K; `grid.dates`, off by default): Off, By day
  or By month, one choice for all folders. A folder sorted by date modified or taken then gets a
  heading over each day or month (today, yesterday, else the date, in Windows' language); folders stay on top without
  one, and folders in another order look as before. Turned on in a folder that is not sorted by a
  date, it sorts that one by date taken, newest first. The order of the files never changes, so the
  viewer, marking and ranges are untouched. Rows with headings are laid out in `sectionRows`
  (src/app/layout.ts); everything that asks where a file is (`rowTop`, `rowOf`) goes through there.
- Tag filter beside the rating filter: the open folder's tags with counts (Rust), remembered per
  folder (migration 007), hidden when the folder has no tags; listed again after Lumen adds or
  removes a tag, so it appears with the folder's first tag.
- Status strip under the grid: files, folders and size; "Showing x of y" when filtered; marked
  count and size in mark mode. "Always show names" in the ⋯ menu (`grid.names`).
- Formats: TIFF and camera raw (DNG, CR2, CR3, NEF, ARW, ORF, RW2, RAF, PEF, SRW, …) are listed
  and shown through WIC with their EXIF orientation; raw thumbnails use the embedded picture
  (Windows' thumbnail). Without the Raw Image Extension the tile offers the Store. They are not
  editable: the viewer has no Edit button for them, `E` says so, and the mark bar's Edit count
  leaves them out. `.jfif` is a JPEG and is edited as one. Extra video containers (m4v, mts, 3gp, mpg, ts) wait for the player's list.
- Thumbnails: the cache follows Lumen's own renames and moves (no decode again). A folder is
  remembered as having no pictures (30 days, per folder version) only when it holds no photos or
  videos; pictures that failed to decode (missing HEIF/Raw extension, offline files) are tried
  again on the next visit. Thumbnails asked for by the duplicates dialog and the editor's
  filmstrip keep their place ahead of the background when the grid changes its on-screen set
  or the open folder is listed again (F5, a rescan, a new subfolder), and a folder the user has already left never queues its background work. Large tiles on
  high-DPI screens (tile × devicePixelRatio > 480) load a 1024 px thumbnail made on request
  (never in the background, two at a time); the 480 px one stays up until it has loaded.
- Saved thumbnails and video hover previews are encrypted (sealed.rs: AES-256-GCM from Windows, a key
  per folder protected by DPAPI for the signed-in user). Without a key they stay in memory; they are
  never written readable. Readable ones from before are encrypted at the first start. Windows is
  asked not to keep the pictures it makes for Lumen in its own thumbnail store. Kept rather than
  dropped because opening one costs a fraction of making it again.
- Sorting and filtering are separate steps (typing filters, never re-sorts); the backend lists
  in natural name order. Moving all ordering into Rust is still open.

## Selecting with Ctrl + drag, and cut files (round 3)

- Ctrl + left-drag draws the rubber band from anywhere in the grid, also from a file or folder
  tile, and adds every file it touches to the marks. Whether it adds is decided by Ctrl at the
  press: letting Ctrl go during the drag changes nothing, the band runs until the button is up.
  A press on a tile becomes a band after 6 px (the file drag's distance), so a Ctrl + click with
  a slightly unsteady hand still marks or unmarks the one file. The release that ends a band
  never opens, marks or enters the tile under the pointer. Esc during the band puts the marks
  back (and the release after it does nothing); the grid scrolls when the pointer nears its top
  or bottom edge. Every band marks folders as well as files.
- Without Ctrl nothing changed: a click opens (or marks in mark mode), a drag on a tile moves the
  files as a Windows drag, a drag from the space between tiles draws a band that replaces the
  marks.
- Cut files and folders are dimmed in the grid until they are pasted or the clipboard holds
  something else. The Windows clipboard is the only truth (a file list with the move effect), so
  files cut in Explorer dim in Lumen too, and a copy or a screenshot in any program ends it.
  Rust hears every clipboard change (a clipboard format listener on a message-only window with
  its own thread; nothing is polled) and tells the page only when the cut list differs. The page
  keeps the list as a set of normalised paths; each tile asks for its own path and only the
  tiles whose state changed draw again. If the clipboard cannot be read (another program holds
  it for most of a second) nothing is shown as cut: a dim that never ends would be worse.
  Known gap: files cut in Lumen and pasted in Explorer leave the folder; if Explorer then leaves
  the clipboard as it was, a new file that later gets the same path and name shows dimmed until
  the clipboard changes.

## Video hover preview decisions (round 3)

- ffmpeg's frames for the hover strip are the key frame at or just before each time
  (`-noaccurate_seek`), not the exact frame: nothing in between is decoded, which is most of the
  time for 4K HEVC. The seek-bar preview and the filmstrip keep the exact frame.
- Moving the pointer across a video's tile in the grid shows the video at that place: the left
  edge is the start, the right edge the end, with a line along the top of the picture filled up
  to the pointer. Leaving the tile brings the poster back. Mouse and pen only; never any sound,
  and no video element: the tile draws one cell of a picture Rust made (`hover_strip.rs`).
- The picture is a sheet of 16 frames (4 x 4), each at most 320 px on its longer side in the
  video's own shape, taken at the middle of each sixteenth of the video; a JPEG of 70-120 KB.
  16 frames are a new frame per 10 px on a default tile, as fine as a hand steers; more would
  make the first hover slower and the file larger in proportion. Frames come from the two
  functions the seek-bar preview uses (Media Foundation's `video_info::frame_at`, FFmpeg's
  `ffmpeg::frame_jpeg`), four at a time. HEVC is read by FFmpeg first (Windows' HEVC decoder is
  slower and takes about 1 GB per reader on 4K), everything else by Windows first; each takes
  over what the other can't read. Frames from Windows are the key frame at or before the time
  (a video with few key frames can show the same frame in neighbouring steps); FFmpeg's are
  exact.
- A sheet is made when the pointer has rested on the tile for 120 ms, one at a time: a newer
  hover or the pointer leaving stops the one being made (FFmpeg is killed, no further frames
  are read) and nothing half-made is kept. Sheets are kept in `%LOCALAPPDATA%\Lumen\hover`,
  keyed like thumbnails (path, size, modified time, plus a version), up to 256 MB with the
  least recently used removed at start; a kept sheet shows without waiting. Settings > Storage
  lists them as "Video previews".
- "Loading…" appears on the tile only when a sheet takes longer than 0.4 s. Videos shorter than
  2 s and videos whose frames can't be read keep their poster; the reason goes to the log, not
  the screen, and is not tried again until the file changes or Lumen restarts.
- A press ends the preview until the pointer moves again with no button held, so clicks, marks,
  the rubber band and drags out of the window are untouched. The preview layer never takes the
  pointer.
- Settings > "Preview videos on hover" (on unless turned off, stored as `grid.hover_preview`)
  turns it off; it applies at once.

## App shell, settings and accessibility decisions

- One notification surface: every message is a toast in the bottom-centre stack (at most 3, above
  every screen including the fullscreen viewer). Info stays 4 s, file operations 6 s (with Undo),
  errors 10 s with a Dismiss button; repeatable failures (opening a folder, saving the view,
  loading ratings, private mode) offer Retry. The status line under the top bar is gone, so
  messages never move the grid.
- The window starts hidden and is shown once the first screen has rendered (3 s fallback), at its
  remembered place, size and maximized state (`window.placement`; never fullscreen). Start-up is
  one call (`startup_state`): launch target or last folder, its view and ratings together. A
  network folder (UNC or mapped drive) is not opened there but right after (`pendingFolder`), so
  an offline share cannot hold the first screen. Any first open slower than 0.4 s shows the start
  screen with "Opening …" and Cancel; opening anything else there wins over it.
- Settings (`Ctrl+,`, ⋯ → Settings…, start screen): when Lumen starts (last folder or start
  screen, `app.startup`), hidden files, default app, Places (pinned folders that are away, clear
  recent folders: see the library grid decisions), next file after rating, edit save mode and
  subfolder, private mode, cache sizes with Clear (finished entries only, film sound tracks too;
  clearing thumbnails makes the visible ones again), About (version, WebView2, Windows, FFmpeg)
  with the log.
- Command palette (`Ctrl+K`): every action that applies now, quick and recent folders, and "Go to"
  a typed path. `%USERPROFILE%` style variables are expanded in Rust (`expand_path`) only for what
  is typed (palette, address bar), never for a folder opened any other way (a real folder may be
  named `%APPDATA%`).
- Log file: `%LOCALAPPDATA%\Lumen\logs\lumen.log` (2 MB, two old logs kept). Release builds send
  stderr there; panics and web-layer errors are logged too (web lines at most 50 a second, written
  off the UI thread). The window placement is captured on close and written on a worker thread;
  the process waits for it at most 2 s.
- Explorer parity: `F5` refreshes the folder (grid and viewer), right-click on empty grid space
  gives Paste, New folder, Refresh, Sort by, hidden files, Select all, Show in Explorer, Copy
  folder path and Properties;
  `Ctrl+A` marks every file and folder. The webview's own keys (reload, print, find) and right-click menu are
  off; text fields keep their menu. `Alt+←` in the viewer returns to the grid. Back and Forward
  (`Alt+←/→`, mouse side buttons) do nothing inside a dialog or a text field.
- A file or folder opened from Explorer while the editor or a file dialog is open waits ("Close
  the editor to open …") and opens when it closes, so unsaved edits are never thrown away.
- Folder paths are stored in their on-disk case (`c:\photos` opens as `C:\Photos`), so a folder
  has one recent entry and one saved view. Saved views are matched ignoring case, so one saved
  under an older spelling is still found (and replaced on the next save). The newest 200 recent
  folders are kept; saved views of folders not opened for 180 days are dropped. Below the first
  name that is not found, names are not looked up (one timeout on an offline share, not one per
  name).
- Start screen: Places (Pictures, Camera Roll, Videos, Music, Downloads, Desktop and the drives
  with a medium in them: empty card-reader slots and optical drives are left out),
  recent folders as name + parent with missing ones marked "Not found", a remove button and a row
  menu (Open, Remove from recent); a folder or file dropped on it opens (a file only when
  Windows' own drop allowed it).
- Smallest window 520 × 420 (Windows Snap halves on laptops); below 760 px the photo info panel
  lies over the picture. The window title names the folder or the shown file.
- Address bar and grid keys: as in the library grid decisions above (one address field, grid's
  `complete_folder` / `resolve_location`); Space also marks or unmarks the selected file while
  marking.
- Closing the window while a video, sound or photos are being saved asks first: "Keep working"
  (default) or "Stop and close" (a video or sound save is cancelled and its partial file removed;
  queued photos are skipped and the one being written finishes; then Lumen closes). The dialog
  text comes from Rust and counts the photos. Unsaved video edits are not guarded yet (they need
  the editors to report).
- Taskbar jump list: right-click Lumen's taskbar button or Start entry for "Recent folders" (the
  newest 10, rebuilt in Rust 1.5 s after a folder opens or a recent entry is removed); one opens in
  the running window. Entries the user removes there stay removed: Windows reports a removal
  once, so the folder also leaves the recent folders. A reported removal is matched against
  every recent folder, not only the ten that are listed: an entry pushed out of the list by newer
  folders would otherwise come back once some of those are removed in Lumen. Clearing the recent
  folders leaves the list empty. The process uses the
  installer's AppUserModelID (`com.lumen.viewer`) so window, pin and list are one taskbar entry.
- Name order is computed in Rust once per file and folder (`sortKey`, name_order.rs): case and
  accents ignored, numbers by value, punctuation before digits before letters, as in Explorer.
  The web layer sorts with plain string compares, so big folders sort without a locale collator.
- Windows' text size (Settings > Accessibility > Text size) is followed: read in Rust at start
  (`startup_state.textScale`) and whenever it changes (`text-scale` event), applied up to 150 %
  (the fixed-height controls clip beyond that). Subtitles keep their own size.

## Tabs decisions (round 3)

- `Ctrl+Shift+T` brings back the tab closed last (its folders and split; the last ten closed in
  this window, tabs on the start screen are not kept). Right-click a tab: Duplicate tab, Reopen
  closed tab, Close tab, Close other tabs. A duplicate opens right after its tab and is shown.
- A split tab is named after both its folders, left first ("Photos | Backup"); two panes on the
  same folder name it once. The tooltip has both full paths.
- A folder whose drive is not there (unplugged, ejected, a share that is off) is "away": the pane
  keeps the folder, shows "<name> is not available" with the path and a "Try again" button where
  the tiles were, and lists it again by itself when the drive is back (the drive letters are
  compared every two seconds while Lumen is in front, one watch shared with the sidebar; a share
  has no letter, so it is asked for again when the window comes to the front). The same goes for a
  remembered tab whose drive is not there at start: it stays on its folder instead of falling to
  the start screen with an error. A folder that is gone on a drive that is there still opens the
  nearest folder above it, and going from a folder that is there to one on a missing drive still
  says "Folder not found." and stays. Rust reports a drive that is not ready as not found.
- A tab strip along the top, as in Explorer: every tab is its own browsing context (folder, Back
  and Forward, selection, marks, scroll, search text; the per-folder saved view applies in each).
  `Ctrl+T` or + opens a tab on the start screen at the end of the strip; `Ctrl+W`, the × or a
  middle-click on a tab closes it; `Ctrl+Tab` / `Ctrl+Shift+Tab` switch, round the ends. Closing
  the last tab closes the window (through the normal close: a running save is asked about).
- Open in a new tab: middle-click a folder tile, a sidebar row or a breadcrumb segment, or "Open in
  new tab" in their menus. It opens behind the active tab and right after it, as in a browser.
- The tab's name is its folder ("C:" for a drive, "Start" on the start screen, "Search: …" in a
  library search), its tooltip the whole path. Tabs share the width down to 104 px each, then the
  strip scrolls (also with the wheel); a tab dragged 6 px sideways moves along the strip.
- Keyboard: the strip is one Tab stop (`role="tablist"`); Left, Right, Home and End switch tabs and
  keep the focus in the strip, Delete closes the focused tab. A tab shown with the mouse or with
  `Ctrl+Tab` hands the keyboard to its grid.
- The tab keys work in the grid and on the start screen, not under the fullscreen viewer, an
  editor or an open dialog (those belong to the active tab and cover the window, strip included:
  the strip is hidden under the viewer and the editors). A tab that goes to the background leaves
  its viewer.
- Files dragged over a tab for 0.6 s bring it to the front (Explorer drags and Lumen's own); a
  drop on a tab goes into its folder by the usual rules. After such a switch the grid of the new
  tab takes Lumen's own files too (a drop on the folder they came from still does nothing).
- Tabs are remembered (`tabs.session` in the settings table, written 0.4 s after a change and on
  close) and come back at the next start when Lumen starts with the last folder; with "start
  screen" as start-up there is one fresh tab. Only the active tab is listed at start; the others
  list their folder when first shown. A tab whose folder could not be opened becomes a start
  screen tab.
- A file or folder opened from outside (Explorer, a second `lumen.exe <path>`, the jump list) goes
  to the tab that already shows its folder (the active one first, either pane of a split tab) and
  that tab comes to the front; otherwise it opens in the active tab as before. The wait for an
  open editor or file dialog is the active tab's.
- One tab on screen at a time holds watchers and thumbnail work: a tab in the background keeps
  its listing, thumbnails and ratings in memory (so it is complete the moment it returns) and its
  folder is listed again behind the picture when it returns. Hidden files, grid options, places
  and private mode are the window's, not a tab's; quick folders and "ask before deleting" are read
  again when a tab comes to the front.
- Rust keeps one "view" per folder pane (views.rs): its folder in the allow-list, its own
  thumbnail tiers in the queue, its own watcher and open sequence. `suspend_view` (tab to the
  background) drops watcher and queue work but keeps the folder readable; `close_view` forgets it.
  Thumbnails asked for by path (filmstrip, duplicates) live while some open view shows their
  folder. `folder-changed` and `folder-watch-failed` name their view.

## Two folders side by side decisions (round 3)

- Every tab can show two folder panes side by side: the toolbar button (two columns), `F3`
  (as in Dolphin and Double Commander; `\` is taken by A-B repeat and needs AltGr on a Danish
  keyboard) or "Two folders side by side" in the palette. The second pane starts on the folder of
  the first and returns to its own folder the next time; you are in the pane that opened (as in
  Dolphin), since its folder is usually the next thing to change. Each pane is a full folder view: own
  folder, Back and Forward, selection, marks, saved view, thumbnails and watcher.
- One pane is active: the top bar, the address bar, the sidebar, the keys, the status line, the
  quick folders and Paste act on it. A press or keyboard focus in the other pane, or `F6`, makes
  that one active. The active pane's header (its folder name) is a value step lighter with the
  name in full strength; the other pane's selected tile has a grey ring, as an unfocused selection
  has in Explorer. No coloured frame.
- `F3` again closes the other pane: the pane you are working in stays, with its history; the
  closed one's folder is remembered for the next split.
- Between the panes: drag files or folders from one into the other (anywhere in the pane, or onto
  a folder tile there), or use "Copy to other pane" / "Move to other pane" in the file menu
  (`Shift+C` / `Shift+M`; `C` and `M` alone still ask where to). Drags follow the drop rules
  everywhere: same drive moves, another drive copies, Ctrl copies, Shift moves. Files from
  Explorer go into the pane they are dropped on. Every transfer has its usual Undo.
- The divider can be dragged, or focused and moved with Left / Right (2 % a press); a double-click
  or Home makes equal halves. The left pane keeps between 20 % and 80 %. The share, the split and
  both folders are remembered per tab and come back at the next start.
- Two panes need a window at least 970 px wide (`SPLIT_MIN_WIDTH`): with the sidebar open each
  pane then still shows two columns of default-size tiles. A window of about 1,040 px (a portrait
  monitor) can split. Narrower, the button is disabled ("the window is too narrow") and a tab that
  is split shows its active pane alone; it shows both again when the window is widened.
- The fullscreen viewer, the editors and the dialogs are the active pane's. A file opened from
  outside whose folder is in the other pane opens there, and that pane becomes the active one.
- A pane whose folder cannot be opened closes; the other one stays.

## Cloud files, hard disks and copying decisions

- Online-only files (OneDrive's "Free up space" and the like) are never downloaded by anything Lumen
  does on its own: thumbnails, sharp thumbnails, folder previews, dates and lengths, hover previews,
  neighbours, the next sound and the duplicate search leave them alone. Only opening, editing,
  copying or renaming by their contents reads them. Attributes tell which they are (cloud.rs).
- Their tile shows the picture Windows already has in its own cache, when it is at least 256 px, else
  a cloud and "Only online" (photos) or the usual icon (video, sound, folders). Sorting by date taken
  uses the modified time until the file is here. None of this is remembered, so everything appears
  once the file is downloaded (the folder's watcher reports that).
- The duplicate search says how many online-only photos it left out. A copy of an online-only file is
  not marked offline.
- Hard disks (the volume says it has a seek penalty; asked without administrator rights and remembered
  for a minute): the background reads at most eight photos at a time, and starts none while photos on
  the screen are being read. Decoding still uses every core. Eight was measured on a real disk: one
  or four at a time made a whole folder slower, fifteen made the screen wait. Solid-state
  disks, network shares and disks that do not say work as before (disk.rs).
- Copying: files up to 1 MB go up to four at once when both disks are solid-state or network shares,
  everything else one after the other. Measured in alternating pairs: 2,000 small files were faster
  every time, 5 MB photos only mostly, and 1 GB files not at all. Only writing and flushing the hidden
  temp file happens ahead; names, conflicts, the Recycle Bin, the journal and removing moved files
  still go item by item, in order. A copy made ahead is used only if the original has not changed since. When the disk runs full, the copies made ahead
  are removed and the rest goes one at a time (fileops/ahead.rs).
- Lower priority for background thumbnail workers was tried and left out: what is on screen came no
  faster, and the rest of the folder took about 15 % longer.

## Flipping and previews decisions

- Flipping through photos starts at low resolution and sharpens where the user stays: grid thumbnail,
  then a quick preview (1280 px), then the picture at the screen's size. The quick previews of ten
  photos ahead and three behind (ahead is the way the user is going) are kept ready on every step,
  also while a key is held; the sharp neighbours, two each way, only after 120 ms on one photo.
  Measured with 24-megapixel photos and a held key (30 a second): 44 of 44 shown at quick quality or
  better, 1 of 44 before; on a hard disk with nothing in memory 35 to 40 of 44, where a third had
  shown anything at all. Online-only files are left out. Letting the quick previews take turns on a
  hard disk made no difference and was left out.
- JPEGs are decoded (at 1/8, 1/4, 1/2 and full scale) and encoded by Windows' codec first. It is
  libjpeg-turbo with its SIMD code, which our own build lacks (it needs NASM), and gives the same
  pixels. Ours takes what Windows does not, and files that stop halfway: Windows fills in the
  missing part without saying so. Large resizes are shared between four threads. A sharp
  24-megapixel photo takes about 80 ms (was 144).
- The seek bar's preview asks for a frame after 60 ms of rest (was 180). HEVC frames come from FFmpeg
  first, as in the grid's hover preview, and FFmpeg really stops at the key frame now; it used to
  decode on to the time asked for. 4K HEVC: about 0.2 s from pointer to picture (was 1.35 s).
- Measured and left out: thumbnails packed together in one file instead of one file each (at most
  0.4 ms a thumbnail, the first time it is read), and work on startup (about 0.36 s, of which some
  0.24 s is Windows creating the webview and about 15 ms is Lumen's own setup).

## Films on a TV, small player and skip intro decisions (December 2026)

- TV: Chromecast and smart TVs with DLNA. Lumen looks for them only while the list is open, serves
  one film to the one TV's own address at a long random link, stops serving when the film is
  stopped, and remembers neither. The file is sent as it is when the TV takes it, otherwise ffmpeg
  converts it while it plays. Tested only with simulated TVs, never a real one.
- Small player (`O`): Lumen's own window without its frame, on top, in the corner of the screen it
  was on. Its place is not stored; leaving it gives the window back as it was.
- Skip intro: the intro is the sound an episode shares with the one next to it, so no list of series
  is needed. Off by default, because it reads the start of several episodes. Nothing is written to
  disk.

## Photos on map decisions (December 2026)

- Off until turned on in Settings > Privacy ("Photos on map"). Then ⋯ and the command palette have
  "Photos on map…" for the open folder, with its subfolders unless unticked. Nothing else shows it.
- Rust reads each photo's place from its EXIF when the map opens (8 at a time; online-only photos are
  left out) and groups them per zoom level. Places live in memory while the map is open and are
  dropped when it closes: no index, no history, nothing in the database.
- The map is OpenStreetMap's, fetched by Rust over WinHTTP and only while a map with photos is open.
  Its tile policy is followed: only tiles on screen, Lumen's own User-Agent, visible credit, tiles kept
  as long as the server says (`map` folder, 100 MB at most, Settings > Storage) and then checked
  with their ETag. Turning the setting off deletes them, since they show which areas were looked at.
- No map library and no bundled map: the view is about 150 lines of arithmetic (`src/map/mapModel.ts`).
- A click on a marker lists its photos under the map, newest first; a click on one opens it in the
  viewer, in its own folder. Videos are not placed.
