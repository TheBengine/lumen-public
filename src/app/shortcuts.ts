// Every keyboard shortcut, as the shortcut overview (?) lists them. Keep in step with the key
// handlers: viewer/keys.ts, app/fileKeys.ts, app/browseKeys.ts, editor/editorKeys.ts,
// editor/video/videoKeys.ts, audio/editorKeys.ts, grid/Grid.tsx, app/App.tsx, tabs/tabKeys.ts, app/paneKeys.ts,
// app/useGlobalShortcuts.ts; app/actions.test.ts checks the command palette's keys against it.

export interface Shortcut {
  keys: string[];
  does: string;
}

export interface ShortcutGroup {
  title: string;
  items: Shortcut[];
}

export const SHORTCUTS: ShortcutGroup[] = [
  {
    title: "Everywhere",
    items: [
      { keys: ["?"], does: "Show these shortcuts" },
      { keys: ["Ctrl", "K"], does: "Find any command or folder" },
      { keys: ["Ctrl", ","], does: "Settings" },
      { keys: ["Ctrl", "F"], does: "Search names in this folder (Enter: to the first match)" },
      { keys: ["Ctrl", "Shift", "F"], does: "Search the library (folders, ratings, tags, edits)" },
      { keys: ["Ctrl", "H"], does: "Show or hide hidden files" },
      { keys: ["Ctrl", "Shift", "P"], does: "Private mode (black in recordings)" },
      { keys: ["Alt", "←"], does: "Back (Alt → forward; also the mouse side buttons). In the viewer: to the grid" },
    ],
  },
  {
    title: "Tabs and panes",
    items: [
      { keys: ["Ctrl", "T"], does: "New tab" },
      { keys: ["Ctrl", "W"], does: "Close the tab (the last one closes Lumen)" },
      { keys: ["Ctrl", "Shift", "T"], does: "Reopen the tab closed last" },
      { keys: ["Ctrl", "Tab"], does: "Next tab" },
      { keys: ["Ctrl", "Shift", "Tab"], does: "Previous tab" },
      { keys: ["Middle-click"], does: "A folder, a sidebar row or a path segment: open it in a new tab. A tab: close it" },
      { keys: ["F3"], does: "Two folders side by side (again: close the other pane)" },
      { keys: ["F6"], does: "Go to the other pane" },
      { keys: ["Shift", "C"], does: "Copy to the other pane" },
      { keys: ["Shift", "M"], does: "Move to the other pane" },
    ],
  },
  {
    title: "Grid",
    items: [
      { keys: ["Arrows"], does: "Move the selection (Page Up / Down: a screen)" },
      { keys: ["Shift", "Arrows"], does: "Mark a range of files" },
      { keys: ["Space"], does: "Mark or unmark (while marking)" },
      { keys: ["Enter"], does: "Open" },
      { keys: ["Backspace"], does: "Up one folder" },
      { keys: ["F5"], does: "Refresh the folder" },
      { keys: ["Ctrl", "L"], does: "Type an address (also Alt D, F4; Tab completes)" },
      { keys: ["Ctrl", "B"], does: "Show or hide the places sidebar" },
      { keys: ["Ctrl", "D"], does: "Pin or unpin the open folder in the sidebar" },
      { keys: ["Shift", "F10"], does: "On a sidebar row or a recent folder: its menu, with Remove from recent (also the Menu key)" },
      { keys: ["Right-click Back"], does: "Jump several folders back" },
      { keys: ["Ctrl", "Wheel"], does: "Bigger or smaller thumbnails (Ctrl + / −, Ctrl 0 resets)" },
      { keys: ["Hover"], does: "On a video: move across the thumbnail to look through it" },
      { keys: ["E"], does: "Mark images to edit" },
      { keys: ["Ctrl", "A"], does: "Select all (marks every file)" },
      { keys: ["Ctrl", "Space"], does: "Mark or unmark the selected file or folder" },
      { keys: ["Ctrl", "Click"], does: "Mark or unmark a file" },
      { keys: ["Ctrl", "Drag"], does: "Draw a rectangle that marks the files it touches, also from on a file (Esc puts the marks back)" },
      { keys: ["Right-click"], does: "On empty space: paste, new folder, refresh, sort, hidden files" },
    ],
  },
  {
    title: "Files",
    items: [
      { keys: ["1", "–", "5"], does: "Rate; 0 clears" },
      { keys: ["X"], does: "Reject or un-reject" },
      { keys: ["T"], does: "Tags" },
      { keys: ["M"], does: "Move to…" },
      { keys: ["C"], does: "Copy to…" },
      { keys: ["Shift", "1", "–", "9"], does: "Move to a quick folder" },
      { keys: ["F2"], does: "Rename, also folders (Shift F2: rename many)" },
      { keys: ["Delete"], does: "Move to the Recycle Bin (Ctrl Z brings files back)" },
      { keys: ["Shift", "Delete"], does: "Delete permanently (always asks)" },
      { keys: ["Ctrl", "Shift", "N"], does: "New folder" },
      { keys: ["Alt", "Enter"], does: "Properties" },
      { keys: ["Ctrl", "C"], does: "Copy (Ctrl X: cut; cut files are dimmed until pasted)" },
      { keys: ["Ctrl", "V"], does: "Paste" },
      { keys: ["Ctrl", "Shift", "C"], does: "Copy the path" },
      { keys: ["Ctrl", "Alt", "C"], does: "Copy the picture itself (Ctrl V pastes a screenshot as a PNG)" },
      { keys: ["Ctrl", "Z"], does: "Undo" },
      { keys: ["Ctrl", "Y"], does: "Redo" },
      { keys: ["Shift", "F10"], does: "File menu (right-click empty space: Paste, New folder)" },
    ],
  },
  {
    title: "Viewer",
    items: [
      { keys: ["←", "→"], does: "Previous / next file (also Ctrl + Page Up / Down)" },
      { keys: ["Esc"], does: "Back (leaves movie mode and fullscreen first)" },
      { keys: ["Enter"], does: "Fullscreen (also F11)" },
      { keys: ["E"], does: "Edit" },
      { keys: ["I"], does: "Info (photos, videos and sound)" },
      { keys: ["S"], does: "Slideshow" },
      { keys: ["K"], does: "Compare with the next photo (Tab switches side)" },
      { keys: ["Shift", "K"], does: "Add a photo to compare (up to four; L links the zoom)" },
      { keys: ["Ctrl", "E"], does: "Screenshot to the Screenshots folder" },
    ],
  },
  {
    title: "Photos",
    items: [
      { keys: ["+", "−"], does: "Zoom in / out (also the wheel)" },
      { keys: ["Ctrl", "0"], does: "Fit to the window (Ctrl 1: 100 %)" },
      { keys: ["↑", "↓"], does: "Pan when zoomed (Shift ← / →: sideways)" },
      { keys: ["Space"], does: "Next photo (Backspace: previous); pauses an animated GIF, WebP or PNG" },
      { keys: ["D", "F"], does: "Animated images: one frame back / forward (Space plays again)" },
      { keys: ["Home", "End"], does: "First / last file" },
      { keys: ["Page Up", "Page Down"], does: "Previous / next TIFF page (files when there are none)" },
      { keys: ["R"], does: "Rotate the view (Shift R: left); not saved" },
      { keys: ["Ctrl", "Shift", "E"], does: "Copy the visible part as a picture" },
      { keys: ["W"], does: "Select and copy text in the picture (Ctrl A: all of it, Ctrl C copies)" },
      { keys: ["Space"], does: "Slideshow: pause / resume" },
    ],
  },
  {
    title: "Video and sound",
    items: [
      { keys: ["Space"], does: "Play / pause" },
      { keys: ["D", "F"], does: "One frame back / forward" },
      { keys: ["Shift", "←", "→"], does: "5 seconds back / forward (Ctrl: 30 s)" },
      { keys: ["↑", "↓"], does: "Volume (also the mouse wheel)" },
      { keys: ["Ctrl", "M"], does: "Mute" },
      { keys: ["−", "+"], does: "Slower / faster (Z: normal speed)" },
      { keys: ["Home"], does: "Back to the start" },
      { keys: ["Ctrl", "G"], does: "Go to a time (1:23:45, 83:45, 4500 or 50%)" },
      { keys: ["Page Up", "Page Down"], does: "Previous / next chapter (files when there are none)" },
      { keys: ["[", "]"], does: "A-B repeat: set A / set B (\\ clears)" },
      { keys: ["Ctrl", "F1", "F2"], does: "Subtitles 100 ms earlier / later (F2 alone renames)" },
      { keys: ["A"], does: "Aspect: Fit, Fill, 1:1 pixels, 16:9, 4:3, 2.35:1, 1.85:1" },
      { keys: ["R"], does: "Turn the film right (Shift R: left); not saved" },
      { keys: ["P"], does: "Player settings: sound, subtitles, picture, always on top" },
      { keys: ["Media keys"], does: "Play / pause, previous / next file" },
      { keys: ["L"], does: "Sound: Repeat off, folder or this sound" },
      { keys: ["U"], does: "Sound: shuffle the folder" },
      { keys: ["Shift", "Enter"], does: "Movie mode" },
      { keys: ["O"], does: "Small player on top of other windows (again or Esc: back)" },
    ],
  },
  {
    title: "Editors",
    items: [
      { keys: ["R"], does: "Rotate right (Shift R: left)" },
      { keys: ["H", "V"], does: "Flip horizontally / vertically" },
      { keys: ["Ctrl", "Z"], does: "Undo (Ctrl Y redo)" },
      { keys: ["Enter"], does: "Save and go to the next image" },
      { keys: ["A"], does: "Image: Auto light and color (Shift A: white balance only)" },
      { keys: ["\\"], does: "Image: hold to see it before the light and color edits" },
      { keys: ["Y"], does: "Image: before and after side by side" },
      { keys: ["J"], does: "Image: show clipped highlights and shadows" },
      { keys: ["X"], does: "Image: crop portrait or landscape" },
      { keys: ["O"], does: "Image: next crop overlay" },
      { keys: ["L"], does: "Image: straighten along a line you draw (Alt wheel: 0.1° steps)" },
      { keys: ["Z"], does: "Image: fit or 100 % (Ctrl + / Ctrl − / Ctrl 0, Ctrl wheel; Space drag pans)" },
      { keys: ["Ctrl", "C"], does: "Image: copy the edits" },
      { keys: ["Ctrl", "V"], does: "Image: paste light and color (Ctrl Shift V: everything)" },
      { keys: ["I", "O"], does: "Video and sound: start / end of the kept part" },
      { keys: ["Esc"], does: "Back" },
    ],
  },
  {
    title: "Video editor",
    items: [
      { keys: ["Space"], does: "Play / pause the kept parts" },
      { keys: ["J", "K", "L"], does: "Back 1 s / pause / play (L again: 2x, 4x)" },
      { keys: ["D", "F"], does: "One frame back / forward (Shift: key frame)" },
      { keys: ["←", "→"], does: "1 second back / forward (Shift: 5 s, Ctrl: 30 s)" },
      { keys: ["Home", "End"], does: "Start / end of the video" },
      { keys: ["I", "O"], does: "Start / end of the part here (Shift: go to it)" },
      { keys: ["S"], does: "Split the part here" },
      { keys: ["Delete"], does: "Cut out the part here (Shift: keep only it)" },
      { keys: ["Ctrl", "E"], does: "Save this frame to the Screenshots folder" },
      { keys: ["Ctrl", "S"], does: "Save the video" },
      { keys: ["Ctrl", "Z"], does: "Undo (Ctrl Y redo)" },
    ],
  },
  {
    title: "Sound editor",
    items: [
      { keys: ["Space"], does: "Play / pause the kept part" },
      { keys: ["I", "O"], does: "Start / end of the kept part here (Shift: back to the start / end)" },
      { keys: ["Home", "End"], does: "To the start / end of the kept part" },
      { keys: ["←", "→"], does: "1 second back / forward (Shift: 5 s, Ctrl: 30 s)" },
      { keys: [",", "."], does: "10 ms back / forward (Shift: 100 ms)" },
      { keys: ["Shift", "Drag"], does: "Mark a part on the waveform" },
      { keys: ["Delete"], does: "Cut the marked part (Shift Delete: keep only it)" },
      { keys: ["Shift", "T"], does: "Trim the silence at both ends" },
      { keys: ["+", "−"], does: "Zoom the waveform (0 shows all; Ctrl + wheel zooms, the wheel scrolls)" },
      { keys: ["Ctrl", "Z"], does: "Undo (Ctrl Y redo)" },
      { keys: ["Enter"], does: "Save" },
    ],
  },
];

/** Whether a keydown asks for the overview: "?" outside text fields. */
export function isHelpKey(e: { key: string; ctrlKey: boolean; altKey: boolean; metaKey: boolean }, target: EventTarget | null): boolean {
  if (e.key !== "?" || e.ctrlKey || e.altKey || e.metaKey) return false;
  const el = target as HTMLElement | null;
  return !(el && (el.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(el.tagName)));
}
