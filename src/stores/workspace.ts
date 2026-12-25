import { create } from "zustand";
import { isAccent, type AccentId, type Density, type ThemeChoice } from "../lib/appearance";
import { createJSONStorage, persist } from "zustand/middleware";
import { isTabWindow, MAIN_PREFS_KEY, mainPrefs } from "../lib/tabWindow";
import type { SortSpec } from "../lib/sort";

/** Navigation state for one file-browser pane (keyed by its Dockview panel id). */
export interface PaneState {
  providerId: string;
  history: string[];
  /** Provider of each history entry (a tab can move between this PC, shares, servers and archives). */
  providers?: string[];
  index: number;
  sort: SortSpec;
  filter: string;
  /** Selected entry paths. */
  selection: string[];
  /** Fixed end of a shift-range selection. */
  anchor: string | null;
  /** Keyboard cursor (focused row). */
  cursor: string | null;
  /** Details list (default) or grid of tiles. */
  view?: PaneView;
}

export type PaneView = "details" | "grid";

export interface Selection {
  selection: string[];
  anchor: string | null;
  cursor: string | null;
}

export type Theme = ThemeChoice;
export type { Density };

interface WorkspaceStore {
  panes: Record<string, PaneState>;
  activePaneId: string | null;
  theme: Theme;
  accent: AccentId;
  density: Density;
  showHidden: boolean;
  /** Use Windows' own icons for files and folders where available. */
  systemIcons: boolean;
  /** Drag files on this PC and shares with Windows, so other programs can take them. */
  dragOut: boolean;
  /** Ask GitHub once a day whether there is a newer NEXUS. */
  checkUpdates: boolean;

  ensurePane: (id: string, providerId: string, path: string) => void;
  removePane: (id: string) => void;
  setActivePane: (id: string) => void;
  navigate: (id: string, path: string, providerId?: string) => void;
  back: (id: string) => void;
  forward: (id: string) => void;
  setSort: (id: string, sort: SortSpec) => void;
  setFilter: (id: string, filter: string) => void;
  setSelection: (id: string, sel: Selection) => void;
  setTheme: (t: Theme) => void;
  setAccent: (a: AccentId) => void;
  setDensity: (d: Density) => void;
  setShowHidden: (v: boolean) => void;
  setSystemIcons: (v: boolean) => void;
  setDragOut: (v: boolean) => void;
  setCheckUpdates: (on: boolean) => void;
  setView: (id: string, view: PaneView) => void;
}

const MAX_HISTORY = 100;

/** Per-entry providers; older saved panes have none, so every entry uses the pane's provider. */
const providersOf = (p: PaneState) => (p.providers?.length === p.history.length ? p.providers : p.history.map(() => p.providerId));

const goTo = (p: PaneState, index: number): PaneState => ({
  ...p,
  index,
  providerId: providersOf(p)[index] ?? p.providerId,
  selection: [],
  anchor: null,
  cursor: null,
  filter: "",
});

export const currentPath = (p: PaneState | undefined): string | undefined => (p ? p.history[p.index] : undefined);

