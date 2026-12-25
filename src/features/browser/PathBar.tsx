import { ChevronRight } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { breadcrumbs } from "../../lib/paths";

interface Props {
  path: string;
  onNavigate: (path: string) => void;
  focusSignal: number;
}

/** Breadcrumbs that turn into an editable address field on click or Ctrl+L. */
export function PathBar({ path, onNavigate, focusSignal }: Props) {
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState(path);
  const inputRef = useRef<HTMLInputElement>(null);

  useEffect(() => setDraft(path), [path]);
  useEffect(() => {
    if (focusSignal > 0) setEditing(true);
  }, [focusSignal]);
  useEffect(() => {
    if (editing) inputRef.current?.select();
  }, [editing]);

  if (editing) {
    return (
      <input
        ref={inputRef}
        aria-label="Address"
        spellCheck={false}
        className="h-6 min-w-0 flex-1 rounded-[3px] border border-accent bg-bg-0 px-2 font-mono text-[12px] text-fg-1 outline-none"
        value={draft}
        onChange={(e) => setDraft(e.target.value)}
        onBlur={() => setEditing(false)}
        onKeyDown={(e) => {
          if (e.key === "Enter") {
            setEditing(false);
            if (draft.trim()) onNavigate(draft.trim());
          } else if (e.key === "Escape") {
            setDraft(path);
            setEditing(false);
          }
          e.stopPropagation();
        }}
      />
    );
  }

  const crumbs = breadcrumbs(path);
  return (
    <nav
      aria-label="Breadcrumb"
      className="flex h-6 min-w-0 flex-1 cursor-text items-center overflow-hidden rounded-[3px] border border-field bg-bg-0 px-1 hover:border-line-strong"
      onClick={(e) => {
        if (e.target === e.currentTarget) setEditing(true);
      }}
    >
      <ol className="flex min-w-0 items-center">
        {crumbs.map((c, i) => (
          // Where there is little room, the folders above give way, and the current one keeps its name.
          <li key={c.path} className="flex min-w-0 items-center overflow-hidden" style={{ flexShrink: i === crumbs.length - 1 ? 1 : 10_000 }}>
            {i > 0 && <ChevronRight size={12} className="mx-0.5 shrink-0 text-fg-3" aria-hidden />}
            <button
              type="button"
              title={c.label}
              className={`min-w-0 truncate rounded-[3px] px-1 py-px text-[12px] hover:bg-bg-3 ${i === crumbs.length - 1 ? "text-fg-1" : "text-fg-2"}`}
              aria-current={i === crumbs.length - 1 ? "location" : undefined}
              onClick={() => onNavigate(c.path)}
            >
              {c.label}
            </button>
          </li>
        ))}
      </ol>
      <div className="h-full min-w-6 flex-1" onClick={() => setEditing(true)} />
    </nav>
  );
}
