import { invoke } from "@tauri-apps/api/core";
import type { MapBounds } from "./mapModel";

// The commands of src-tauri/src/photo_map.rs. `id` names one opening of the map; ids only grow.

export interface MapSummary {
  scanned: number;
  placed: number;
  capped: boolean;
  /** Photos left out because they are only in the cloud. */
  online: number;
  /** Around every placed photo; null without one. */
  bounds: MapBounds | null;
}
export interface MapMarker {
  id: number;
  x: number;
  y: number;
  count: number;
  /** Its newest photo. */
  path: string;
}
export interface MarkerPhotos {
  /** The newest ones (Rust lists a few hundred at most). */
  paths: string[];
  total: number;
  bounds: MapBounds;
}

export const openPhotoMap = (id: number, folder: string, recursive: boolean) => invoke<MapSummary>("photo_map_open", { id, folder, recursive });
export const closePhotoMap = (id: number) => invoke<null>("photo_map_close", { id });
export const photoMapMarkers = (id: number, zoom: number, area: MapBounds) => invoke<MapMarker[]>("photo_map_markers", { id, zoom, ...area });
export const photoMapPhotos = (id: number, zoom: number, marker: number) => invoke<MarkerPhotos>("photo_map_photos", { id, zoom, marker });

/** A map picture, fetched and kept by Rust (map_tiles.rs). `attempt` makes "Try again" a new request. */
export const tileUrl = (key: string, attempt = 0) => `http://media.localhost/tile/${key}${attempt > 0 ? `?r=${attempt}` : ""}`;

let last = 0;
/** Grows across reloads of the page too: Rust ignores ids it has seen closed. */
export const nextMapId = () => (last = Math.max(last + 1, Date.now()));
