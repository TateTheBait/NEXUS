// Guided Connect: start from what the user wants to reach, pick the protocol
// for them, then walk through the fields one step at a time. Pure logic, so
// it can be tested; the dialog renders it.
import { cloudOf } from "../../lib/cloud";
import type { AuthMethod, Protocol } from "../../types/nexus";

export type Goal = "nas" | "server" | "hosting" | "webdav" | "ftp" | "onedrive" | "google_drive" | "dropbox" | "s3" | "other";

export const GOALS: { id: Goal; title: string; sub: string }[] = [
  { id: "nas", title: "A NAS or network folder", sub: "A storage box at home or work, or a folder shared by another PC" },
  { id: "server", title: "A remote server", sub: "A Linux server, VPS, Raspberry Pi or anything you reach with SSH" },
  { id: "hosting", title: "A hosting account", sub: "The files of a website at a web host" },
  { id: "webdav", title: "Nextcloud or WebDAV", sub: "Nextcloud, ownCloud, or anything that gave you a WebDAV address" },
  { id: "ftp", title: "An FTP server", sub: "Anything that gave you an FTP or FTPS login" },
  { id: "onedrive", title: "OneDrive", sub: "Microsoft's cloud storage" },
  { id: "google_drive", title: "Google Drive", sub: "Google's cloud storage" },
  { id: "dropbox", title: "Dropbox", sub: "Dropbox cloud storage" },
  { id: "s3", title: "S3-compatible storage", sub: "Amazon S3, Cloudflare R2, Backblaze B2, Wasabi…" },
  { id: "other", title: "Something else", sub: "Not sure what it is" },
];

export interface GoalPlan {
  /** The protocol NEXUS uses for this goal, or null when it can't connect to it directly. */
  protocol: Protocol | null;
  /** Plain-language explanation shown after choosing. */
  intro: string[];
}

/** `cloud`: the services this build can sign in to. */
export function planFor(goal: Goal, cloud: readonly string[] = []): GoalPlan {
  switch (goal) {
    case "nas":
      return {
        protocol: "smb",
        intro: [
          "Most NAS devices and Windows PCs share folders with SMB, also called Windows file sharing. NEXUS will connect that way.",
          "If your NAS also has SSH turned on, you can connect it as a remote server instead; go back and choose that.",
        ],
      };
    case "server":
      return {
        protocol: "sftp",
        intro: [
          "Servers are reached with SFTP, which sends files over an encrypted SSH connection. You need an account on the server that is allowed to use SSH.",
        ],
      };
    case "hosting":
      return {
        protocol: "sftp",
        intro: [
          "Many web hosts offer SFTP as part of SSH access. Look for “SSH access” or “SFTP” in your hosting control panel or welcome email; it lists the server address, port and user name.",
          "If your host offers only FTP or FTPS, choose “An FTP server” instead.",
        ],
      };
    case "webdav":
      return {
        protocol: "webdav",
        intro: ["NEXUS connects with WebDAV, which works over the web like a browser does. You need the WebDAV address from the server and an account there; the help on the right shows how to find both for Nextcloud."],
      };
    case "ftp":
      return {
        protocol: "ftps",
        intro: [
          "NEXUS connects with encrypted FTP (FTPS) unless you choose otherwise. You need the server's address, a user name and a password.",
          "If the server also offers SFTP or SSH, choose “A remote server” instead: it is always encrypted and has less trouble with firewalls.",
        ],
      };
    case "onedrive":
      if (cloud.includes("onedrive"))
        return {
          protocol: "onedrive",
          intro: [
            "You sign in on Microsoft's own page in your browser. NEXUS never sees your password. This works with personal Microsoft accounts.",
            "If OneDrive is already set up in Windows, you may not need this: its folder is on this PC, in your user folder.",
          ],
        };
      return {
        protocol: null,
        intro: [
          "NEXUS can't sign in to OneDrive directly yet.",
          "If OneDrive is set up in Windows, your OneDrive folder is already on this PC, in your user folder, and NEXUS browses it like any other folder. Files that are online-only are marked, and browsing never downloads them.",
        ],
      };
    case "google_drive":
      if (cloud.includes("google_drive"))
        return {
          protocol: "google_drive",
          intro: [
            "You sign in on Google's own page in your browser. NEXUS never sees your password.",
            "If you use Google Drive for desktop, you may not need this: your Drive is already under This PC as a drive of its own.",
          ],
        };
      return {
        protocol: null,
        intro: [
          "NEXUS can't sign in to Google Drive directly yet.",
          "If you use Google Drive for desktop, your Drive appears in Windows as its own drive, and NEXUS can browse it under This PC.",
        ],
      };
    case "dropbox":
      if (cloud.includes("dropbox"))
        return {
          protocol: "dropbox",
          intro: [
            "You sign in on Dropbox's own page in your browser. NEXUS never sees your password.",
            "If you use the Dropbox desktop app, you may not need this: your Dropbox folder is on this PC already.",
          ],
        };
      return {
        protocol: null,
        intro: ["NEXUS can't sign in to Dropbox directly yet.", "If you use the Dropbox desktop app, your Dropbox folder is on this PC already and NEXUS can browse it like any other folder."],
      };
    case "s3":
      return {
        protocol: "s3",
        intro: [
          "You need three things from your provider's website: the endpoint address, an access key ID and a secret access key.",
          "S3 storage has buckets with objects in them, not folders. NEXUS shows the parts of an object's name between slashes as folders. Providers may charge for storage, downloads and requests.",
        ],
      };
    case "other":
      return {
        protocol: null,
        intro: [
          "If the folder opens in File Explorer with an address like \\\\server\\share, choose “A NAS or network folder”.",
          "If you were given an SSH or SFTP login (a server address and a user name), choose “A remote server”.",
          "If you were given an FTP login, choose “An FTP server”.",
          "If you were given a web address for WebDAV, choose “Nextcloud or WebDAV”.",
          "If it already has a drive letter in Windows, it's under This PC in the sidebar; there's nothing to set up.",
        ],
      };
  }
}

