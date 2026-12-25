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
`StorageProvider` (async): `info()`, `capabilities(path)`, `list_dir(path)`, `stat(path)`,
`create_dir`, `rename`, `delete` (the last three default to Unsupported). The registry is dynamic:
an open SFTP connection registers as provider `sftp:<connectionId>` and is removed on disconnect;
asking for a closed one returns `not_connected`. Transfers use a separate blocking `Vfs` trait
(`transfer/vfs.rs`) implemented by `LocalFs` and `SftpFs`, so local↔SFTP and SFTP↔SFTP share the
same rules (temp file, verify, rename; move deletes the source only after verification; rename-based
moves only within one provider). Capabilities are evaluated **per location at runtime**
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
- Secrets go to Windows Credential Manager (`vault.rs`, target `NEXUS:sftp:<id>`) only when the user
  ticks "remember"; never SQLite, logs or error details. Saved profiles hold no secrets.
- SSH host keys (`sftp/session.rs`): checked against NEXUS's `known_hosts` table, then the user's
  `~/.ssh/known_hosts` (read-only). Unknown → structured outcome with the SHA256 fingerprint; the key
  is held server-side and stored only if `host_key_trust` sends back the same fingerprint. Changed →
  refused. Host certificates are refused (not yet verifiable).

## Data flow (listing)
Pane state (Zustand) → `useListing` (TanStack Query) → `api.listDirectory` → `list_directory`
command → registry → provider → `spawn_blocking` + timeout → typed `Listing` → virtualized list.

## Data flow (transfer)
Menu/shortcut/drop → `actions.startTransfer` → `transfer_start` → `TransferManager` job (queued,
2 concurrent, `spawn_blocking`) → per file: copy to `*.nexus-partial` → size check → atomic rename →
(move) delete source → `transfer://update` events → `stores/transfers` → Transfers panel, conflict
dialog, toasts, listing refresh. A conflict pauses the job until the user decides; nothing is
overwritten without that decision.

The queue is an ordered list with two places (`start_waiting`). A paused transfer that hasn't started keeps its place
without holding up the others; one that is cancelled before its turn leaves at once. The speed limit is one shared
clock (`throttle`) for all copies and moves, read-back included; compressing isn't limited. A transfer remembers the
items it couldn't do (`Failed`), and Retry runs only those when they are all that is missing; otherwise it starts over.

Safety rules every provider follows: `Vfs::rename` without `replace` must fail when the target exists;
`sync_file` runs before a source is deleted or a file is replaced; a move that copies is read back and compared
(SHA-256) unless the user turned that off; a source whose size or date changed while it was read fails the item.

## Remote editing (`edit.rs`)
Working copies and their state files live in the app's local data folder (`edit\`), not in `%TEMP%`, so cleanup
tools can't remove unsent edits. The working copy's stamp is taken before an upload starts: a save made during
the upload counts as new and is uploaded next.

## Undo (`undo.rs`, `recycle_bin.rs`)
Two in-memory lists (undo, redo) for all windows; the backend records what the user did, and `undo://changed` tells
the interface what Ctrl+Z and Ctrl+Y would do. Carrying out an `Action` gives its opposite, which goes on the other list;
a new action by the user (`epoch`) clears redo. A transfer records what it really did (`Record`) and is undone or redone
by another transfer (`Replay`) with a fixed destination per item, so conflicts are asked about and copies verified.
Undoing a copy deletes a file only while its size and date are what was written and the original still has its own. Recycle Bin items
are found by original path and deletion time in `$Recycle.Bin` and renamed back. Folder rules start transfers with
`start` and are not recorded; user actions use `start_by_user`.

## Renaming many items (`rename.rs`, `features/rename/plan.ts`)
The page works out the new names for the preview (`planRename`, no file access); the backend checks them all again
against the folder before the first rename. An item waits until its new name is free, and a circle is opened with a
temporary name (`~nexus-rename-1`). Each rename is the provider's own `rename`, which never replaces anything.

