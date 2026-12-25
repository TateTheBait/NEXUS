import type { DockviewApi } from "dockview-react";
import { useWorkspace } from "../../stores/workspace";
import type { SearchKind } from "../../types/nexus";
import type { BrowserParams } from "../browser/FileBrowserPanel";
import { baseName } from "../../lib/paths";
import { invoke } from "@tauri-apps/api/core";
import { isTabWindow, type TabComponent, type TabPayload } from "../../lib/tabWindow";
import { toastError } from "../../stores/ui";
import { currentPath } from "../../stores/workspace";

/** In a tab window there is no dock: places to open go to the main window. */
export function sendToMain(payload: TabPayload, closeSource = false) {
  return invoke("send_to_main", { payload: JSON.stringify(payload), closeSource }).catch((e) => toastError(e, "Couldn't reach the main window"));
}

let dockApi: DockviewApi | null = null;
export const setDockApi = (api: DockviewApi | null) => {
  dockApi = api;
};
export const getDockApi = () => dockApi;

let counter = 0;
const newPaneId = () => `browser-${Date.now().toString(36)}-${(counter++).toString(36)}`;

export function addBrowserPane(params: BrowserParams, opts: { direction?: "right" | "below" | "within"; reference?: string } = {}) {
  if (!dockApi) {
    if (isTabWindow) sendToMain({ component: "browser", params, title: baseName(params.path) || params.path });
    return;
  }
  const ref = opts.reference ?? useWorkspace.getState().activePaneId ?? dockApi.panels.find((p) => p.id.startsWith("browser-"))?.id;
  const position = ref && dockApi.getPanel(ref) ? { referencePanel: ref, direction: opts.direction ?? "within" } : undefined;
  const panel = dockApi.addPanel({ id: newPaneId(), component: "browser", title: params.path, params, position });
  panel.api.setActive();
}

/** Open a location in the active pane, or in a new pane if requested or none exists. */
export function openLocation(providerId: string, path: string, newPane = false) {
  if (!dockApi && isTabWindow) {
    sendToMain({ component: "browser", params: { providerId, path }, title: baseName(path) || path });
    return;
  }
  const ws = useWorkspace.getState();
  const active = ws.activePaneId && ws.panes[ws.activePaneId] ? ws.activePaneId : Object.keys(ws.panes).find((id) => dockApi?.getPanel(id));
  if (!newPane && active && dockApi?.getPanel(active)) {
    ws.navigate(active, path, providerId);
    dockApi.getPanel(active)?.api.setActive();
  } else {
    addBrowserPane({ providerId, path });
  }
}

export interface AnalyzerParams {
  providerId: string;
  path: string;
  /** Start scanning when the panel opens (cleared once started, so a restored layout doesn't rescan by itself). */
  autoStart?: boolean;
  /** The backend scan this tab shows. Freed when the tab is closed, kept when it moves between windows. */
  scanId?: number;
}

export interface SearchParams {
  providerId: string;
  path: string;
  /** The last search; a restored tab runs it again. */
  query?: string;
  content?: string;
  matchCase?: boolean;
  kind?: SearchKind;
}

/** Open a search of a folder (and everything inside it) as a tab next to the active pane. With a query or text, it runs at once. */
export function openSearch(providerId: string, path: string, spec: string | Omit<SearchParams, "providerId" | "path"> = {}) {
  if (!dockApi) return;
  const ref = useWorkspace.getState().activePaneId ?? dockApi.panels.find((p) => p.id.startsWith("browser-"))?.id;
  const params: SearchParams = { providerId, path, ...(typeof spec === "string" ? { query: spec } : spec) };
  const panel = dockApi.addPanel({
    id: `search-${Date.now().toString(36)}-${(counter++).toString(36)}`,
    component: "search",
    title: `Search ${baseName(path) || path}`,
    params,
    position: ref && dockApi.getPanel(ref) ? { referencePanel: ref, direction: "within" } : undefined,
  });
  panel.api.setActive();
}

export interface CompareParams {
  left: { providerId: string; path: string };
  right: { providerId: string; path: string };
  content?: boolean;
}

/** Compare two folders side by side in a tab. */
export function openCompare(left: CompareParams["left"], right: CompareParams["right"]) {
  if (!dockApi) return;
  const ref = useWorkspace.getState().activePaneId ?? dockApi.panels.find((p) => p.id.startsWith("browser-"))?.id;
  const params: CompareParams = { left, right };
  const panel = dockApi.addPanel({
    id: `compare-${Date.now().toString(36)}-${(counter++).toString(36)}`,
    component: "compare",
    title: `Compare ${baseName(left.path) || left.path} ↔ ${baseName(right.path) || right.path}`,
    params,
    position: ref && dockApi.getPanel(ref) ? { referencePanel: ref, direction: "within" } : undefined,
  });
  panel.api.setActive();
}

