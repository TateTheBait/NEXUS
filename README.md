# NEXUS

**Universal File Management Workstation — Everything connected. Everything accessible.**

NEXUS is a Windows desktop application for browsing, organizing, transferring and analyzing files
across local drives, network shares, remote servers, cloud storage and archives from one workspace.

> Status: early development. See [FEATURE_STATUS.md](FEATURE_STATUS.md) for exactly what works today.
> Only local drives are supported right now; remote, cloud and archive providers are planned.

## Features (working today)
- Dual-pane, dockable workspace (tabs, split views, layout presets, layout restore)
- Drive discovery with filesystem, capacity and removable status; per-filesystem capability reporting
- Fast virtualized file lists with sorting, filtering, breadcrumbs and multi-selection
- Properties panel showing what each location supports, and why
- Dark and light themes

## Development
Requirements: Windows 10/11, Node 20+, Rust (stable MSVC), Visual Studio Build Tools, WebView2.

```powershell
npx npm@10.9.4 install
npm run tauri dev
```
Tests: see [TESTING.md](TESTING.md).

## Technology
Tauri 2 · Rust · React 19 · TypeScript · Vite · Tailwind CSS 4 · Radix UI · Lucide · Zustand ·
TanStack Query/Virtual · Dockview. Planned: SQLite, Apache ECharts.

## Documentation
[ARCHITECTURE](ARCHITECTURE.md) · [PROJECT_STATE](PROJECT_STATE.md) · [FEATURE_STATUS](FEATURE_STATUS.md) ·
[ROADMAP](DEVELOPMENT_ROADMAP.md) · [DESIGN_SYSTEM](DESIGN_SYSTEM.md) · [PROVIDER_SUPPORT](PROVIDER_SUPPORT.md) ·
[CONNECTION_HELP](CONNECTION_HELP.md) · [TESTING](TESTING.md)

## Known limitations
- Local drives and SFTP servers. No authenticated SMB, FTP, cloud or archives yet.
- Layout persistence uses browser storage until SQLite lands.

## Credits and disclosures
Built with AI assistance (Claude Code). Uses open-source libraries listed in `package.json` and `src-tauri/Cargo.toml`.
