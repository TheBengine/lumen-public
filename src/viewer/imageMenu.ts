// Context-menu items for one image (in the grid and in the viewer): set it as the desktop
// background. The work happens in Rust. ("Copy image", Ctrl+Alt+C, is the file menu's own.)
import { errorText } from "../app/messages";
import { setWallpaper } from "../lib/api";
import type { Entry } from "../lib/types";
import type { MenuItem } from "../fileops/Menu";

export function imageMenuItems(target: Pick<Entry, "path" | "kind"> | undefined, onMessage: (text: string, error?: boolean) => void): MenuItem[] {
  if (!target || target.kind !== "image") return [];
  const path = target.path;
  return [
    {
      label: "Set as desktop background",
      onSelect: () =>
        setWallpaper(path).then(
          () => onMessage("Set as desktop background"),
          (e) => {
            console.error("set_wallpaper failed", path, e);
            onMessage(errorText(e, "set the desktop background"), true);
          },
        ),
    },
  ];
}
