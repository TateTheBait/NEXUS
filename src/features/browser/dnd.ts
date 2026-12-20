// In-app drag payload. DataTransfer contents aren't readable during dragover,
// so the active drag is also kept here.
export interface DragPayload {
  providerId: string;
  paths: string[];
  /** Pane the drag started in, to ignore drops back onto the same folder. */
  sourceFolder: string;
  /** The dragged items that are folders (bookmark targets). */
  folders: string[];
}

export const NEXUS_MIME = "application/x-nexus-entries";
let current: DragPayload | null = null;

export const setDrag = (p: DragPayload | null) => {
  current = p;
};
export const getDrag = () => current;
