# NEXUS — Provider Support

| Provider | Status | Auth | Notes |
|---|---|---|---|
| Local drives (NTFS, exFAT, FAT32, ReFS) | ✅ Browsing, file operations, copy/move | n/a | Capabilities vary per filesystem (exFAT/FAT: no links or permissions; FAT32: 4 GB file limit). Recycle Bin only on fixed drives; elsewhere delete is permanent and says so. Copy/move go through the verified transfer engine. |
| SMB shares (saved connections) | ✅ Browse, new folder, rename, permanent delete, copy/move via the transfer queue | Your Windows sign-in, or user name + password (Credential Manager optional) | NEXUS asks Windows to sign in (`WNetAddConnection2W`, temporary, no drive letter) and then reads `\\server\share` paths directly. Each connection is scoped to its share: paths outside it are refused and Up stops at the share root. Shares have no Recycle Bin: delete is permanent and says so. Disconnect removes only a Windows connection NEXUS itself created. Windows allows one account per server name. Tested against this PC's own SMB server (`\\localhost\E$`); not yet against a NAS or another PC. |
| Mapped network drives / typed UNC paths | 🟡 | Windows session | Browsable through the local provider when Windows already has access. |
| SFTP | ✅ Browse, new folder, rename, permanent delete, upload/download/copy/move via the transfer queue | Password (incl. keyboard-interactive password prompts), OpenSSH private key + optional passphrase, SSH agent (Windows OpenSSH agent or Pageant) | Host keys verified (NEXUS trusted list + read-only `~/.ssh/known_hosts`); unknown keys need confirmation, changed keys are refused. No Recycle Bin: delete is permanent and says so. Replacing a file is atomic only with `posix-rename@openssh.com`. Not yet: previews, permissions, links (listed, not followed/copied), free space, two-factor prompts, host certificates. Tested against a real russh-based SFTP server on localhost — not yet against OpenSSH or a NAS. |
| Archives: ZIP, RAR, 7z, TAR, TAR.GZ/BZ2/XZ/ZST, .gz/.bz2/.xz/.zst | ✅ Read-only browse + extract; ZIP (classic + AES), RAR and 7z passwords | 21 unit tests (real WinRAR RAR5 and 7-Zip encrypted fixtures); ZIP verified on screen | Unsafe names, links and device entries never exposed; every file size-checked; ZIP CRC-32 checked; non-ZIP formats unpack once to a temp folder after a free-space check. Multi-part archives unsupported; no archive creation yet. RAR uses RARLAB's UnRAR source (license allows extracting, not creating RAR). |
| FTP / FTPS / WebDAV | ⬜ Planned | | Plain FTP will carry an unencrypted warning. |
| Google Drive, OneDrive, SharePoint, Dropbox, Box, MEGA, pCloud | ⬜ Planned | OAuth | |
| S3, R2, B2, Wasabi, Azure Blob | ⬜ Planned | Keys / OAuth | Modelled as buckets + keys, not folders. |
| WSL, Docker, VM shares, disk images, Git, NFS, K8s | ⬜ Long-term | | |

Nothing listed as planned shows fake listings or fake connection success in the app.
