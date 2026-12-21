# NEXUS — Feature Status

Legend: ✅ done (works in the app and tested) · 🟡 partial (code exists; not fully verified or incomplete) · ⬜ not started

_Last updated: 2026-12-20. "Verified" = seen working in the running app (`npm run tauri dev`)._

## Phases 1–2 — Shell and local browsing (committed in 5bce667)

| Feature | Status | Notes |
|---|---|---|
| Tauri 2 + React + TS + Vite scaffold, deps | ✅ | 0 npm audit vulnerabilities. |
| Typed error model (operation, provider, category, message, detail, hint) | ✅ | Errors surface as toasts and inline screens. |
| Provider capability contract (24 capabilities, native/managed/planned/unsupported) | ✅ | Per location, shown in Properties. |
| Local provider: list, stat; volume discovery; FAT/exFAT limitations | ✅ | C: NTFS, D:/E: exFAT. Mapped network drives untested (none present). |
| App shell, design tokens, dark/light, Inter typeface | ✅ | |
| Dual-pane Dockview workspace, tabs, presets, properties toggle | ✅ | |
| Virtualized list, sorting, responsive columns, selection model | ✅ | |
| Navigation: double-click into folders, typed address bar paths, breadcrumbs | ✅ | Verified on screen this session. |
| Filter (Ctrl+F), density setting, open file with default app | 🟡 | Implemented; not checked on screen. |

## Phase 3 — Local file operations and transfer engine (uncommitted)

| Feature | Status | Notes |
|---|---|---|
| New folder (Ctrl+Shift+N, context menu) with name validation | ✅ | Invalid names (e.g. `:`) blocked in the dialog and in Rust. |
| Rename (F2) — never overwrites | ✅ | |
| Delete to Recycle Bin (Del) | ✅ | Verified: file appears in Recycle Bin with original location. |
| Permanent delete (Shift+Del), confirmation with Cancel focused | ✅ | |
| Refuse non-permanent delete where no Recycle Bin exists | 🟡 | Unit-tested; no Recycle-Bin-less volume used on screen. |
| Copy/move via context menu (to other pane) and Ctrl+C/X/V | ✅ | Bytes verified identical; no partial files left. |
| Conflict dialog: skip / replace / keep both / cancel, apply to remaining | ✅ | "Keep both" verified (`notes (2).txt`). |
| Same-volume move (rename) | ✅ | |
| Cross-volume move: copy → verify → delete source | 🟡 | Unit-tested only. |
| Transfers panel: progress, speed/ETA, verified count, errors, pause/resume/cancel/retry, clear | 🟡 | Completed jobs verified; pause/resume on a large job not yet seen. |
| Transfers toolbar button with active count; completion toasts; listing refresh | ✅ | |
| Drag-and-drop between panes (Explorer rules; Ctrl = copy, Shift = move) | 🟡 | Not verified (automation couldn't drive native drag). |
| Context menus (rows and background), capability-gated with reasons | ✅ | |
| Resumable transfers, checksums, persistent transfer history | ⬜ | Planned. |

## Bookmarks (replaces Quick access)

| Feature | Status | Notes |
|---|---|---|
| Stored in SQLite; default folders seeded once | ✅ | |
| Remove a bookmark (including defaults); restore defaults | ✅ | Verified: removed Music, restore re-added only Music. |
| Add current folder (+ button, Ctrl+D, background context menu), add folder (row menu) | ✅ | Duplicate refused with a clear message. |
| Any provider (stored as provider + path; remote bookmarks get a network/server icon) | 🟡 | SFTP bookmarks supported (Ctrl+D on a server folder); not verified on screen. |
| Rename, move up/down (context menu); drag to reorder; drag folders onto Bookmarks | 🟡 | Implemented; not verified on screen. |
| Ctrl/middle-click opens in new tab | 🟡 | Not verified on screen. |

## Later phases (not started)

| Feature | Status |
|---|---|
| SQLite for layouts/workspaces/history (store exists; settings + bookmarks use it) | 🟡 |
| Storage analyzer (scan, treemap, largest files, file types, duplicates) | 🟡 Built and unit-tested (6 Rust tests incl. junction loop and true-duplicate checks); not yet verified on screen |
| ZIP browsing / safe extraction | ⬜ |
| Previews, grid view, search | ⬜ |
| Packaging (NSIS/MSI) | ⬜ |

## Connections and SFTP (Phase 4)

| Feature | Status | Notes |
|---|---|---|
| SMB connections (Windows sign-in or user/password) | ✅ | Verified on screen: `\\localhost\E$\nexus-sandbox` pasted into Quick connect fills SMB fields; Test connection shows Connect / Sign in / Open share; Save and connect opens the share; Up disabled at the share root; delete shown as permanent. Live tests (`cargo test -- --ignored smb::live`) cover browse, create/rename/delete, out-of-share refusal, a verified upload, wrong password, unreachable server. |
| SMB password prompt and Credential Manager | 🟡 | Same dialogs as SFTP; not verified on screen (automation can't type into password fields). |
| Saved connections in SQLite (no secrets) | ✅ | Integration-tested. |
| Sidebar "Remote & cloud": list, status dot, connect on click, context menu (connect/disconnect/edit/forget key/delete) | ✅ | Verified on screen (connect, disconnect). Edit/delete not clicked on screen. |
| Connection dialog: Quick connect parser, field tooltips, help panel | ✅ | Verified on screen; parser unit-tested. |
| Test connection with step diagnostics | ✅ | Verified on screen; integration-tested (incl. unreachable port, wrong password). |
| Host-key verification: confirm unknown, refuse changed, explicit forget | ✅ | Verified on screen and integration-tested. Fingerprint must match the one shown. |
| Password sign-in, password prompt, "wrong password" retry | 🟡 | Integration-tested. The prompt dialog was not exercised on screen (automation can't type into password fields). |
| Private key sign-in | ✅ | Verified on screen with an unencrypted ed25519 key. Encrypted keys: passphrase path implemented, not tested. |
| Windows Credential Manager storage ("remember") | 🟡 | Implemented; its test is `#[ignore]` because the development sandbox has no credential vault (`cmdkey` fails there too). Run `cargo test -- --ignored vault` in a normal terminal. Not verified on screen. |
| Browse server folders, hidden dot-files, links shown | ✅ | Verified on screen. |
| New folder, rename (never overwrites), permanent delete (Recycle-Bin delete refused) | ✅ | Integration-tested; delete menu wording verified on screen. |
| Upload / download / server-to-server copy and move through the transfer queue | ✅ | Upload (47.7 MB) and folder download verified on screen, bytes identical, no temp files left. Moves integration-tested. |
| Cut/paste and drag-and-drop across providers | 🟡 | Implemented; not verified on screen. |
| "Not connected" screen with Connect button | ✅ | Verified on screen. |
| SSH agent, two-factor, host certificates, resume, previews, permissions | ⬜ | |