/** Tabs being moved to another window: removing them must not free their scan. */
export const movingPanels = new Set<string>();

/** Open a storage analysis of a folder as a tab next to the active pane. */
export function openAnalyzer(providerId: string, path: string, scanId?: number, near?: string) {
  if (!dockApi) {
    if (isTabWindow) sendToMain({ component: "analyzer", params: { providerId, path, autoStart: scanId == null, scanId }, title: `Analyze ${baseName(path) || path}` });
    return;
  }
  const ref = (near && dockApi.getPanel(near) ? near : null) ?? useWorkspace.getState().activePaneId ?? dockApi.panels.find((p) => p.id.startsWith("browser-"))?.id;
  const params: AnalyzerParams = { providerId, path, autoStart: scanId == null, scanId };
  const panel = dockApi.addPanel({
    id: `analyzer-${Date.now().toString(36)}-${(counter++).toString(36)}`,
    component: "analyzer",
    title: `Analyze ${baseName(path) || path}`,
    params,
    position: ref && dockApi.getPanel(ref) ? { referencePanel: ref, direction: "within" } : undefined,
  });
  panel.api.setActive();
}

export type LayoutPreset = "single" | "dual";

/** Rebuild the workspace with a preset arrangement, keeping the folders currently open. */
export function applyPreset(preset: LayoutPreset, fallbackPaths: string[]) {
  if (!dockApi) return;
  const ws = useWorkspace.getState();
  const open = dockApi.panels
    .filter((p) => p.id.startsWith("browser-"))
    .map((p) => ws.panes[p.id])
    .filter((p): p is NonNullable<typeof p> => !!p)
    .map((p) => ({ providerId: p.providerId, path: p.history[p.index]! }));
  const activeFirst = ws.activePaneId && ws.panes[ws.activePaneId] ? [{ providerId: ws.panes[ws.activePaneId]!.providerId, path: ws.panes[ws.activePaneId]!.history[ws.panes[ws.activePaneId]!.index]! }] : [];
  const locations = [...activeFirst, ...open, ...fallbackPaths.map((path) => ({ providerId: "local", path }))];
  const unique = locations.filter((l, i) => locations.findIndex((x) => x.path === l.path) === i);
  const hadProps = !!dockApi.getPanel("properties");
  dockApi.clear();
  buildLayout(preset, unique, hadProps);
}

export function buildLayout(preset: LayoutPreset, locations: BrowserParams[], withProperties = true) {
  if (!dockApi) return;
  const first = locations[0] ?? { providerId: "local", path: "C:\\" };
  const left = dockApi.addPanel({ id: newPaneId(), component: "browser", title: first.path, params: first });
  if (preset === "dual") {
    const second = locations[1] ?? first;
    dockApi.addPanel({ id: newPaneId(), component: "browser", title: second.path, params: second, position: { referencePanel: left.id, direction: "right" } });
  }
  if (withProperties) {
    dockApi.addPanel({
      id: "properties",
      component: "properties",
      title: "Properties",
      position: { direction: "right" },
      initialWidth: 290,
    });
  }
  left.api.setActive();
}

/** Give the keyboard to what the active tab shows. */
function focusActive() {
  requestAnimationFrame(() =>
    requestAnimationFrame(() => {
      const box = dockApi?.activePanel?.view.content.element;
      const list = box?.querySelector<HTMLElement>('[role="grid"]');
      (list ?? box?.querySelector<HTMLElement>('[role="tab"][tabindex="0"], input:not(:disabled), button:not(:disabled), [tabindex="0"]'))?.focus({ preventScroll: true });
    }),
  );
}

export function stepTab(by: 1 | -1) {
  const all = dockApi?.groups.flatMap((g) => g.panels) ?? [];
  if (all.length === 0) return;
  const at = all.findIndex((p) => p.id === dockApi?.activePanel?.id);
  all[(at + by + all.length) % all.length]!.api.setActive();
  focusActive();
}

export function closeTab() {
  dockApi?.activePanel?.api.close();
  focusActive();
}

export function toggleProperties() {
  if (!dockApi) return;
  const p = dockApi.getPanel("properties");
  if (p) dockApi.removePanel(p);
  else dockApi.addPanel({ id: "properties", component: "properties", title: "Properties", position: { direction: "right" }, initialWidth: 290 });
}

