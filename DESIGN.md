# Lumen — Design

Calm, dark, media-first. The UI recedes; thumbnails and photos are the content.

## Tokens (`src/styles/tokens.css`)

| Token | Value | Use |
|---|---|---|
| `--bg` | `#0e0e0f` | App background, behind thumbnails (also the alpha-flatten colour for thumbs) |
| `--surface` | `#17171a` | Top bar, start-screen lists |
| `--surface-2` | `#222226` | Controls, hover, selected chip, placeholder tiles |
| `--folder-front`, `--folder-back` | `#2c2c31`, `#4a4a54` | Folder tiles only: the front, and the tab behind it |
| `--text` | `#ececf0` | Primary text |
| `--text-muted` | `#a3a3ad` | Secondary labels |
| `--accent` | `#8fb3ff` | Selection and keyboard focus only |
| `--danger` | `#ff8a80` | Error messages |
| `--radius` | `6px` | All corners |
| `--gap` | `6px` | Base spacing unit |
| `--grid-gap` | `10px` | Between the grid's tiles and around them (`GAP` in `src/app/layout.ts`) |
| Tile size | `80–520px`, default `170px` | Free size (`thumbSize` in px; old views stored 0/1/2 = 120/170/240). Ctrl + wheel, Ctrl + `+`/`-`/`0`, or the Size slider. Thumbnails are rendered at 480px |
| `--font` | `"Segoe UI Variable Text", "Segoe UI", system-ui` | Everything |

Contrast (WCAG): `--text-muted` on `--surface-2` 6.34:1, on `--surface` 7.16:1, on `--bg` 7.72:1;
`--text` on `--surface-2` 13.45:1; `--accent` on `--surface-2` 7.59:1; `--danger` on `--surface` 7.84:1.
All text is at least 4.5:1.

## Type

Base size `clamp(12px, 11.2px + 0.1vw, 14px)`; small quiet labels, one weight step for headings
(600). No uppercase tracking, no display fonts.

Every size follows Windows' text size (`--text-scale`, at most 1.5): the base size is multiplied by
it and every other font size is in `rem` (1rem = 16px at 100 %) or `em`, never `px`. Labels: 10px
= `0.625rem`, 11px = `0.6875rem`, 12px = `0.75rem`. Subtitles keep their own size setting (px).

## Rules

- Surfaces are separated by value steps (`--bg` < `--surface` < `--surface-2`), never borders,
  shadows or blurs.
- No glassmorphism, no glow, no box-shadow, no gradient fills, no side-stripe accents.
- The accent marks selection (selected chip, selected tile, slider thumb) and keyboard focus
  (`:focus-visible` 2px outline, 2px offset). It is never used as decoration or for primary buttons.
- Errors use `--danger` text on the existing surface, no coloured panels.
- Thumbnails sit directly on `--bg` with even `--grid-gap`.
- Icons are inline SVG, 16px, 1.5px stroke, `currentColor`; icon-only buttons carry `aria-label`.
- Every interactive element is keyboard reachable with a visible focus ring; hit targets 28px+.
- Motion: none beyond 120ms colour transitions; respect `prefers-reduced-motion`.

## Editor (piece 2, `src/styles/app.css`)

Layout: grid with the bar and stage on the left, the edit panel on the right, the filmstrip along
the bottom. Same tokens and rules as above; no new colours.

