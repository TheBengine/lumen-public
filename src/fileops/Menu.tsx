import { useEffect, useLayoutEffect, useRef, useState } from "react";

export interface MenuItem {
  label: string;
  /** Muted text on the right: a shortcut or a path. */
  hint?: string;
  /** Tooltip (for example the full path of a folder). */
  title?: string;
  onSelect?(): void;
  submenu?: MenuItem[];
  disabled?: boolean;
  /** Draws a divider above the item. */
  divider?: boolean;
}

/** Where the menu opens: a point (top-left corner), or null to centre it. */
export type MenuAt = { x: number; y: number } | null;

const MARGIN = 8;

interface MenuProps {
  items: MenuItem[];
  at: MenuAt;
  label: string;
  /** Optional muted heading (for example "3 files"). */
  heading?: string;
  onClose(): void;
}

/**
 * A quiet popup menu with cascading submenus. Arrow keys move, Enter/Space pick, → opens and ←/Esc
 * closes a submenu, Esc or Tab or a click outside closes the menu; focus goes back where it was.
 */
export default function Menu({ items, at, label, heading, onClose }: MenuProps) {
  // Captured during the first render, before any item takes focus.
  const [returnTo] = useState(() => document.activeElement as HTMLElement | null);
  useEffect(() => () => returnTo?.focus({ preventScroll: true }), [returnTo]);

  const pick = (item: MenuItem) => {
    onClose();
    item.onSelect?.();
  };

  return (
    <div
      className="menu-scrim"
      onMouseDown={onClose}
      onContextMenu={(e) => {
        e.preventDefault();
        onClose();
      }}
    >
      <MenuList items={items} at={at} label={label} heading={heading} depth={0} autoFocus onPick={pick} onBack={onClose} onClose={onClose} />
    </div>
  );
}

interface ListProps {
  items: MenuItem[];
  at: MenuAt;
  /** A submenu flips to end at this x when it does not fit on the right. */
  flipX?: number;
  label: string;
  heading?: string;
  depth: number;
  /** Focus the first item once the list is placed. */
  autoFocus: boolean;
  onPick(item: MenuItem): void;
  /** Closes this list (a submenu returns to its parent item). */
  onBack(): void;
  onClose(): void;
}

