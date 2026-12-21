import { DockviewReact, type DockviewReadyEvent, type IWatermarkPanelProps } from "dockview-react";
import { FolderOpen } from "lucide-react";
import { useEffect } from "react";
import { api } from "../../lib/ipc";
import { useWorkspace } from "../../stores/workspace";
import { FileBrowserPanel } from "../browser/FileBrowserPanel";
import { PropertiesPanel } from "./PropertiesPanel";
import { TransfersPanel } from "../transfers/TransfersPanel";
import { AnalyzerPanel } from "../analyzer/AnalyzerPanel";
import { addBrowserPane, buildLayout, setDockApi } from "./dock";

const LAYOUT_KEY = "nexus.layout.v1";
const components = { browser: FileBrowserPanel, properties: PropertiesPanel, transfers: TransfersPanel, analyzer: AnalyzerPanel };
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
        className="rounded-[3px] bg-accent px-3 py-1 text-[12px] font-medium text-white hover:brightness-110"
        onClick={async () => addBrowserPane({ providerId: "local", path: (await defaultLocations())[0]! })}
      >
        Open This PC's system drive
      </button>
    </div>
  );
}

export function Workspace() {
  useEffect(() => () => setDockApi(null), []);

  const onReady = (event: DockviewReadyEvent) => {
    const dock = event.api;
    setDockApi(dock);
    const ws = useWorkspace.getState;

    dock.onDidActivePanelChange((p) => {
      if (p?.id.startsWith("browser-")) ws().setActivePane(p.id);
    });
    dock.onDidRemovePanel((p) => {
      if (p.id.startsWith("browser-")) ws().removePane(p.id);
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

  return <DockviewReact className="h-full" components={components} watermarkComponent={Watermark} onReady={onReady} theme={theme} />;
}
