import { useUpdateChecks } from "./features/update/updates";
import { EditWithDialog } from "./features/edit/EditWithDialog";
import { AutomationDialog, openAutomation } from "./features/automation/AutomationDialog";
import { resolveTheme, useApplyAppearance, useSystemDark } from "./lib/appearance";
import { openSettings, SettingsDialog } from "./features/settings/SettingsDialog";
import { notifyEditProblem } from "./features/edit/openFile";
import { startEditSync } from "./stores/edits";
import { LayoutsMenu } from "./features/workspace/LayoutsMenu";
import { QueryClientProvider } from "@tanstack/react-query";
import * as Tooltip from "@radix-ui/react-tooltip";
import { ArrowDownUp, Columns2, Moon, PanelRight, Rows3, Settings, Square, Sun, Shapes, Workflow } from "lucide-react";
import { CommandPalette } from "./features/palette/CommandPalette";
import { QuickLook } from "./features/workspace/QuickLook";
import { RenameDialog } from "./features/rename/RenameDialog";
import { DialogHost } from "./components/DialogHost";
import { AuthPromptHost } from "./features/connections/AuthPromptHost";
import { ErrorBoundary } from "./components/ErrorBoundary";
import { Toasts } from "./components/Toasts";
import { refreshFolder } from "./features/browser/actions";
import { ConflictDialog } from "./features/transfers/ConflictDialog";
import { ConnectionDialogs } from "./features/connections/ConnectionDialogs";
import { baseName, parentOf } from "./lib/paths";
import { queryClient } from "./lib/queryClient";
import { startTransferSync, useTransfers } from "./stores/transfers";
import { startUndoSync } from "./stores/undo";
import { toast } from "./stores/ui";
import { isFinished, type TransferJob } from "./types/nexus";
import { WindowControls, Logo } from "./components/WindowControls";
import { useEffect } from "react";
import { IconButton } from "./components/ui";
import { Sidebar } from "./features/sidebar/Sidebar";
import { applyPreset, ensureTransfersPanel, toggleProperties, toggleTransfers } from "./features/workspace/dock";
import { defaultLocations, Workspace } from "./features/workspace/Workspace";
import { useWorkspace, type Density } from "./stores/workspace";


const DENSITIES: Density[] = ["compact", "default", "comfortable"];

function TransfersButton() {
  const active = useTransfers((s) => Object.values(s.jobs).filter((j) => !isFinished(j.status)).length);
  return (
    <button
      type="button"
      onClick={toggleTransfers}
      aria-label={`Show or hide transfers${active ? `, ${active} active` : ""}`}
      className="ml-1 flex h-6 items-center gap-1.5 rounded-[3px] px-1.5 text-[12px] text-fg-2 hover:bg-bg-3 hover:text-fg-1"
    >
      <ArrowDownUp size={13} className={active ? "text-network" : ""} aria-hidden />
      Transfers
      {active > 0 && <span className="rounded-full bg-network px-1.5 text-[10.5px] font-semibold text-bg-0">{active}</span>}
    </button>
  );
}

function onTransferFinished(j: TransferJob) {
  refreshFolder(j.destinationProviderId ?? j.providerId, j.kind === "compress" ? (parentOf(j.destination) ?? j.destination) : j.destination);
  new Set(j.sources.map(parentOf)).forEach((p) => refreshFolder(j.providerId, p));
  if (j.kind === "compress") {
    const name = baseName(j.destination);
    if (j.status === "completed") toast({ tone: "success", title: j.message ? "Nothing compressed" : `Created ${name}`, body: j.message ?? `${j.doneFiles.toLocaleString()} file${j.doneFiles === 1 ? "" : "s"}, verified.` });
    else if (j.status === "completed_with_errors") toast({ tone: "warning", title: `Created ${name}`, body: `${j.warnings.length} item(s) were skipped. See the Transfers panel.` });
    else if (j.status === "failed") toast({ tone: "error", title: "Compressing failed", body: j.message ?? j.errors[0]?.message ?? undefined });
    return;
  }
  if (j.kind === "remove") {
    const n = (c: number) => `${c.toLocaleString()} cop${c === 1 ? "y" : "ies"}`;
    const kept = j.warnings.length;
    if (j.status === "completed") toast({ tone: "success", title: `Undid the copy: removed ${n(j.doneFiles)}` });
    else if (j.status === "completed_with_errors") toast({ tone: "warning", title: `Removed ${n(j.doneFiles)}${kept ? `, kept ${kept.toLocaleString()}` : ""}`, body: "See the Transfers panel for the reasons." });
    else if (j.status === "failed") toast({ tone: "error", title: "Couldn't undo the copy", body: j.errors[0]?.message ?? j.message ?? undefined });
    return;
  }
  const verb = j.undo ? "Moved back" : j.kind === "move" ? "Moved" : "Copied";
  const files = `${j.doneFiles.toLocaleString()} file${j.doneFiles === 1 ? "" : "s"}`;
  if (j.status === "completed") toast({ tone: "success", title: `${verb} ${files}`, body: j.skippedFiles ? `${j.skippedFiles} skipped.` : undefined });
  else if (j.status === "completed_with_errors") toast({ tone: "warning", title: `${verb} ${files} with ${j.errors.length} error${j.errors.length === 1 ? "" : "s"}`, body: "See the Transfers panel for details." });
  else if (j.status === "failed") toast({ tone: "error", title: `${j.kind === "move" ? "Move" : "Copy"} failed`, body: j.errors[0]?.message ?? j.message ?? undefined });
}

