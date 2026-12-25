// Help text for the connection form. Only general, protocol-level facts that
// hold for any OpenSSH-compatible server. What is said about Nextcloud follows its user manual
// (docs.nextcloud.com, "Accessing Nextcloud files using WebDAV").

export const FIELD_HELP = {
  quick: "Paste an address like user@server or sftp://user@server:2222/path to fill in the fields below.",
  name: "Any name you like. It is shown in the sidebar. Leave empty to use user@host.",
  host: "The server's name or IP address, for example files.example.com or 192.168.1.20. Do not include sftp:// or a folder.",
  port: "SFTP uses the SSH port. That is 22 unless the server's administrator changed it.",
  username: "The account you sign in to the server with. On most servers this is case-sensitive.",
  auth: "A password, an SSH private key file, or the keys already loaded in your SSH agent (Windows' OpenSSH agent or Pageant). Keys are more secure, and some servers accept only keys.",
  password: "Your account password. NEXUS keeps it only in memory unless you choose to save it in Windows Credential Manager.",
  keyPath: "The private half of your SSH key, in OpenSSH format, for example C:\\Users\\you\\.ssh\\id_ed25519. The matching .pub file must be listed in ~/.ssh/authorized_keys on the server.",
  passphrase: "Only if the key file is protected with a passphrase. Leave empty otherwise.",
  startPath: "The server folder to open after connecting, for example /var/www. Leave empty to open your home folder.",
  remember: "Saves the password or passphrase in Windows Credential Manager under your Windows account. It is never stored in NEXUS's own settings file.",
} as const;

export const SMB_FIELD_HELP = {
  quick: "Paste a network path like \\\\server\\share or \\\\192.168.1.20\\media\\films to fill in the fields below.",
  host: "The name or IP address of the PC or NAS sharing the folder, for example nas or 192.168.1.20. No backslashes.",
  share: "The name the folder is shared under, optionally followed by a sub-folder: media or media\\films. This is the share name, not a path on the server's disk.",
  auth: "Your Windows account works for shares on your own domain or on PCs that know your account. For a NAS or another PC, use an account that exists on that device.",
  username: "An account on the server. For a domain account write DOMAIN\\name. For a NAS, use the NAS account name.",
  password: "That account's password. NEXUS keeps it only in memory unless you choose to save it in Windows Credential Manager.",
  name: "Any name you like. It is shown in the sidebar. Leave empty to use the network path.",
} as const;

export const SMB_HELP_SECTIONS: { title: string; body: string[] }[] = [
  {
    title: "What you need",
    body: [
      "SMB is Windows file sharing. Most NAS devices and other PCs share folders this way.",
      "You need the server's name or IP address, the name of the shared folder, and an account the server accepts. If `\\\\server\\share` opens in File Explorer, NEXUS can open it the same way.",
    ],
  },
  {
    title: "How NEXUS connects",
    body: [
      "NEXUS asks Windows to sign in to the share, the same way File Explorer does. No drive letter is created, and the sign-in ends when you disconnect.",
      "Windows allows only one account per server name at a time. If you already use the server with another account (for example a mapped drive), connect using its IP address instead, or disconnect the other connection first.",
    ],
  },
  {
    title: "If it doesn't connect",
    body: [
      "Use Test connection: it shows whether the server answered, whether the sign-in worked, and whether the share opened.",
      "“Did not answer on port 445” usually means the device is off, file sharing is turned off, or a firewall blocks it. On a Windows PC, “File and Printer Sharing” must be allowed through the firewall.",
      "Shares ending in $ (such as C$) are administrative shares and need an administrator account on that PC.",
    ],
  },
];

export const HELP_SECTIONS: { title: string; body: string[] }[] = [
  {
    title: "What you need",
    body: [
      "The server's address, the SSH port (usually 22), and an account on the server.",
      "SFTP runs over SSH. If you can sign in with an SSH client such as `ssh user@server`, NEXUS can usually connect the same way.",
    ],
  },
  {
    title: "Signing in with a key",
    body: [
      "Create a key on this PC with `ssh-keygen -t ed25519` (the OpenSSH client is included with Windows 10 and later). It saves the private key in C:\\Users\\you\\.ssh\\id_ed25519.",
      "Add the contents of the matching id_ed25519.pub file to ~/.ssh/authorized_keys on the server.",
      "PuTTY .ppk keys must first be exported to OpenSSH format (in PuTTYgen: Conversions → Export OpenSSH key).",
    ],
  },
  {
    title: "Signing in with the SSH agent",
    body: [
      "With \"SSH agent\", the agent signs in for NEXUS: the key never leaves it, and NEXUS stores nothing.",
      "Windows includes one: in Services, set \"OpenSSH Authentication Agent\" to Automatic and start it, then add your key once with `ssh-add C:\\Users\\you\\.ssh\\id_ed25519`.",
      "Pageant (from PuTTY) also works when the Windows agent isn't running.",
    ],
  },
  {
    title: "Checking the server's identity",
    body: [
      "The first time you connect, NEXUS shows the server's key fingerprint and asks you to confirm it. This protects you from connecting to an impostor.",
      "Compare it with the fingerprint from the server's administrator, or run `ssh-keygen -l -f /etc/ssh/ssh_host_ed25519_key.pub` on the server itself.",
      "If a saved server's key ever changes, NEXUS refuses to connect until you check why.",
    ],
  },
  {
    title: "If it doesn't connect",
    body: [
      "Use Test connection: it shows which step failed — reaching the server, its identity, signing in, or starting SFTP.",
      "“Refused” or “did not answer” usually means a wrong port, no SSH server running, or a firewall in the way.",
      "“Signed in, but SFTP did not start” means the account may be limited to a shell, or SFTP is turned off on the server.",
    ],
  },
];