/** Show the transfer queue docked below the file panes; does nothing if already open. */
export function ensureTransfersPanel(focus = false) {
  if (!dockApi) return;
  const existing = dockApi.getPanel("transfers");
  if (existing) {
    if (focus) existing.api.setActive();
    return;
  }
  const ref = dockApi.panels.find((p) => p.id.startsWith("browser-"));
  const previous = dockApi.activePanel;
  const focused = document.activeElement;
  // Not `inactive: true`: in a new group that leaves the group with no active
  // panel and Dockview shows the empty watermark instead of the queue.
  dockApi.addPanel({
    id: "transfers",
    component: "transfers",
    title: "Transfers",
    position: ref ? { referencePanel: ref.id, direction: "below" } : { direction: "below" },
    initialHeight: 200,
  });
  if (focus) return;
  previous?.api.setActive();
  // Making room moves the file list in the page, which drops the keyboard: Ctrl+Z right after a paste would do nothing.
  requestAnimationFrame(() => {
    if (document.activeElement === document.body && focused instanceof HTMLElement && focused.isConnected) focused.focus({ preventScroll: true });
  });
}

export function toggleTransfers() {
  if (!dockApi) return;
  const p = dockApi.getPanel("transfers");
  if (p) dockApi.removePanel(p);
  else ensureTransfersPanel(true);
}

// ---- Tabs in their own windows ------------------------------------------------

const MOVABLE: TabComponent[] = ["browser", "analyzer"];

/** Can this panel be moved into its own window? (Properties and Transfers stay in the main window.) */
export function isMovable(panelId: string): boolean {
  const p = dockApi?.getPanel(panelId);
  return !!p && MOVABLE.includes(p.view.contentComponent as TabComponent);
}

function payloadFor(panelId: string): TabPayload | null {
  const p = dockApi?.getPanel(panelId);
  if (!p) return null;
  const component = p.view.contentComponent as TabComponent;
  if (!MOVABLE.includes(component)) return null;
  const params = (p.params ?? {}) as TabPayload["params"];
  const near = p.group.panels.find((x) => x.id !== panelId)?.id;
  if (component === "browser") {
    const pane = useWorkspace.getState().panes[panelId];
    const path = currentPath(pane) ?? params.path;
    return { component, params: { providerId: pane?.providerId ?? params.providerId, path }, title: p.title ?? path, near };
  }
  // The scan lives in the backend; the new window shows the same one.
  return { component, params: { providerId: params.providerId, path: params.path, scanId: params.scanId, autoStart: params.scanId == null }, title: p.title ?? params.path, near };
}

/** Move a tab into a new window, optionally placed at a screen point (CSS pixels). */
export async function moveToNewWindow(panelId: string, at?: { x: number; y: number }) {
  const payload = payloadFor(panelId);
  const panel = dockApi?.getPanel(panelId);
  if (!payload || !panel) return;
  const width = Math.max(820, Math.min(1200, panel.api.width || 960));
  const height = Math.max(420, Math.min(800, (panel.group.api.height || 600) + 40));
  try {
    await invoke("open_tab_window", {
      payload: JSON.stringify(payload),
      title: payload.title,
      x: at ? Math.round(at.x - 80) : null,
      y: at ? Math.round(at.y - 14) : null,
      width,
      height,
    });
    movingPanels.add(panelId);
    dockApi?.removePanel(panel);
    movingPanels.delete(panelId);
  } catch (e) {
    toastError(e, "Couldn't open a new window");
  }
}

/** A tab coming back from its own window (or a location sent from one): back into the group it left, when that still exists. */
export function receiveTab(payload: TabPayload) {
  if (!dockApi) return;
  const near = payload.near && dockApi.getPanel(payload.near) ? payload.near : undefined;
  if (payload.component === "analyzer") openAnalyzer(payload.params.providerId, payload.params.path, payload.params.scanId, near);
  else addBrowserPane({ providerId: payload.params.providerId, path: payload.params.path }, { reference: near });
}

/** The current arrangement as JSON for a named layout. Scan ids are dropped: they only live for one run. */
export function snapshotLayout(): string | null {
  if (!dockApi) return null;
  const json = dockApi.toJSON() as unknown as { panels: Record<string, { params?: Record<string, unknown> }> };
  for (const p of Object.values(json.panels ?? {})) {
    if (p.params && "scanId" in p.params) delete p.params.scanId;
  }
  return JSON.stringify(json);
}

/** Replace the workspace with a saved arrangement. Returns false if it couldn't be applied (the old one is kept). */
export function restoreLayout(data: string): boolean {
  if (!dockApi) return false;
  const before = dockApi.toJSON();
  try {
    const parsed = JSON.parse(data);
    dockApi.clear();
    const ws = useWorkspace.getState();
    Object.keys(ws.panes).forEach((id) => ws.removePane(id));
    dockApi.fromJSON(parsed);
    if (dockApi.panels.length === 0) throw new Error("empty layout");
    return true;
  } catch (err) {
    console.warn("Saved layout could not be applied.", err);
    dockApi.clear();
    dockApi.fromJSON(before);
    return false;
  }
}
