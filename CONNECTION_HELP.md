# NEXUS — Connection Help

The in-app help (Help button in the connection dialog, and the ⓘ tooltip beside each field) comes
from `src/features/connections/help.ts`. This page mirrors it. It contains only general,
protocol-level facts that hold for any OpenSSH-compatible server. Vendor-specific instructions
(Synology, QNAP, TrueNAS, Unraid, …) will be added only after they are checked against each vendor's
official documentation.

## SFTP

**What you need:** the server's address, the SSH port (usually 22) and an account on the server.
SFTP runs over SSH; if `ssh user@server` works from a terminal, NEXUS can usually connect the same way.

| Field | Meaning |
|---|---|
| Quick connect | Paste `user@server`, `user@server:2222` or `sftp://user@server:2222/path` to fill the fields. |
| Server address | Host name or IP address only — no `sftp://`, user name or folder. |
| Port | The SSH port; 22 unless the administrator changed it. |
| User name | The account to sign in with; usually case-sensitive. |
| Sign in with | Password, a private key file (OpenSSH format, e.g. `C:\Users\you\.ssh\id_ed25519`), or SSH agent. |
| Key passphrase | Only if the key file is protected. |
| Remember … | Stores the password/passphrase in **Windows Credential Manager** (target `NEXUS:sftp:<id>`). It is never written to NEXUS's own database or logs. Unticked: asked each time you connect. |
| Start folder | Server folder to open after connecting; empty = your home folder. |

**Signing in with a key.** Create one with `ssh-keygen -t ed25519` (the OpenSSH client ships with
Windows 10 and later). Put the contents of the `.pub` file in `~/.ssh/authorized_keys` on the server.
PuTTY `.ppk` keys must be exported to OpenSSH format first (PuTTYgen → Conversions → Export OpenSSH key).

**Signing in with the SSH agent.** The agent signs in for NEXUS; the key stays in the agent and NEXUS
stores no key path or secret. NEXUS uses Windows' built-in agent (named pipe
`\\.\pipe\openssh-ssh-agent`) and falls back to Pageant. To use the Windows agent: in Services, set
"OpenSSH Authentication Agent" to Automatic and start it, then add your key once with
`ssh-add C:\Users\you\.ssh\id_ed25519`. NEXUS offers each key in the agent until the server accepts one.

**Checking the server's identity.** On the first connection NEXUS shows the server's key fingerprint
(`SHA256:…`, the same format `ssh-keygen -l` prints) and asks you to confirm it. Compare it with the
fingerprint from the server's administrator, or run on the server
`ssh-keygen -l -f /etc/ssh/ssh_host_ed25519_key.pub` (ECDSA/RSA keys use `ssh_host_ecdsa_key.pub` /
`ssh_host_rsa_key.pub`). Keys you already trust in your own `~/.ssh/known_hosts` are accepted too.
If a saved server's key changes, NEXUS refuses to connect and shows both fingerprints. Only
"Forget saved server key" (with a confirmation) lets you trust a new key.

**Test connection** reports each step — private key, connect, server identity, sign in, SFTP — with
timing, so you can see where it stops:

| Message | Usual cause |
|---|---|
| refused the connection | Wrong port, or no SSH server running. |
| did not answer | Wrong address, computer off, or a firewall blocking the port. |
| server name could not be found | Typo in the host name; try the IP address. |
| rejected the login | Wrong user/password, or the key isn't in `authorized_keys`. The technical details list the methods the server accepts. |
| additional verification (one-time code) | The server asks for a second step, such as a code from an authenticator app. NEXUS shows the server's question in a dialog while the server waits (about two minutes); type a fresh code. Answers are sent only to the server and never saved. Background reconnects can't answer, so a dropped two-factor session asks you to connect again. |
| couldn't reach an SSH agent | The OpenSSH Authentication Agent service isn't running and Pageant isn't open. |
| agent is running but holds no keys | Add your key with `ssh-add`. |
| Signed in, but SFTP did not start | The account is limited to a shell, or SFTP is disabled on the server. |

## SMB (Windows shares and NAS)
Choose **SMB** in New connection, or paste `\\server\share` into Quick connect.

- **Server address**: the PC or NAS name or IP address, without backslashes.
- **Share**: the name the folder is shared under, optionally with a sub-folder (`media\films`).
  It is the share name, not a path on the server's disk.
- **Sign in with**: *My Windows account* (works for PCs and domains that know your account) or
  *User name and password* (an account on that device; `DOMAIN\name` for domain accounts).
  The password is kept in memory only unless you choose to save it in Credential Manager.

NEXUS asks Windows to sign in the same way File Explorer does: no drive letter is created, and the
sign-in ends when you disconnect (only if NEXUS made it).