| Element | Value |
|---|---|
| Edit panel width | `clamp(272px, 22vw, 320px)` on `--surface`; padding `calc(var(--gap) * 2)` vertical, `calc(var(--gap) * 2.5)` horizontal (12px / 15px); sections `calc(var(--gap) * 4)` (24px) apart |
| Crop frame | 1px border `rgb(236 236 240 / 0.85)`; rule-of-thirds lines 1px at 0.4 alpha |
| Crop handle | visible 8px square in `--text` with a 1px `rgb(14 14 15 / 0.7)` outline; hit area 28px square at corners, a 16px-thick strip centred on each edge (inset 14px from the corners) |
| Crop dim | outside the crop is dimmed to 40 % by the preview shader (`src/editor/shaders.ts`, `u_mode` 0); the frame itself is drawn by `CropFrame.tsx` |
| Mark badge (grid) | 20px filled `--accent` circle at top 6px / right 6px with a 14px check in `--bg`; the marked tile also gets the tile ring |
| Edited dot (grid) | 9px `--text` dot at top 8px / left 8px with a 1.5px `--bg` outline |
| Filmstrip | 72px high on `--bg`, items 6px from the top, current item 2px `--accent` inset outline |
| Filmstrip state dot | 9px at top 5px / right 5px: edited = filled `--text`, saved/re-encoded = `--bg` fill with a 2px `--text` ring, failed = filled `--danger`; each also has a text label |
| Mark bar | `--surface` strip, padding `var(--gap)` vertical and `calc(var(--gap) * 2)` horizontal, count in `--text-muted` |
| Panel sections | Light and Color headings carry a quiet `chip` "Auto" (named "Auto light and color" / "Auto white balance" for screen readers), Crop one "Auto straighten", on the right (28px high); the heading row is a flex row, min 28px. Order: Crop, Borders, Presets, Light, Color, Curve |
| Presets | A `chips` row like the crop formats; your own preset's chip is followed by a 28px `chip chip-icon` remove button (x, aria-label "Delete preset name"); removing asks in one row ("Delete preset name?", Delete, Cancel). "Save current…" opens a name field with a Save button in one row |
| Curve | Channel chips (RGB, Red, Green, Blue, Reset) over a square plot on `--bg` with `--radius`: quarter grid and diagonal 1px `--surface-2`, the curve 1.5px `--text`, points 8px `--text` dots in 28px hit circles; focus ring 2px `--accent` around the point. While the image is not editable the curve and dots are `--text-muted` and take no input (no tab stops) |
| Histogram | Fixed above the scrolling panel: 48px plot on `--bg`, `--radius` corners, brightness bins filled `--text-muted` (square-root scale); a 12px `--text-muted` note ("No clipping" / "Shadows clipped 0.4 %"); "Clipping" chip toggles (J) |
| Clipping warning | In the preview shader only: clipped highlights `--danger`, crushed shadows `--accent` (the one place the accent marks content, as a warning, on demand) |
| Stage pill | 12px `--text` on `--surface-2`, 2px 8px padding, `--radius`; "Before" / "After" top corners, level-tool hint top centre, crop size `W × H px` bottom centre of the frame while dragging |
| Before/after divider | 1px `rgb(236 236 240 / 0.85)` line in a 28px-wide hit area, `ew-resize`, role separator; arrows move it 2 % (Shift 10 %), focus ring inset |
| Crop overlays | 1px `rgb(236 236 240 / 0.4)` SVG lines (non-scaling stroke): thirds, 6×6 grid, golden ratio, diagonals; a 1/8 grid while straightening; shown while dragging and for 1.2 s after `O` |
| Level tool | Crosshair cursor over the stage; the drawn line 1px `rgb(236 236 240 / 0.85)` |
| Save bar | Field rows (12px label, control on the right): Save as, Subfolder, Format, Size, Metadata, then Quality when lossy |
| Zoom | A stage pill bottom-left ("100 %") while zoomed; `grab` cursor over the stage while Space is held |
| Video timeline | 36px bar under the video editor's stage: 28px `--surface-2` lane (radius 4px), frames along the video drawn in the lane (one 64 x 28 tile per 64px, made in Rust), cut-out stretches dimmed with `rgb(14 14 15 / 0.6)`, kept parts as `--accent` at 28 % (18 % over the frames; a selection), playhead 2px `--text`; a handle at each end of each part: 28px-wide hit area around a 4px `--text` bar (radius 2px, `--text-muted` when disabled), `ew-resize` cursor, 2px `--accent` focus ring |
| Video transport | Two rows on `--surface`: play, timeline (with a 40px waveform under it when the video has sound), position as `m:ss.mmm`; then the part label in `--text-muted`, start / end time fields (`11ch`, tabular figures), Start here, End here, Split, Cut out and Save frame (16px icons) |

## Start screen: Continue watching (`src/styles/shell.css`)

Three cards a row (two below 760px) on `--bg`: a 16:9 frame with `--radius` on `--surface-2`, a 4px
progress bar along its bottom edge (`--text` on `rgb(14 14 15 / 0.7)`; not the accent, which is for
selection and focus), the name on one line, the time left in `--text-muted` at `0.75rem`. The 28px
remove button (`--surface`, top right) shows on hover and keyboard focus.

## Files & tags (piece 3, `src/styles/app.css`)

