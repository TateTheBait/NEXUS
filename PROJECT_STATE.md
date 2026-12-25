# NEXUS — Project State

_Last updated: 2026-12-24 · Version 0.5.0. Phases 1–8 built. The plan from here is in DEVELOPMENT_ROADMAP.md; what works is in FEATURE_STATUS.md._

## Summary

Public repository: https://github.com/TateTheBait/NEXUS (default branch `master`).

NEXUS is a Windows-first universal file management workstation (Tauri 2 + React + Rust).
Source of truth: the *NEXUS — Master Development Prompt* (phases 1–9, MVP priority order) plus the
*Master Prompt Addendum*. Phase mapping lives in DEVELOPMENT_ROADMAP.md.

- **Committed (5bce667):** Phase 1–2 foundation — shell, provider contract, local provider, dual-pane browser.
- **Committed (ebd8dd1):** Phase 3 — local file operations, transfer engine, Transfers panel, Bookmarks.
- **Committed since:** Phase 4 (SFTP with host-key checks, password / key / SSH-agent sign-in,
  Credential Manager, SMB shares), Phase 6 (storage analyzer), Phase 7 (archives incl. ZipCrypto/RAR
  passwords, Compress to ZIP), Phase 8 (name and content search, saved searches, folder rules),
  previews (text, images, Office, PDF/video/audio), editing remote files in desktop editors, checksums,
  Settings, resumable transfers, tab windows, rotating tips. `git log` has the details.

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

## Phase 4 additions

- `src-tauri/src/sftp/` — `SftpManager` (profiles, pending host keys, live sessions → registry),
  `session.rs` (russh 0.66 client, host-key decision, auth incl. keyboard-interactive password,
  step diagnostics, friendly errors), `provider.rs` (`SftpProvider` + blocking `SftpFs` for transfers,
  POSIX path rules), `test_server.rs` (real localhost SSH/SFTP server, tests + `dev_sftp_server` example only).
- `src-tauri/src/vault.rs` — Windows Credential Manager (`CredWriteW/ReadW/DeleteW`).
- `db.rs` schema v2: `connections`, `known_hosts`.
- `transfer/` now runs on the `Vfs` trait with a provider resolver; `transfer_start` takes a destination provider.
- Frontend: `features/connections/*`, POSIX-aware `lib/paths.ts`, cross-provider paste / drop / "to other pane".

## Phase 4 — SMB

- `src-tauri/src/smb.rs` — profile rules (host + share[\\sub]), sign-in via `WNetAddConnection2W`,
  Windows error → friendly message mapping, `SmbProvider` scoped to the share; live tests in `smb::live`.
- `AuthMethod::Windows` (current Windows sign-in, no stored secret). Credential Manager target `NEXUS:smb:<id>`.
- `SftpManager` now manages both protocols (name kept to avoid churn).
- Frontend: SFTP/SMB switch in the connection dialog, `\\server\share` Quick connect, SMB help panel,
  HardDrive icon, "Open in Windows Explorer" enabled for shares.
- Tests: `cargo test --lib` 43 passed, 5 ignored (3 are live SMB tests, all passing when run with
  `--ignored` on this PC); vitest 25 passed.

## Workspace windows, title bar, archives (2026-12-20)

- Title bar integrated into the app (`decorations: false`); window controls in `src/components/WindowControls.tsx`.
- Tab windows: `src-tauri/src/windows.rs` (`open_tab_window`, `send_to_main`, `request_dock`) and
  `src/features/workspace/TabWindow.tsx`. A tab window holds one tab and its own workspace store in
  sessionStorage; the main window stays the control panel.
