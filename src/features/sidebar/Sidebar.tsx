import { Cloud, Download, FileText, Folder, Home, Image, Monitor, Music, Plus, Video, type LucideIcon } from "lucide-react";
import type { ReactNode } from "react";
import { DriveIcon } from "../../components/icons";
import { Tip, UsageBar } from "../../components/ui";
import { formatBytes } from "../../lib/format";
import { currentPath, useWorkspace } from "../../stores/workspace";
import type { Volume } from "../../types/nexus";
import { useKnownFolders, useVolumes } from "../queries";
import { openLocation } from "../workspace/dock";

const FOLDER_ICONS: Record<string, LucideIcon> = {
  home: Home,
  desktop: Monitor,
  documents: FileText,
  downloads: Download,
  pictures: Image,
  music: Music,
  videos: Video,
};

function Section({ title, children, action }: { title: string; children: ReactNode; action?: ReactNode }) {
  return (
    <section className="mb-2" aria-label={title}>
      <div className="flex h-6 items-center justify-between px-3 text-[10.5px] font-semibold uppercase tracking-[0.06em] text-fg-3">
        <h2>{title}</h2>
        {action}
      </div>
      <ul className="flex flex-col">{children}</ul>
    </section>
  );
}

function useIsActiveLocation() {
  const ws = useWorkspace();
  const path = ws.activePaneId ? currentPath(ws.panes[ws.activePaneId]) : undefined;
  return (p: string) => !!path && path.toLowerCase() === p.toLowerCase();
}

function Item({ active, onOpen, children, title }: { active: boolean; onOpen: (newPane: boolean) => void; children: ReactNode; title?: string }) {
  return (
    <li>
      <button
        type="button"
        title={title}
        aria-current={active ? "location" : undefined}
        className={`group flex w-full items-center gap-2 px-3 py-1 text-left hover:bg-bg-3 ${active ? "bg-accent-soft text-fg-1 shadow-[inset_2px_0_0_var(--accent)]" : "text-fg-2"}`}
        onClick={(e) => onOpen(e.ctrlKey)}
        onAuxClick={(e) => {
          if (e.button === 1) onOpen(true);
        }}
      >
        {children}
      </button>
    </li>
  );
}

const DRIVE_TYPE_LABEL: Record<Volume["driveType"], string> = {
  fixed: "Local disk",
  removable: "Removable",
  network: "Network drive",
  optical: "Optical drive",
  ram_disk: "RAM disk",
  unknown: "Drive",
};

function VolumeItem({ v, active }: { v: Volume; active: boolean }) {
  const letter = v.root.replace(/\\$/, "");
  const name = v.label ? `${v.label} (${letter})` : `${DRIVE_TYPE_LABEL[v.driveType]} (${letter})`;
  const ready = v.status === "ready";
  const used = v.totalBytes != null && v.freeBytes != null ? v.totalBytes - v.freeBytes : null;
  const tooltip = (
    <div className="space-y-0.5">
      <div className="font-semibold">{name}</div>
      <div className="text-fg-2">
        {DRIVE_TYPE_LABEL[v.driveType]}
        {v.filesystem && ` · ${v.filesystem}`}
        {v.readOnly && " · Read-only"}
      </div>
      {v.remotePath && <div className="font-mono text-[11px] text-network">{v.remotePath}</div>}
      {v.totalBytes != null && v.freeBytes != null && (
        <div className="text-fg-2">
          {formatBytes(v.freeBytes)} free of {formatBytes(v.totalBytes)}
        </div>
      )}
      {v.status === "no_media" && <div className="text-fg-2">No media inserted, or the device is not ready.</div>}
      {v.status === "unresponsive" && <div className="text-warning">Did not respond within 4 seconds.</div>}
      {v.limitations.map((l) => (
        <div key={l} className="text-[11px] text-fg-3">
          • {l}
        </div>
      ))}
    </div>
  );
  return (
    <Tip label={tooltip} side="right">
      <div>
        <Item active={active} onOpen={(n) => openLocation("local", v.root, n)}>
          <DriveIcon type={v.driveType} />
          <div className="min-w-0 flex-1">
            <div className="flex items-baseline gap-1.5">
              <span className={`truncate ${ready ? "" : "text-fg-3"}`}>{name}</span>
              {v.filesystem && <span className="shrink-0 text-[10px] text-fg-3">{v.filesystem}</span>}
            </div>
            {ready && used != null && v.totalBytes ? (
              <div className="mt-0.5 space-y-0.5">
                <UsageBar used={used} total={v.totalBytes} />
                <div className="text-[10.5px] text-fg-3">
                  {formatBytes(v.freeBytes)} free of {formatBytes(v.totalBytes)}
                </div>
              </div>
            ) : (
              <div className={`text-[10.5px] ${v.status === "unresponsive" ? "text-warning" : "text-fg-3"}`}>
                {v.status === "no_media" ? "No media" : v.status === "unresponsive" ? "Not responding" : ""}
              </div>
            )}
          </div>
        </Item>
      </div>
    </Tip>
  );
}

export function Sidebar() {
  const volumes = useVolumes();
  const folders = useKnownFolders();
  const isActive = useIsActiveLocation();
  const local = (volumes.data ?? []).filter((v) => v.driveType !== "network");
  const network = (volumes.data ?? []).filter((v) => v.driveType === "network");

  return (
    <aside aria-label="Locations" className="flex h-full w-60 shrink-0 flex-col overflow-y-auto border-r border-line bg-bg-1 py-2">
      <Section title="Quick access">
        {(folders.data ?? []).map((f) => {
          const Icon = FOLDER_ICONS[f.id] ?? Folder;
          return (
            <Item key={f.id} active={isActive(f.path)} title={f.path} onOpen={(n) => openLocation("local", f.path, n)}>
              <Icon size={15} strokeWidth={1.75} className="shrink-0 text-fg-2" aria-hidden />
              <span className="truncate">{f.label}</span>
            </Item>
          );
        })}
      </Section>

      <Section title="This PC">
        {volumes.isPending && <li className="px-3 py-1 text-fg-3">Detecting drives…</li>}
        {volumes.isError && <li className="px-3 py-1 text-danger">Couldn't list drives.</li>}
        {local.map((v) => (
          <VolumeItem key={v.root} v={v} active={isActive(v.root)} />
        ))}
      </Section>

      <Section title="Network">
        {network.length === 0 ? (
          <li className="px-3 py-1 text-[11.5px] leading-snug text-fg-3">
            No mapped network drives. Type a network path such as <span className="font-mono">\\server\share</span> into the address bar to open one.
          </li>
        ) : (
          network.map((v) => <VolumeItem key={v.root} v={v} active={isActive(v.root)} />)
        )}
      </Section>

      <Section
        title="Remote & cloud"
        action={
          <Tip label="Adding SFTP, NAS and cloud connections is not available yet." side="right">
            <span>
              <button type="button" disabled aria-label="Add connection (not available yet)" className="rounded-[3px] p-0.5 text-fg-3 opacity-50">
                <Plus size={13} />
              </button>
            </span>
          </Tip>
        }
      >
        <li className="flex items-start gap-2 px-3 py-1 text-[11.5px] leading-snug text-fg-3">
          <Cloud size={14} className="mt-px shrink-0" aria-hidden />
          <span>Saved connections will appear here. SFTP and NAS connections are the next major milestone.</span>
        </li>
      </Section>

      <div className="mt-auto px-3 pt-2 text-[10.5px] text-fg-3">Ctrl+click or middle-click opens in a new tab.</div>
    </aside>
  );
}
