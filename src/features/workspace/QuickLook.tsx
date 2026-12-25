import * as Dialog from "@radix-ui/react-dialog";
import { X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { create } from "zustand";
import { EntryIcon } from "../../components/icons";
import { formatBytes, formatDate } from "../../lib/format";
import { typeLabel } from "../../lib/sort";
import { useWorkspace } from "../../stores/workspace";
import type { Entry } from "../../types/nexus";
import { FilePreview } from "./FilePreview";

interface Look {
  paneId: string;
  providerId: string;
  /** Everything in the pane, in its order, to step through with the arrow keys. */
  entries: Entry[];
  index: number;
  canPreview: boolean;
  open: (e: Entry) => void;
}

const useLook = create<{ look: Look | null }>()(() => ({ look: null }));

/** Space bar: a large preview of the item the keyboard is on. */
export const quickLook = (look: Look) => useLook.setState({ look });

export function QuickLook() {
  const look = useLook((s) => s.look);
  return look && <Body look={look} />;
}

function Body({ look }: { look: Look }) {
  const [index, setIndex] = useState(look.index);
  // Holding an arrow key would read every file on the way.
  const [settled, setSettled] = useState(look.index);
  const [returnTo] = useState(() => document.activeElement as HTMLElement | null);
  const box = useRef<HTMLDivElement>(null);
  const entry = look.entries[index]!;

  useEffect(() => {
    const t = setTimeout(() => setSettled(index), 150);
    return () => clearTimeout(t);
  }, [index]);

  const close = (then?: () => void) => {
    useLook.setState({ look: null });
    requestAnimationFrame(() => {
      if (returnTo?.isConnected) returnTo.focus({ preventScroll: true });
      then?.();
    });
  };
  const go = (to: number) => {
    const i = Math.max(0, Math.min(look.entries.length - 1, to));
    const path = look.entries[i]!.path;
    setIndex(i);
    useWorkspace.getState().setSelection(look.paneId, { selection: [path], anchor: path, cursor: path });
  };

  return (
    <Dialog.Root open onOpenChange={(o) => !o && close()}>
      <Dialog.Portal>
        <Dialog.Overlay className="fixed inset-0 z-40 bg-black/45" />
        <Dialog.Content
          ref={box}
          tabIndex={-1}
          aria-describedby={undefined}
          onOpenAutoFocus={(e) => {
            e.preventDefault();
            box.current?.focus();
          }}
          onCloseAutoFocus={(e) => e.preventDefault()}
          onKeyDown={(e) => {
            // Players, the sheet picker and buttons use these keys themselves.
            if ((e.target as HTMLElement).closest("video, audio, select, button")) return;
            if (e.key === " ") close();
            else if (e.key === "Enter") close(() => look.open(entry));
            else if (e.key === "ArrowDown" || e.key === "ArrowRight") go(index + 1);
            else if (e.key === "ArrowUp" || e.key === "ArrowLeft") go(index - 1);
            else return;
            e.preventDefault();
          }}
          className="fixed left-1/2 top-[7%] z-50 flex max-h-[86vh] w-[min(960px,90vw)] -translate-x-1/2 flex-col rounded-[4px] border border-line-strong bg-bg-2 text-[12.5px] shadow-2xl outline-none"
        >
          <header className="flex shrink-0 items-center gap-2 border-b border-line px-3 py-2">
            <EntryIcon entry={entry} size={18} providerId={look.providerId} />
            <Dialog.Title className="truncate text-[13px] font-semibold text-fg-1" title={entry.name}>
              {entry.name}
            </Dialog.Title>
            <span className="shrink-0 text-fg-3">
              {[typeLabel(entry), entry.kind === "file" && entry.size != null ? formatBytes(entry.size) : null, entry.modified ? formatDate(entry.modified) : null].filter(Boolean).join(" · ")}
            </span>
            <Dialog.Close aria-label="Close" title="Close (Space or Esc)" className="ml-auto grid h-6 w-6 shrink-0 place-items-center rounded-[3px] text-fg-3 hover:bg-bg-3 hover:text-fg-1">
              <X size={13} aria-hidden />
            </Dialog.Close>
          </header>
          <div className="min-h-40 flex-1 overflow-y-auto p-3">
            {entry.kind !== "file" ? (
              <p className="text-fg-3">Press Enter to open it.</p>
            ) : !look.canPreview ? (
              <p className="text-fg-3">Files can't be previewed at this location.</p>
            ) : (
              settled === index && <FilePreview key={entry.path} providerId={look.providerId} entry={entry} large />
            )}
          </div>
          <footer className="flex shrink-0 justify-between border-t border-line px-3 py-1.5 text-[11px] text-fg-3">
            <span>Arrow keys: next or previous · Enter: open · Space: close</span>
            <span>
              {(index + 1).toLocaleString()} of {look.entries.length.toLocaleString()}
            </span>
          </footer>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
