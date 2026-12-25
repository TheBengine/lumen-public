import Dialog from "../fileops/Dialog";
import { isHelpKey, SHORTCUTS } from "./shortcuts";

/** Every keyboard shortcut, grouped by where it works. "?" opens and closes it. */
export default function ShortcutHelp({ onClose }: { onClose(): void }) {
  const onKey = (e: React.KeyboardEvent) => {
    if (!isHelpKey(e, e.target)) return false;
    onClose();
    return true;
  };
  return (
    <Dialog title="Keyboard shortcuts" onEscape={onClose} className="shortcut-help" onKey={onKey}>
      <div className="shortcut-groups">
        {SHORTCUTS.map((g) => (
          <section key={g.title} className="shortcut-group">
            <h3>{g.title}</h3>
            <dl>
              {g.items.map((s) => (
                <div key={s.does} className="shortcut-row">
                  <dt>
                    {s.keys.map((k, i) => (
                      <kbd key={i}>{k}</kbd>
                    ))}
                  </dt>
                  <dd>{s.does}</dd>
                </div>
              ))}
            </dl>
          </section>
        ))}
      </div>
      <div className="dialog-actions">
        <button type="button" className="btn" onClick={onClose}>
          Close
        </button>
      </div>
    </Dialog>
  );
}
