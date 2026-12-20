# NEXUS — Project State

_Last updated: 2026-12-20 · Phase 3 (local file operations + transfer engine core) in progress — see FEATURE_STATUS.md_

## Summary

NEXUS is a Windows-first universal file management workstation (Tauri 2 + React + Rust).
Source of truth: the *NEXUS — Master Development Prompt* (phases 1–9, MVP priority order) plus the
*Master Prompt Addendum*. Phase mapping lives in DEVELOPMENT_ROADMAP.md.

- **Committed (5bce667):** Phase 1–2 foundation — shell, provider contract, local provider, dual-pane browser.
- **Uncommitted, working and verified in the app:** local file operations (new folder, rename,
  Recycle Bin / permanent delete), the transfer engine (copy/move with conflicts, verification,
  pause/resume/cancel/retry), Transfers panel, context menus and shortcuts, SQLite persistence for
  bookmarks/settings, the Bookmarks sidebar (replaces Quick access), Inter typography, error boundaries.

## Environment

| Tool | Version | Notes |
|---|---|---|
| Node.js | 20.15.1 | Vite 8 / Vitest 5 / jsdom 27+ need Node ≥ 20.19, so Vite 6, Vitest 4, jsdom 26 are pinned. |
| npm | 10.7.0 installed | 10.7 crashes during install (`edgesOut` resolver bug). Use `npx npm@10.9.4 install`. |
| Rust | 1.100.1 stable MSVC | `~/.cargo/bin` is not on the Git Bash PATH by default. |
| MSVC / WebView2 | VS Community 2022 / 159.x | |
| Project drive | E: exFAT ("T9", 1 TB, reported as a fixed drive) | Global `safe.directory` entry added for E:/DevProjects/NEXUS. No symlinks on exFAT. |

## Architecture

See ARCHITECTURE.md. Additions this phase:

- `src-tauri/src/ops.rs` — create folder, rename (no overwrite; case-only renames allowed), delete
  (Recycle Bin via `SHFileOperationW` with `FOF_ALLOWUNDO`, or permanent). Drive roots are refused.
  A non-permanent delete on a volume without a Recycle Bin is **refused**, never silently made permanent.
- `src-tauri/src/transfer/` — `TransferManager`: queued jobs (2 concurrent), plan → copy to
  `<name>.nexus-partial` → size check → atomic rename. Conflicts pause the job and ask (skip / replace /
  keep both / cancel, optionally for all remaining). Same-volume move = rename; cross-volume move =
  copy → verify → delete source per file. Links are skipped with a warning. Progress via `transfer://update`.
- `src-tauri/src/db.rs` — SQLite (`app_data_dir/nexus.db`, WAL, `user_version` migrations): `settings`,
  `bookmarks`. Defaults are seeded once, so removed defaults stay removed; "Restore defaults" re-adds them.
- Frontend: `stores/ui.ts` (toasts, promise-based confirm/prompt dialogs, clipboard), `stores/transfers.ts`
  (event sync), `features/browser/{actions,menu,dnd,BrowserMenu}`, `features/transfers/*`,
  `features/sidebar/Bookmarks.tsx`, `components/{DialogHost,Toasts,ErrorBoundary}.tsx`.

## Tests (2026-12-20)

- Rust `cargo test`: **33 passed**, 1 ignored (`recycles_to_recycle_bin`, which touches the real
  Recycle Bin; run manually once and passed).
- Frontend `vitest`: **16 passed**. `tsc --noEmit` clean. `vite build` succeeds.
- Clippy: 55 warnings, all `result_large_err` (`NexusError` is large). No correctness warnings.
- On-screen verification in the running app, in a throwaway folder `E:\nexus-sandbox`: see TESTING.md.

## Bugs found and fixed during on-screen testing

1. **App crash when starting a transfer** — `tokio::spawn` panicked because Tauri runs synchronous
   commands on the main thread outside a Tokio runtime. Fixed by using `tauri::async_runtime`;
   regression test `start_works_outside_a_tokio_runtime`.
2. **Window went blank after a transfer** — a Zustand selector returned a new sorted array on each read,
   causing an infinite render loop. Fixed (stable selector + `useMemo`). Added error boundaries so a
   render bug shows an error instead of blanking the window.
3. **Keyboard focus lost after any dialog** — dialogs are unmounted rather than closed, so Radix never
   restored focus. DialogFrame now returns focus explicitly.

## Known issues / risks

- **Drag-and-drop between panes and onto Bookmarks is not verified on screen.** Synthetic mouse input
  could not start WebView2's native drag loop; the code path is the same `startTransfer` used by the
  verified menu/keyboard paths, but needs a real-mouse check.
- Not yet verified on screen: bookmark reordering by drag, bookmark rename, middle/Ctrl-click to new tab,
  cross-drive move (unit-tested only), pause/resume on a large transfer, opening files with the default app.
- Transfer history is in memory only (lost on restart). Resumable transfers are not implemented.
- Directory listings return all entries in one response; streaming is planned for huge folders.
- Workspace layout is still in localStorage (SQLite store exists; migrating layouts is planned).
- Hot reload during development can leave Dockview in a stale state after a crash; reload the window.
