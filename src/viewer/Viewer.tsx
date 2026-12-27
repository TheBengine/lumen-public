import { useCallback, useEffect, useImperativeHandle, useMemo, useReducer, useRef, useState, useSyncExternalStore } from "react";
import type { Ref } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { errorText, NOT_EDITABLE_MESSAGE } from "../app/messages";
import type { FileAction } from "../app/fileKeys";
import { samePath } from "../app/paths";
import { copyImageRegion, getViewerPrefs, keepDisplayAwake, saveImageRegion, saveScreenshot, setViewerPrefs } from "../lib/api";
import { isEditableImage } from "../lib/editable";
import type { Entry } from "../lib/types";
import { metaStore } from "../library/metaStore";
import { ChevronLeftIcon, ChevronRightIcon, CloseIcon, FilmIcon, FullscreenIcon, InfoIcon, MiniIcon, RepeatIcon, RepeatOneIcon, ShuffleIcon } from "../topbar/icons";
import AudioInfoPanel from "../audio/AudioInfoPanel";
import { repeatLabel } from "../audio/audioModel";
import { useSoundQueue } from "../audio/useSoundQueue";
import InfoPanel from "./InfoPanel";
import CompareView from "./CompareView";
import type { CompareHandle } from "./CompareView";
import { headerOf } from "./imageHeaders";
import { addPane, cycleActive, keepExisting, startCompare, stepActive, type CompareState } from "./compareSet";
import ImageView from "./ImageView";
import type { ImageHandle } from "./ImageView";
import { animationOf, animationStep, frameOnScreen, type Paused } from "./animation";
import { stackReady, stackShow, type Stack } from "./imageLayers";
import { imageKeyAction, turn } from "./imageKeys";
import { keepFocus, keepFocusOffButtons } from "./keepFocus";
import { advancesAfterRating, isPlayerAction, shownIndex, viewerChildKeys, viewerKeyRoute } from "./keys";
import { nextPhotoIndex, nextShuffled, shuffleState, type ShuffleState } from "./slideshow";
import type { FitMode } from "./zoom";
import type { PlayerHandle } from "./MediaPlayer";
import { useFilmEngine } from "./film/engine";
import VideoPlayer from "./VideoPlayer";
import { usePrefetch } from "./usePrefetch";
import { usePhotoSize } from "./usePhotoSize";
import MediaInfoPanel from "./player/MediaInfoPanel";
import { dragsWindow, miniPlayer, pictureRatio } from "./player/mini";
import { mediaBadges } from "./player/labels";
import { useMediaProbe } from "./player/useMediaProbe";
import {
  focusHolds,
  holdAfterLayout,
  isControlSelect,
  menuHoldAfter,
  OVERLAY_FADE_MS,
  overlayHeld,
  pointerOnControls,
  type OverlayHold,
  type SelectEvent,
} from "./overlay";

const NO_FILES: Entry[] = [];

function storedFit(): FitMode {
  try {
    return window.localStorage.getItem("lumen.viewerFit") === "shrink" ? "shrink" : "fill";
  } catch {
    return "fill";
  }
}

export interface ViewerHandle {
  /** Starts selecting the text in the shown photo (the menu's "Select text"). */
  selectText(): void;
}

interface Props {
  handle?: Ref<ViewerHandle>;
  files: Entry[];
  /**
   * The folder (or search view) `files` lists. When it is not the folder of the shown file and no
   * new `openId` came with it, an open into it is still under way (the app publishes a launched
   * file's folder before it knows where the file sorts): the viewer then shows and plays nothing
   * until that open arrives, rather than whatever sits at the old index of the new list.
   */
  folder: string;
  index: number;
  /**
   * Changed by the app each time it opens a file in the viewer (from Explorer, from the grid): the
   * viewer then shows `files[index]`, also when it is already open on another file.
   */
  openId: number;
  onIndex(i: number): void;
  onClose(): void;
  /** Opens the editor on this image alone. */
  onEdit(path: string): void;
  /** Opens the video or audio editor on this file. */
  onEditMedia(path: string): void;
  /** A file key (rating, reject, tags, …) for the shown file. */
  onFileAction(action: FileAction, path: string): void;
  /** Right-click at window point (x, y) on the shown file. */
  onContextMenu(path: string, x: number, y: number): void;
  onMessage(text: string, error?: boolean): void;
}

/**
 * Fullscreen viewer. The current file is anchored by path, so list changes never switch files under
 * the user; a new `openId` moves it to `index`.
 */