| Element | Value |
|---|---|
| Rating badge (grid) | bottom 6px / left 6px on `--bg`, `--text` stars at 11px, 1px letter spacing |
| Rejected tile | tile art at 45 % opacity (play mark and duration badge stay full); a `--danger` ✕ in the rating badge |
| Cut tile | the picture or icon at 35 % opacity while the file or folder waits for a paste (as Explorer); the name (`--text` on `--surface`), badges, play mark and "Needs … Extension" notes keep full contrast; the tile's label adds "cut" |
| Viewer overlay | stars in `--accent`, "Rejected" in `--danger`, tags as chips |
| Menu | `--surface-2`, 4px padding, items 28px high, focused item `#2c2c31`, hints and arrows `--text-muted`, dividers 1px `--surface` |
| Dialog | `--surface-2` card, width `min(520px, 100vw − 32px)`, padding `calc(var(--gap) * 3)`, scrim `rgb(14 14 15 / 0.6)`; buttons on `--surface`; destructive buttons use `--danger` text |
| Toast | see "App shell" below (one stack for every message) |
| Drop target | 2px `--accent` inset outline on the folder tile or breadcrumb segment |
| Drag ghost | small `--surface-2` label next to the pointer ("Move 3 files to Ferie") |
| Explorer drop overlay | 2px dashed `--accent` border over the grid, `rgb(14 14 15 / 0.7)` fill, "Copy here" / "Move to Ferie" (the folder tile under the pointer, which also gets the drop-target outline); "Open" over the viewer |
| Inline rename | 24px field on `--bg` with a 1px `--accent` border over the tile name; error text `--danger` below; folders select the whole name |

## File operations (round 2, `src/fileops/fileops.css`)

| Element | Value |
|---|---|
| Job strip | bottom left, 16px in, 72px up (above the toast), `min(440px, 100vw − 32px)`, `--surface-2`, radius `--radius`; one line "Copying 12 of 340 to Ferie · 85 MB/s · 2 min left" (ellipsis) with "· 2 more waiting" in `--text-muted`; a 4px bar in `--text-muted` on `--surface`; Cancel is a 28px icon button (16px ✕, 1.5px stroke, `aria-label` "Cancel copying"); shows only after 400 ms, so quick moves never flash it; the strip is a `group` named by the job, and one visually hidden `status` line announces the job's label once (the changing line and bar are outside it; the toast announces the end) |
| Conflict question | a plain table "Existing / This one" (picture size, size, changed), 12px `--text-muted` labels, the larger or newer value in `--text` and the other in `--text-muted`, tabular figures; one summary line ("This one is newer and larger."); under the buttons, a 1px `--surface` rule and "This and the remaining N:" with Skip identical / Replace if newer / Replace if larger; for a folder the title says "A folder named …" and the danger button reads Merge; a file and a folder of one name show no Replace |
| Delete question | Recycle Bin: confirm focused, "Don't ask again" checkbox; permanent (Shift+Delete, drives without a bin): Cancel focused, the confirm in `--danger` |
| New folder dialog | `min(420px, 100vw − 32px)`; one 30px field on `--bg` with a 1px `--surface` border (`--accent` outline on focus), label 12px `--text-muted`, problems in `--danger` below |
| Blank-area menu | the normal Menu: Paste, New folder, hidden files, Refresh, Properties |
| Quick strip | above the grid once a quick folder is set: 36px row with a 1px `--surface` rule below; 28px slots on `--surface` (hover `--surface-2`), the slot number in `--text-muted` then the folder name (ellipsis, max 180px); a drop target like folder tiles (2px `--accent` inset outline); a chevron folds it to "Quick folders", a pencil opens Quick folders… |
| Duplicates warning | one `--danger` line above the buttons when every copy of a group is ticked |
| File history | `min(560px, 100vw − 32px)`; rows ≥ 32px with a 1px `--surface` rule: label (ellipsis), time in 12px `--text-muted` tabular figures ("Today 14:05"); undone rows muted with "Undone ·"; one Undo button on the row Ctrl+Z acts on, one Redo on the row Ctrl+Y acts on |

## Viewer, sound and movie mode

