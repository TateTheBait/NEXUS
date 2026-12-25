import { DockviewReact, type DockviewReadyEvent, type IDockviewHeaderActionsProps, type IWatermarkPanelProps } from "dockview-react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { AppWindow, FolderOpen, Plus } from "lucide-react";
import { useEffect, useState } from "react";
import { TAB_WINDOW_MIME, type TabPayload } from "../../lib/tabWindow";
import { toastError } from "../../stores/ui";
import { useWorkspace } from "../../stores/workspace";
import { TabHeader } from "./TabHeader";
import { FileBrowserPanel } from "../browser/FileBrowserPanel";
import { PropertiesPanel } from "./PropertiesPanel";
import { TransfersPanel } from "../transfers/TransfersPanel";
import { AnalyzerPanel } from "../analyzer/AnalyzerPanel";
import { SearchPanel } from "../search/SearchPanel";
import { ComparePanel } from "../compare/ComparePanel";
import { addBrowserPane, buildLayout, closeTab, isMovable, moveToNewWindow, movingPanels, receiveTab, setDockApi, stepTab } from "./dock";
import { api } from "../../lib/ipc";

const LAYOUT_KEY = "nexus.layout.v1";
const components = { browser: FileBrowserPanel, properties: PropertiesPanel, transfers: TransfersPanel, analyzer: AnalyzerPanel, search: SearchPanel, compare: ComparePanel };
const theme = { name: "nexus", className: "dockview-theme-nexus", gap: 0 };

/** Initial folders for a fresh workspace: the system drive and the user's home folder. */
export async function defaultLocations(): Promise<string[]> {
  const [vols, folders] = await Promise.all([api.listVolumes().catch(() => []), api.knownFolders().catch(() => [])]);
  const sys = vols.find((v) => v.root.toUpperCase() === "C:\\" && v.status === "ready") ?? vols.find((v) => v.driveType === "fixed" && v.status === "ready");
  const home = folders.find((f) => f.id === "home");
  return [sys?.root ?? "C:\\", home?.path ?? sys?.root ?? "C:\\"];
}

function Watermark(_: IWatermarkPanelProps) {
  return (
    <div className="flex h-full flex-col items-center justify-center gap-2 bg-bg-1 text-fg-3">
      <FolderOpen size={24} strokeWidth={1.5} aria-hidden />
      <p>No panes open. Pick a location in the sidebar, or</p>
      <button
        type="button"
        className="rounded-[3px] bg-accent-fill px-3 py-1 text-[12px] font-medium text-white hover:brightness-90"
        onClick={async () => addBrowserPane({ providerId: "local", path: (await defaultLocations())[0]! })}
      >
        Open This PC's system drive
      </button>
    </div>
  );
}

const headerBtn = "flex h-full w-7 items-center justify-center text-fg-3 hover:bg-bg-3 hover:text-fg-1";

/** Right after the tabs: open a new tab at the home folder. */
function NewTabAction(props: IDockviewHeaderActionsProps) {
  if (!props.panels.some((p) => isMovable(p.id))) return null;
  return (
    <button
      type="button"
      className={headerBtn}
      title="New tab (your home folder)"
      aria-label="New tab"
      onClick={async () => {
        const home = (await defaultLocations())[1]!;
        addBrowserPane({ providerId: "local", path: home }, { reference: props.activePanel?.id, direction: "within" });
      }}
    >
      <Plus size={14} />
    </button>
  );
}

/** Right end of the tab strip: move the active tab into its own window. */
function PopOutAction(props: IDockviewHeaderActionsProps) {
  const id = props.activePanel?.id;
  if (!id || !isMovable(id)) return null;
  return (
    <button type="button" className={headerBtn} title="Move this tab to a new window (or drag the tab outside NEXUS)" aria-label="Move tab to a new window" onClick={() => moveToNewWindow(id)}>
      <AppWindow size={13} />
    </button>
  );
}