function TopBar() {
  const ws = useWorkspace();
  const shown = resolveTheme(ws.theme, useSystemDark());
  const preset = async (p: "single" | "dual") => applyPreset(p, await defaultLocations());
  return (
    <header data-tauri-drag-region className="flex h-9 shrink-0 select-none items-center gap-1 border-b border-line bg-bg-0 pl-3">
      <div data-tauri-drag-region className="mr-3 flex items-center gap-2">
        <Logo size={18} />
        <span data-tauri-drag-region className="text-[12px] font-semibold tracking-[0.12em] text-fg-1">
          NEXUS
        </span>
      </div>
      <div className="flex items-center gap-0.5" role="toolbar" aria-label="Layout">
        <IconButton label="Single pane" onClick={() => preset("single")}>
          <Square size={14} />
        </IconButton>
        <IconButton label="Dual pane" onClick={() => preset("dual")}>
          <Columns2 size={14} />
        </IconButton>
        <IconButton label="Show or hide properties" onClick={toggleProperties}>
          <PanelRight size={14} />
        </IconButton>
        <TransfersButton />
        <LayoutsMenu />
        <IconButton label="Automation: rules that move or copy files" onClick={openAutomation}>
          <Workflow size={14} />
        </IconButton>
      </div>
      <div data-tauri-drag-region className="h-full flex-1" />
      <div className="flex items-center gap-0.5" role="toolbar" aria-label="View">
        <label className="mr-2 flex cursor-pointer items-center gap-1.5 text-[12px] text-fg-2">
          <input type="checkbox" className="accent-[var(--accent)]" checked={ws.showHidden} onChange={(e) => ws.setShowHidden(e.target.checked)} />
          Hidden items
        </label>
        <IconButton
          label={ws.systemIcons ? "Using Windows icons for files and folders (click for NEXUS icons)" : "Using NEXUS icons (click for Windows icons)"}
          active={ws.systemIcons}
          onClick={() => ws.setSystemIcons(!ws.systemIcons)}
        >
          <Shapes size={14} />
        </IconButton>
        <IconButton
          label={`Row density: ${ws.density}`}
          onClick={() => ws.setDensity(DENSITIES[(DENSITIES.indexOf(ws.density) + 1) % DENSITIES.length]!)}
        >
          <Rows3 size={14} />
        </IconButton>
        <IconButton label={shown === "dark" ? "Switch to light theme" : "Switch to dark theme"} onClick={() => ws.setTheme(shown === "dark" ? "light" : "dark")}>
          {shown === "dark" ? <Sun size={14} /> : <Moon size={14} />}
        </IconButton>
        <IconButton label="Settings" onClick={openSettings}>
          <Settings size={14} />
        </IconButton>
      </div>
      <WindowControls />
    </header>
  );
}

export default function App() {
  useUpdateChecks();
  const theme = useWorkspace((s) => s.theme);
  const accent = useWorkspace((s) => s.accent);
  const density = useWorkspace((s) => s.density);
  useApplyAppearance(theme, accent, density);
  useEffect(() => {
    let stop: (() => void) | undefined;
    let cancelled = false;
    startTransferSync(onTransferFinished, () => ensureTransfersPanel(false)).then((un) => {
      if (cancelled) un();
      else stop = un;
    });
    let stopUndo: (() => void) | undefined;
    startUndoSync().then((un) => {
      if (cancelled) un();
      else stopUndo = un;
    });
    let stopEdits: (() => void) | undefined;
    startEditSync(notifyEditProblem).then((un) => {
      if (cancelled) un();
      else stopEdits = un;
    });
    return () => {
      cancelled = true;
      stop?.();
      stopEdits?.();
      stopUndo?.();
    };
  }, []);

  return (
    <QueryClientProvider client={queryClient}>
      <Tooltip.Provider>
        <div className="flex h-full flex-col">
          <TopBar />
          <div className="flex min-h-0 flex-1">
            <Sidebar />
            <main className="min-w-0 flex-1">
              <ErrorBoundary area="the workspace">
                <Workspace />
              </ErrorBoundary>
            </main>
          </div>
        </div>
        <ErrorBoundary area="a dialog">
          <ConnectionDialogs />
          <DialogHost />
          <RenameDialog />
          <QuickLook />
          <CommandPalette />
          <AuthPromptHost />
          <EditWithDialog />
          <ConflictDialog />
          <SettingsDialog />
          <AutomationDialog />
        </ErrorBoundary>
        <Toasts />
      </Tooltip.Provider>
    </QueryClientProvider>
  );
}
