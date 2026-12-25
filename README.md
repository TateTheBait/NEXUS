# NEXUS

**Universal File Management Workstation — Everything connected. Everything accessible.**

**[Try the demo in your browser](https://tatethebait.github.io/NEXUS/)**: the real interface on simulated sample files.
Nothing to install, and it can't see your files.

![Two panes: a website project on the left, photos with thumbnails on the right, and the selected photo's properties](docs/images/main.png)

Repository: https://github.com/TateTheBait/NEXUS

NEXUS is a Windows desktop application for browsing, organizing, transferring and analyzing files
across local drives, network shares, remote servers, cloud storage and archives from one workspace.

> Status: pre-release (0.5.0). See [FEATURE_STATUS.md](FEATURE_STATUS.md) for exactly what works today
> and what has only been tested automatically. Supported today: this PC, SFTP servers, SMB shares,
> WebDAV and FTP/FTPS servers, S3-compatible storage, and archives. OneDrive, Dropbox and Google Drive are built but not switched on yet.

| What uses the space (light theme) | Renaming many files, with a preview |
|---|---|
| ![Storage map of a drive with folders and files as boxes](docs/images/storage.png) | ![Rename dialog showing the old and new names of three photos](docs/images/rename.png) |

The pictures show the browser demo with its sample files.

## Features (working today)
- Dual-pane, dockable workspace: tabs (with a + for new tabs), split views, layout presets and restore;
  tabs can move to their own windows and back. NEXUS draws its own title bar and window controls.
- This PC's drives, SFTP servers and SMB shares. SFTP: host-key and host-certificate verification,
  password / key / SSH-agent sign-in, two-factor questions (one-time codes), Unix permissions, free
  space. Passwords only in Windows Credential Manager
- Copy, move, rename, delete (Recycle Bin), new folder, bookmarks; one verified transfer queue with
  conflicts, pause, cancel, an order you can change, a speed limit, and a retry of only what failed; moves are read back and compared before the original is deleted
- Copy, cut and paste files between NEXUS and Windows Explorer
- Drag files to and from Explorer and other programs
- Space bar preview, and a command palette (Ctrl+Shift+P) for every action
- Rename many files at once with a live preview: find and replace, numbers, dates, upper and lower case
- Undo and redo (Ctrl+Z, Ctrl+Y) for renames, moves, copies, new folders and Recycle Bin deletes
- ZIP archives can be changed like a folder: add, delete, rename, new folders. A new archive is written and checked before it replaces the old one.
- Archives as folders: ZIP, RAR, 7z, TAR (+gz/bz2/xz/zst), .gz/.bz2/.xz/.zst; safe extraction;
  Compress to ZIP, 7z or TAR (.gz/.bz2/.xz/.zst) with read-back verification
- Storage analyzer: treemap, largest files, file types, duplicate finder (SHA-256); act on results directly
- Search by name (words or wildcards) or by content (text and Office files); saved searches
- Folder comparison (by date/size or content) with copy left/right; live folder refresh
- Folder rules: move or copy by name, and one-way sync, by hand or on a schedule, with a preview first
- Checksums (MD5, SHA-1, SHA-256); Windows read-only/hidden attributes and access list in Properties
- Edit files from any location in VS Code or another editor; files on servers are uploaded each time you save, never overwriting changes made on the server
- Transfer history and named layouts kept across restarts
- PDF, video and audio previews
- File previews: text, code, JSON, images; grid view with thumbnails; Windows file and app icons
- Properties panel showing what each location supports, and why; dark and light themes

## Development
Requirements: Windows 10/11, Node 20+, Rust (stable MSVC), Visual Studio Build Tools, WebView2.

```powershell
git clone https://github.com/TateTheBait/NEXUS.git
cd NEXUS
npx npm@10.9.4 install
npm run tauri dev
```
Tests: see [TESTING.md](TESTING.md).

Browser demo: the real interface on simulated sample files, with no access to your files or to real servers.
`npm run demo` opens it; `npm run demo:build` writes a static site to `dist-demo/` that any web host can serve.

Installer (NSIS, written to `src-tauri/target/release/bundle/nsis/`):
```powershell
npm run tauri build -- --bundles nsis
```

## Technology
Tauri 2 · Rust · React 19 · TypeScript · Vite · Tailwind CSS 4 · Radix UI · Lucide · Zustand ·
TanStack Query/Virtual · Dockview · Apache ECharts · SQLite (rusqlite) · russh · zip / unrar / sevenz-rust2 / tar.

## Documentation
[ARCHITECTURE](ARCHITECTURE.md) · [PROJECT_STATE](PROJECT_STATE.md) · [FEATURE_STATUS](FEATURE_STATUS.md) ·
[ROADMAP](DEVELOPMENT_ROADMAP.md) · [DESIGN_SYSTEM](DESIGN_SYSTEM.md) · [PROVIDER_SUPPORT](PROVIDER_SUPPORT.md) ·
[CONNECTION_HELP](CONNECTION_HELP.md) · [TESTING](TESTING.md)

## Known limitations
- No cloud drives yet: OneDrive, Dropbox and Google Drive are built but need app registrations with Microsoft, Dropbox and Google first. S3 storage is tested automatically against SeaweedFS, not yet with a real account. Multi-part archives are not supported (password-protected ZIP, RAR and 7z are).
- The installer is not code-signed, so Windows SmartScreen warns before running it.
- SFTP is tested automatically against Windows' OpenSSH server and rclone; not yet against OpenSSH on Linux or a NAS.
- WebDAV is tested automatically against rclone's server, not yet against Nextcloud or a NAS.
- FTP is tested automatically against rclone's server. FTPS: listing was tried on a public server; uploads and changes only on NEXUS's own test server.

## Credits and disclosures
Built with AI assistance (Claude Code). Uses open-source libraries listed in `package.json` and `src-tauri/Cargo.toml`. RAR extraction uses
RARLAB's UnRAR source under its license (extraction only; it may not be used to create RAR archives).