| Message | Usual cause |
|---|---|
| did not answer on the file-sharing port (445) | Device off, SMB turned off, or a firewall blocks it ("File and Printer Sharing" on Windows). |
| already connected … with a different account | Windows allows one account per server name. Use the IP address instead, or disconnect the other connection (e.g. a mapped drive). |
| has no share named … | Check the share name; it is not a disk path. |
| did not accept your Windows account | Choose *User name and password* and use an account that exists on the server. |
| not allowed to sign in over the network | Accounts without a password, or with sign-in restrictions, are often refused remotely. |

Shares ending in `$` (such as `C$`) are administrative shares and need an administrator account.

## WebDAV
Needs the WebDAV address (not the website's address), a user name and a password. Without `http://` or
`https://` in front, `https://` is used. Nextcloud's address is
`https://cloud.example.com/remote.php/dav/files/USERNAME/`, and its manual recommends an app password
(avatar → Personal settings → Security). Source: docs.nextcloud.com, "Accessing Nextcloud files using WebDAV".

- `http://` addresses are allowed but marked "not encrypted" in the connection window and the sidebar.
- A certificate Windows doesn't trust is refused; there is no "connect anyway". Install a device's own
  certificate in Windows to use it.
- Only Basic sign-in is supported. The password is sent after the certificate was accepted, and never to
  another address the server redirects to.

## FTP and FTPS
Needs the server's address, a user name and a password (`anonymous` works without one). New connections use
encryption (FTPS); an `ftp://` address pasted into Quick connect does too.

- Port 21 starts plain and switches to TLS before anything else is sent (`AUTH TLS`); port 990 is encrypted from
  the first byte. Files are encrypted as well (`PROT P`). A server that refuses either is an error, never a
  quiet fallback.
- Unencrypted FTP has to be chosen, shows a warning, and is marked "not encrypted" in the sidebar.
- "The certificate is for a different address" is common at web hosts: use the host's own server name.
- Signing in works but the folder can't be listed: a firewall is blocking the server's passive ports.

## S3-compatible storage
Needs an endpoint address, an access key ID and a secret access key. A bucket name is needed only for keys that
can't list all buckets. The region is read from the address and corrected by the server's answer.

- The secret key is never sent; it signs each request. Over `http://` files can still be read by others, and the
  window says so.
- "The access key may not list the buckets": enter the bucket's name.
- "The clock is wrong": S3 refuses requests when this PC's time is off.
- A crash during a large upload can leave parts behind that some providers charge for. A lifecycle rule for
  incomplete multipart uploads, set on the provider's website, removes them.

## OneDrive
Offered only in builds made with NEXUS's own Microsoft app ID (see "Registering NEXUS" in `DEVELOPMENT_ROADMAP.md`).
Personal Microsoft accounts only.

- The user signs in on Microsoft's page in their browser. NEXUS never sees the password.
- "Microsoft no longer accepts the saved sign-in": sign in again. It happens after a password change, for example.
- Deleted items go to OneDrive's recycle bin and are restored on its website. Ctrl+Z can't do it.
- Folders shared by other people are shown as links and can't be opened yet.

## Dropbox
Offered only in builds made with NEXUS's own Dropbox app key.

- The user signs in on Dropbox's page in their browser. NEXUS never sees the password.
- The browser comes back to `http://localhost:47811`, `:47812` or `:47813`; Dropbox allows only registered addresses.
  "NEXUS could not listen for the answer": other programs are using all three.
- Deleted items are restored on Dropbox's website, for a limited time. Ctrl+Z can't do it.
- NEXUS doesn't delete a shared folder itself: that can affect other people. A folder that contains one is not checked.
- Dropbox Paper documents are shown but can't be opened or copied.

## Google Drive
Offered only in builds made with NEXUS's own Google client ID.

- The user signs in on Google's page in their browser. NEXUS never sees the password. Until Google has verified NEXUS,
  Google shows a warning first.
- While the registration is in "Testing", Google ends every sign-in after 7 days: "no longer accepts the saved sign-in".
- "The Google Drive API isn't switched on": the owner has to enable it in the Google Cloud project.
- `Report [x7Kq2pAb].pdf`: another item in the folder has the same name. The code is the end of the item's id. "Google
  Drive has several items called …": rename them, then use the plain name.
- Google Docs, Sheets, Slides and Drawings can't be opened directly. Copy them to this PC to get Word, Excel, PowerPoint
  or PDF files (Google allows up to 10 MB each). A move out of Google Drive leaves them there, because the copy is a conversion.
- Items with `/` in their name are not shown, only counted.
- Only My Drive. Shared drives and "Shared with me" are not shown; shortcuts are not followed.