export const DAV_FIELD_HELP = {
  address: "The full address of the WebDAV folder, as your server or its help pages show it. Without http:// or https:// in front, NEXUS uses https://.",
  username: "Your account on this server.",
  password: "Your password, or an app password if the server offers them. NEXUS keeps it only in memory unless you choose to save it in Windows Credential Manager.",
  name: "Any name you like. It is shown in the sidebar. Leave empty to use the server's name.",
} as const;

export const DAV_HELP_SECTIONS: { title: string; body: string[] }[] = [
  {
    title: "What you need",
    body: [
      "WebDAV is a way to reach files over the web. Nextcloud, ownCloud and many NAS devices offer it.",
      "You need the WebDAV address (not the address of the website) and an account on the server.",
    ],
  },
  {
    title: "Nextcloud",
    body: [
      "The address is `https://cloud.example.com/remote.php/dav/files/USERNAME/`, with your server's name and your user name in it.",
      "Use an app password: on the Nextcloud website click your avatar, choose Personal settings, then Security, and create one at the bottom of the page. You can revoke it there later without changing your main password.",
    ],
  },
  {
    title: "Encryption and certificates",
    body: [
      "With `https://` the connection is encrypted, and Windows checks the server's certificate. If the certificate isn't valid, NEXUS doesn't connect and sends no password.",
      "With `http://` nothing is encrypted: others on the network can read your password and files.",
      "A device with a certificate it made itself is refused until you install that certificate in Windows as trusted.",
    ],
  },
  {
    title: "If it doesn't connect",
    body: [
      "Use Test connection: it shows whether the server answered, whether the sign-in worked, and whether the folder opened.",
      "“Answers, but not as a WebDAV server” usually means the address of the website was entered instead of the WebDAV address.",
    ],
  },
];

export const FTP_FIELD_HELP = {
  quick: "Paste an address like ftp://user@server/folder to fill in the fields below.",
  host: "The server's name or IP address, for example ftp.example.com. Do not include ftp:// or a folder.",
  port: "Usually 21. Port 990 is for servers that are encrypted from the first moment (\"implicit\" FTPS).",
  encryption: "Encrypted FTP is called FTPS, or FTP over TLS. NEXUS never switches to unencrypted FTP by itself: if the server doesn't offer encryption, connecting fails and says so.",
  username: "The account you sign in to the server with. For servers that are open to everyone, use anonymous and leave the password empty.",
} as const;

export const FTP_HELP_SECTIONS: { title: string; body: string[] }[] = [
  {
    title: "What you need",
    body: [
      "The server's address, a user name and a password. Web hosts list them in the control panel or the welcome email, often under “FTP accounts”.",
      "If your host also offers SFTP, choose that instead: it is always encrypted and needs only one connection, so firewalls cause less trouble. SFTP and FTPS are different things despite the names.",
    ],
  },
  {
    title: "Encryption and certificates",
    body: [
      "With “Encrypted (FTPS)”, your password and your files are encrypted, and Windows checks the server's certificate before the password is sent.",
      "With “Not encrypted (FTP)”, anyone on the network between this PC and the server can read your password and files.",
      "“The certificate is for a different address” often happens at web hosts: the certificate has the host's own server name, not your domain. Ask your host which server name to use for FTPS.",
    ],
  },
  {
    title: "If it doesn't connect",
    body: [
      "Use Test connection: it shows whether the server answered, whether the sign-in worked, and whether the folder could be listed.",
      "FTP uses a second connection for listings and files. If signing in works but the folder can't be listed, a firewall is usually blocking the server's “passive ports”.",
      "Some servers allow only a few connections at once. NEXUS waits for a free one, but other programs using the same account count too.",
    ],
  },
];

