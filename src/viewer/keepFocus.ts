/** Mouse clicks must not leave focus on a button (Space or Enter would then repeat it); Tab still reaches them. */
export const keepFocus = (e: { preventDefault(): void }) => e.preventDefault();

/**
 * `keepFocus` for a bar that also holds a drop-down: a prevented mousedown would keep the list
 * from opening, so a select takes its click (and gives focus back once a value is chosen).
 */
export const keepFocusOffButtons = (e: { target: EventTarget; preventDefault(): void }) => {
  if ((e.target as Element).tagName !== "SELECT") e.preventDefault();
};