| Element | Value |
|---|---|
| Top bar | Two rows: navigation, path (kept scrolled to the current folder), search; then type filters and rating (left), sort, Edit and Size (right). Private mode icon and a ⋯ menu (default app, hidden files) sit with navigation |
| Tile names | Always shown under video and sound tiles; images show theirs on hover or selection |
| Listening view | Cover (`--surface` square, `--radius`), title 600 weight, "Artist — Album (Year)", track line and format line in `--text-muted`, waveform seek bar: played `--text`, unplayed `--wave-rest` (`#5d5d66`, a token), outside a trim or in a cut `--surface-2`, playhead `--text`; while the sound is read the columns grow from the left over a flat line |
| Spectrum (sound info) | Full panel width, 140px high on `--bg` with `--radius`: dark (`--bg`) to light (`--text`) for quiet to loud, no colour scale; 100 Hz / 1.0 kHz / 10.0 kHz marks as 11px `--text-muted` labels on `--surface` at the left edge; the reached frequency as a `--text-muted` line below |
| Tag form (sound info) | Rows of a 6.5em `--text-muted` label and a 28px `.field` (`--surface-2`, `--text`); Track and Disc as "n of m" pairs; an invalid number gets a 1px `--danger` outline and one `--danger` line of text; Save tags and Cancel below; after a save "Tags saved." in `--text-muted` with Undo |
| Sound queue buttons | Repeat (the repeat icon, a small 1 inside for "this sound") and Shuffle as 30px icon buttons in the viewer bar for sounds, pressed = `--surface-2` with `--accent` icon |
| Sound editor waveform | Fills the stage at `min(60%, 320px)`; trim handles are a 2px `--text` line with a 10 × 16px `--text` tab at the top (inside the kept part) in a 28px hit area, `ew-resize`; the marked part (Shift + drag) is `--accent` at 22 % behind the columns; fades scale the columns and are drawn as a 1.5px `--text-muted` line (full level at the top); zoom shows the visible range as text in the transport |
| Sound editor panel | Volume, Normalize chip and a loudness note; "Peaks clip by N dB" in `--text` (no colour); Fades; then Speed, Format, Bitrate or Bit depth, Channels, Sample rate (rows only when there is a choice), Save as, a note with length and estimated size. The transport wraps: play, time (m:ss.mmm), zoom −/+, then Trim silence / Start here / End here, or Cut / Keep only while a part is marked |
| Movie mode | Pure black viewer; top overlay and controls are solid `rgb(0 0 0 / 0.6)` bars over the picture that hide when idle (not while the pointer rests on them); subtitles lifted 56px above the controls |
| Movie badges | In the movie-mode top bar before the position: "4K", "HDR10" / "HDR10+" / "HLG" / "Dolby Vision", "10-bit", "Atmos", "5.1" / "7.1"; 12px `--text` on `--surface-2`, 4px corners, 20px line, 4px apart |
| Image size | The photo's real pixel size ("6000 × 4000", from the file, not the scaled preview) in `--text-muted` before the position, 12px gap |
| Video stage | The area above the controls (whole screen in movie mode), `overflow: hidden`; the video is placed in it by the picture mode (Fit, Fill, 1:1 pixels, forced 16:9 / 4:3 / 2.35:1 / 1.85:1, zoom 100–400 %); a picture larger than the stage shows the grab cursor and pans by drag. Brightness / contrast / saturation are a CSS filter, left off at 0 |
| Subtitles | Drawn by Lumen in a layer at 4 % from the stage bottom (the track itself is hidden), so they stay on screen in every picture mode: white on `rgb(0 0 0 / 0.6)` per line, line height 1.3, `pre-line`; sizes Small `clamp(14px, 0.75rem + 0.8vw, 28px)`, Normal `clamp(18px, 1rem + 1.2vw, 40px)`, Large `clamp(22px, 1.25rem + 1.6vw, 52px)`, Huge `clamp(28px, 1.5rem + 2.3vw, 68px)` (remembered) |
| On-screen display | `--surface` pill (4px × 10px padding, `--radius`, tabular numbers) at top 54px / left 18px for 1.2 s: "Volume 60 %", "Muted", "+5 s · 1:23:04", "Speed 1.5×", "Sound: Dansk · AAC stereo", "Subtitles: …", "A-B repeat 1:02 – 1:30", "Subtitle delay +200 ms" (with no track on: "Subtitle delay +100 ms · no subtitles shown"), "Aspect: Fill", "Chapter 3 · Title"; `aria-live="polite"` |
| Player notes | Column at the top centre (48px down, 6px apart) holding the resume note and sound notes ("Preparing Dolby Digital Plus 5.1 sound… 35 %", "This sound (Dolby Digital Plus) needs FFmpeg"): `--surface` pills, 6px × 15px padding |
| Resume note | `--surface` pill in the player notes with a Start over button, 6 s |
| Seek bar | Chapter starts as 2 × 5px `--text-muted` ticks just under the track; the A-B part as a 3px `--text-muted` bar under the track with 10px "A" / "B" labels above it; positions leave the thumb's 8px half free at both ends |
| Seek preview | On hover: `--surface` card above the bar (10px gap, `--radius`), a 240px frame (taken every 2 s, 60 ms debounce, black while loading), the time in tabular numbers and the chapter in 12px `--text-muted`; sound shows a 160px card without a frame |
| Player settings | Opened with P or the sliders button at the end of the controls: `--surface` panel at the bottom right (18px in, 64px up), `min(320px, 100% − 36px)` wide, scrolls within the window; sections Sound, Subtitles, Picture, Window 18px apart, titles 600 weight; checkboxes 16px with `--accent`, rows 28px; hints 12px `--text-muted`; size choices are chips (selected = `--surface-2` with `--accent` text) |
| Go to time | The standard dialog, `min(380px, 100vw − 32px)` wide: one field ("1:23:45, 83:45, 4500 or 50%"), the current time in `--text-muted`, problems in `--danger`, Cancel and Go |
| Track menus | Sound track and subtitles selects in the controls, one rule for both: a 12px `--text-muted` name ("Sound", "Subtitles") 6px before the select, the options without a prefix; the selects keep `aria-label` "Sound track" / "Subtitles" |
| Media icons | Mute toggles the speaker icon to a speaker with a cross; settings is a two-slider icon; both 16px, 1.5px stroke, 30px buttons |
| Folder tile | Drawn as a folder, so it never looks like a photo or video: a `--folder-back` tab (44 % wide) and 3px top edge, a `--folder-front` front with the name centred at the bottom, and between them a small square preview (8 % padding, 3px radius). The preview is a mosaic of up to 4 pictures with 4px `--bg` gaps (1 full, 2 halves, 3 as one half + two quarters, 4 as 2 × 2), cover-cropped; without pictures the 32px folder icon in `--text-muted` |
| Video tile | A play mark in the middle of the picture, so it is never taken for a photo: a circle 26 % of the tile wide (32–64px), `rgb(14 14 15 / 0.72)` with a 2px `--text` rim (seen on dark and light frames alike) and a filled play triangle in `--text`; also on videos without a thumbnail. Tiles under 130px: 24px in the top left corner, clear of the duration badge. Hidden while the hover preview shows |
| Tile ring | selected (also the file last open in the viewer and the folder last left), marked and drop-target tiles: a 2px `--accent` ring drawn over the picture (`::after`); only marked tiles have the check |
| Info panel | `--surface` column on the right, `clamp(260px, 22vw, 320px)`; the image (or player) and overlay shrink to make room; labels `--text-muted`, values `--text`. Videos and sound: sections (File, Video, Sound 1…, Subtitles) with 600-weight titles; notes such as "HDR video: turn on HDR in Windows display settings for full brightness" on a `--surface-2` block |
| Slideshow note | `--surface` pill at the bottom centre with seconds select and Stop; fades with the overlay when idle |
| Shortcut overview | Dialog up to 980px wide, three columns of groups; keys as `kbd` on `--surface`, 4px corners |
| Photo layers | Thumbnail, fit picture and full resolution share one box in real image pixels; each is revealed (opacity) only after decoding, no transition |
| Checkerboard | Only under transparent photos: a sibling at the picture's on-screen rectangle clipped to the view, `#9a9a9a`/`#b8b8b8` 8px squares at any zoom (also in compare panes) |
| Text in a photo (W) | The lines found are tinted `--accent` at 18 % (here the accent means "can be selected"), the selection 32 % more; I-beam cursor over them. A `--surface` pill at the bottom centre, 72px up (above the toasts), that does not fade and replaces the zoom readout: "Reading the text…", then "Drag over the text to select" / "3 words selected", Copy all or Copy, and Done. No button in the top bar: only W and "Select text" in the context menu |
| Zoom readout | `--surface` pill, `--text`, bottom centre 24px up, tabular figures ("100 %"); fades with the overlay, hidden during a slideshow |
| Viewer chips | "Enlarge small" (photos) and "Linked zoom" (compare) are `.chip` toggles with `aria-pressed`; "Rotated view, not saved" is `--text-muted` text in the overlay |
| Compare grid | 2 photos side by side; 3–4 in a 2 x 2 grid, 2px `--bg` gaps; active pane 2px `--accent` outline drawn above the picture |
| Slideshow note | Adds a Shuffle chip and Pause/Resume button; the label reads "Paused" while paused |
| Histogram | Top of the photo info panel: 64px tall, full width, `--surface-2` box with `--radius`; red, green and blue as half-transparent areas mixed with `screen`, brightness as a 1px `--text-muted` outline; "Clipped: shadows 0.4 %, highlights 1.2 %" below in `--text-muted` when any |
| All details | A `details` disclosure at the end of the info panel ("All details (42)", 28px `--text-muted` summary, `--text` on hover) listing every EXIF tag as label / value rows |
| Paused animation | "Frame 12 / 48, paused" as `--text-muted` hint text in the overlay, like "Page 2 / 7" |

