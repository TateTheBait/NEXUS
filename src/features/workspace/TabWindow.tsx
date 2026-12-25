import { EditWithDialog } from "../edit/EditWithDialog";
import { useApplyAppearance } from "../../lib/appearance";
import { startEditSync } from "../../stores/edits";
import * as Tooltip from "@radix-ui/react-tooltip";
import { QueryClientProvider } from "@tanstack/react-query";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import type { IDockviewPanelProps } from "dockview-react";
import { Folder, PanelTopClose, PieChart } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { CommandPalette } from "../palette/CommandPalette";
import { QuickLook } from "../workspace/QuickLook";
import { RenameDialog } from "../rename/RenameDialog";
import { DialogHost } from "../../components/DialogHost";
import { ErrorBoundary } from "../../components/ErrorBoundary";
import { Toasts } from "../../components/Toasts";
import { Logo, WindowControls } from "../../components/WindowControls";
import { api } from "../../lib/ipc";
import { parentOf } from "../../lib/paths";
import { queryClient } from "../../lib/queryClient";
import { TAB_WINDOW_MIME, type TabPayload } from "../../lib/tabWindow";
import { startTransferSync } from "../../stores/transfers";
import { startUndoSync } from "../../stores/undo";
import { currentPath, useWorkspace } from "../../stores/workspace";
import { AnalyzerPanel } from "../analyzer/AnalyzerPanel";
import { refreshFolder } from "../browser/actions";
import { FileBrowserPanel, type BrowserParams } from "../browser/FileBrowserPanel";
import { ConnectionDialogs } from "../connections/ConnectionDialogs";
import { sendToMain } from "./dock";

const PANE_ID = "browser-tabwindow";

/** A single tab that was dragged out of the main window. */
export function TabWindow({ initial }: { initial: TabPayload }) {
  const theme = useWorkspace((s) => s.theme);
  const density = useWorkspace((s) => s.density);
  const accent = useWorkspace((s) => s.accent);
  useApplyAppearance(theme, accent, density);
  const [title, setTitle] = useState(initial.title);
  const params = useRef(initial.params);
  const label = getCurrentWindow().label;

  const current = (): TabPayload => {
    if (initial.component === "browser") {
      const pane = useWorkspace.getState().panes[PANE_ID];
      return { component: "browser", params: { providerId: pane?.providerId ?? params.current.providerId, path: currentPath(pane) ?? params.current.path }, title, near: initial.near };
    }
    return { component: "analyzer", params: { ...params.current, autoStart: params.current.scanId == null }, title, near: initial.near };
  };
  const currentRef = useRef(current);
  currentRef.current = current;
  const docking = useRef(false);
  const dockBack = () => {
    docking.current = true;
    return sendToMain(currentRef.current(), true);
  };

  useEffect(() => {
    useWorkspace.getState().setActivePane(PANE_ID);
    const un = listen("tab://request-dock", () => dockBack());
    // Closing this window (not docking it) ends its analysis and frees the scan.
    const unClose = getCurrentWindow().onCloseRequested(() => {
      const id = params.current.scanId;
      if (!docking.current && id != null) return api.analyzerClose(id).catch(() => {});
    });
    // Keep listings fresh after transfers; the main window shows the queue and its messages.
    let stop: (() => void) | undefined;
    startTransferSync(
      (j) => {
        refreshFolder(j.destinationProviderId ?? j.providerId, j.destination);
        new Set(j.sources.map(parentOf)).forEach((p) => refreshFolder(j.providerId, p));
      },
      () => {},
    ).then((f) => (stop = f));
    let stopUndo: (() => void) | undefined;
    startUndoSync().then((f) => (stopUndo = f));
    let stopEdits: (() => void) | undefined;
    startEditSync().then((f) => (stopEdits = f));
    return () => {
      un.then((f) => f());
      unClose.then((f) => f());
      stop?.();
      stopEdits?.();
      stopUndo?.();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // The panels expect a Dockview panel API; only these parts are used.
  const panelApi = useMemo(
    () => ({
      id: PANE_ID,
      setTitle: (t: string) => {
        setTitle(t);
        getCurrentWindow().setTitle(`${t} — NEXUS`).catch(() => {});
      },
      updateParameters: (p: Partial<TabPayload["params"]>) => {
        params.current = { ...params.current, ...p };
      },
    }),
    [],
  );
  const props = { api: panelApi, params: initial.params } as unknown as IDockviewPanelProps<BrowserParams & { autoStart?: boolean }>;
  const Icon = initial.component === "analyzer" ? PieChart : Folder;

  return (
    <QueryClientProvider client={queryClient}>
      <Tooltip.Provider>
        <div className="flex h-full flex-col bg-bg-1">
          <header data-tauri-drag-region className="flex h-9 shrink-0 select-none items-center gap-2 border-b border-line bg-bg-0 pl-3">
            <Logo size={16} />
            <div
              draggable
              title="Drag onto the main NEXUS window to put this tab back"
              className="flex h-7 max-w-[50%] cursor-grab items-center gap-1.5 rounded-t-[4px] border border-b-0 border-line bg-bg-1 px-2.5 text-[12px] text-fg-1 active:cursor-grabbing"
              onDragStart={(e) => {
                e.dataTransfer.setData(TAB_WINDOW_MIME, label);
                e.dataTransfer.setData("text/plain", title);
                e.dataTransfer.effectAllowed = "move";
              }}
            >
              <Icon size={13} className={initial.component === "analyzer" ? "text-analysis" : "text-fg-2"} aria-hidden />
              <span className="truncate">{title}</span>
            </div>
            <div data-tauri-drag-region className="h-full flex-1" />
            <button type="button" className="flex h-7 items-center gap-1 rounded-[3px] px-2 text-[12px] text-fg-2 hover:bg-bg-3 hover:text-fg-1" title="Put this tab back in the main window" onClick={dockBack}>
              <PanelTopClose size={13} /> Back to main window
            </button>
            <WindowControls />
          </header>
          <main className="min-h-0 flex-1">
            <ErrorBoundary area="this tab">{initial.component === "analyzer" ? <AnalyzerPanel {...(props as unknown as Parameters<typeof AnalyzerPanel>[0])} /> : <FileBrowserPanel {...props} />}</ErrorBoundary>
          </main>
        </div>
        <ErrorBoundary area="a dialog">
          <ConnectionDialogs />
          <DialogHost />
          <RenameDialog />
          <QuickLook />
          <CommandPalette />
          <EditWithDialog />
        </ErrorBoundary>
        <Toasts />
      </Tooltip.Provider>
    </QueryClientProvider>
  );
}
