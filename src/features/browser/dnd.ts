import { api } from "../../lib/ipc";
import { toast, toastError } from "../../stores/ui";
import { useWorkspace } from "../../stores/workspace";
import { usesWindowsPaths } from "../../types/nexus";

// In-app drag payload. DataTransfer contents aren't readable during dragover,
// so the active drag is also kept here.
export interface DragPayload {
  providerId: string;
  paths: string[];
  /** Pane the drag started in, to ignore drops back onto the same folder. */
  sourceFolder: string;
  /** The dragged items that are folders (bookmark targets). */
  folders: string[];
  /** Dragged by Windows, so other programs can take them too. */
  native?: boolean;
}

export const NEXUS_MIME = "application/x-nexus-entries";
let current: DragPayload | null = null;

export const setDrag = (p: DragPayload | null) => {
  current = p;
};

type Transfer = Pick<DataTransfer, "types">;

/** The NEXUS items being dragged over this window, if that's what is being dragged. */
export const draggedItems = (dt: Transfer): DragPayload | null =>
  // A drag by Windows arrives as plain files, also when it began here.
  dt.types.includes(NEXUS_MIME) || (current?.native && dt.types.includes("Files")) ? current : null;

// ---- Other programs (desktop app only) ----

interface WebViewHost {
  postMessageWithAdditionalObjects?: (message: unknown, objects: ArrayLike<File>) => void;
}
const host = (): WebViewHost | undefined => (globalThis as { chrome?: { webview?: WebViewHost } }).chrome?.webview;

/** Files from another program, which this window can take. */
export const filesFromOutside = (dt: Transfer) => dt.types.includes("Files") && !draggedItems(dt) && !!host()?.postMessageWithAdditionalObjects;

/** Whether dragging these goes through Windows. Files on servers have no path another program could open. */
export const dragsNatively = (providerId: string) => !!host() && usesWindowsPaths(providerId) && useWorkspace.getState().dragOut;

/** Let Windows drag the current items. They stay "current" a moment longer: the drop may be reported after the end. */
export async function startNativeDrag() {
  const drag = current;
  if (!drag) return;
  drag.native = true;
  try {
    await api.dragOut(drag.paths);
  } catch (err) {
    toastError(err, "Couldn't drag these files");
  } finally {
    setTimeout(() => {
      if (current === drag) current = null;
    }, 1000);
  }
}

let drops = 0;

/** Where dropped files are. Only the page's host can tell. */
export async function pathsOf(files: ArrayLike<File>): Promise<string[]> {
  const id = `${Date.now()}-${++drops}`;
  try {
    // At once: the files are only on offer while the drop is handled.
    host()!.postMessageWithAdditionalObjects!({ nexusDrop: id }, files);
    const d = await api.droppedFiles(id);
    if (d.withoutPath > 0)
      toast({ tone: "warning", title: `${d.withoutPath} item${d.withoutPath === 1 ? " isn't a file" : "s aren't files"} on a drive`, body: "Save it from the other program first, then copy it here." });
    return d.paths;
  } catch (err) {
    toastError(err, "Couldn't take the dropped files");
    return [];
  }
}

/** A file dropped where nothing takes it would open in place of the app. */
export function refuseStrayFiles() {
  const refuse = (e: DragEvent) => {
    if (e.defaultPrevented || !e.dataTransfer?.types.includes("Files")) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = "none";
  };
  window.addEventListener("dragover", refuse);
  window.addEventListener("drop", refuse);
}