## Library grid and browsing (round 2)

| Element | Value |
|---|---|
| Places sidebar | Left of the grid on `--surface`, `clamp(180px, 15vw, 240px)` wide; below 720px window width it opens over the grid (absolute, full height, `min(240px, 100vw - 48px)`, same `--surface`, no shadow) only when asked for; section titles 12px 600 `--text-muted`; rows 28px, 16px icons in `--text-muted`, label ellipsised; hover `--surface-2`; the open folder `--surface-2`, 600 weight, icon in `--accent`; drop target as elsewhere (2px `--accent` inset outline) |
| Sidebar toggle | Icon button (panel icon) with the navigation buttons, `aria-pressed` |
| Address field | Replaces the breadcrumb: 30px `--bg` field; suggestions in a `--surface-2` list 4px below (28px rows, max 320px, scrolls), highlighted row `#2c2c31` with a 1px `--accent` inset outline |
| Back menu | The standard menu, folder names with the full path as tooltip |
| Rubber band | 1px `--accent` border, `rgb(143 179 255 / 0.12)` fill, 2px corners, no shadow |
| Tag filter | Same select as the rating filter, "Any tag" then "Name (count)" |
| Status strip | 28px `--surface` strip under the grid, `--text-muted`, tabular numbers |
| Sharp thumbnails | No visual change: the 480 px picture is swapped for the 1024 px one when it has loaded |
| Video hover preview | The frame under the pointer replaces the poster inside the tile's picture area (same `contain` fit on `--bg`), under the duration badge, rating and check; the play mark is hidden meanwhile. Position line: 3px track along the top edge, `rgb(14 14 15 / 0.6)`, filled from the left to the pointer in `--text` (2px inside the edge on selected and marked tiles, clear of the ring); no knob, no time label, no animation. Only when a preview takes longer than 0.4 s: "Loading…" in the middle of the picture, `--text-muted` on `--bg` (7.72:1), 1px 6px padding, `--radius`; no spinner. Forced colours: track `Canvas`, fill `CanvasText` |
| Raw without codec | Broken-image tile with "Needs Raw Image Extension" and the Store button, as for HEIF |
| Online-only photo | Neutral tile with a cloud (16 px set, 24 px here) and "Only online" in muted text; not an error, no button |

