# NEXUS — Testing

## Commands
```powershell
npx vitest run                          # frontend unit tests
npx tsc --noEmit -p .                   # typecheck
cd src-tauri; cargo test                # Rust unit + real-filesystem tests
npm run tauri dev                       # run the app
```
Install deps with `npx npm@10.9.4 install` (npm 10.7 crashes on this lockfile).
Rust: ensure `%USERPROFILE%\.cargo\bin` is on PATH.

## What is covered
- Rust: capability declarations complete; path-name validation and traversal blocking; local listing
  against real temp directories (files, folders, sizes, extensions, not-found, file-not-folder);
  FAT/exFAT and read-only capability rules; live system-drive volume query.
- Frontend: breadcrumbs (drive + UNC), parent paths, byte formatting, folder-first natural sort,
  hidden/name filtering, file categories, error normalization, pane history, selection model.

## Rules
Mocks are allowed in unit tests only. A provider is never marked working in FEATURE_STATUS.md
without a real integration test or on-screen verification.
