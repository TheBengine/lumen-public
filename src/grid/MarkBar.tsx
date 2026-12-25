interface Props {
  /** "5 marked, 240.0 MB". */
  label: string;
  /** Marked images; only these can be edited. */
  editCount: number;
  onEdit(): void;
  onCancel(): void;
}

export default function MarkBar({ label, editCount, onEdit, onCancel }: Props) {
  return (
    <div className="markbar" role="toolbar" aria-label="Marked files">
      <span className="markbar-count" aria-live="polite">
        {label}
      </span>
      <button className="btn" type="button" disabled={editCount === 0}
        title={editCount === 0 ? "Only images can be edited" : undefined} onClick={onEdit}>
        Edit
      </button>
      <button className="btn" type="button" onClick={onCancel}>
        Cancel
      </button>
    </div>
  );
}