## App shell (`src/styles/shell.css`)

| Element | Value |
|---|---|
| Toast stack | bottom centre, 24px from the edge, z-index 50 (above the viewer), up to 3 toasts 6px apart, newest at the bottom. Each toast `--surface-2`, min 40px high; error text `--danger`; action (Undo, Retry) and Dismiss buttons on `--surface`; timers pause on hover/focus; errors are `role="alert"` |
| Booting | only `--bg` until the first screen is decided (the window is hidden until then) |
| Settings | Dialog `min(720px, 100vw − 32px)` × `min(560px, 100vh − 64px)`; section list 150px on the left (tabs 30px, current one `--surface` with `--accent` text), labelled rows on the right (label + muted hint, control); no cards. Below 760px the sections become a wrapping row and rows stack |
| Settings: Places | Pinned folders that are away: a title with a muted hint, then rows of at least 38px parted by a 1px `--surface` rule: the name in `--text` over the full path in `--text-muted` (wraps anywhere, never cut), Unpin (a `.btn`, named "Unpin name, path") on the right; none left: one muted line. Recent folders: a normal row with "Clear recent folders…", which turns into the question, Clear and Cancel in the same row (focus on Cancel), like deleting a preset (`src/places/placesSettings.css`) |
| Command palette | Dialog 600px wide, 12vh from the top; 36px input on `--surface`; results 36px with the group in `--text-muted` under the title and the shortcut or folder on the right; active result `#2c2c31` with a 2px inset `--accent` outline |
| Start screen | title and actions centred, then Places (32px `--surface` buttons with 16px icons, wrapping) and Recent (name in `--text`, parent in `--text-muted`, missing ones muted with "Not found", 30px remove button; the standard menu on a row) in a 640px column |
| Grid background menu | the standard Menu at the pointer: Paste, New folder, Refresh, Sort by, order, hidden files, Select all, Show in Explorer, Copy folder path, Properties |
| Narrow windows | below 760px: the info panel overlays the picture, the editor panel is `clamp(240px, 34vw, 320px)`, the shortcut overview has one column, the Size label hides |
| Contrast themes | `forced-colors: active`: controls get a 1px `ButtonText` border; pressed chips, the current settings tab and the active palette row use `Highlight`/`HighlightText`; selected and marked tiles, the current filmstrip item and the active compare pane get a 2px `Highlight` outline, marked tiles a second inner `HighlightText` ring; pictures and video keep their colours |
| Chrome text | top bar, mark bar, toasts and overlays are `user-select: none` |