export type Step = "goal" | "where" | "signin" | "finish";
export const STEPS: Step[] = ["goal", "where", "signin", "finish"];
/** A cloud account has no address, and signing in happens in the browser. */
export const stepsFor = (protocol: Protocol, goal: Goal | null): Step[] => (goal && cloudOf(protocol) ? ["goal", "finish"] : STEPS);
export const STEP_LABEL: Record<Step, string> = { goal: "What", where: "Where", signin: "Sign in", finish: "Check and save" };

export interface GuidedFields {
  protocol: Protocol;
  host: string;
  port: string;
  username: string;
  auth: AuthMethod;
  keyPath: string;
  startPath: string;
}

/** Why the server address can't be used as typed, or null if it looks fine. */
export function hostProblem(host: string, protocol: Protocol): string | null {
  const h = host.trim();
  if (!h) return "Enter the server's address.";
  if (/\s/.test(h)) return "The address can't contain spaces.";
  if (protocol === "webdav") {
    const scheme = /^([a-z][a-z0-9+.-]*):\/\//i.exec(h)?.[1]?.toLowerCase();
    if (scheme && !["http", "https", "dav", "davs"].includes(scheme)) return "A WebDAV address starts with https://.";
    if (/^[^/]*(:\/\/)?[^/]*@/.test(h)) return "Leave the user name out of the address; it is asked for in the next step.";
    return /[?#]/.test(h) ? "This is the address of a web page. Use the WebDAV address, without a ? or #." : null;
  }
  if (protocol === "s3") {
    const scheme = /^([a-z][a-z0-9+.-]*):\/\//i.exec(h)?.[1]?.toLowerCase();
    if (scheme && !["http", "https"].includes(scheme)) return "An endpoint address starts with https://.";
    if (h.includes("@")) return "Leave the key out of the address; it is asked for in the next step.";
    return /[?#]/.test(h) ? "This is the address of a web page. Use the endpoint address, without a ? or #." : null;
  }
  if (h.includes("://")) return protocol === "smb" ? "Enter just the server name, without smb:// or a folder." : `Enter just the address, without ${protocol === "sftp" ? "sftp" : "ftp"}:// — for example files.example.com.`;
  if (protocol === "smb" && /[\\/]/.test(h)) return "Enter just the server name here; the shared folder goes in the next box.";
  if (protocol !== "smb" && h.includes("/")) return "Enter just the address; the folder to open is asked for later.";
  if (protocol !== "smb" && h.includes("@")) return "Enter the user name separately; here, only the part after @.";
  return null;
}

/** Why this can't be an access key ID, or null. The secret key is easily pasted here by mistake. */
export function keyIdProblem(id: string): string | null {
  const k = id.trim();
  if (!k) return "Enter the access key ID.";
  return /[\s/,]/.test(k) ? "This doesn't look like an access key ID. The secret key goes in the other box." : null;
}

export function portProblem(port: string, protocol: Protocol = "sftp"): string | null {
  const n = Number(port);
  return !/^\d+$/.test(port) || n < 1 || n > 65535 ? `Enter a port from 1 to 65535 (usually ${protocol === "sftp" ? 22 : 21}).` : protocol === "ftp" && n === 990 ? "Port 990 is for encrypted FTP. Choose “Encrypted”, or another port." : null;
}

/** The first thing that stops the user from leaving this step, or null. */
export function stepProblem(step: Step, f: GuidedFields, goal: Goal | null, cloud: readonly string[] = []): string | null {
  switch (step) {
    case "goal":
      if (!goal) return "Choose what you want to connect.";
      return planFor(goal, cloud).protocol ? null : "NEXUS can't connect to this directly yet (see above).";
    case "where":
      if (f.protocol === "smb") return hostProblem(f.host, "smb") ?? (f.startPath.trim() ? null : "Enter the name of the shared folder.");
      if (f.protocol === "webdav" || f.protocol === "s3") return hostProblem(f.host, f.protocol);
      return hostProblem(f.host, f.protocol) ?? portProblem(f.port, f.protocol);
    case "signin":
      if (f.protocol === "smb") return f.auth === "windows" || f.username.trim() ? null : "Enter the user name of an account on the server.";
      if (f.protocol === "s3") return keyIdProblem(f.username);
      if (!f.username.trim()) return "Enter your user name on the server.";
      if (f.auth === "private_key" && !f.keyPath.trim()) return "Enter where your private key file is.";
      return null;
    case "finish":
      return null;
  }
}