/** Drag-and-drop between windows: tear tabs out, take tab windows back. */
function useTabWindows() {
  const [dropTarget, setDropTarget] = useState(false);
  useEffect(() => {
    const un = listen<string>("tab://dock", (ev) => {
      try {
        receiveTab(JSON.parse(ev.payload) as TabPayload);
      } catch (e) {
        toastError(e, "Couldn't take the tab back");
      }
    });
    let depth = 0;
    const isTab = (e: DragEvent) => !!e.dataTransfer && Array.from(e.dataTransfer.types).includes(TAB_WINDOW_MIME);
    const over = (e: DragEvent) => {
      if (!isTab(e)) return;
      e.preventDefault();
      e.stopPropagation();
      e.dataTransfer!.dropEffect = "move";
    };
    const enter = (e: DragEvent) => {
      if (!isTab(e)) return;
      depth++;
      setDropTarget(true);
    };
    const leave = (e: DragEvent) => {
      if (!isTab(e)) return;
      depth = Math.max(0, depth - 1);
      if (depth === 0) setDropTarget(false);
    };
    const drop = (e: DragEvent) => {
      if (!isTab(e)) return;
      e.preventDefault();
      e.stopPropagation();
      depth = 0;
      setDropTarget(false);
      const label = e.dataTransfer!.getData(TAB_WINDOW_MIME);
      if (label) invoke("request_dock", { label }).catch((err) => toastError(err, "Couldn't take the tab back"));
    };
    window.addEventListener("dragover", over, true);
    window.addEventListener("dragenter", enter, true);
    window.addEventListener("dragleave", leave, true);
    window.addEventListener("drop", drop, true);
    return () => {
      un.then((f) => f());
      window.removeEventListener("dragover", over, true);
      window.removeEventListener("dragenter", enter, true);
      window.removeEventListener("dragleave", leave, true);
      window.removeEventListener("drop", drop, true);
    };
  }, []);
  return dropTarget;
}

/** Ctrl+Tab and Ctrl+Shift+Tab go from tab to tab in every part of the window; Ctrl+W closes one. */
function useTabKeys() {
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const step = e.key === "Tab";
      if (!e.ctrlKey || e.altKey || !(step || (e.key.toLowerCase() === "w" && !e.shiftKey))) return;
      e.preventDefault();
      if (document.querySelector('[role="dialog"], [role="menu"]')) return;
      if (step) stepTab(e.shiftKey ? -1 : 1);
      else closeTab();
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, []);
}

export function Workspace() {
  useTabKeys();
  useEffect(() => () => setDockApi(null), []);
  const dropTarget = useTabWindows();

  const onReady = (event: DockviewReadyEvent) => {
    const dock = event.api;
    setDockApi(dock);
    const ws = useWorkspace.getState;

    // A tab dragged and released outside the window becomes its own window.
    let dragging: string | null = null;
    dock.onWillDragPanel((e) => {
      dragging = isMovable(e.panel.id) ? e.panel.id : null;
    });
    dock.onWillDragGroup(() => {
      dragging = null;
    });
    const onDragEnd = (e: DragEvent) => {
      const id = dragging;
      dragging = null;
      if (!id || (e.screenX === 0 && e.screenY === 0)) return;
      const outside = e.screenX < window.screenX || e.screenY < window.screenY || e.screenX > window.screenX + window.outerWidth || e.screenY > window.screenY + window.outerHeight;
      if (outside) moveToNewWindow(id, { x: e.screenX, y: e.screenY });
    };
    document.addEventListener("dragend", onDragEnd, true);

    dock.onDidActivePanelChange((p) => {
      if (p?.id.startsWith("browser-")) ws().setActivePane(p.id);
    });
    dock.onDidRemovePanel((p) => {
      if (p.id.startsWith("browser-")) ws().removePane(p.id);
      // Closing an analysis tab frees its scan (unless the tab is only moving to another window).
      const scanId = (p.params as { scanId?: number } | undefined)?.scanId;
      if (p.view.contentComponent === "analyzer" && scanId != null && !movingPanels.has(p.id)) api.analyzerClose(scanId).catch(() => {});
    });
    let saveTimer: number | undefined;
    dock.onDidLayoutChange(() => {
      window.clearTimeout(saveTimer);
      saveTimer = window.setTimeout(() => localStorage.setItem(LAYOUT_KEY, JSON.stringify(dock.toJSON())), 300);
    });

    const saved = localStorage.getItem(LAYOUT_KEY);
    if (saved) {
      try {
        dock.fromJSON(JSON.parse(saved));
        // Panes restored from layout params; drop orphaned pane state.
        const live = new Set(dock.panels.map((p) => p.id));
        Object.keys(ws().panes).forEach((id) => !live.has(id) && ws().removePane(id));
        if (dock.panels.length > 0) return;
      } catch (err) {
        console.warn("Saved layout could not be restored; using the default layout.", err);
        dock.clear();
      }
    }
    defaultLocations().then((paths) => {
      // onReady can run twice (React StrictMode in dev); only build into an empty workspace.
      if (dock.panels.length === 0) buildLayout("dual", paths.map((path) => ({ providerId: "local", path })));
    });
  };

  return (
    <div className="relative h-full">
      <DockviewReact
        className="h-full"
        components={components}
        defaultTabComponent={TabHeader}
        watermarkComponent={Watermark}
        leftHeaderActionsComponent={NewTabAction}
        rightHeaderActionsComponent={PopOutAction}
        onReady={onReady}
        theme={theme}
      />
      {dropTarget && (
        <div className="pointer-events-none absolute inset-2 flex items-center justify-center rounded-[4px] border-2 border-dashed border-accent bg-accent-soft text-fg-1">
          Drop to put this tab back in the main window
        </div>
      )}
    </div>
  );
}
