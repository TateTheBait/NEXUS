import type { IDockviewPanelProps } from "dockview-react";
import { CheckCircle2, CircleDashed, CircleSlash, Clock, Wrench } from "lucide-react";
import type { ReactNode } from "react";
import { EntryIcon } from "../../components/icons";
import { formatBytes, formatDate } from "../../lib/format";
import { baseName } from "../../lib/paths";
import { typeLabel } from "../../lib/sort";
import { currentPath, useWorkspace } from "../../stores/workspace";
import { isAvailable, usesWindowsPaths, type Capability, type Entry, type Support } from "../../types/nexus";
import { useCapabilities, useListing, useVolumes } from "../queries";
import { FilePreview } from "./FilePreview";
import { ChecksumSection } from "../checksum/ChecksumSection";
import { PermissionsSection } from "../permissions/PermissionsSection";
import { WinPermissionsSection } from "../permissions/WinPermissionsSection";
import { useQuery } from "@tanstack/react-query";
import { api } from "../../lib/ipc";

const CAP_LABEL: Record<Capability, string> = {
  list_directory: "Browse folders",
  metadata_retrieval: "Read file details",
  create_directory: "Create folders",
  read_file: "Read files",
  write_file: "Write files",
  upload: "Upload",
  download: "Download",
  copy: "Copy",
  move: "Move",
  rename: "Rename",
  delete: "Delete",
  search: "Search",
  recursive_scan: "Recursive scan",
  file_preview: "File preview",
  file_watching: "Live refresh",
  permissions: "Permissions",
  symbolic_links: "Symbolic links",
  checksums: "Checksums",
  version_history: "Version history",
  quota_information: "Free space / quota",
  server_side_copy: "Server-side copy",
  atomic_operations: "Atomic operations",
  metadata_modification: "Edit metadata",
  resumable_transfers: "Resume interrupted transfers",
};

// Every state has an icon and a text label; color is never the only signal.
function SupportBadge({ s }: { s: Support }) {
  switch (s.level) {
    case "native":
      return (
        <span className="flex items-center gap-1 text-success">
          <CheckCircle2 size={12} aria-hidden /> Native
        </span>
      );
    case "managed":
      return (
        <span className="flex items-center gap-1 text-fg-1">
          <Wrench size={12} aria-hidden /> By NEXUS
        </span>
      );
    case "planned":
      return (
        <span className="flex items-center gap-1 text-warning">
          <Clock size={12} aria-hidden /> Not yet
        </span>
      );
    case "unsupported":
      return (
        <span className="flex items-center gap-1 text-fg-3">
          <CircleSlash size={12} aria-hidden /> Unsupported
        </span>
      );
  }
}

const note = (s: Support) => (s.level === "managed" || s.level === "planned" ? s.note : s.level === "unsupported" ? s.reason : "");

function Row({ k, v }: { k: string; v: ReactNode }) {
  return (
    <div className="grid grid-cols-[92px_1fr] gap-2 py-0.5">
      <dt className="text-fg-3">{k}</dt>
      <dd className="min-w-0 break-words text-fg-1">{v}</dd>
    </div>
  );
}

function EntryDetails({ e }: { e: Entry }) {
  return (
    <dl className="text-[12px]">
      <Row k="Type" v={typeLabel(e)} />
      {e.size != null && <Row k="Size" v={`${formatBytes(e.size)} (${e.size.toLocaleString()} bytes)`} />}
      <Row k="Modified" v={formatDate(e.modified)} />
      <Row k="Created" v={formatDate(e.created)} />
      <Row k="Location" v={<span className="font-mono text-[11px]">{e.path}</span>} />
      {(e.hidden || e.system || e.readonly) && <Row k="Attributes" v={[e.hidden && "Hidden", e.system && "System", e.readonly && "Read-only"].filter(Boolean).join(", ")} />}
    </dl>
  );
}

