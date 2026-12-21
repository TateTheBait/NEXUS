# NEXUS

**Universal File Management Workstation — Everything connected. Everything accessible.**

NEXUS is a Windows desktop application for browsing, organizing, transferring and analyzing files
across local drives, network shares, remote servers, cloud storage and archives from one workspace.

> Status: early development. See [FEATURE_STATUS.md](FEATURE_STATUS.md) for exactly what works today.
> Only local drives are supported right now; remote, cloud and archive providers are planned.

## Features (working today)
- Dual-pane, dockable workspace: tabs (with a + for new tabs), split views, layout presets and restore;
  tabs can move to their own windows and back. NEXUS draws its own title bar and window controls.
- This PC's drives, SFTP servers (host-key verification) and SMB shares; passwords only in Windows
  Credential Manager
- Copy, move, rename, delete (Recycle Bin), new folder, bookmarks; one verified transfer queue with
  conflicts, pause, cancel and retry
- Archives as read-only folders: ZIP, RAR, 7z, TAR (+gz/bz2/xz/zst), .gz/.bz2/.xz/.zst; safe extraction;
  Compress to ZIP with read-back verification
- Storage analyzer: treemap, largest files, file types, duplicate finder (SHA-256); act on results directly
- Search by name (words or wildcards) across folders on any provider
- Edit files from any location in VS Code or another editor; files on servers are uploaded each time you save, never overwriting changes made on the server
- Transfer history and named layouts kept across restarts
- PDF, video and audio previews
- File previews: text, code, JSON, images; grid view with thumbnails; Windows file and app icons
- Properties panel showing what each location supports, and why; dark and light themes

## Development
Requirements: Windows 10/11, Node 20+, Rust (stable MSVC), Visual Studio Build Tools, WebView2.

```powershell
npx npm@10.9.4 install
npm run tauri dev
```
Tests: see [TESTING.md](TESTING.md).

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
- No FTP, WebDAV, cloud or object storage yet. Multi-part archives, AES-encrypted ZIP and encrypted 7z are not supported (classic ZIP encryption and RAR passwords are).
- The installer is not code-signed, so Windows SmartScreen warns before running it.
- Layout persistence uses browser storage until SQLite lands.

## Credits and disclosures
Built with AI assistance (Claude Code). Uses open-source libraries listed in `package.json` and `src-tauri/Cargo.toml`. RAR extraction uses
RARLAB's UnRAR source under its license (extraction only; it may not be used to create RAR archives).
