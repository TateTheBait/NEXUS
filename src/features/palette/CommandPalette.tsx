import * as Dialog from "@radix-ui/react-dialog";
import { useEffect, useRef, useState } from "react";
import { queryClient } from "../../lib/queryClient";
import { isTabWindow } from "../../lib/tabWindow";
import { resolveTheme } from "../../lib/appearance";
import { useWorkspace, type Density } from "../../stores/workspace";
import type { Bookmark } from "../../types/nexus";
import type { MenuItem } from "../browser/BrowserMenu";
import { openAutomation } from "../automation/AutomationDialog";
import { openConnectionEditor } from "../connections/store";
import { qk } from "../queries";
import { openSettings } from "../settings/SettingsDialog";
import { addBrowserPane, applyPreset, closeTab, openLocation, stepTab, toggleProperties, toggleTransfers } from "../workspace/dock";
import { defaultLocations } from "../workspace/Workspace";
import { commandsOf, matchCommands, paneCommands, type Command } from "./commands";

const DENSITIES: { value: Density; label: string }[] = [
  { value: "compact", label: "compact" },
  { value: "default", label: "normal" },
  { value: "comfortable", label: "roomy" },
];

/** What isn't about one pane. A tab window has neither the dock nor the sidebar. */
function windowCommands(): Command[] {
  const ws = useWorkspace.getState();
  if (isTabWindow) return [];
  const preset = (p: "single" | "dual") => defaultLocations().then((l) => applyPreset(p, l));
  const dark = resolveTheme(ws.theme, matchMedia("(prefers-color-scheme: dark)").matches) === "dark";
  const items: MenuItem[] = [
    { label: "New tab", onSelect: () => defaultLocations().then((l) => addBrowserPane({ providerId: "local", path: l[0]! })) },
    { label: "Next tab", shortcut: "Ctrl+Tab", onSelect: () => stepTab(1) },
    { label: "Previous tab", shortcut: "Ctrl+Shift+Tab", onSelect: () => stepTab(-1) },
    { label: "Close tab", shortcut: "Ctrl+W", onSelect: closeTab },
    { label: "Single pane", onSelect: () => preset("single") },
    { label: "Dual pane", onSelect: () => preset("dual") },
    { label: "Show or hide properties", onSelect: toggleProperties },
    { label: "Show or hide transfers", onSelect: toggleTransfers },
    { label: ws.showHidden ? "Hide hidden items" : "Show hidden items", onSelect: () => ws.setShowHidden(!ws.showHidden) },
    { label: ws.systemIcons ? "Use NEXUS icons" : "Use Windows icons", onSelect: () => ws.setSystemIcons(!ws.systemIcons) },
    { label: dark ? "Light theme" : "Dark theme", onSelect: () => ws.setTheme(dark ? "light" : "dark") },
    ...DENSITIES.filter((d) => d.value !== ws.density).map((d) => ({ label: `Row spacing: ${d.label}`, onSelect: () => ws.setDensity(d.value) })),
    { label: "New connection…", onSelect: () => openConnectionEditor() },
    { label: "Automation rules…", onSelect: openAutomation },
    { label: "Settings…", onSelect: openSettings },
  ];
  const marks = queryClient.getQueryData<Bookmark[]>(qk.bookmarks) ?? [];
  return [...commandsOf("NEXUS", items), ...commandsOf("Bookmarks", marks.map((b) => ({ label: `Go to ${b.label}`, onSelect: () => openLocation(b.providerId, b.path) })))];
}

export function CommandPalette() {
  const [commands, setCommands] = useState<Command[] | null>(null);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (!e.ctrlKey || !e.shiftKey || e.altKey || e.key.toLowerCase() !== "p") return;
      e.preventDefault(); // otherwise the web view prints
      if (document.querySelector('[role="dialog"], [role="menu"]')) return;
      setCommands([...paneCommands(useWorkspace.getState().activePaneId), ...windowCommands()]);
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, []);
  return commands && <Palette all={commands} close={() => setCommands(null)} />;
}

function Palette({ all, close }: { all: Command[]; close: () => void }) {
  const [query, setQuery] = useState("");
  const [at, setAt] = useState(0);
  const [returnTo] = useState(() => document.activeElement as HTMLElement | null);
  const list = useRef<HTMLUListElement>(null);
  const found = matchCommands(all, query);
  const chosen = found[at];

  useEffect(() => {
    list.current?.children[at]?.scrollIntoView({ block: "nearest" });
  }, [at]);

  const leave = (then?: () => void) => {
    close();
    // The keyboard goes back to the pane first, so a dialog the command opens returns it there too.
    requestAnimationFrame(() => {
      if (returnTo?.isConnected) returnTo.focus({ preventScroll: true });
      then?.();
    });
  };
  const run = (c: Command | undefined) => c && !c.disabled && leave(() => c.onSelect());

  return (
    <Dialog.Root open onOpenChange={(o) => !o && leave()}>
      <Dialog.Portal>
        <Dialog.Overlay className="fixed inset-0 z-40 bg-black/45" />
        <Dialog.Content
          aria-describedby={undefined}
          onCloseAutoFocus={(e) => e.preventDefault()}
          className="fixed left-1/2 top-[14%] z-50 flex max-h-[60vh] w-[560px] max-w-[92vw] -translate-x-1/2 flex-col overflow-hidden rounded-[4px] border border-line-strong bg-bg-2 text-[12.5px] shadow-2xl outline-none"
        >
          <Dialog.Title className="sr-only">Commands</Dialog.Title>
          <input
            autoFocus
            role="combobox"
            aria-expanded
            aria-controls="palette-list"
            aria-activedescendant={chosen ? `palette-${at}` : undefined}
            aria-label="Command"
            placeholder="Type what you want to do"
            spellCheck={false}
            className="h-10 shrink-0 border-b border-line bg-transparent px-3 text-[13.5px] text-fg-1 outline-none placeholder:text-fg-3"
            value={query}
            onChange={(e) => {
              setQuery(e.target.value);
              setAt(0);
            }}
            onKeyDown={(e) => {
              const last = found.length - 1;
              if (e.key === "ArrowDown") setAt(at >= last ? 0 : at + 1);
              else if (e.key === "ArrowUp") setAt(at <= 0 ? Math.max(0, last) : at - 1);
              else if (e.key === "PageDown") setAt(Math.max(0, Math.min(last, at + 10)));
              else if (e.key === "PageUp") setAt(Math.max(0, at - 10));
              else if (e.key === "Enter") run(chosen);
              else return;
              e.preventDefault();
            }}
          />
          <ul id="palette-list" ref={list} role="listbox" aria-label="Commands" className="min-h-0 flex-1 overflow-y-auto p-1">
            {found.map((c, i) => (
              <li
                key={`${c.group}|${c.label}|${i}`}
                id={`palette-${i}`}
                role="option"
                aria-selected={i === at}
                aria-disabled={!!c.disabled}
                onMouseMove={() => i !== at && setAt(i)}
                onClick={() => run(c)}
                className={`flex items-center gap-2 rounded-[3px] px-2 py-1 ${i === at ? "bg-bg-3" : ""} ${c.disabled ? "text-fg-3" : c.danger ? "text-danger" : "text-fg-1"}`}
              >
                <span className="truncate">{c.label}</span>
                {c.disabled && <span className="truncate text-[11px]">{c.disabled}</span>}
                <span className="ml-auto shrink-0 text-[11px] text-fg-3">{c.shortcut ?? c.group}</span>
              </li>
            ))}
          </ul>
          {found.length === 0 && <p className="px-3 pb-3 text-fg-3">No command matches “{query}”.</p>}
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