## Tabs and panes (`src/tabs/tabs.css`)

| Element | Value |
|---|---|
| Tab strip | 36px row on `--bg` above the top bar (`--tabstrip-h`); hidden under the viewer and the editors |
| Tab | 28px, `--radius` on all corners, 2px apart; `flex: 0 1 220px`, at least 104px, then the strip scrolls sideways (no scrollbar; the wheel scrolls it). Name ellipsised, 10px left padding. Inactive: `--text-muted` on `--bg`; hover: `--surface` and `--text`; active: `--surface-2` and `--text`. No underline, stripe or accent on the active tab |
| Close and new tab | 28px square buttons, 12px × and 16px + in `--text-muted`; hover `#2c2c31` (on the active tab `--surface`) / `--surface-2`, `--text`. The × shows on the active tab and on the one under the pointer |
| Drop on a tab | as every drop target: 2px `--accent` inset outline |
| Split button | Icon button (two columns) after the sidebar toggle, `aria-pressed` |
| Panes | side by side under the quick folders; the left one `--split` of the width (20–80 %), an 8px `--surface` divider between them (hover and drag `--surface-2`, `col-resize`, focusable separator) |
| Pane header | 28px, folder name ellipsised; other pane `--surface` with `--text-muted`, active pane `--surface-2` with `--text` 600. Only while two panes show |
| Selection in the other pane | the selected tile's ring is `--text-muted` instead of `--accent` (marked tiles keep `--accent`) |
| Drop on a pane | the whole pane gets the 2px `--accent` inset outline |
| Contrast themes | the active tab gets a 2px `Highlight` outline; the active pane's header is `Highlight` / `HighlightText`, the divider `ButtonText` |

Contrast: `--text-muted` on `--bg` 7.72:1 (inactive tab), on `--surface` 7.16:1 (other pane's
header); `--text` on `--surface-2` 13.45:1 (active tab, active pane's header). The grey selection
ring (`--text-muted` on `--bg`) is a graphic at 7.72:1.

## Photos on map (`src/map/map.css`)

| Element | Value |
|---|---|
| Dialog | the window less 32 px × 64 px; one bar (Include subfolders, status in `--text-muted`, Close), then the map on `--bg` |
| Map | OpenStreetMap's light tiles turned dark with one filter (lightness inverted, hues kept, saturation 0.45), so the photos are the brightest thing |
| Marker | 48px photo with a 2px `--text` edge and `--radius`; `--accent` edge while its photos are listed; count in a 20px `--surface` label at its top right corner |
| Photo strip | under the map only after a click on a marker: count, "Zoom to them" when they can part, 96px pictures in one scrolling row |
| Credit | "© OpenStreetMap contributors", 11px `--text-muted` on `--surface`, bottom right, always visible |
