# NEXUS — Provider Support

| Provider | Status | Auth | Notes |
|---|---|---|---|
| Local drives (NTFS, exFAT, FAT32, ReFS) | ✅ Browsing, file operations, copy/move | n/a | Capabilities vary per filesystem (exFAT/FAT: no links or permissions; FAT32: 4 GB file limit). Recycle Bin only on fixed drives; elsewhere delete is permanent and says so. Copy/move go through the verified transfer engine. |
| Mapped network drives / UNC paths | 🟡 | Windows session | Browsable through the local provider when Windows already has access. Not tested against a real share yet. Authenticated SMB connections are planned (Phase 4). |
| SFTP | ⬜ Planned (Phase 4) | Password, private key + passphrase | Host-key verification mandatory. |
| ZIP | ⬜ Planned (Phase 7) | n/a | Extraction will go through `safe_join`. |
| FTP / FTPS / WebDAV | ⬜ Planned | | Plain FTP will carry an unencrypted warning. |
| Google Drive, OneDrive, SharePoint, Dropbox, Box, MEGA, pCloud | ⬜ Planned | OAuth | |
| S3, R2, B2, Wasabi, Azure Blob | ⬜ Planned | Keys / OAuth | Modelled as buckets + keys, not folders. |
| WSL, Docker, VM shares, disk images, Git, NFS, K8s | ⬜ Long-term | | |

Nothing listed as planned shows fake listings or fake connection success in the app.
