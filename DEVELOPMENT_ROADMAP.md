# NEXUS — Development Roadmap

Ordered by the addendum's MVP priority (§2.8, §14). Each milestone ends with: tests run,
the feature verified in the running app, and PROJECT_STATE.md / FEATURE_STATUS.md updated.

## M1 — Foundation (in progress)
Scaffold, capability contract, local provider, volume discovery, app shell with design tokens,
connection sidebar (drives + quick access), dual-pane Dockview workspace, virtualized file list
with sorting/filtering/selection/keyboard navigation, properties + capabilities panel,
layout restore (localStorage interim).
**Exit:** browse two local drives side by side in the real app; UNC paths typed into the path bar work.

## M2 — Persistence + transfer engine
SQLite (rusqlite) for preferences, bookmarks, workspace layouts, transfer history.
Rust transfer engine: bounded-concurrency queue, real byte progress via Tauri channels,
cancel/retry, conflict resolution (skip/replace/keep both/rename), temp-file + rename writes,
cross-provider move = copy → verify → delete source. New folder, rename, delete to Recycle Bin.
Drag and drop between panes. Transfer queue panel.

## M3 — Connections framework
Saved connection model, Windows Credential Manager storage (never plaintext), connection sidebar
states (connected/connecting/auth required/error…), Quick Connect + Guided Connect sharing one
form state, tooltip/help definitions stored separately from forms, Test Connection with
classified diagnostics.

## M4 — SFTP provider
russh/ssh2-based adapter, password + key auth, host-key verification (trust-on-first-use with
explicit confirmation), listing, upload/download through the M2 queue.

## M5 — Network shares
UNC/SMB share experience: add a share via guided flow, NAS-specific help (Synology, QNAP,
TrueNAS, Unraid, Windows), clear distinction between Windows-mounted shares and NAS management.

## M6 — ZIP archives
Browse as virtual directory, selective/full extraction through `safe_join`, archive creation.

## M7 — Storage analyzer
Background cancellable scan, ECharts treemap, largest files/folders, extension and category
breakdown, "locate in explorer", logical vs allocated size labelling.

## M8 — Demo hardening + packaging
Saved workspaces, onboarding/empty states, accessibility pass, NSIS/MSI installer, demo script run end-to-end.

## After MVP
FTP/FTPS, WebDAV, OneDrive, Google Drive, Dropbox, S3-compatible, 7Z/TAR, then the long tail.