export const useWorkspace = create<WorkspaceStore>()(
  persist(
    (set) => {
      const update = (id: string, fn: (p: PaneState) => PaneState) =>
        set((s) => {
          const p = s.panes[id];
          return p ? { panes: { ...s.panes, [id]: fn(p) } } : s;
        });
      return {
        panes: {},
        activePaneId: null,
        // Tab windows start from the main window's preferences.
        theme: (isTabWindow && mainPrefs().theme) || "dark",
        accent: isTabWindow && isAccent(mainPrefs().accent) ? (mainPrefs().accent as AccentId) : "blue",
        density: (isTabWindow && mainPrefs().density) || "default",
        showHidden: (isTabWindow && mainPrefs().showHidden) || false,
        systemIcons: isTabWindow ? (mainPrefs().systemIcons ?? true) : true,
        checkUpdates: false,
        dragOut: isTabWindow ? (mainPrefs().dragOut ?? true) : true,

        ensurePane: (id, providerId, path) =>
          set((s) =>
            s.panes[id]
              ? s
              : {
                  panes: {
                    ...s.panes,
                    [id]: { providerId, history: [path], providers: [providerId], index: 0, sort: { key: "name", dir: "asc" }, filter: "", selection: [], anchor: null, cursor: null },
                  },
                },
          ),
        removePane: (id) =>
          set((s) => {
            const { [id]: _removed, ...rest } = s.panes;
            return { panes: rest, activePaneId: s.activePaneId === id ? null : s.activePaneId };
          }),
        setActivePane: (id) => set({ activePaneId: id }),
        navigate: (id, path, providerId) =>
          update(id, (p) => {
            if (p.history[p.index] === path && (!providerId || providerId === p.providerId)) return p;
            const pid = providerId ?? p.providerId;
            const history = [...p.history.slice(0, p.index + 1), path].slice(-MAX_HISTORY);
            const providers = [...providersOf(p).slice(0, p.index + 1), pid].slice(-MAX_HISTORY);
            return { ...p, providerId: pid, history, providers, index: history.length - 1, selection: [], anchor: null, cursor: null, filter: "" };
          }),
        back: (id) => update(id, (p) => (p.index > 0 ? goTo(p, p.index - 1) : p)),
        forward: (id) => update(id, (p) => (p.index < p.history.length - 1 ? goTo(p, p.index + 1) : p)),
        setSort: (id, sort) => update(id, (p) => ({ ...p, sort })),
        setFilter: (id, filter) => update(id, (p) => ({ ...p, filter })),
        setSelection: (id, sel) => update(id, (p) => ({ ...p, ...sel })),
        setTheme: (theme) => set({ theme }),
        setAccent: (accent) => set({ accent: isAccent(accent) ? accent : "blue" }),
        setDensity: (density) => set({ density }),
        setShowHidden: (showHidden) => set({ showHidden }),
        setSystemIcons: (systemIcons) => set({ systemIcons }),
        setDragOut: (dragOut) => set({ dragOut }),
        setCheckUpdates: (checkUpdates) => set({ checkUpdates }),
        setView: (id, view) => update(id, (p) => ({ ...p, view })),
      };
    },
    {
      // A tab window keeps its own pane state for its lifetime only, so it can
      // never overwrite the main window's saved workspace.
      name: isTabWindow ? "nexus.tabwindow" : MAIN_PREFS_KEY,
      storage: createJSONStorage(() => (isTabWindow ? sessionStorage : localStorage)),
      version: 1,
      // Selection and filters are transient; only navigation + preferences persist.
      partialize: (s) => ({
        theme: s.theme,
        accent: s.accent,
        density: s.density,
        showHidden: s.showHidden,
        systemIcons: s.systemIcons,
        dragOut: s.dragOut,
        checkUpdates: s.checkUpdates,
        activePaneId: s.activePaneId,
        panes: Object.fromEntries(
          Object.entries(s.panes).map(([k, p]) => [k, { ...p, selection: [], anchor: null, cursor: null, filter: "", history: [p.history[p.index]!], providers: [p.providerId], index: 0 }]),
        ),
      }),
    },
  ),
);

// Keep tab windows in step when the main window changes theme, density or hidden items.
if (isTabWindow && typeof window !== "undefined") {
  window.addEventListener("storage", (e) => {
    if (e.key !== MAIN_PREFS_KEY) return;
    const p = mainPrefs();
    useWorkspace.setState((s) => ({ theme: p.theme ?? s.theme, accent: isAccent(p.accent) ? p.accent : s.accent, density: p.density ?? s.density, showHidden: p.showHidden ?? s.showHidden, systemIcons: p.systemIcons ?? s.systemIcons, dragOut: p.dragOut ?? s.dragOut }));
  });
}
