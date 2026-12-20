# NEXUS — Project State

_Last updated: 2026-12-20 · Milestone 1 (Foundation) nearly complete — see FEATURE_STATUS.md_

## Summary

NEXUS is a Windows-first universal file management workstation (Tauri 2 + React + Rust).
The project started from an empty folder on 2026-12-20. The work so far is Milestone 1:
the application scaffold, the provider capability contract, a real local-filesystem
provider, and the frontend utilities the file browser needs.

> **Spec source note:** this repository was built from the *NEXUS Master Prompt Addendum*
> (universal storage, guided connections, unified UX, development quality). The original
> master prompt it extends (product vision, phase list, hackathon requirements) has not been
> provided to this session. Where the addendum is silent, decisions are recorded here.

## Environment

| Tool | Version | Notes |
|---|---|---|
| Node.js | 20.15.1 | Vite 8 / Vitest 5 / jsdom 27+ need Node ≥ 20.19, so Vite 6, Vitest 4, jsdom 26 are pinned. |
| npm | 10.7.0 installed | 10.7 crashes during install (`edgesOut` resolver bug). Use `npx npm@10.9.4 install`. |
| Rust | 1.100.1 stable MSVC | `~/.cargo/bin` is not on the Git Bash PATH by default. |
| MSVC | Visual Studio Community 2022 | |
| WebView2 | 159.x | |
| Project drive | E: exFAT ("T9", 1 TB) | exFAT has no ownership info, so git refuses the repo ("dubious ownership"). Use `git -c safe.directory=E:/DevProjects/NEXUS …` or add a global safe.directory entry (user decision). No symlinks on this drive. |

## Architecture (as implemented)

```
src/                    React frontend (presentation, navigation, state)
  types/nexus.ts        TS mirror of backend types (Entry, Listing, Volume, CapabilitySet, NexusError)
  lib/ipc.ts            Typed command wrappers; the only place that calls invoke()
  lib/paths.ts          Windows/UNC breadcrumb parsing
  lib/sort.ts           Folder-first natural sorting, hidden/name filtering
  lib/format.ts         Byte/date formatting (binary units)
  lib/fileCategory.ts   File-category classification (separate from status colors)
  stores/workspace.ts   Zustand: per-pane history/sort/filter/selection, theme, density (persisted)
  features/queries.ts   TanStack Query hooks (volumes poll every 5 s, listings, capabilities)
  features/browser/     FileBrowserPanel (pane), FileList (virtualized grid), PathBar, selection model
  features/sidebar/     Quick access, drives, network, remote placeholder
  features/workspace/   Dockview host, layout presets/persistence (dock.ts), PropertiesPanel
src-tauri/src/          Rust backend
  error.rs              NexusError { kind, message, detail } — user-facing message + technical detail
  path_safety.rs        Entry-name validation, safe_join (path-traversal guard for archives/remote)
  providers/mod.rs      StorageProvider trait, Entry/Listing types, ProviderRegistry
  providers/capabilities.rs  21-capability contract; Support = native | managed | planned | unsupported
  providers/local.rs    Local provider: list_dir, stat, per-volume capabilities (NTFS vs FAT/exFAT, read-only)
  volumes.rs            Win32 volume discovery: type, label, FS, capacity, mapped UNC path, timeouts
  commands.rs           Thin Tauri command layer
```

Key decisions:

- **Provider addressing:** the frontend only ever sends `(providerId, path)`. All provider logic is in Rust.
- **Capabilities are evaluated per location at runtime** (e.g. a FAT32 USB stick reports no symlinks
  or permissions; a read-only volume reports writes as unsupported).
- **`planned` is a distinct support level**, so the UI can tell "the storage can do it but NEXUS
  hasn't implemented it yet" apart from "the storage can't do it". No fake capabilities.
- **Blocking I/O runs on `spawn_blocking` with timeouts** (30 s for listings, 4 s per volume probe)
  so a dead network drive cannot freeze the app.
- **No generic Tauri fs plugin.** Filesystem access goes only through NEXUS commands.
  The window capability is `core:default` plus the opener plugin used from Rust.
- **Links are never followed implicitly**; a link's target is resolved only to know whether it is a folder.

## Tests

- Frontend (Vitest): 14 passing (paths, formatting, sorting/filtering, categories, error normalization,
  pane history, selection model).
- Typecheck (`tsc --noEmit`) clean; `vite build` succeeds.
- Manual: app launched with `npm run tauri dev`; dual pane, sidebar drive navigation, exFAT capability
  reporting, properties panel and light/dark theme verified on screen.
- Rust (`cargo test`): 16 passing — capabilities, path safety, local provider on real temp dirs, live system-drive volume query.

## Known issues / risks

- Not yet verified on screen: double-click into folders, keyboard navigation, typed address-bar paths,
  the listing error screen, opening files with the default app.
- Dockview `onReady` fires twice under React StrictMode in dev; default layout build is guarded.

- Directory listings return all entries in one response. Fine for tens of thousands of items;
  streaming/pagination is needed for very large folders (planned).
- Workspace layout persistence will use `localStorage` in Milestone 1; the spec calls for SQLite
  (Milestone 2).
