import { useEffect, useRef, useState } from "react";
import { dragStarted } from "../fileops/dragTargets";
import Menu, { type MenuAt } from "../fileops/Menu";
import { CloseIcon, PlusIcon } from "../topbar/icons";
import { stripKeyAction } from "./tabKeys";
import { indexAt, tabFolder, tabLabel, tabTooltip, type Tab } from "./tabsModel";
import "./tabs.css";

interface Props {
  tabs: readonly Tab[];
  /** Id of the active tab. */
  active: number;
  /** Under the fullscreen viewer and the editors the strip is not there. */
  hidden: boolean;
  onActivate(id: number): void;
  onClose(id: number): void;
  onNew(): void;
  /** A second tab on what tab `id` shows. */
  onDuplicate(id: number): void;
  /** Every tab but `id` closes. */
  onCloseOthers(id: number): void;
  /** The tab closed last comes back. */
  onReopen(): void;
  /** A tab was dragged to position `to`. */
  onMove(id: number, to: number): void;
}

/**
 * The tabs along the top of the window, as in Explorer: a click shows a tab, the × or a
 * middle-click closes it, + opens a new one, and a tab can be dragged to another place. With the
 * keyboard the strip is one Tab stop; Left and Right (Home, End) switch tabs, Delete closes one.
 * Each tab is also a drop target for files (they go into its folder).
 */
export default function TabStrip({ tabs, active, hidden, onActivate, onClose, onNew, onDuplicate, onCloseOthers, onReopen, onMove }: Props) {
  /** The tab whose menu is open (right-click, or the menu key on its name). */
  const [menu, setMenu] = useState<{ id: number; at: MenuAt } | null>(null);
  const list = useRef<HTMLDivElement>(null);
  /** Each tab's element and its name button, by tab id. */
  const els = useRef(new Map<number, HTMLDivElement>());
  const names = useRef(new Map<number, HTMLButtonElement>());
  const order = useRef(tabs);
  order.current = tabs;
  const [dragging, setDragging] = useState<number | null>(null);
  const stopDrag = useRef<(() => void) | null>(null);
  useEffect(() => () => stopDrag.current?.(), []);

  // The active tab stays in view while the strip scrolls; a switch made with the keyboard in the
  // strip keeps the focus there.
  useEffect(() => {
    const el = els.current.get(active);
    if (!el) return;
    el.scrollIntoView?.({ block: "nearest", inline: "nearest" });
    const focused = document.activeElement;
    if (focused && list.current?.contains(focused) && !el.contains(focused)) names.current.get(active)?.focus();
  }, [active, tabs.length]);

  /** A press on a tab that moves 6 px sideways drags the tab to another place in the strip. */
  const press = (e: React.PointerEvent, id: number) => {
    if (e.button !== 0) return;
    onActivate(id);
    stopDrag.current?.();
    const x0 = e.clientX;
    let moving = false;
    const move = (ev: PointerEvent) => {
      if (!moving && !dragStarted(ev.clientX - x0, 0)) return;
      if (!moving) {
        moving = true;
        setDragging(id);
      }
      const mids = order.current.flatMap((t) => {
        const b = t.id === id ? undefined : els.current.get(t.id)?.getBoundingClientRect();
        return b ? [(b.left + b.right) / 2] : [];
      });
      onMove(id, indexAt(ev.clientX, mids));
    };
    const finish = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", finish);
      window.removeEventListener("pointercancel", finish);
      stopDrag.current = null;
      setDragging(null);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", finish);
    window.addEventListener("pointercancel", finish);
    stopDrag.current = finish;
  };

  return (
    <div className="tabstrip" hidden={hidden}>
      <div
        ref={list}
        className="tabs"
        role="tablist"
        aria-label="Tabs"
        onWheel={(e) => {
          // The wheel moves along the strip when the tabs do not fit.
          if (e.deltaY !== 0) e.currentTarget.scrollLeft += e.deltaY;
        }}
      >
        {tabs.map((tab, at) => {
          const label = tabLabel(tab);
          const current = tab.id === active;
          const folder = tabFolder(tab);
          return (
            <div
              key={tab.id}
              ref={(el) => {
                if (el) els.current.set(tab.id, el);
                else els.current.delete(tab.id);
              }}
              role="presentation"
              className={`tab${current ? " active" : ""}${dragging === tab.id ? " dragging" : ""}`}
              title={tabTooltip(tab)}
              data-tab-id={tab.id}
              // Files dropped on a tab go into its folder, also while another screen is under it.
              data-drop-path={folder ?? undefined}
              data-drop-always={folder ? "" : undefined}
              onPointerDown={(e) => press(e, tab.id)}
              onMouseDown={(e) => {
                // A press does not move the keyboard focus into the strip (the tab's grid takes
                // it), and a middle-click (it closes the tab) shows no autoscroll cursor.
                if (e.button === 0 || e.button === 1) e.preventDefault();
              }}
              onAuxClick={(e) => {
                if (e.button === 1) onClose(tab.id);
              }}
              onContextMenu={(e) => {
                e.preventDefault();
                setMenu({ id: tab.id, at: { x: e.clientX, y: e.clientY } });
              }}
            >
              <button
                ref={(el) => {
                  if (el) names.current.set(tab.id, el);
                  else names.current.delete(tab.id);
                }}
                type="button"
                role="tab"
                className="tab-name"
                aria-selected={current}
                tabIndex={current ? 0 : -1}
                // Enter and Space; a pointer press has shown the tab already.
                onClick={() => onActivate(tab.id)}
                onKeyDown={(e) => {
                  if (e.ctrlKey || e.altKey || e.metaKey || e.shiftKey) return;
                  const action = stripKeyAction(e.key, at, tabs.length);
                  if (!action) return;
                  e.preventDefault();
                  if (action.type === "close") onClose(tab.id);
                  else if (action.to !== at) {
                    const next = tabs[action.to];
                    onActivate(next.id);
                    names.current.get(next.id)?.focus();
                  }
                }}
              >
                {label}
              </button>
              <button
                type="button"
                className="tab-close"
                aria-label={`Close ${label}`}
                title="Close tab (Ctrl+W, middle-click)"
                tabIndex={-1}
                onPointerDown={(e) => e.stopPropagation()}
                onClick={() => onClose(tab.id)}
              >
                <CloseIcon />
              </button>
            </div>
          );
        })}
      </div>
      <button type="button" className="tab-new" aria-label="New tab" title="New tab (Ctrl+T)" onClick={onNew}>
        <PlusIcon />
      </button>
      {menu && (
        <Menu
          label="Tab"
          at={menu.at}
          onClose={() => setMenu(null)}
          items={[
            { label: "Duplicate tab", onSelect: () => onDuplicate(menu.id), disabled: tabFolder(tabs.find((t) => t.id === menu.id) ?? tabs[0]) === null },
            { label: "Reopen closed tab", hint: "Ctrl+Shift+T", onSelect: onReopen },
            { label: "Close tab", hint: "Ctrl+W", onSelect: () => onClose(menu.id), divider: true },
            { label: "Close other tabs", onSelect: () => onCloseOthers(menu.id), disabled: tabs.length < 2 },
          ]}
        />
      )}
    </div>
  );
}
