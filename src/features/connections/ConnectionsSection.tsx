import { listen } from "@tauri-apps/api/event";
import { cloudOf } from "../../lib/cloud";
import { Cloud, HardDrive, Loader2, Plus, Server } from "lucide-react";
import { useEffect, useState } from "react";
import { queryClient } from "../../lib/queryClient";
import { IconButton } from "../../components/ui";
import { currentPath, useWorkspace } from "../../stores/workspace";
import type { ConnectionState, ConnStatus } from "../../types/nexus";
import { BrowserMenu } from "../browser/BrowserMenu";
import { useConnections } from "../queries";
import { connectAndOpen, deleteConnection, disconnect, forgetHostKey } from "./connect";
import { sendsInTheClear } from "./help";
import { openConnectionEditor } from "./store";

// Every state has its own words; the dot's colour is never the only signal.
const STATUS: Record<ConnStatus, { label: string; dot: string }> = {
  connected: { label: "Connected", dot: "bg-success" },
  connecting: { label: "Connecting…", dot: "bg-warning" },
  reconnecting: { label: "Reconnecting…", dot: "bg-warning" },
  disconnected: { label: "Not connected", dot: "bg-fg-3" },
  auth_required: { label: "Sign-in needed", dot: "bg-warning" },
  error: { label: "Error", dot: "bg-danger" },
  unavailable: { label: "Unavailable", dot: "bg-danger" },
};

function ConnectionItem({ c, active }: { c: ConnectionState; active: boolean }) {
  const [busy, setBusy] = useState(false);
  const open = async (newPane: boolean) => {
    if (busy) return;
    setBusy(true);
    try {
      await connectAndOpen(c.id, newPane);
    } finally {
      setBusy(false);
    }
  };
  const st = STATUS[busy ? "connecting" : c.status] ?? STATUS.disconnected;
  const status = st.label + (c.statusDetail && !busy ? ` — ${c.statusDetail}` : "");
  const spinning = busy || c.status === "reconnecting" || c.status === "connecting";
  const where =
    cloudOf(c.protocol)
      ? c.username || "not signed in yet"
      : c.protocol === "webdav"
      ? `${c.username} at ${c.host.replace(/^https?:\/\//, "").replace(/\/.*$/, "")}`
      : c.protocol === "smb"
      ? `\\\\${c.host}\\${(c.startPath ?? "").split(/[\\/]/)[0]}${c.auth === "password" ? ` as ${c.username}` : ""}`
      : `${c.username}@${c.host}${c.port === 22 ? "" : `:${c.port}`}`;
  return (
    <li>
      <BrowserMenu
        items={() => [
          { label: c.connected ? "Open" : "Connect", onSelect: () => open(false) },
          { label: "Open in new tab", onSelect: () => open(true) },
          { label: "Disconnect", onSelect: () => disconnect(c.id), disabled: c.connected ? false : "Not connected." },
          "sep",
          { label: "Edit connection…", onSelect: () => openConnectionEditor(c) },
          ...(c.protocol === "sftp" ? [{ label: "Forget saved server key…", onSelect: () => forgetHostKey(c.host, c.port) }] : []),
          "sep",
          { label: "Delete connection…", danger: true, onSelect: () => deleteConnection(c) },
        ]}
      >
        <button
          type="button"
          title={`${where} — ${status}`}
          aria-current={active ? "location" : undefined}
          aria-busy={busy}
          className={`flex w-full items-center gap-2 px-3 py-1 text-left hover:bg-bg-3 ${active ? "bg-accent-soft text-fg-1 shadow-[inset_2px_0_0_var(--accent)]" : "text-fg-2"}`}
          onClick={(e) => open(e.ctrlKey)}
          onAuxClick={(e) => e.button === 1 && open(true)}
        >
          <span className="relative shrink-0">
            {spinning ? (
              <Loader2 size={15} className="animate-spin text-network" aria-hidden />
            ) : c.protocol === "smb" ? (
              <HardDrive size={15} strokeWidth={1.75} className="text-network" aria-hidden />
            ) : c.protocol === "webdav" || c.protocol === "s3" || cloudOf(c.protocol) ? (
              <Cloud size={15} strokeWidth={1.75} className="text-network" aria-hidden />
            ) : (
              <Server size={15} strokeWidth={1.75} className="text-network" aria-hidden />
            )}
            <span
              aria-hidden
              className={`absolute -bottom-0.5 -right-0.5 h-[7px] w-[7px] rounded-full border border-bg-1 ${st.dot}`}
            />
          </span>
          <span className="min-w-0 flex-1">
            <span className="block truncate">{c.name}</span>
            <span className="block truncate text-[10.5px] text-fg-3">
              {c.status === "connected" || c.status === "disconnected" ? (
                <>
                  {c.protocol === "smb" ? "SMB" : c.protocol === "webdav" ? "WebDAV" : (cloudOf(c.protocol)?.label ?? c.protocol.toUpperCase())}
                  {sendsInTheClear(c) && <span className="text-warning"> (not encrypted)</span>} · {where}
                  <span className="sr-only">, {status}</span>
                </>
              ) : (
                <span className={c.status === "error" || c.status === "unavailable" ? "text-danger" : "text-warning"}>{status}</span>
              )}
            </span>
          </span>
        </button>
      </BrowserMenu>
    </li>
  );
}

export function ConnectionsSection() {
  const { data = [], isPending, isError } = useConnections();
  const ws = useWorkspace();
  // The backend reports state changes (lost, reconnecting, reconnected) as they happen.
  useEffect(() => {
    const un = listen("connections://changed", () => {
      queryClient.invalidateQueries({ queryKey: ["connections"] });
      queryClient.invalidateQueries({ queryKey: ["listing"] });
    });
    return () => void un.then((f) => f());
  }, []);
  const activeProvider = ws.activePaneId && currentPath(ws.panes[ws.activePaneId]) ? ws.panes[ws.activePaneId]!.providerId : null;
  return (
    <section className="mb-2" aria-label="Remote and cloud">
      <div className="flex h-6 items-center justify-between pl-3 pr-1.5 text-[10.5px] font-semibold uppercase tracking-[0.06em] text-fg-3">
        <h2>Remote &amp; cloud</h2>
        <IconButton label="New connection" className="h-5 w-5" onClick={() => openConnectionEditor()}>
          <Plus size={13} />
        </IconButton>
      </div>
      <ul className="flex flex-col">
        {isPending && <li className="px-3 py-1 text-fg-3">Loading…</li>}
        {isError && <li className="px-3 py-1 text-danger">Couldn't load connections.</li>}
        {!isPending && data.length === 0 && (
          <li className="px-3 py-1 text-[11.5px] leading-snug text-fg-3">
            <button type="button" className="text-accent-text hover:underline" onClick={() => openConnectionEditor()}>
              Add a server or network share
            </button>{" "}
            (SFTP, SMB, WebDAV, FTP or S3) to browse it like a drive.
          </li>
        )}
        {data.map((c) => (
          <ConnectionItem key={c.id} c={c} active={activeProvider === c.providerId} />
        ))}
      </ul>
    </section>
  );
}