export const S3_FIELD_HELP = {
  address: "The address of the storage service, called endpoint. For Amazon S3 it contains the region, for example https://s3.eu-central-1.amazonaws.com. Without http:// or https:// in front, NEXUS uses https://.",
  bucket: "Needed if your key works only for one bucket. You can add a folder after a slash. Leave it empty to see all your buckets.",
  username: "The shorter of the two parts of an access key. Backblaze calls it keyID.",
  secret: "The longer part. It is never sent: NEXUS uses it to sign each request. It stays in memory unless you choose to save it in Windows Credential Manager.",
  name: "Any name you like. It is shown in the sidebar. Leave empty to use the bucket's or the server's name.",
} as const;

export const S3_HELP_SECTIONS: { title: string; body: string[] }[] = [
  {
    title: "What you need",
    body: [
      "An endpoint address, an access key ID and a secret access key. Most providers show the secret key only once, when you create it.",
      "Create a key just for NEXUS, limited to the buckets you want to use. You can then delete it later without affecting anything else.",
    ],
  },
  {
    title: "Amazon S3",
    body: [
      "The address is `https://s3.REGION.amazonaws.com`, with your bucket's region in it.",
      "In the AWS console choose your user name at the upper right, then Security credentials, and create the key under Access keys.",
    ],
  },
  {
    title: "Cloudflare R2",
    body: ["The address is `https://ACCOUNT_ID.r2.cloudflarestorage.com`. Buckets in a jurisdiction such as the EU have their own: `https://ACCOUNT_ID.eu.r2.cloudflarestorage.com`.", "When you create an R2 API token, Cloudflare shows an Access Key ID and a Secret Access Key. Use those, not the token itself."],
  },
  {
    title: "Backblaze B2",
    body: ["The address is `https://s3.REGION.backblazeb2.com`.", "On the Backblaze website open Application Keys and add a new one. `keyID` is the access key ID, `applicationKey` is the secret access key. The master key doesn't work with S3 programs."],
  },
  {
    title: "Good to know",
    body: [
      "There is no Recycle Bin. S3 also can't rename: NEXUS has the server copy the objects and deletes the originals after checking, which takes a while for large folders.",
      "Providers may charge for storage, downloads and requests. An open folder is read again every 30 seconds.",
      "Buckets are created and deleted on the provider's website.",
    ],
  },
];

export const CLOUD_FIELD_HELP = {
  name: "Any name you like. It is shown in the sidebar.",
  startPath: "The folder to open first. Leave it empty for the top folder.",
  remember: "Keeps you signed in, in Windows Credential Manager under your Windows account. Your password isn't in it: NEXUS never gets it.",
} as const;

export const ONEDRIVE_HELP_SECTIONS: { title: string; body: string[] }[] = [
  {
    title: "Signing in",
    body: [
      "NEXUS opens Microsoft's own sign-in page in your browser. You type your password there; NEXUS never sees it.",
      "Microsoft then asks whether NEXUS may read and change your files. You can take that back at any time in your Microsoft account.",
      "This works with personal Microsoft accounts. Work and school accounts aren't supported yet.",
    ],
  },
  {
    title: "Is OneDrive already on this PC?",
    body: ["If OneDrive is set up in Windows, its folder is on this PC, and NEXUS browses it like any other. You need this connection for an account that isn't set up here, or to work without syncing."],
  },
  {
    title: "Good to know",
    body: [
      "Deleted items go to OneDrive's recycle bin. You can restore them on the OneDrive website, but not with Ctrl+Z.",
      "Folders other people shared with you are shown, but NEXUS can't open them yet.",
      "An open folder is read again every 30 seconds.",
    ],
  },
];

export const DROPBOX_HELP_SECTIONS: { title: string; body: string[] }[] = [
  {
    title: "Signing in",
    body: [
      "NEXUS opens Dropbox's own sign-in page in your browser. You type your password there; NEXUS never sees it.",
      "Dropbox then asks whether NEXUS may read and change your files. You can take that back at any time in your Dropbox account settings, under connected apps.",
    ],
  },
  {
    title: "Is Dropbox already on this PC?",
    body: ["If you use the Dropbox desktop app, your Dropbox folder is on this PC, and NEXUS browses it like any other. You need this connection for another account, or to work without syncing."],
  },
  {
    title: "Good to know",
    body: [
      "Deleted items can be restored on the Dropbox website for a limited time, but not with Ctrl+Z.",
      "NEXUS doesn't delete shared folders. Leave them or stop sharing them on the Dropbox website.",
      "Dropbox Paper documents exist only on the website. NEXUS shows them but can't copy or open them.",
      "An open folder is read again every 30 seconds.",
    ],
  },
];

