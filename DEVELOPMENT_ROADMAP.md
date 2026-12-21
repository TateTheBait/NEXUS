# NEXUS — Development Roadmap

Source of truth: the NEXUS Master Development Prompt (phases §20, MVP priorities §21) plus the
Universal Storage addendum. Remaining hackathon time has not been stated; order follows §21.

Each milestone ends with: tests run, behaviour verified in the running app, docs updated.

| # | Phase (master §20) | Status | Notes |
|---|---|---|---|
| 1 | Foundation | 🟡 | Scaffold, provider contract, docs, SQLite store (settings, bookmarks) done. Layouts/history in SQLite outstanding. |
| 2 | Workspace | 🟡 | Shell, sidebar, tabs, docking, split views, themes done. Saved named layouts, accent colors, settings UI outstanding. |
| 3 | Local file manager | 🟡 | Browsing, context menus, copy/move/rename/delete, new folder, bookmarks done and verified. Drag-and-drop needs a real-mouse check. Previews (text, code, JSON, images), grid view with thumbnails and Windows icons done. PDF, video and audio previews done (on-screen check pending). |
| 4 | Connections | 🟡 **← current** | Connection manager, Quick Connect, tooltips, help panel, Test Connection, Credential Manager, real SFTP with host-key verification, and SMB shares done. Hand checks of password prompts and a real NAS outstanding. |
| 5 | Transfers | 🟡 core done in Phase 3 | Queue, progress, cancel, retry, conflicts, verification. Built once in Rust and reused by every provider. |
| 6 | Storage analyzer | ✅ | Map, largest files and file types verified on a 926k-file scan; duplicate search seen running. | Real scan, ECharts treemap/sunburst, largest files, categories, duplicates (size → hash), locate in explorer. |
| 7 | Archives | 🟡 browse, extract and Compress to ZIP done | ZIP, RAR, 7z, TAR (+gz/bz2/xz/zst) and single compressed files: read-only browsing and verified extraction. Creating archives, encrypted and multi-part archives outstanding. |
| 8 | Automation & search | 🟡 | Name search across folders on every provider done and verified. Content search, saved searches and automation outstanding. |
| 9 | Polish & delivery | 🟡 | NSIS installer builds. Code signing, README screenshots, demo run-through outstanding. |

## Current milestone — Phase 3 local file operations (with the transfer engine core)
1. Rust transfer engine: job queue, bounded concurrency, progress events, cancel, conflict policy
   (skip / replace / keep both / ask), temp-file writes, size verification,
   move = same-volume rename, else copy → verify → delete source.
2. Rust ops: create folder, rename, delete to Recycle Bin, permanent delete (confirmed).
3. Capability contract update: create_directory, metadata_retrieval, resumable_transfers; local ops become native.
4. UI: context menu, keyboard shortcuts (F2, Del, Shift+Del, Ctrl+Shift+N, Ctrl+C/X/V, F5/F6 to other pane),
   confirm dialogs, conflict dialog, transfer queue panel, drag & drop between panes.
5. Bookmarks sidebar replacing Quick access (SQLite, removable defaults, any provider).

Status: 1–5 implemented; all verified on screen except drag-and-drop. F6 "to other pane" is
not implemented (the context menu covers it).

## Next
- Phase 4 remainder: verify password prompt and Credential Manager by hand; test against a real
  OpenSSH server / NAS; SSH agent; SMB against a NAS or second PC.
- Real-mouse check of drag-and-drop (local and across providers).
- Phase 1 remainder: layouts and transfer history in SQLite.
- Phase 3 remainder: previews (image/text/markdown/JSON/PDF), list & grid views, checksums.
- Phase 7 remainder: encrypted archives (password prompt, never stored in plain text); multi-part RAR.
- Real-mouse check of tab drag-out / drag-back between windows.
- Phase 9: install the setup on a clean PC; code signing; README screenshots.
- Phase 3: Office previews. Phase 8: content search, saved searches.
