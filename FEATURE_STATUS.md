# NEXUS — Feature Status

Status legend: ✅ done (works in the app and tested) · 🟡 partial (code exists, not fully verified or incomplete)
· ⬜ not started · 🟡 for backend items below means "unit-tested in Rust, not yet wired to UI"

_Last updated: 2026-12-20_

## Milestone 1 — Foundation

Verified = seen working in the running app (`npm run tauri dev`) on 2026-12-20.

| Feature | Status | Notes |
|---|---|---|
| Tauri 2 + React + TS + Vite scaffold | ✅ | Dev build launches; `vite build` succeeds. |
| Dependencies (Tailwind 4, Zustand, TanStack Query/Virtual, Dockview, Radix, Lucide) | ✅ | 0 npm audit vulnerabilities. |
| Typed error model (Rust ↔ TS) | 🟡 | Unit-tested; in-app error screen not yet seen on screen. |
| Provider capability contract (21 capabilities) | ✅ | Shown in Properties panel per location. |
| Provider registry | ✅ | Local provider registered. |
| Local provider: list directory, stat | ✅ | Verified on C: (NTFS) and E: (exFAT). |
| Volume discovery (type, FS, capacity, mapped UNC path) | ✅ | C:, D:, E: detected with labels, FS, free space. Mapped network drives untested (none present). |
| Filesystem limitations (FAT32/exFAT) | ✅ | exFAT notes shown for E:. |
| Per-volume capabilities | ✅ | exFAT reports no symlinks/permissions; NTFS reports native links. |
| Path safety (name validation, traversal guard) | 🟡 | Unit-tested; not yet used by any UI operation. |
| Known folders (Quick access) | ✅ | |
| Open file with default app / reveal in Explorer | 🟡 | Commands written; double-click open not yet verified on screen. |
| App shell, design tokens, dark/light theme | ✅ | Both themes verified. |
| Sidebar: quick access, drives with usage bars, network, remote placeholder | ✅ | Remote section is clearly labelled "not available yet". |
| Dual-pane Dockview workspace, tabs, presets (single/dual), properties toggle | ✅ | |
| Layout restore across restarts | 🟡 | Saved to localStorage; restore path exercised once. SQLite in M2. |
| Virtualized details list, sorting, responsive columns | ✅ | |
| Selection model (click/ctrl/shift, keyboard ranges) | 🟡 | Unit-tested; keyboard not yet verified on screen. |
| Back/forward/up, breadcrumbs, editable address bar, filter (Ctrl+F) | 🟡 | Breadcrumbs + sidebar navigation verified; typed paths / filter not yet verified on screen. |
| Properties panel: selection details, volume, capabilities | ✅ | |
| Density setting | 🟡 | Implemented, not checked visually. |

## Later milestones (not started)

| Feature | Status |
|---|---|
| Transfer engine + unified queue (copy/move/delete, conflicts, verify-then-delete) | ⬜ |
| SQLite persistence (connections, workspaces, history) | ⬜ |
| Quick Connect / Guided Connect + field tooltips + help panel | ⬜ |
| Test Connection + diagnostics | ⬜ |
| Windows credential storage | ⬜ |
| SFTP provider (host-key verification) | ⬜ |
| Windows network shares (UNC browsing works via local provider once shell exists) | ⬜ |
| ZIP browsing / extraction | ⬜ |
| Storage analyzer (treemap, largest files, locate in explorer) | ⬜ |
| FTP/FTPS, WebDAV, cloud, object storage, 7Z/TAR | ⬜ |
| Packaging (NSIS/MSI) | ⬜ |