export function PropertiesPanel(_props: IDockviewPanelProps) {
  const ws = useWorkspace();
  const pane = ws.activePaneId ? ws.panes[ws.activePaneId] : undefined;
  const path = currentPath(pane);
  const providerId = pane?.providerId ?? "local";
  const listing = useListing(providerId, path);
  const caps = useCapabilities(providerId, path);
  const volumes = useVolumes();
  // Servers report free space themselves (drives and mapped shares come from the volume list).
  const space = useQuery({
    queryKey: ["space", providerId, path ?? ""],
    queryFn: () => api.providerSpace(providerId, path!),
    enabled: !!path && !usesWindowsPaths(providerId) && !!caps.data && isAvailable(caps.data.quota_information),
    staleTime: 30_000,
    retry: false,
  });

  if (!pane || !path) {
    return <div className="p-4 text-[12px] text-fg-3">Select a file pane to see its details.</div>;
  }

  const selected = (listing.data?.entries ?? []).filter((e) => pane.selection.includes(e.path));
  const volume = (volumes.data ?? []).find((v) => path.toLowerCase().startsWith(v.root.toLowerCase()));
  const totalSel = selected.reduce((n, e) => n + (e.size ?? 0), 0);

  return (
    <div className="h-full overflow-y-auto bg-bg-1 p-3 text-[12px]">
      <section aria-label="Selection" className="mb-4">
        {selected.length === 1 ? (
          <>
            <div className="mb-2 flex items-center gap-2">
              <EntryIcon entry={selected[0]!} size={18} providerId={providerId} />
              <h3 className="truncate font-semibold text-fg-1">{selected[0]!.name}</h3>
            </div>
            <EntryDetails e={selected[0]!} />
            {selected[0]!.kind === "file" && caps.data && isAvailable(caps.data.file_preview) && <div className="mt-3"><FilePreview providerId={providerId} entry={selected[0]!} /></div>}
            {caps.data && isAvailable(caps.data.permissions) && !usesWindowsPaths(providerId) && <PermissionsSection providerId={providerId} entry={selected[0]!} />}
            {usesWindowsPaths(providerId) && selected[0]!.kind !== "link" && <WinPermissionsSection key={selected[0]!.path} providerId={providerId} entry={selected[0]!} />}
            {selected[0]!.kind === "file" && <ChecksumSection providerId={providerId} entry={selected[0]!} />}
          </>
        ) : selected.length > 1 ? (
          <>
            <h3 className="mb-1 font-semibold text-fg-1">{selected.length.toLocaleString()} items selected</h3>
            <dl>
              <Row k="Files total" v={formatBytes(totalSel)} />
              <Row k="Folders" v={`${selected.filter((e) => e.size == null).length} (sizes not calculated)`} />
            </dl>
          </>
        ) : (
          <>
            <h3 className="mb-1 truncate font-semibold text-fg-1">{baseName(path)}</h3>
            <dl>
              <Row k="Location" v={<span className="font-mono text-[11px]">{path}</span>} />
              {listing.data && <Row k="Contents" v={`${listing.data.entries.length.toLocaleString()} item${listing.data.entries.length === 1 ? "" : "s"}`} />}
              {space.data && <Row k="Free" v={`${formatBytes(space.data.freeBytes)} of ${formatBytes(space.data.totalBytes)}`} />}
              {space.isSuccess && space.data === null && <Row k="Free" v={<span className="text-fg-3">This server doesn't report free space.</span>} />}
            </dl>
          </>
        )}
      </section>

      {volume && (
        <section aria-label="Volume" className="mb-4">
          <h4 className="mb-1 text-[10.5px] font-semibold uppercase tracking-[0.06em] text-fg-3">Volume</h4>
          <dl>
            <Row k="Drive" v={`${volume.label ?? "Unlabelled"} (${volume.root.replace(/\\$/, "")})`} />
            {volume.filesystem && <Row k="Filesystem" v={volume.filesystem} />}
            {volume.totalBytes != null && <Row k="Free" v={`${formatBytes(volume.freeBytes)} of ${formatBytes(volume.totalBytes)}`} />}
            {volume.remotePath && <Row k="Connected to" v={<span className="font-mono text-[11px] text-network">{volume.remotePath}</span>} />}
          </dl>
          {volume.limitations.length > 0 && (
            <ul className="mt-1 space-y-0.5 text-[11px] text-fg-2">
              {volume.limitations.map((l) => (
                <li key={l}>• {l}</li>
              ))}
            </ul>
          )}
        </section>
      )}

      <section aria-label="Capabilities">
        <h4 className="mb-1 text-[10.5px] font-semibold uppercase tracking-[0.06em] text-fg-3">What this location supports</h4>
        {caps.isPending && (
          <div className="flex items-center gap-1 text-fg-3">
            <CircleDashed size={12} className="animate-spin" aria-hidden /> Checking…
          </div>
        )}
        {caps.isError && <div className="text-danger">{caps.error.message}</div>}
        {caps.data && (
          <ul className="divide-y divide-line">
            {(Object.keys(CAP_LABEL) as Capability[]).map((c) => {
              const s = caps.data[c];
              if (!s) return null;
              return (
                <li key={c} className="py-1" title={note(s) || undefined}>
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-fg-1">{CAP_LABEL[c]}</span>
                    <SupportBadge s={s} />
                  </div>
                  {note(s) && <div className="mt-0.5 text-[11px] leading-snug text-fg-3">{note(s)}</div>}
                </li>
              );
            })}
          </ul>
        )}
      </section>
    </div>
  );
}
