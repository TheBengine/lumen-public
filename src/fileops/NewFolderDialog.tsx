import { useRef, useState } from "react";
import { folderName } from "./batch";
import Dialog from "./Dialog";
import { itemsText } from "./renameModel";
import "./fileops.css";

interface Props {
  /** What moves into the new folder. */
  count: number;
  folders: number;
  /** The folder it is made in. */
  parent: string;
  onCreate(name: string): void;
  onCancel(): void;
}

/** Characters Windows does not allow in a name. */
const BAD = /[<>:"/\\|?*\u0000-\u001f]/;

/** Why `name` cannot be a folder name, or null. Rust checks again (reserved names, length). */
export function folderNameProblem(name: string): string | null {
  const n = name.trim();
  if (n === "") return null;
  if (BAD.test(n)) return 'A name can\'t contain < > : " / \\ | ? or *.';
  if (/[. ]$/.test(n)) return "A name can't end with a dot or a space.";
  return null;
}

/** "Move to new folder…": the folder's name, then the move. */
export default function NewFolderDialog({ count, folders, parent, onCreate, onCancel }: Props) {
  const ref = useRef<HTMLInputElement>(null);
  const [name, setName] = useState("New folder");
  const problem = folderNameProblem(name);
  const ok = name.trim() !== "" && problem === null;
  return (
    <Dialog title={`Move ${itemsText(count, folders)} to a new folder`} className="new-folder-dialog" initialFocus={ref} onEscape={onCancel}>
      <form
        onSubmit={(e) => {
          e.preventDefault();
          if (ok) onCreate(name.trim());
        }}
      >
        <label className="dialog-field">
          <span>Name, in {folderName(parent)}</span>
          <input
            ref={ref}
            type="text"
            value={name}
            spellCheck={false}
            aria-invalid={problem !== null}
            aria-describedby={problem ? "new-folder-problem" : undefined}
            onFocus={(e) => e.currentTarget.select()}
            onChange={(e) => setName(e.target.value)}
          />
        </label>
        {problem && (
          <p id="new-folder-problem" className="dialog-text dialog-error" role="alert">
            {problem}
          </p>
        )}
        <div className="dialog-actions">
          <button type="button" className="btn" onClick={onCancel}>
            Cancel
          </button>
          <button type="submit" className="btn" disabled={!ok}>
            Create and move
          </button>
        </div>
      </form>
    </Dialog>
  );
}
