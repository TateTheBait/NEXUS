# NEXUS — Development Roadmap

Sources of truth: the NEXUS Master Development Prompt (phases §20, MVP priorities §21) and the
Universal Storage addendum. Phases 1–8 of the prompt are built; FEATURE_STATUS.md says exactly what
works and how each item was checked. From here the plan is organised by release, in this order:
**nothing may lose a file → everyday work is quick → more places to connect → ready for strangers.**

A release ends with: tests run, behaviour seen in the running app, docs updated, installer built.

## 0.1 — Foundation (done)

| Phase (master §20) | State |
|---|---|
| 1 Foundation, 2 Workspace | Done |
| 3 Local files, 5 Transfers | Done |
| 4 Connections: SFTP and SMB | Done; a real NAS and a real OpenSSH server still to be tried |
| 6 Storage analyzer | Done |
| 7 Archives | Done, including changing ZIP archives; except multi-part RAR (no complete test set) |
| 8 Search and automation | Done |
| Browser demo | Done, published with every push |

## 0.2 — Trust (built, being checked)

Result of an audit of everything that replaces or deletes files.

- [x] No silent overwrite, however a plan ages: conflicts are checked when each file is put in place
- [x] Moving a file onto itself through a drive and a share of it can't delete it
- [x] Moves are read back and compared (SHA-256) before the source is deleted; optional for every copy
- [x] Remote editing: saves made during an upload are sent; unsent edits survive crashes and temp cleanup
- [x] Replacing a server file keeps its permissions; a failed replace puts the old file back
- [x] A damaged file can't crash the app; only one NEXUS runs at a time
- [ ] Hand checks by the owner: password and passphrase prompts, drag and drop, tab drag-out, a NAS

## 0.3 — Everyday file manager (built, being checked)

What people coming from Explorer or a two-pane manager miss first.

- [x] Copy, cut and paste between NEXUS and Explorer
- [x] Type to jump to a name; large folders stay quick
- [x] Undo (Ctrl+Z) for rename, move, new folder and Recycle Bin deletes
- [x] Undo for copies, and redo (Ctrl+Y)
- [x] Drag files in from Explorer and out to other programs
- [x] Rename many files at once, with a preview (F2 on a selection)
- [x] Space bar preview, and a command palette (Ctrl+Shift+P) for every action
- [x] Transfers: reorder the queue, a speed limit, and a retry of only the failed files
- [ ] Hand checks by the owner in the desktop app: undo and redo, renaming many, Space, the palette, the queue

## 0.4 — More places (built)

One provider at a time, each finished before the next: same safety tests, same capability report.

1. [x] WebDAV (Nextcloud, many NAS devices); tested against rclone's server, not yet Nextcloud or a NAS
2. [x] FTPS and FTP (FTP with a clear "not encrypted" warning); plain FTP tested against rclone's server, FTPS uploads still to try
3. [x] S3-compatible storage (Amazon S3, Cloudflare R2, Backblaze B2, MinIO, …); tested against SeaweedFS, not yet a real account

WebDAV needed no new library, FTPS one (`schannel`). S3 needed none.
Needs: a real server or account of each kind to test against.

## 0.5 — Cloud drives

Needs: the owner registers NEXUS as an app with each provider, because sign-in happens on their pages. Until
then Guided Connect explains the desktop-app route.

1. [x] Shared sign-in through the browser
2. [ ] OneDrive: built and tested against a stand-in; needs the registration below, then a try with a real account
3. [ ] Dropbox: built and tested against a stand-in; needs the registration below, then a try with a real account
4. [ ] Google Drive: built and tested against a stand-in; needs the registration below, then a try with a real account.
   Google Docs are copied out as Office or PDF files

### Registering NEXUS with Microsoft (owner)

From Microsoft's documentation, read on 2026-12-24. Microsoft asks for an Azure account with an active subscription.

1. Sign in to the Microsoft Entra admin center (entra.microsoft.com).
2. Entra ID > App registrations > New registration. Name: NEXUS. Supported account types: **Personal accounts only**.
   Register.
3. Manage > Authentication > Add Redirect URI > **Mobile and desktop applications**. Custom redirect URI:
   `http://localhost`. Configure.
4. Copy the **Application (client) ID** from the Overview page. It is not a secret. No client secret is needed; don't
   create one.

The ID goes into the build as `NEXUS_ONEDRIVE_CLIENT_ID`, or as the default in `src-tauri/src/cloud.rs`.

### Registering NEXUS with Dropbox (owner)

From Dropbox's documentation, read on 2026-12-24. An ordinary Dropbox account is enough.

1. Open the Developer Console (www.dropbox.com/developers/console/apps) and choose **Create app**. Access type:
   **Full Dropbox**. App names can't contain or imitate "Dropbox"; see their branding guide.
2. **Permissions** tab: turn on `account_info.read`, `files.metadata.read`, `files.content.read` and
   `files.content.write`, and save.
3. **Settings** tab, OAuth 2: add these three Redirect URIs exactly: `http://localhost:47811`,
   `http://localhost:47812`, `http://localhost:47813`. Turn on **Allow public clients**.
4. Copy the **App key**. It is not a secret. The **App secret** is: NEXUS doesn't need it, so never share it.

The key goes into the build as `NEXUS_DROPBOX_CLIENT_ID`. A new app works only for its owner; "Enable additional users"
allows up to 500, and after 50 Dropbox wants an application for production status within two weeks.

### Registering NEXUS with Google (owner)

From Google's documentation, read on 2026-12-24. An ordinary Google account.

1. In the Google Cloud console (console.cloud.google.com) create a project and enable the **Google Drive API** in it.
2. Menu > Google Auth platform > Branding > **Get Started**. App name: NEXUS. Audience: **External**. Read Google's
   API user data policy; agree if you accept it.
3. Google Auth platform > **Data Access**: add the scope `https://www.googleapis.com/auth/drive`.
4. Google Auth platform > **Audience**: add your own Google account as a test user.
5. Google Auth platform > **Clients** > Create Client > Application type **Desktop app**. Create.

The client ID goes into the build as `NEXUS_GOOGLE_DRIVE_CLIENT_ID` and the client secret as
`NEXUS_GOOGLE_DRIVE_CLIENT_SECRET`. Google itself says that a desktop app's secret "is obviously not treated as a
secret", because it is part of the program. Still keep it out of the repository and out of chats, so that nobody uses
it to pose as NEXUS.

While the status is **Testing**, only test users (up to 100) can sign in, and each sign-in ends after 7 days. **Publish
app** ends both, but Google warns every user and allows 100 users in total until it has verified NEXUS, which it wants
before a public launch because this scope covers the whole Drive.

## 1.0 — Ready for strangers

- [ ] A license for the public repository (owner's choice)
- [ ] Code signing certificate, so SmartScreen stops warning (owner's purchase)
- [x] Install, update and uninstall on a clean PC (on every change, on GitHub's Windows machines; your data is kept)
- [x] Check for a newer version (Settings › Updates; off until switched on)
- [ ] Updates that install themselves: only after code signing, so that NEXUS can tell a real installer from a swapped one
- [x] Accessibility pass: screen reader, high contrast, keyboard only (built and tested; listening to it with Narrator and
  seeing it in a Windows contrast theme is still to do by hand, see FEATURE_STATUS.md)
- [x] README screenshots

## Changed from the original order

- **Trust** was added ahead of new features: the audit found cases that could lose files.
- **Everyday file manager** was added: those basics were in no phase.
- WebDAV moved ahead of FTP: it is encrypted in normal use and reaches most NAS devices.
- Cloud drives moved behind 0.4, since they depend on app registrations rather than on code.