export default function Viewer({ handle, files, folder, index, openId, onIndex, onClose, onEdit, onEditMedia, onFileAction, onContextMenu, onMessage }: Props) {
  const anchor = useRef(files[index]?.path ?? "");
  const lastIndex = useRef(index);
  const seenOpenId = useRef(openId);
  /** The folder the shown file was opened in. */
  const shownFolder = useRef(folder);
  const player = useRef<PlayerHandle>(null);
  const image = useRef<ImageHandle>(null);
  const compareView = useRef<CompareHandle>(null);
  /** The last move came from a held key: pictures wait a moment before loading. */
  const rapid = useRef(false);
  const [idle, setIdle] = useState(false);
  const idleTimer = useRef<number | undefined>(undefined);
  // What keeps the overlay up; refs, so pointer movement never re-renders the viewer.
  const hold = useRef<OverlayHold>({ pointer: false, focus: false, menu: false, paused: false, movie: false });
  const topBar = useRef<HTMLDivElement>(null);
  // Where the pointer last moved over the viewer (null once it left), to look again at what is
  // under it when the content changes without the pointer moving.
  const pointerAt = useRef<{ x: number; y: number } | null>(null);
  const recheckFrame = useRef(0);
  // The file whose video or sound is playing; anything else showing media counts as paused.
  const [playingPath, setPlayingPath] = useState<string | null>(null);

  const isNew = openId !== seenOpenId.current;
  /** Another folder's list without its open yet: nothing in it was asked for. */
  const opening = !isNew && !samePath(folder, shownFolder.current);
  const openingRef = useRef(opening);
  openingRef.current = opening;
  const resolved = opening
    ? null
    : shownIndex(files.map((f) => f.path), { path: anchor.current, index: lastIndex.current }, { index, isNew });
  const current = resolved === null ? undefined : files[resolved];
  const currentRef = useRef(current);
  currentRef.current = current;

  const meta = useSyncExternalStore(
    useCallback((l: () => void) => metaStore.subscribe(l, current?.path ?? ""), [current?.path]),
    () => (current ? metaStore.get(current.path) : undefined),
  );

  // "Next after rating" is remembered by the backend.
  const [nextAfter, setNextAfter] = useState(false);
  const nextAfterRef = useRef(false);
  nextAfterRef.current = nextAfter;
  useEffect(() => {
    let live = true;
    getViewerPrefs().then(
      (p) => live && setNextAfter(p.nextAfterRating),
      (e) => console.error("get_viewer_prefs failed", e),
    );
    return () => {
      live = false;
    };
  }, []);
  const toggleNextAfter = () => {
    const value = !nextAfter;
    setNextAfter(value);
    setViewerPrefs({ nextAfterRating: value }).catch((e) => {
      console.error("set_viewer_prefs failed", e);
      setNextAfter(!value);
      onMessage(errorText(e, "save the setting"), true);
    });
  };

  // Keep the parent (and so the grid selection) in step with what is shown.
  useEffect(() => {
    if (opening) return;
    if (resolved === null) {
      onClose();
      return;
    }
    anchor.current = files[resolved].path;
    lastIndex.current = resolved;
    seenOpenId.current = openId;
    shownFolder.current = folder;
    if (resolved !== index) onIndex(resolved);
  }, [files, folder, opening, resolved, index, openId, onIndex, onClose]);

  usePrefetch(opening ? NO_FILES : files, resolved ?? 0);
  const engine = useFilmEngine();
  const queue = useSoundQueue(opening ? NO_FILES : files, current, !engine?.on);
  const queueRef = useRef(queue);
  queueRef.current = queue;

  /** (Re)starts the fade countdown, or stops it while something holds the overlay up. */
  const arm = useCallback(() => {
    window.clearTimeout(idleTimer.current);
    idleTimer.current = undefined;
    if (!overlayHeld(hold.current)) idleTimer.current = window.setTimeout(() => setIdle(true), OVERLAY_FADE_MS);
  }, []);
  const wake = useCallback(() => {
    setIdle(false);
    arm();
  }, [arm]);
  const onMouseMove = (e: React.MouseEvent) => {
    pointerAt.current = { x: e.clientX, y: e.clientY };
    hold.current.pointer = pointerOnControls(e.target as Element, e.clientX, e.clientY, topBar.current?.getBoundingClientRect() ?? null);
    hold.current.menu = menuHoldAfter("move");
    wake();
  };
  const onMouseLeave = () => {
    pointerAt.current = null;
    hold.current.pointer = false;
    arm();
  };
  const onFocusChange = (el: EventTarget | null) => {
    hold.current.focus = el instanceof HTMLElement && focusHolds(el);
    if (hold.current.focus) wake();
    else arm();
  };
  /** A control select was opened or closed (`target` is the event's; anything else is ignored). */
  const onSelect = (target: EventTarget | null, ev: SelectEvent) => {
    if (!(target instanceof HTMLElement) || !isControlSelect(target)) return;
    hold.current.menu = menuHoldAfter(ev);
    if (hold.current.menu) wake();
    else arm();
  };
  useEffect(() => {
    wake();
    return () => window.clearTimeout(idleTimer.current);
  }, [wake, current?.path]);

  /**
   * The content under a still pointer changed (another file, a panel opened or closed, movie mode,
   * a resize): after the browser has laid it out, the hold is taken again from what is there now,
   * so controls that went away from under the pointer no longer keep the overlay up.
   */
  const recheckHold = useCallback(() => {
    window.cancelAnimationFrame(recheckFrame.current);
    recheckFrame.current = window.requestAnimationFrame(() => {
      hold.current = holdAfterLayout(hold.current, document, pointerAt.current, topBar.current?.getBoundingClientRect() ?? null);
      arm();
    });
  }, [arm]);
  useEffect(() => {
    window.addEventListener("resize", recheckHold);
    return () => {
      window.removeEventListener("resize", recheckHold);
      window.cancelAnimationFrame(recheckFrame.current);
    };
  }, [recheckHold]);

  const goTo = useCallback(
    (to: number) => {
      // lastIndex is a place in the shown folder's list, not in the one being opened.
      if (openingRef.current) return;
      if (to < 0 || to >= files.length || to === lastIndex.current) return;
      anchor.current = files[to].path;
      lastIndex.current = to;
      onIndex(to);
    },
    [files, onIndex],
  );
  const go = useCallback((delta: number) => goTo(lastIndex.current + delta), [goTo]);
  /** Each file's place in the folder, so moving to a path does not search the list. */
  const fileIndex = useMemo(() => new Map(files.map((f, i) => [f.path, i])), [files]);
  const fileIndexRef = useRef(fileIndex);
  fileIndexRef.current = fileIndex;
  const goPath = useCallback((path: string) => goTo(fileIndex.get(path) ?? -1), [fileIndex, goTo]);
  /** The folder's photos in order (compare and slideshow move through these). */
  const photos = useMemo(() => files.filter((f) => f.kind === "image").map((f) => f.path), [files]);
  const photosRef = useRef(photos);
  photosRef.current = photos;

  /**
   * A sound (or, in movie mode, a video) ended: the next one starts, as in a music player or a
   * series; with none left it stops. Sounds follow the play queue (track order or shuffled, with
   * Repeat folder / this sound); videos the folder.
   */
  const playNextSound = useCallback(() => {
    const from = lastIndex.current;
    const file = files[from];
    if (file?.kind === "audio") {
      const next = queueRef.current.after(file.path);
      if (next === file.path) {
        player.current?.act("restart");
        player.current?.toggle();
        return;
      }
      const to = next === null ? -1 : files.findIndex((f) => f.path === next);
      if (to >= 0) go(to - from);
      return;
    }
    const kind = file?.kind;
    const next = files.findIndex((f, i) => i > from && f.kind === kind);
    if (next >= 0) go(next - from);
  }, [files, go]);

  // Compare (K): two to four photos; the active pane's photo is the shown file. ← → (and the overlay
  // buttons) move the active pane through the photos, never onto one already shown; Tab cycles the
  // active pane, Shift+K adds a pane, L links or unlinks the zoom.
  const [compare, setCompare] = useState<CompareState | null>(null);
  const [linked, setLinked] = useState(true);
  const compareRef = useRef<CompareState | null>(null);
  compareRef.current = compare;
  const showCompare = useCallback(
    (next: CompareState) => {
      setCompare(next);
      goPath(next.paths[next.active]);
    },
    [goPath],
  );
  const toggleCompare = useCallback(() => {
    const file = currentRef.current;
    if (compareRef.current !== null) {
      setCompare(null);
      return;
    }
    if (!file || file.kind !== "image") return;
    const start = startCompare(photosRef.current, file.path);
    if (!start) {
      onMessage("There is no other photo here to compare with.");
      return;
    }
    setSlideshow(false);
    showCompare(start);
  }, [onMessage, showCompare]);
  const addCompare = useCallback(() => {
    const c = compareRef.current;
    if (c === null) {
      toggleCompare();
      return;
    }
    const next = addPane(c, photosRef.current);
    if (!next) {
      onMessage(c.paths.length >= 4 ? "Compare shows up to four photos." : "There is no other photo here to add.");
      return;
    }
    showCompare(next);
  }, [onMessage, showCompare, toggleCompare]);
  const swapCompare = useCallback(
    (dir: 1 | -1 = 1) => {
      const c = compareRef.current;
      if (c) showCompare(cycleActive(c, dir));
    },
    [showCompare],
  );
  /** Previous / next file; in compare the active pane's next free photo. False when there is none. */
  const step = useCallback(
    (dir: 1 | -1): boolean => {
      const c = compareRef.current;
      if (c) {
        const next = stepActive(c, photosRef.current, dir);
        if (!next) return false;
        showCompare(next);
        return true;
      }
      const to = lastIndex.current + dir;
      if (to < 0 || to >= files.length) return false;
      goTo(to);
      return true;
    },
    [files.length, goTo, showCompare],
  );
  const stepRef = useRef(step);
  stepRef.current = step;
  // Photos moved or deleted leave the panes; any other way the shown file changed (Home, End,
  // a quick-folder move) takes the active pane along, and a video ends comparing.
  useEffect(() => {
    if (compare === null || !current) return;
    const kept = keepExisting(compare, (p) => files.some((f) => f.path === p));
    if (kept === null || current.kind !== "image") {
      setCompare(null);
      return;
    }
    if (kept.paths[kept.active] === current.path) {
      if (kept !== compare) setCompare(kept);
      return;
    }
    const at = kept.paths.indexOf(current.path);
    if (at >= 0) setCompare({ paths: kept.paths, active: at });
    else {
      const paths = kept.paths.slice();
      paths[kept.active] = current.path;
      setCompare({ paths, active: kept.active });
    }
  }, [files, compare, current]);

  // Real fullscreen (no window frame or taskbar); always left again with the viewer.
  const [fullscreen, setFullscreenState] = useState(false);
  const fullscreenRef = useRef(false);
  const setFullscreen = useCallback(
    (value: boolean) => {
      if (fullscreenRef.current === value) return;
      fullscreenRef.current = value;
      setFullscreenState(value);
      getCurrentWindow()
        .setFullscreen(value)
        .catch((e: unknown) => {
          console.error("set fullscreen failed", e);
          fullscreenRef.current = !value;
          setFullscreenState(!value);
          onMessage(errorText(e, value ? "go fullscreen" : "leave fullscreen"), true);
        });
    },
    [onMessage],
  );
  useEffect(
    () => () => {
      if (!fullscreenRef.current) return;
      getCurrentWindow()
        .setFullscreen(false)
        .catch((e: unknown) => console.error("leave fullscreen failed", e));
    },
    [],
  );

  // Always on top (player settings); always switched off again with the viewer.
  const [onTop, setOnTopState] = useState(false);
  const onTopRef = useRef(false);
  const setOnTop = useCallback(
    (value: boolean) => {
      onTopRef.current = value;
      setOnTopState(value);
      getCurrentWindow()
        .setAlwaysOnTop(value)
        .catch((e: unknown) => {
          console.error("set always on top failed", e);
          onTopRef.current = !value;
          setOnTopState(!value);
          onMessage(errorText(e, value ? "keep the window on top" : "stop keeping the window on top"), true);
        });
    },
    [onMessage],
  );
  useEffect(
    () => () => {
      if (!onTopRef.current) return;
      getCurrentWindow()
        .setAlwaysOnTop(false)
        .catch((e: unknown) => console.error("leave always on top failed", e));
    },
    [],
  );

  // Movie mode: fullscreen, pure black, controls over the picture, the next video follows.
  const [movie, setMovie] = useState(false);
  const movieRef = useRef(false);
  movieRef.current = movie;
  const slideshowRef = useRef(false);

  // The small player (O): the window without its frame, on top in a corner. Rust moves the window
  // and gives it back as it was; a photo or a sound, or leaving the viewer, ends it.
  const [mini, setMiniState] = useState(false);
  const miniRef = useRef(false);
  const setMini = useCallback(
    (value: boolean) => {
      if (miniRef.current === value) return;
      const ratio = pictureRatio(document);
      miniRef.current = value;
      setMiniState(value);
      if (value) {
        // Rust leaves fullscreen as part of the same change.
        fullscreenRef.current = false;
        setFullscreenState(false);
        setMovie(false);
      }
      miniPlayer(value, ratio, onTopRef.current).catch((e: unknown) => {
        console.error("mini_player failed", e);
        miniRef.current = false;
        setMiniState(false);
        onMessage(errorText(e, value ? "open the small player" : "leave the small player"), true);
      });
    },
    [onMessage],
  );
  useEffect(
    () => () => {
      if (miniRef.current) miniPlayer(false, 1, false).catch((e: unknown) => console.error("leave the small player failed", e));
    },
    [],
  );
  const kind = opening ? "video" : current?.kind;
  useEffect(() => {
    if (kind !== "video") setMini(false);
  }, [kind, setMini]);
  const pressed = useRef<{ x: number; y: number } | null>(null);

  const toggleFullscreen = useCallback(() => {
    if (miniRef.current) setMini(false);
    else setFullscreen(!fullscreenRef.current);
  }, [setFullscreen, setMini]);
  const toggleMovie = useCallback(() => {
    if (miniRef.current) return setMini(false);
    const on = !movieRef.current;
    setMovie(on);
    setFullscreen(on);
  }, [setFullscreen, setMini]);

  // Info panel (I): photos, videos and sound; stays open from file to file until closed; remembered.
  const [infoOpen, setInfoOpen] = useState(() => {
    try {
      return window.localStorage.getItem("lumen.infoOpen") === "1";
    } catch (e) {
      console.error("reading the info panel state failed", e);
      return false;
    }
  });
  const toggleInfo = useCallback(() => {
    setInfoOpen((open) => {
      try {
        window.localStorage.setItem("lumen.infoOpen", open ? "0" : "1");
      } catch (e) {
        console.error("storing the info panel state failed", e);
      }
      return !open;
    });
  }, []);

  // Slideshow (S): the next photo every few seconds once it is on screen, round to the first; any
  // navigation keeps it going. Space pauses; the display stays awake while it runs.
  const [slideshow, setSlideshow] = useState(false);
  const [slidePaused, setSlidePaused] = useState(false);
  const [slideSeconds, setSlideSeconds] = useState(5);
  const [shuffle, setShuffle] = useState(false);
  const shuffleOrder = useRef<ShuffleState | null>(null);
  /** The photo whose picture is on screen (or failed): the slide's time starts then. */
  const [settled, setSettled] = useState<string | null>(null);
  /** When the shown photo's picture came on screen (an animation started playing then). */
  const settledAt = useRef<{ path: string; at: number } | null>(null);
  const onPictureSettled = useCallback((path: string) => {
    settledAt.current = { path, at: performance.now() };
    setSettled(path);
  }, []);
  const filesRef = useRef(files);
  filesRef.current = files;
  useEffect(() => {
    if (!slideshow || slidePaused || !current) return;
    const next = () => {
      // Folder order goes on from the shown file's place (a video too); shuffle from its place in the order.
      const order = shuffle ? shuffleOrder.current : null;
      const isPhoto = (p: string) => filesRef.current[fileIndexRef.current.get(p) ?? -1]?.kind === "image";
      const target = order
        ? nextShuffled(order, currentRef.current?.path ?? "", isPhoto)
        : nextPhotoIndex(filesRef.current, lastIndex.current);
      if (target === null) setSlideshow(false);
      else if (typeof target === "string") goPath(target);
      else goTo(target);
    };
    if (current.kind !== "image") {
      next();
      return;
    }
    if (settled !== current.path) return;
    const id = window.setTimeout(next, slideSeconds * 1000);
    return () => window.clearTimeout(id);
  }, [slideshow, slidePaused, slideSeconds, settled, current, shuffle, goPath, goTo]);
  useEffect(() => {
    if (!slideshow) return;
    keepDisplayAwake(true).catch((e) => console.error("keep_display_awake failed", e));
    return () => {
      keepDisplayAwake(false).catch((e) => console.error("keep_display_awake failed", e));
    };
  }, [slideshow]);
  slideshowRef.current = slideshow;
  const toggleSlideshow = useCallback(() => {
    setSlidePaused(false);
    setSlideshow((on) => {
      if (!on && !filesRef.current.some((f) => f.kind === "image")) return false;
      if (!on) setCompare(null);
      return !on;
    });
  }, []);
  const toggleShuffle = () => {
    const on = !shuffle;
    shuffleOrder.current = on ? shuffleState(photosRef.current) : null;
    setShuffle(on);
  };

  // TIFF pages (Page Up / Down), per file for this session.
  const [pages, setPages] = useState<Record<string, number>>({});
  const [pageCount, setPageCount] = useState<{ path: string; pages: number; animated: boolean } | null>(null);
  useEffect(() => {
    if (!current || current.kind !== "image") return;
    let live = true;
    headerOf(current).then(
      (h) => live && setPageCount({ path: current.path, pages: h.pages, animated: h.animated }),
      // The picture itself reports why it cannot be read.
      () => live && setPageCount(null),
    );
    return () => {
      live = false;
    };
  }, [current]);
  const pageCountRef = useRef(pageCount);
  pageCountRef.current = pageCount;
  const pagesRef = useRef(pages);
  pagesRef.current = pages;
  /** Turns the shown TIFF's page; false when there is no page that way (or in compare). */
  const turnPage = useCallback((dir: 1 | -1): boolean => {
    const file = currentRef.current;
    const count = pageCountRef.current;
    if (!file || !count || count.path !== file.path || count.pages < 2 || compareRef.current !== null) return false;
    const now = pagesRef.current[file.path] ?? 0;
    const next = now + dir;
    if (next < 0 || next >= count.pages) return false;
    setPages((p) => ({ ...p, [file.path]: next }));
    return true;
  }, []);

  // Animated GIF / WebP / APNG: Space pauses at the frame on screen and plays again, D / F step
  // (pausing first). The paused frame is composited in Rust; moving to another file plays again.
  const [pausedAnim, setPausedAnim] = useState<Paused | null>(null);
  const stepAnimation = useCallback(
    (file: Entry, dir: 0 | 1 | -1) => {
      animationOf(file).then(
        (info) => {
          if (currentRef.current?.path !== file.path || info.frames < 2) return;
          const s = settledAt.current;
          const playingFor = s && s.path === file.path ? performance.now() - s.at : 0;
          setPausedAnim((p) => animationStep(p, file.path, info, dir, playingFor));
        },
        (e) => {
          console.error("animation_info failed", file.path, e);
          onMessage(errorText(e, "read the animation"), true);
        },
      );
    },
    [onMessage],
  );
  const shownPath = current?.path;
  useEffect(() => setPausedAnim((p) => (p && p.path !== shownPath ? null : p)), [shownPath]);
  const pausedAnimRef = useRef(pausedAnim);
  pausedAnimRef.current = pausedAnim;
  /** The animation frame on screen now (Ctrl+E takes that one); null for a still photo or in compare. */
  const shownFrame = useCallback((file: Entry): Promise<number | null> => {
    if (compareRef.current !== null) return Promise.resolve(null);
    const paused = pausedAnimRef.current;
    const s = settledAt.current;
    const playingFor = s && s.path === file.path ? performance.now() - s.at : 0;
    if (paused && paused.path === file.path) return Promise.resolve(paused.index);
    return headerOf(file).then((h) =>
      h.animated ? animationOf(file).then((info) => frameOnScreen(paused, file.path, info, playingFor)) : null,
    );
  }, []);

  // View rotation (R / Shift+R) per photo for this session; editing is not touched.
  const [quarters, setQuarters] = useState<Record<string, number>>({});
  const rotateShown = useCallback(
    (dir: 1 | -1) => {
      const file = currentRef.current;
      if (!file || file.kind !== "image" || compareRef.current !== null) return;
      setQuarters((q) => ({ ...q, [file.path]: turn(q[file.path] ?? 0, dir) }));
    },
    [],
  );

  // Text in the picture (W): selectable until Esc, Done or another photo; nothing is remembered.
  const [textOn, setTextOn] = useState(false);
  const endText = useCallback(() => setTextOn(false), []);
  const textPage = pages[shownPath ?? ""] ?? 0;
  useEffect(() => setTextOn(false), [shownPath, textPage]);
  const toggleText = useCallback(() => {
    const file = currentRef.current;
    if (!file || file.kind !== "image" || compareRef.current !== null) return;
    setSlideshow(false);
    const counted = pageCountRef.current;
    // An animation is read at the frame it stops on.
    if (counted?.path === file.path && counted.animated && pausedAnimRef.current === null) stepAnimation(file, 0);
    setTextOn((on) => !on);
  }, [stepAnimation]);
  useImperativeHandle(handle, () => ({ selectText: toggleText }), [toggleText]);

  // Fit: fill the window (small images enlarged) or never enlarge; remembered on this computer.
  const [fitMode, setFitMode] = useState<FitMode>(storedFit);
  const toggleFit = () => {
    const next: FitMode = fitMode === "fill" ? "shrink" : "fill";
    setFitMode(next);
    try {
      window.localStorage.setItem("lumen.viewerFit", next);
    } catch (e) {
      console.error("storing the fit setting failed", e);
    }
  };

  // The photo under the next one until that one shows something (no empty frame between photos).
  // Stack keys are path + page, so a new TIFF page also keeps the old one under it until it shows.
  const viewKey = (path: string, page: number) => `${path}\u0000${page}`;
  const stackRef = useRef<Stack | null>(null);
  stackRef.current = current?.kind === "image" ? stackShow(stackRef.current, viewKey(current.path, pages[current.path] ?? 0)) : null;
  const [, rerender] = useReducer((n: number) => n + 1, 0);
  const onImageReady = useCallback((path: string) => {
    const s = stackRef.current;
    if (!s) return;
    const next = stackReady(s, path);
    if (next !== s) {
      stackRef.current = next;
      rerender();
    }
  }, []);

  /** The visible part of the shown photo (the active pane in compare), in real image pixels. */
  const visibleRegion = () => (compareRef.current !== null ? compareView.current?.region() : image.current?.region()) ?? null;

  const copyImage = useCallback(() => {
    const file = currentRef.current;
    if (!file || file.kind !== "image") return;
    const r = visibleRegion();
    if (!r) {
      onMessage("Nothing is showing yet. Try again in a moment.");
      return;
    }
    shownFrame(file)
      .then((frame) => copyImageRegion(file.path, r.page, r.region, r.quarter, frame))
      .then(
        () => onMessage("Copied the visible part"),
        (e) => {
          console.error("copy image failed", file.path, e);
          onMessage(errorText(e, "copy the image"), true);
        },
      );
    // visibleRegion reads refs only.
  }, [onMessage, shownFrame]);

  const screenshot = useCallback(() => {
    const file = currentRef.current;
    if (!file) return;
    if (file.kind === "audio") {
      onMessage("There is no picture to take a screenshot of.");
      return;
    }
    if (file.kind === "image") {
      const r = visibleRegion();
      if (!r) {
        onMessage("Nothing is showing yet. Try again in a moment.");
        return;
      }
      shownFrame(file)
        .then((frame) => saveImageRegion(file.path, r.page, r.region, r.quarter, frame))
        .then(
          () => onMessage("Saved screenshot to Screenshots"),
          (e) => {
            console.error("screenshot failed", file.path, e);
            onMessage(errorText(e, "save the screenshot"), true);
          },
        );
      return;
    }
    let shot;
    try {
      shot = player.current?.capture();
    } catch (e) {
      console.error("screenshot failed", file.path, e);
      onMessage(errorText(e, "take the screenshot"), true);
      return;
    }
    if (!shot) {
      onMessage("Nothing is showing yet. Try again in a moment.");
      return;
    }
    shot
      .then((s) => saveScreenshot(file.path, s.png, s.label))
      .then(
        () => onMessage("Saved screenshot to Screenshots"),
        (e) => {
          console.error("screenshot failed", file.path, e);
          onMessage(errorText(e, "save the screenshot"), true);
        },
      );
  }, [onMessage, shownFrame]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Tab" && !e.ctrlKey && !e.altKey && compareRef.current !== null) {
        e.preventDefault();
        swapCompare(e.shiftKey ? -1 : 1);
        return;
      }
      // One owner per key: a file key (F2 rename, Delete, digits…) never also runs a viewer action.
      const target = e.target as HTMLElement | null;
      const inPopover = !!target?.closest?.(".tag-popover");
      const route = viewerKeyRoute(e, target, inPopover);
      if (!route) return;
      if (route.to === "held") {
        e.preventDefault();
        return;
      }
      if (route.to === "file") {
        if (!currentRef.current) return;
        e.preventDefault();
        onFileAction(route.action, currentRef.current.path);
        // A quick-folder move takes the shown file away: show the next one straight away.
        if (advancesAfterRating(route.action, nextAfterRef.current) || route.action.type === "quick") stepRef.current(1);
        return;
      }
      let action = route.action;
      rapid.current = e.repeat;
      const file = currentRef.current;
      if (action === "pageNext" || action === "pagePrev") {
        // Chapters when the video has them, pages when the image has them; past the last (or before
        // the first) the file changes.
        const dir = action === "pageNext" ? 1 : -1;
        if (player.current?.chapter(dir) || (file?.kind === "image" && !player.current && turnPage(dir))) {
          e.preventDefault();
          return;
        }
        action = dir > 0 ? "next" : "prev";
      }
      // L: Repeat on a sound, linked zoom while comparing photos.
      if (action === "link" && file?.kind === "audio") action = "repeat";
      if (action === "compareAdd" || action === "link") {
        e.preventDefault();
        if (e.repeat) return;
        if (action === "compareAdd") addCompare();
        else if (compareRef.current !== null) setLinked((l) => !l);
        return;
      }
      // An animated photo: Space pauses and plays (a slideshow keeps Space), D / F step frames.
      const animDir = action === "frameNext" ? 1 : action === "framePrev" ? -1 : action === "toggle" && !slideshowRef.current ? 0 : null;
      const counted = pageCountRef.current;
      if (animDir !== null && file?.kind === "image" && !player.current && compareRef.current === null && counted?.path === file.path && counted.animated) {
        e.preventDefault();
        if (animDir !== 0 || !e.repeat) stepAnimation(file, animDir);
        return;
      }
      // A photo: the video keys zoom and pan, Space / Backspace / Home / End move through files.
      const photoKey = file?.kind === "image" && !player.current ? imageKeyAction(action) : null;
      if (photoKey) {
        e.preventDefault();
        if (photoKey.type === "image") {
          if (compareRef.current === null) image.current?.act(photoKey.action);
        } else if (photoKey.type === "rotate") {
          if (!e.repeat) rotateShown(photoKey.dir);
        } else if (photoKey.type === "copy") {
          if (!e.repeat) copyImage();
        } else if (photoKey.to === "next" && slideshowRef.current) {
          if (!e.repeat) setSlidePaused((p) => !p);
        } else if (photoKey.to === "next" || photoKey.to === "prev") {
          stepRef.current(photoKey.to === "next" ? 1 : -1);
        } else if (!e.repeat) {
          goTo(photoKey.to === "first" ? 0 : filesRef.current.length - 1);
        }
        return;
      }
      if (action === "toggle") {
        if (!player.current) return;
        e.preventDefault();
        if (!e.repeat) player.current.toggle();
        return;
      }
      if (action === "compare") {
        e.preventDefault();
        if (!e.repeat) toggleCompare();
        return;
      }
      if (action === "info") {
        e.preventDefault();
        if (!e.repeat && currentRef.current) toggleInfo();
        return;
      }
      if (action === "text") {
        if (file?.kind !== "image") return;
        e.preventDefault();
        if (!e.repeat) toggleText();
        return;
      }
      if (action === "slideshow") {
        e.preventDefault();
        if (!e.repeat) toggleSlideshow();
        return;
      }
      if (action === "movie") {
        e.preventDefault();
        if (!e.repeat) toggleMovie();
        return;
      }
      if (action === "mini") {
        if (currentRef.current?.kind !== "video") return;
        e.preventDefault();
        if (!e.repeat) setMini(!miniRef.current);
        return;
      }
      if (action === "fullscreen") {
        e.preventDefault();
        if (!e.repeat) toggleFullscreen();
        return;
      }
      if (action === "screenshot") {
        e.preventDefault();
        if (!e.repeat) screenshot();
        return;
      }
      if (action === "repeat" || action === "shuffle") {
        // Sound only; elsewhere the key does nothing.
        if (currentRef.current?.kind !== "audio") return;
        e.preventDefault();
        if (e.repeat) return;
        if (action === "repeat") onMessage(repeatLabel(queueRef.current.cycleRepeat()));
        else onMessage(queueRef.current.toggleShuffle() ? "Shuffle on" : "Shuffle off");
        return;
      }
      if (action !== "next" && action !== "prev" && action !== "close" && action !== "edit") {
        // Video and audio keys: left alone when an image is showing.
        if (!player.current || !isPlayerAction(action)) return;
        e.preventDefault();
        player.current.act(action);
        return;
      }
      e.preventDefault();
      if (action === "edit") {
        const file = currentRef.current;
        if (e.repeat || !file) return;
        if (file.kind !== "image") onEditMedia(file.path);
        else if (isEditableImage(file)) onEdit(file.path);
        else onMessage(NOT_EDITABLE_MESSAGE);
        return;
      }
      if (action === "next") stepRef.current(1);
      else if (action === "prev") stepRef.current(-1);
      else if (e.repeat) return;
      // Escape closes the player settings, ends comparing, stops a slideshow, leaves movie mode and
      // fullscreen first, then the viewer.
      else if (player.current?.escape()) return;
      else if (compareRef.current !== null) setCompare(null);
      else if (slideshowRef.current) setSlideshow(false);
      else if (miniRef.current) setMini(false);
      else if (movieRef.current) {
        setMovie(false);
        setFullscreen(false);
      } else if (fullscreenRef.current) setFullscreen(false);
      else onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [goTo, onClose, onEdit, onEditMedia, onFileAction, onMessage, screenshot, setFullscreen, setMini, toggleFullscreen, toggleMovie, toggleInfo, toggleSlideshow, toggleCompare, swapCompare, addCompare, rotateShown, copyImage, turnPage, stepAnimation, toggleText]);

  const isMovie = movie && current?.kind === "video";
  const isMini = mini && current?.kind === "video";
  const probe = useMediaProbe(isMovie && current ? current : null);
  const badges = isMovie && probe.state === "ready" ? mediaBadges(probe.probe) : [];
  const dims = usePhotoSize(current?.kind === "image" ? current.path : null, current?.modifiedMs ?? 0);

  // Pausing (or media that has not started) holds the overlay up; playing lets it fade again.
  const paused = !!current && current.kind !== "image" && playingPath !== current.path;
  useEffect(() => {
    hold.current.paused = paused;
    hold.current.movie = isMovie;
    if (overlayHeld(hold.current)) wake();
    else arm();
  }, [paused, isMovie, wake, arm]);
  useEffect(() => recheckHold(), [recheckHold, current?.path, infoOpen, isMovie, compare, slideshow]);

  // The stage stays (fullscreen, movie mode and the window keep their state) with nothing on it.
  if (opening) return <main className={`viewer${movie ? " movie" : ""}${mini ? " mini" : ""}`} data-slot="viewer" aria-busy="true" />;
  if (!current || resolved === null) return null;
  const compareEntries = compare ? compare.paths.map((p) => files.find((f) => f.path === p)).filter((f): f is Entry => !!f) : [];
  const comparing = current.kind === "image" && compare !== null && compareEntries.length >= 2;
  const shownPage = pages[current.path] ?? 0;
  const belowKey = stackRef.current?.below ?? null;
  const [belowPath, belowPage] = belowKey ? belowKey.split("\u0000") : ["", "0"];
  const belowEntry = belowKey ? files.find((f) => f.path === belowPath && f.kind === "image") : undefined;
  const imageStack =
    current.kind === "image"
      ? [
          ...(belowEntry ? [{ entry: belowEntry, page: Number(belowPage), top: false }] : []),
          { entry: current, page: shownPage, top: true },
        ]
      : [];
  const pagesShown = current.kind === "image" && !comparing && pageCount?.path === current.path && pageCount.pages > 1 ? pageCount.pages : 0;
  const canPrev = compare ? stepActive(compare, photos, -1) !== null : resolved > 0;
  const canNext = compare ? stepActive(compare, photos, 1) !== null : resolved < files.length - 1;
  const rotated = current.kind === "image" && !comparing && (quarters[current.path] ?? 0) !== 0;
  const pausedHere = current.kind === "image" && !comparing && pausedAnim?.path === current.path ? pausedAnim : null;

  const keys = viewerChildKeys(current.path);

  return (
    <main
      className={`viewer${idle ? " idle" : ""}${infoOpen && !isMini ? " with-info" : ""}${isMovie ? " movie" : ""}${isMini ? " mini" : ""}${slideshow ? " slideshow" : ""}`}
      data-slot="viewer"
      onMouseMove={(e) => {
        onMouseMove(e);
        const from = pressed.current;
        if (!from || !(e.buttons & 1) || Math.hypot(e.clientX - from.x, e.clientY - from.y) < 4) return;
        // Windows moves the window from here on; the button's release never reaches the page.
        pressed.current = null;
        getCurrentWindow()
          .startDragging()
          .catch((err: unknown) => console.error("moving the small player failed", err));
      }}
      onMouseLeave={onMouseLeave}
      onFocus={(e) => {
        onSelect(e.target, "focus");
        onFocusChange(e.target);
      }}
      onBlur={(e) => {
        onSelect(e.target, "blur");
        onFocusChange(e.relatedTarget);
      }}
      onMouseDown={(e) => {
        onSelect(e.target, "press");
        pressed.current = isMini && e.button === 0 && dragsWindow(e.target as Element) ? { x: e.clientX, y: e.clientY } : null;
      }}
      onChange={(e) => onSelect(e.target, "change")}
      onKeyDown={(e) => {
        if (e.key === "Escape") onSelect(e.target, "escape");
      }}
      onContextMenu={(e) => {
        e.preventDefault();
        onContextMenu(current.path, e.clientX, e.clientY);
      }}
    >
      {comparing && compare ? (
        <CompareView
          entries={compareEntries}
          active={compare.active}
          linked={linked}
          handle={compareView}
          onActivate={(i) => {
            if (i !== compare.active) showCompare({ paths: compare.paths, active: i });
          }}
        />
      ) : current.kind === "image" ? (
        imageStack.map(({ entry: f, page, top }) =>
          top ? (
            <ImageView
              key={viewKey(f.path, page)}
              entry={f}
              page={page}
              onBackgroundClick={onClose}
              handle={image}
              onReady={(path) => onImageReady(viewKey(path, page))}
              onSettled={onPictureSettled}
              frame={pausedHere?.index ?? null}
              onFrameError={() => setPausedAnim(null)}
              defer={rapid.current}
              quarter={quarters[f.path] ?? 0}
              fitMode={fitMode}
              onTextEnd={textOn ? endText : undefined}
              onMessage={onMessage}
            />
          ) : (
            <ImageView key={viewKey(f.path, page)} entry={f} page={page} onBackgroundClick={onClose} below quarter={quarters[f.path] ?? 0} fitMode={fitMode} />
          ),
        )
      ) : (
        <VideoPlayer
          key={keys.picture}
          entry={current}
          handle={player}
          onBackgroundClick={onClose}
          onToggleFullscreen={toggleFullscreen}
          onEnded={playNextSound}
          next={queue.next}
          order={queue.order}
          onPlaying={(on) => {
            const path = current.path;
            setPlayingPath((p) => (on ? path : p === path ? null : p));
          }}
          movie={isMovie || isMini}
          fullscreen={fullscreen}
          onPrev={() => go(-1)}
          onNext={() => go(1)}
          alwaysOnTop={onTop}
          onAlwaysOnTop={setOnTop}
          onLayoutChange={recheckHold}
        />
      )}
      {infoOpen &&
        !isMini &&
        (current.kind === "image" ? (
          <InfoPanel entry={current} onClose={toggleInfo} onMessage={onMessage} />
        ) : current.kind === "audio" ? (
          <AudioInfoPanel key={keys.info} entry={current} onClose={toggleInfo} />
        ) : (
          <MediaInfoPanel key={keys.info} entry={current} onClose={toggleInfo} />
        ))}
      {slideshow && (
        <div className="slideshow-note" role="status" onMouseDown={keepFocusOffButtons}>
          {slidePaused ? "Paused" : "Slideshow"}
          <select
            aria-label="Seconds per photo"
            value={slideSeconds}
            onChange={(e) => {
              setSlideSeconds(Number(e.target.value));
              e.currentTarget.blur();
            }}
          >
            {[2, 3, 5, 8, 12, 20].map((n) => (
              <option key={n} value={n}>
                {n} s
              </option>
            ))}
          </select>
          <button type="button" className="chip" aria-pressed={shuffle} onClick={toggleShuffle}>
            Shuffle
          </button>
          <button type="button" className="btn" title="Pause or resume (Space)" onClick={() => setSlidePaused((p) => !p)}>
            {slidePaused ? "Resume" : "Pause"}
          </button>
          <button type="button" className="btn" onClick={() => setSlideshow(false)}>
            Stop
          </button>
        </div>
      )}
      <div className="viewer-overlay" ref={topBar}>
        <span className="viewer-name">{current.name}</span>
        {meta && (
          <span className="viewer-meta">
            {meta.rejected && <span className="viewer-reject">Rejected</span>}
            {meta.stars > 0 && (
              <span className="viewer-stars" role="img" aria-label={`${meta.stars} ${meta.stars === 1 ? "star" : "stars"}`}>
                {"★".repeat(meta.stars)}
              </span>
            )}
            {meta.tags.map((t) => (
              <span key={t} className="tag-chip">
                {t}
              </span>
            ))}
          </span>
        )}
        {pagesShown > 0 && (
          <span className="viewer-hint" title="Page Up / Page Down">
            Page {shownPage + 1} / {pagesShown}
          </span>
        )}
        {rotated && <span className="viewer-hint">Rotated view, not saved</span>}
        {pausedHere && (
          <span className="viewer-hint" title="Space plays, D / F step">
            Frame {pausedHere.index + 1} / {pausedHere.frames}, paused
          </span>
        )}
        {badges.length > 0 && (
          <span className="viewer-badges" role="group" aria-label="Format">
            {badges.map((b) => (
              <span key={b} className="viewer-badge">
                {b}
              </span>
            ))}
          </span>
        )}
        <span className="viewer-pos">
          {dims && <span className="viewer-dims">{dims}</span>}
          {resolved + 1} / {files.length}
        </span>
        <span className="viewer-buttons">
          <button type="button" className="chip" aria-pressed={nextAfter} onMouseDown={keepFocus} onClick={toggleNextAfter}>
            Next after rating
          </button>
          {current.kind === "image" && !comparing && (
            <button
              type="button"
              className="chip"
              aria-pressed={fitMode === "fill"}
              title="Fill the window with small images too"
              onMouseDown={keepFocus}
              onClick={toggleFit}
            >
              Enlarge small
            </button>
          )}
          {comparing && (
            <button
              type="button"
              className="chip"
              aria-pressed={linked}
              title="One zoom for all photos (L)"
              onMouseDown={keepFocus}
              onClick={() => setLinked((l) => !l)}
            >
              Linked zoom
            </button>
          )}
          <button type="button" className="btn icon" aria-label="Previous file" onMouseDown={keepFocus} disabled={!canPrev} onClick={() => step(-1)}>
            <ChevronLeftIcon />
          </button>
          <button
            type="button"
            className="btn icon"
            aria-label="Next file"
            onMouseDown={keepFocus}
            disabled={!canNext}
            onClick={() => step(1)}
          >
            <ChevronRightIcon />
          </button>
          {(current.kind !== "image" || isEditableImage(current)) && (
            <button
              type="button"
              className="btn"
              title="Edit (E)"
              onMouseDown={keepFocus}
              onClick={() => (current.kind === "image" ? onEdit(current.path) : onEditMedia(current.path))}
            >
              Edit
            </button>
          )}
          {current.kind === "image" && (
            <button
              type="button"
              className="btn"
              aria-pressed={comparing}
              title="Compare side by side (K); Shift+K adds a photo, Tab switches"
              onMouseDown={keepFocus}
              onClick={toggleCompare}
            >
              Compare
            </button>
          )}
          <button
            type="button"
            className="btn icon"
            aria-label={current.kind === "image" ? "Photo info" : current.kind === "video" ? "Video info" : "Sound info"}
            aria-pressed={infoOpen}
            title="Info (I)"
            onMouseDown={keepFocus}
            onClick={toggleInfo}
          >
            <InfoIcon />
          </button>
          {current.kind === "audio" && (
            <>
              <button
                type="button"
                className="btn icon"
                aria-label={repeatLabel(queue.repeat)}
                aria-pressed={queue.repeat !== "off"}
                title={`${repeatLabel(queue.repeat)} (L)`}
                onMouseDown={keepFocus}
                onClick={() => queue.cycleRepeat()}
              >
                {queue.repeat === "one" ? <RepeatOneIcon /> : <RepeatIcon />}
              </button>
              <button
                type="button"
                className="btn icon"
                aria-label="Shuffle"
                aria-pressed={queue.shuffle}
                title="Shuffle (U)"
                onMouseDown={keepFocus}
                onClick={() => queue.toggleShuffle()}
              >
                <ShuffleIcon />
              </button>
            </>
          )}
          {current.kind === "video" && (
            <button
              type="button"
              className="btn icon"
              aria-label="Movie mode"
              aria-pressed={movie}
              title="Movie mode (Shift+Enter)"
              onMouseDown={keepFocus}
              onClick={toggleMovie}
            >
              <FilmIcon />
            </button>
          )}
          {current.kind === "video" && (
            <button
              type="button"
              className="btn icon"
              aria-label="Small player"
              aria-pressed={mini}
              title={mini ? "Back to the window (O or Esc)" : "Small player on top (O)"}
              onMouseDown={keepFocus}
              onClick={() => setMini(!miniRef.current)}
            >
              <MiniIcon />
            </button>
          )}
          <button
            type="button"
            className="btn icon"
            aria-label="Fullscreen"
            aria-pressed={fullscreen}
            title="Fullscreen (Enter or F11)"
            onMouseDown={keepFocus}
            onClick={toggleFullscreen}
          >
            <FullscreenIcon />
          </button>
          <button type="button" className="btn icon" aria-label="Close viewer" onMouseDown={keepFocus} onClick={onClose}>
            <CloseIcon />
          </button>
        </span>
      </div>
    </main>
  );
}
