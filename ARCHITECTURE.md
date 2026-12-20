# NEXUS — Architecture

## Layers
| Layer | Responsibility | Location |
|---|---|---|
| Desktop (Tauri 2) | Lifecycle, window, IPC, packaging | `src-tauri/src/lib.rs`, `tauri.conf.json` |
| Frontend (React) | Workspace, panels, browsers, dialogs, state | `src/` |
| Command layer | Thin, validated entry points; no provider logic | `src-tauri/src/commands.rs` |
| Providers | One adapter per storage system behind `StorageProvider` | `src-tauri/src/providers/` |
| File operations | Create, rename, delete (Recycle Bin / permanent) | `src-tauri/src/ops.rs` |
| Engines | Transfer engine (queue, conflicts, verify, events); scanning later | `src-tauri/src/transfer/` |
| Persistence | SQLite (`nexus.db`): settings, bookmarks; layouts/history next. OS vault for secrets (Phase 4) | `src-tauri/src/db.rs` |

## Frontend/backend boundary
- The frontend calls only typed wrappers in `src/lib/ipc.ts`; types mirror Rust in `src/types/nexus.ts`.
- Locations are addressed as `(providerId, path)`. The frontend never touches the filesystem.
- Long-running work (transfers, scans) runs in Rust and reports progress through Tauri events.
- Generic Tauri fs/shell plugins are not enabled; the window only has `core:default`.

## Provider contract
`StorageProvider` (async): `info()`, `capabilities(path)`, `list_dir(path)`, `stat(path)`; file
operations are added as the contract grows. Capabilities are evaluated **per location at runtime**
and every capability must be declared as `native`, `managed` (NEXUS emulates it), `planned`, or
`unsupported` with a reason. The UI hides or explains actions based on this.

## Errors
`NexusError { kind, message, detail?, operation?, provider?, hint? }`: `message` is plain language,
`detail` is technical and never contains secrets, `hint` is a suggested next step.

## Security architecture
- Path inputs normalized and validated in Rust (`path_safety.rs`); `safe_join` guards archive/remote paths.
- Links are never followed during recursive operations.
- Destructive operations require confirmation in the UI; moves across volumes delete the source only
  after the copy is verified.
- Secrets (Phase 4) go to Windows Credential Manager, never SQLite or logs.

## Data flow (listing)
Pane state (Zustand) → `useListing` (TanStack Query) → `api.listDirectory` → `list_directory`
command → registry → provider → `spawn_blocking` + timeout → typed `Listing` → virtualized list.

## Data flow (transfer)
Menu/shortcut/drop → `actions.startTransfer` → `transfer_start` → `TransferManager` job (queued,
2 concurrent, `spawn_blocking`) → per file: copy to `*.nexus-partial` → size check → atomic rename →
(move) delete source → `transfer://update` events → `stores/transfers` → Transfers panel, conflict
dialog, toasts, listing refresh. A conflict pauses the job until the user decides; nothing is
overwritten without that decision.

## Frontend state
- `stores/workspace` (persisted): panes, history, sort, selection, theme, density.
- `stores/transfers`: job snapshots mirrored from backend events.
- `stores/ui`: toasts, promise-based dialogs, file clipboard.
- Server data (listings, volumes, bookmarks, capabilities) is TanStack Query.
- Error boundaries around the workspace and dialogs contain render failures.
