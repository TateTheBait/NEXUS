// Which kind of window this page runs in. The main window is the control
// panel; a tab window (`?tab=<payload>`) shows a single tab that was dragged out.

export type TabComponent = "browser" | "analyzer";

export interface TabPayload {
  component: TabComponent;
  params: { providerId: string; path: string; autoStart?: boolean; scanId?: number };
  title: string;
  /** A tab that stayed in the group this one left, so it can go back to the same place. */
  near?: string;
}

export const MAIN_PREFS_KEY = "nexus.workspace.v1";
/** Drag data type for a tab window's handle being dropped on the main window. */
export const TAB_WINDOW_MIME = "application/x-nexus-tab-window";

function parse(): TabPayload | null {
  const raw = new URLSearchParams(window.location.search).get("tab");
  if (!raw) return null;
  try {
    const p = JSON.parse(raw) as TabPayload;
    if ((p.component === "browser" || p.component === "analyzer") && typeof p.params?.path === "string" && typeof p.params?.providerId === "string") return p;
  } catch {
    /* fall through */
  }
  return null;
}

export const tabPayload: TabPayload | null = parse();
export const isTabWindow = tabPayload !== null;

/** Theme / accent / density / hidden-items preferences saved by the main window. */
export function mainPrefs(): { theme?: "dark" | "light" | "system"; accent?: string; density?: "compact" | "default" | "comfortable"; showHidden?: boolean; systemIcons?: boolean; dragOut?: boolean } {
  try {
    return JSON.parse(localStorage.getItem(MAIN_PREFS_KEY) ?? "{}")?.state ?? {};
  } catch {
    return {};
  }
}