## Command palette (`features/palette`)
Panes offer their commands through `offerCommands`, built from the same `buildMenu` as the context menus, so a new menu
entry appears in the palette by itself. The list is made once, when the palette opens.

## Drag and drop with other programs (`drag.rs`, `features/browser/dnd.ts`)
Out: the page cancels its own drag and asks the backend to run Windows' (`SHDoDragDrop` with the shell's data object).
It comes back to the page as plain "Files", so the page remembers what it is dragging and treats such a drop as its own.
Server and archive items keep the page's own drag: they have no path another program could open.
In: the page posts the dropped `File`s to its host with an id (`postMessageWithAdditionalObjects`), the host reads their
paths (`ICoreWebView2File`), and the page asks for them by that id (`dropped_files`). Always a copy: a source that is told
"moved" may delete its files before NEXUS has checked the copy.

## One process, shared clipboard
`instance.rs`: a named event per Windows sign-in; a second start signals the first window and exits.
`clipboard.rs`: copied files are also put on the Windows clipboard (`CF_HDROP` plus the preferred drop effect).
Paste uses whichever was copied last, judged by the clipboard's sequence number. Server paths are never shared.

## Data flow (folder rules)
Automation dialog → `automation_save` (validated, stored as JSON in `automation_rules`, schema v5).
A background loop in `lib.rs` wakes every 30 s and calls `automation::run_due`: for each enabled rule
whose interval has passed, `plan` lists the top-level files of the source folder (skipping links,
recent files, partial downloads and lock files) and `run` hands them to `TransferManager::start` as
one ordinary job, so rules get the same conflict policy, verification and move safety as manual
transfers. A rule is not run again while its previous job is unfinished. Results are written back to
the rule and announced with `automation://ran`.

## Data flow (connect)
Sidebar/Connect button → `connections/connect.ts` → `connection_connect` → `SftpManager` →
`session::open` (TCP → handshake → host key → auth → SFTP subsystem). Outcomes `connected`,
`host_key_unknown`, `host_key_changed`, `needs_secret` are answered by dialogs (`ConnectionDialogs`)
and the call repeats. `connection_test` runs the same path with a step trail and keeps nothing.

SMB profiles take the same commands. `SftpManager` hands them to `smb.rs`: a TCP check on port
445, then `WNetAddConnection2W` (temporary, no drive letter; current Windows sign-in or a supplied
account), then opening the share. The live connection registers `smb:<id>`, an `SmbProvider` that
wraps the local provider but refuses any path outside `\\server\share`; transfers use `LocalFs`
for it. Disconnect cancels the Windows connection only when NEXUS created it.

WebDAV profiles go to `webdav/`: `http.rs` wraps WinHTTP (redirects, cookies and automatic Windows
sign-in are off), `mod.rs` holds `DavProvider` and `DavFs`. The profile's `host` is the whole address and
its folder is `/` in NEXUS. `open` first asks without a password, then signs in. Answers are never trusted
for paths: entries that aren't direct children of the listed folder are dropped and counted. Uploads need
their size first, hence `Vfs::create_sized`; they can't be continued, hence `Vfs::can_append`.

WebDAV and FTP share one connect path through the `Server` trait (`server.rs`): one user name, one password.
`ftp/control.rs` is one control connection and its data connections, `ftp/listing.rs` reads MLSD and both LIST
styles, `ftp/mod.rs` keeps a small pool of sessions, because an FTP session can do only one thing at a time.
All sessions share one `SchannelCred`, so Windows resumes the TLS session for file connections, which many
servers demand. The address in a PASV answer is ignored; the control connection's address is used.

S3 (`s3/`) uses the same trait and the HTTP client in `web.rs`, shared with WebDAV. `s3/api.rs` signs requests and
reads answers. Renaming an object means copying it, so uploads never use a temporary object: `Vfs::create_for` gets
both names, the upload is held open (or in memory when small), and `rename` finishes it under its real name.
`Vfs::holds_uploads` tells the engine to check the result after that instead of before, and `Vfs::identity` stops a
file from being copied onto itself through two connections.