export const GOOGLE_DRIVE_HELP_SECTIONS: { title: string; body: string[] }[] = [
  {
    title: "Signing in",
    body: [
      "NEXUS opens Google's own sign-in page in your browser. You type your password there; NEXUS never sees it.",
      "Google then asks whether NEXUS may see, change and delete your Google Drive files. NEXUS needs that to work as a file manager. You can take it back at any time in your Google Account.",
      "Google may warn that it hasn't verified NEXUS yet.",
    ],
  },
  {
    title: "Good to know",
    body: [
      "Google Docs, Sheets and Slides exist only on Google's website. NEXUS shows them but can't open or copy them.",
      "Google Drive allows several items with the same name in one folder. NEXUS adds a short code to those, like Report [x7Kq2pAb].pdf, so that you always know which one you have.",
      "Items with a / in their name can't be shown. NEXUS tells you how many there are.",
      "Deleted items go to Google Drive's trash. Google empties it after 30 days. Ctrl+Z can't restore from it.",
      "You see My Drive. Shared drives and Shared with me are only on the website.",
      "An open folder is read again every 30 seconds.",
    ],
  },
];

/** The endpoint of a known S3 service, or null. */
export function parseS3Address(input: string): string | null {
  const s = input.trim();
  return /^(https?:\/\/)?([a-z0-9-]+\.)*(amazonaws\.com|r2\.cloudflarestorage\.com|backblazeb2\.com|wasabisys\.com|digitaloceanspaces\.com)(\/|$)/i.test(s) ? s : null;
}

/** Whether the profile sends the password and files readable for others. */
export const sendsInTheClear = (c: { protocol: string; host: string }) => c.protocol === "ftp" || ((c.protocol === "webdav" || c.protocol === "s3") && isUnencrypted(c.host));

/** A WebDAV address, or null if this looks like something else. */
export function parseDavAddress(input: string): string | null {
  const s = input.trim();
  return /^(https?|davs?):\/\/[^\s/]/i.test(s) ? s : null;
}

/** Its password and files would travel unencrypted. */
export const isUnencrypted = (address: string) => /^(http|dav):\/\//i.test(address.trim());

/** The host key file to compare against on a typical OpenSSH server, by key type. */
export function hostKeyFileFor(algorithm: string): string {
  if (algorithm.includes("ed25519")) return "/etc/ssh/ssh_host_ed25519_key.pub";
  if (algorithm.startsWith("ecdsa")) return "/etc/ssh/ssh_host_ecdsa_key.pub";
  if (algorithm.includes("rsa")) return "/etc/ssh/ssh_host_rsa_key.pub";
  return "/etc/ssh/ssh_host_*_key.pub";
}

/** Parse "\\\\server\\share\\sub" (or smb://server/share/sub) into server + share path. */
export function parseUncAddress(input: string): { host: string; share: string } | null {
  let s = input.trim();
  if (/^smb:\/\//i.test(s)) s = s.replace(/^smb:\/\//i, "\\\\").replace(/\//g, "\\");
  if (!s.startsWith("\\\\")) return null;
  const parts = s.slice(2).split(/[\\/]+/).filter(Boolean);
  if (parts.length < 1 || /\s/.test(parts[0]!)) return null;
  return { host: parts[0]!, share: parts.slice(1).join("\\") };
}

/** Parse "sftp://user@host:port/path" (also ftp:// and ftps://) or "user@host:port". */
export function parseQuickAddress(input: string): { host: string; port?: number; username?: string; startPath?: string } | null {
  let s = input.trim();
  if (!s) return null;
  s = s.replace(/^(sftp|ssh|ftps?|ftpes):\/\//i, "");
  let startPath: string | undefined;
  const slash = s.indexOf("/");
  if (slash >= 0) {
    startPath = s.slice(slash) || undefined;
    s = s.slice(0, slash);
  }
  let username: string | undefined;
  const at = s.lastIndexOf("@");
  if (at >= 0) {
    username = decodeURIComponent(s.slice(0, at)) || undefined;
    s = s.slice(at + 1);
  }
  let port: number | undefined;
  const m = /^(.*):(\d{1,5})$/.exec(s);
  if (m && !s.startsWith("[")) {
    s = m[1]!;
    port = Number(m[2]);
  } else {
    const v6 = /^\[(.+)\](?::(\d{1,5}))?$/.exec(s);
    if (v6) {
      s = v6[1]!;
      port = v6[2] ? Number(v6[2]) : undefined;
    }
  }
  if (!s || /\s/.test(s)) return null;
  if (port !== undefined && (port < 1 || port > 65535)) return null;
  return { host: s, port, username, startPath };
}