function MenuList({ items, at, flipX, label, heading, depth, autoFocus, onPick, onBack, onClose }: ListProps) {
  const ref = useRef<HTMLUListElement>(null);
  const [pos, setPos] = useState<{ left: number; top: number } | null>(null);
  const [open, setOpen] = useState<{ index: number; focus: boolean } | null>(null);
  const buttons = () => [...(ref.current?.querySelectorAll<HTMLButtonElement>(":scope > li > button:not(:disabled)") ?? [])];

  // Place inside the window once the size is known.
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const { width, height } = el.getBoundingClientRect();
    const maxLeft = window.innerWidth - width - MARGIN;
    const maxTop = window.innerHeight - height - MARGIN;
    let left = at ? at.x : (window.innerWidth - width) / 2;
    if (at && left > maxLeft && flipX !== undefined) left = flipX - width;
    const top = at ? at.y : (window.innerHeight - height) / 2;
    setPos({ left: Math.max(MARGIN, Math.min(left, maxLeft)), top: Math.max(MARGIN, Math.min(top, maxTop)) });
  }, [at, flipX, items.length]);

  // A hidden (not yet placed) list cannot take focus, so wait for the position.
  const placed = pos !== null;
  useEffect(() => {
    if (placed && autoFocus) buttons()[0]?.focus({ preventScroll: true });
  }, [placed, autoFocus]);

  const move = (delta: number | "first" | "last") => {
    const list = buttons();
    if (list.length === 0) return;
    const cur = list.indexOf(document.activeElement as HTMLButtonElement);
    const next =
      delta === "first" ? 0 : delta === "last" ? list.length - 1 : (cur + delta + list.length) % list.length;
    list[cur < 0 && typeof delta === "number" ? (delta > 0 ? 0 : list.length - 1) : next].focus();
  };

  const onKeyDown = (e: React.KeyboardEvent) => {
    // The menu is modal: keys never reach the grid, the viewer or a parent list.
    e.stopPropagation();
    const index = Number((document.activeElement as HTMLElement | null)?.dataset.index ?? -1);
    switch (e.key) {
      case "ArrowDown":
        e.preventDefault();
        move(1);
        break;
      case "ArrowUp":
        e.preventDefault();
        move(-1);
        break;
      case "Home":
        e.preventDefault();
        move("first");
        break;
      case "End":
        e.preventDefault();
        move("last");
        break;
      case "ArrowRight":
        e.preventDefault();
        if (items[index]?.submenu && !items[index].disabled) setOpen({ index, focus: true });
        break;
      case "ArrowLeft":
        e.preventDefault();
        if (depth > 0) onBack();
        break;
      case "Escape":
        e.preventDefault();
        onBack();
        break;
      case "Tab":
        e.preventDefault();
        onClose();
        break;
    }
  };

  const closeSub = () => {
    const i = open?.index;
    setOpen(null);
    if (i !== undefined) ref.current?.querySelector<HTMLButtonElement>(`:scope > li > button[data-index="${i}"]`)?.focus();
  };

  const subAt = (i: number) => {
    const btn = ref.current?.querySelector<HTMLButtonElement>(`:scope > li > button[data-index="${i}"]`);
    const r = btn?.getBoundingClientRect();
    return r ? { at: { x: r.right + 2, y: r.top - 4 }, flipX: r.left - 2 } : { at: null, flipX: undefined };
  };

  return (
    <>
      <ul
        ref={ref}
        className="menu"
        role="menu"
        aria-label={label}
        style={pos ? { left: pos.left, top: pos.top } : { left: 0, top: 0, visibility: "hidden" }}
        onMouseDown={(e) => e.stopPropagation()}
        onKeyDown={onKeyDown}
      >
        {heading && (
          <li role="presentation" className="menu-heading">
            {heading}
          </li>
        )}
        {items.map((item, i) => (
          <li key={`${i}-${item.label}`} role="none" className={item.divider ? "menu-divided" : undefined}>
            <button
              type="button"
              role="menuitem"
              className="menu-item"
              data-index={i}
              tabIndex={-1}
              disabled={item.disabled}
              title={item.title}
              aria-haspopup={item.submenu ? "menu" : undefined}
              aria-expanded={item.submenu ? open?.index === i : undefined}
              onMouseEnter={(e) => {
                e.currentTarget.focus({ preventScroll: true });
                setOpen(item.submenu ? { index: i, focus: false } : null);
              }}
              onClick={() => (item.submenu ? setOpen({ index: i, focus: true }) : onPick(item))}
            >
              <span className="menu-label">{item.label}</span>
              {item.hint && <span className="menu-hint">{item.hint}</span>}
              {item.submenu && (
                <span className="menu-arrow" aria-hidden="true">
                  {"›"}
                </span>
              )}
            </button>
          </li>
        ))}
      </ul>
      {open && items[open.index]?.submenu && (
        <SubMenu
          key={open.index}
          item={items[open.index]}
          place={subAt(open.index)}
          focus={open.focus}
          depth={depth + 1}
          onPick={onPick}
          onBack={closeSub}
          onClose={onClose}
        />
      )}
    </>
  );
}

function SubMenu({
  item,
  place,
  focus,
  depth,
  onPick,
  onBack,
  onClose,
}: {
  item: MenuItem;
  place: { at: MenuAt; flipX?: number };
  focus: boolean;
  depth: number;
  onPick(item: MenuItem): void;
  onBack(): void;
  onClose(): void;
}) {
  // The position is taken once, when the submenu opens.
  const [at] = useState(place);
  return (
    <MenuList
      items={item.submenu ?? []}
      at={at.at}
      flipX={at.flipX}
      label={item.label}
      depth={depth}
      autoFocus={focus}
      onPick={onPick}
      onBack={onBack}
      onClose={onClose}
    />
  );
}