Cloud drives sign in through `oauth.rs`: the provider's page opens in the user's browser, a listener on localhost
takes the one-time code (only with the right `state`), and PKCE ties it to this process. Only the refresh token is
kept, in Credential Manager (`vault.rs` splits long ones); `Server::keep_secret` saves it again whenever the provider
replaces it.

`cloud.rs` holds what cloud drives share: the `Drive` trait has only the single steps (list, move, delete, send a
part), and browsing, replacing, uploads and their checks are written once on top of it. Uploads wait with their last
part unsent until `rename`, like S3. `onedrive/` uses Microsoft Graph; its download and upload addresses are on other
servers and never get the token. `dropbox/` uses the Dropbox API; a replacement names the version it replaces.
`google_drive/` looks paths up name by name, because Google knows only ids: folder ids are remembered for 15 seconds,
items that share a name are shown as `name [end of id].ext`, and the plain name is then refused as unclear. Google
never refuses a taken name, so that is checked before a file is completed, and folders are made one at a time. The app
IDs come from `NEXUS_ONEDRIVE_CLIENT_ID`, `NEXUS_DROPBOX_CLIENT_ID` and
`NEXUS_GOOGLE_DRIVE_CLIENT_ID` (with `NEXUS_GOOGLE_DRIVE_CLIENT_SECRET`) at build time (`cloud::SERVICES`); a service
without one isn't offered.

## Archives
Only ZIP archives can be changed (`archive/rewrite.rs`). A `Changes` value lists deletes, moves, new
folders and new files; all of it becomes one new archive next to the old one, which is read back and
compared before it replaces it. Records are copied as bytes, so nothing NEXUS doesn't know is lost.
`OpenArchive` then swaps its index and keeps its id. Copies into an archive are one job
(`transfer/into_archive.rs`), not a write per file.

`archive.rs` opens an archive file into an in-memory index (names validated once, unsafe ones dropped
and reported) and registers a provider `archive:<n>` plus a `Vfs` for the transfer engine.
ZIP entries are read in place (seek + inflate, size and CRC-32 checked). Other formats are decoded
from the start once into `%TEMP%\NEXUS-archives\<pid>\archive-<n>` (free space checked first, every
file size-checked) and read from there; the folder is deleted when the index is dropped, and folders of
NEXUS processes that are no longer running are removed at start-up.

## Windows
The main window (`label: main`) is the control panel; `tab-<n>` windows each hold one tab. A tab moves
between windows as a small JSON payload (component, provider, path, analyzer scan id) through the
`open_tab_window`, `send_to_main` and `request_dock` commands; the backend state it refers to (a scan,
an open archive, a connection) is shared, so nothing is redone. All windows use `decorations: false`
with NEXUS's own window controls.

## Frontend state
- `stores/workspace` (persisted): panes, history, sort, selection, theme, density.
- `stores/transfers`: job snapshots mirrored from backend events.
- `stores/ui`: toasts, promise-based dialogs, file clipboard.
- `features/connections/store`: stacked connection dialogs (editor, host key, password).
- Server data (listings, volumes, bookmarks, capabilities) is TanStack Query.
- Error boundaries around the workspace and dialogs contain render failures.

## Browser demo (`src/demo/`)

`demo.html` + `vite.demo.config.ts` build a static site that runs the unmodified interface against
`src/demo/backend.ts`, which answers the same commands as the Rust backend (through Tauri's `mockIPC`)
from in-memory sample files. The desktop build never includes it. Rules: a permanent bar says the data is
simulated; real hosts are never contacted or shown as connected; typed passwords are discarded; what needs
a PC (editors, Explorer, tab windows) is refused with a reason. A new command in `src/lib/ipc.ts` needs an
answer there too: `backend.test.ts` fails otherwise.