- Archives: `src-tauri/src/archive.rs` — one provider `archive:<n>` per opened archive and a
  `Vfs` so the transfer engine extracts with its usual temp-file → verify → rename rules.
  Libraries: `zip`, `unrar` (RARLAB's UnRAR source, extract-only license), `sevenz-rust2`, `tar`,
  `flate2`, `bzip2`, `lzma-rust2`, `zstd`.
- Fixed: typing a drive path (`C:\…`) into a pane showing a share/server/archive now switches it to this PC
  (before, it stayed on the share and showed "Not connected").
- Fixed: the analyzer didn't start by itself when opened (React StrictMode closed the first scan);
  scans are now kept in the tab's parameters and freed only when the tab closes.
- Tests: `cargo test --lib` **63 passed**, 5 ignored; vitest 25 passed; `tsc` clean; `vite build` OK.

## Compress to ZIP, analyzer and history fixes (2026-12-20)

- New transfer kind `compress` (`src-tauri/src/transfer/compress.rs`); destinations on this PC or SMB only
  (the ZIP writer needs a seekable file).
- Fixed: a tab's Back/Forward history now remembers the source (this PC, share, server, archive) of
  each entry; before, going Back after switching sources paired a path with the wrong source (seen as a
  restored pane showing "Not connected").
- Fixed: analyzer queries (map, largest files, types, duplicates) ran on the main thread and froze the
  window for seconds on a 926k-file scan in the dev build; they now run on a worker thread.

## 2026-12-21

- Folder rules (`automation.rs`, schema v5, 30 s scheduler in `lib.rs`), dialog from the title bar.
- Resumable transfers: partial files named `<name>.<size>-<mtime>.nexus-partial`, last 256 KB compared
  before continuing; `Vfs::open_read_at` / `Vfs::append` (local seek, SFTP offsets, skip fallback).
- SFTP sign-in through the SSH agent (`sftp/agent.rs`): Windows OpenSSH agent pipe, Pageant fallback.
- F6 / Shift+F6 to the other pane; dialogs gain a close button; rotating tips bar in the sidebar.

## 0.2 audit (2026-12-24)

- Engine: `Vfs::rename` without `replace` fails on an existing target (`MoveFileExW` without flags); planned
  whole-folder renames are planned again when the target appeared; `VerifyMode`; `sync_file` before a source or
  a replaced file is given up; `keep_attributes`; `origin_mark`.
- `edit.rs`: working copies moved from `%TEMP%` to `%LOCALAPPDATA%\<app>\edit`; state files written atomically.
- `instance.rs` (one process per sign-in), `clipboard.rs` (`CF_HDROP`), release profile `panic = "unwind"`.
- Undo added after 0.2.0 was built: `undo.rs`, `recycle_bin.rs`, `src/stores/undo.ts`.
- Drag and drop with other programs: `drag.rs` (uses the `windows` and `webview2-com` versions Tauri already brings).

## 0.4 (started 2026-12-24)

- WebDAV: `src-tauri/src/webdav/`, `Vfs::create_sized` / `can_append`, protocol `webdav` in the connection
  window, guided steps, help and demo. No new libraries: WinHTTP through `windows-sys`. After the 0.3.0 installer.
- FTPS and FTP: `src-tauri/src/ftp/`, `src-tauri/src/server.rs`. One new library, `schannel` 0.1.31 (pinned; source
  read before use; no dependencies). `native-tls` was downloaded too but dropped: it hides the credentials that
  session reuse needs. The tests keep one key container, `nexus-ftp-test-key`, in the Windows user profile.
- S3-compatible storage: `src-tauri/src/s3/`; the HTTP client moved from `webdav/http.rs` to `web.rs`. No new library.
- Tests: Rust **205 passed**, 8 ignored; vitest **91 passed**; `tsc` clean.

## 0.5 (2026-12-24; the 0.5.0 installer has everything below)

- `src-tauri/src/oauth.rs` (browser sign-in) and `src-tauri/src/onedrive/`. Off until `NEXUS_ONEDRIVE_CLIENT_ID` is set
  at build time; the owner has to register the app (steps in `DEVELOPMENT_ROADMAP.md`). No new download: `rand`,
  used by the tests before, is now part of the app.
- `src-tauri/src/cloud.rs` (shared by all cloud drives) and `src-tauri/src/dropbox/`, off until
  `NEXUS_DROPBOX_CLIENT_ID` is set.
- `src-tauri/src/google_drive/`, off until `NEXUS_GOOGLE_DRIVE_CLIENT_ID` is set. All of 0.5 now waits for the owner's
  registrations; after them, try each with a real account.
- Tests: Rust **233 passed**, 11 ignored; vitest **94 passed**; `tsc` clean.

## 1.0 (started 2026-12-24)

- Accessibility pass: colours held to WCAG AA by a test, `Choices` for tabs and radio groups, `TabHeader` around
  Dockview's own tab, `stepTab` / `closeTab` in `dock.ts`, `aria-activedescendant` and the Menu key in `FileList`,
  `forced-colors` and `prefers-reduced-motion` rules. Not yet tried in the desktop app.
- Google documents are copied out of Google Drive as Office files (`Vfs::exported`).
- `src-tauri/src/update.rs`: looks for a newer release; never downloads or installs one.
- `.github/workflows/windows.yml`: tests on a clean Windows machine, against real servers, and the installer from
  install to uninstall. `.github/workflows/release.yml`: started by hand, makes a draft release.
- ZIP archives can be changed: `archive/rewrite.rs`, `archive::OpenArchive`, `transfer/into_archive.rs`. Not yet used in
  the desktop app.
- Tests (2026-12-24): Rust **244 passed**, 15 ignored; vitest **124 passed**; `tsc` clean; Clippy no new remarks.
- License, code signing and updates each wait for the owner's decision.

## Tests (2026-12-21, end of Phase 8 + Phase 4 follow-ups)

- Rust `cargo test --offline --lib`: **124 passed**, 5 ignored (same five as below). New since: folder
  comparison, monitoring, scheduled sync, SFTP permissions/free space/analysis, Windows attributes and
  access lists, 7z/TAR compression read back, SFTP two-factor questions, SSH host certificates.
- Frontend `vitest`: **65 passed** (10 for the browser demo). `tsc --noEmit` clean. Clippy: no errors; MSRV set to 1.95.

## Tests (2026-12-21, earlier)

- Rust `cargo test --offline --lib`: **106 passed**, 5 ignored (Recycle Bin, Credential Manager, three
  SMB tests that need this PC's SMB server or the network).
- Frontend `vitest`: **44 passed**. `tsc --noEmit` clean.

## Tests (2026-12-20, Phase 4)

- Rust `cargo test --lib`: **42 passed**, 2 ignored (Recycle Bin; Credential Manager — the sandbox used
  for development has no vault, `cmdkey` fails there with error 8). Includes 7 SFTP integration tests
  against a real localhost server.
- Frontend `vitest`: **22 passed**. `tsc` clean, `vite build` OK. Clippy: only `result_large_err`.
- On-screen SFTP verification: see TESTING.md.

## Tests (2026-12-20, Phase 3)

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

- Phase 4: the password prompt and "remember in Credential Manager" were not exercised on screen;
  SFTP has only been tested against NEXUS's own russh-based test server, not OpenSSH or a NAS yet.
- SFTP: two-factor questions and host certificates are tested only against NEXUS's own test server.
  Links are listed but not followed. The SSH agent path is tested against a test agent, not yet the real Windows agent or Pageant.
- Not supported yet: multi-part RAR (no complete test set available). AES ZIP and encrypted 7z are
  unit-tested; their password prompt hasn't been tried on screen.

- **Drag-and-drop between panes and onto Bookmarks is not verified on screen.** Synthetic mouse input
  could not start WebView2's native drag loop; the code path is the same `startTransfer` used by the
  verified menu/keyboard paths, but needs a real-mouse check.
- Not yet verified on screen: bookmark reordering by drag, bookmark rename, middle/Ctrl-click to new tab,
  cross-drive move (unit-tested only), pause/resume on a large transfer, opening files with the default app.
- Transfer history is kept in SQLite (newest 500). Interrupted transfers resume on Retry (partial file kept, tail checked).
- Directory listings return all entries in one response. That is fast enough: a folder of 100,000 files is listed in 0.2 s
  and sorted in 0.4 s (measured 2026-12-24), so listing in pieces was dropped.
- Named layouts are in SQLite; the live layout of the current session is restored from localStorage.
- Hot reload during development can leave Dockview in a stale state after a crash; reload the window.
