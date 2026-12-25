// The connect flow: the backend never accepts an unknown host key or guesses a
// password; each of those comes back as an outcome that the user answers here.
import { cloudOf } from "../../lib/cloud";
import { api } from "../../lib/ipc";
import { queryClient } from "../../lib/queryClient";
import { confirmDialog, toast, toastError } from "../../stores/ui";
import type { ConnectionState, ConnectOutcome } from "../../types/nexus";
import { qk } from "../queries";
import { openLocation } from "../workspace/dock";
import { askBrowserSignIn, askChangedKey, askHostKey, askSecret } from "./store";

export const refreshConnections = () => queryClient.invalidateQueries({ queryKey: qk.connections });

async function findConnection(id: number): Promise<ConnectionState | undefined> {
  const list = await queryClient.fetchQuery({ queryKey: qk.connections, queryFn: api.connectionsList, staleTime: 0 });
  return list.find((c) => c.id === id);
}

/**
 * Forget a stored server key after an explicit confirmation. Only for when the
 * user has verified the new key out of band (or knows the server was rebuilt).
 */
export async function forgetHostKey(host: string, port: number): Promise<boolean> {
  const ok = await confirmDialog({
    title: "Forget the saved server key?",
    body: `NEXUS will stop recognising ${host}:${port}. The next time you connect it will show the server's key fingerprint and ask you to confirm it again. Only do this if you have checked the new fingerprint with the server's administrator, or you know the server was reinstalled.`,
    confirmLabel: "Forget key",
    destructive: true,
  });
  if (!ok) return false;
  try {
    const n = await api.hostKeyForget(host, port);
    toast({ tone: "info", title: n ? "Server key forgotten" : "No saved key for this server" });
    return true;
  } catch (e) {
    toastError(e, "Couldn't forget the key");
    return false;
  }
}

/**
 * Connect a saved connection, answering host-key and password questions.
 * Returns the "connected" outcome, or null if the user cancelled or it failed
 * (failures are reported to the user here).
 */
export async function connect(
  id: number,
  initial?: { secret: string; remember: boolean },
): Promise<Extract<ConnectOutcome, { status: "connected" }> | null> {
  const conn = await findConnection(id);
  if (!conn) {
    toast({ tone: "error", title: "This connection no longer exists" });
    return null;
  }
  let secret: string | null = initial?.secret || null;
  let remember = initial?.remember ?? false;
  for (let attempt = 0; attempt < 8; attempt++) {
    let out: ConnectOutcome;
    try {
      out = await api.connectionConnect(id, secret, remember);
    } catch (e) {
      toastError(e, `Couldn't connect to ${conn.name}`);
      refreshConnections();
      return null;
    }
    switch (out.status) {
      case "connected":
        refreshConnections();
        return out;
      case "host_key_unknown": {
        const answer = await askHostKey(out.key, conn.name);
        if (answer !== "trust") return null;
        try {
          await api.hostKeyTrust(out.key.host, out.key.port, out.key.fingerprint);
        } catch (e) {
          toastError(e, "Couldn't save the server key");
          return null;
        }
        break;
      }
      case "host_key_changed": {
        const answer = await askChangedKey(out.key, out.error, conn.name);
        if (answer !== "forget" || !(await forgetHostKey(out.key.host, out.key.port))) return null;
        break;
      }
      case "needs_secret": {
        if (out.what === "browser sign-in") {
          const done = await askBrowserSignIn(conn, out.rejected);
          refreshConnections();
          return done;
        }
        const a = await askSecret({ what: out.what, rejected: out.rejected, connectionName: conn.name, username: conn.username, canRemember: true });
        if (!a) return null;
        secret = a.secret;
        remember = a.remember;
        break;
      }
    }
  }
  return null;
}

/** Connect (if needed) and open the connection's start folder. */
export async function connectAndOpen(id: number, newPane = false, initial?: { secret: string; remember: boolean }) {
  const out = await connect(id, initial);
  if (out) openLocation(out.providerId, out.startPath, newPane);
}

export async function disconnect(id: number) {
  try {
    await api.connectionDisconnect(id);
  } catch (e) {
    toastError(e, "Couldn't disconnect");
  }
  refreshConnections();
  for (const p of ["sftp", "smb", "webdav", "ftp", "s3", "onedrive", "dropbox", "google_drive"]) queryClient.invalidateQueries({ queryKey: ["listing", `${p}:${id}`] });
}

export async function deleteConnection(c: ConnectionState) {
  const ok = await confirmDialog({
    title: "Delete this connection?",
    body: `"${c.name}" will be removed from NEXUS, along with its bookmarks${c.hasSavedSecret ? cloudOf(c.protocol) ? " and the sign-in saved in Windows Credential Manager" : " and the password or key saved in Windows Credential Manager" : ""}. Files ${cloudOf(c.protocol) ? `in ${cloudOf(c.protocol)!.label}` : "on the server"} are not affected.`,
    confirmLabel: "Delete connection",
    destructive: true,
  });
  if (!ok) return;
  try {
    await api.connectionDelete(c.id);
    refreshConnections();
    queryClient.invalidateQueries({ queryKey: qk.bookmarks });
  } catch (e) {
    toastError(e, "Couldn't delete the connection");
  }
}
