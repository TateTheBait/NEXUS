# Test fixtures

- `sample.rar` — solid RAR5 archive made with WinRAR.
- `zipcrypto.zip` — made with 7-Zip: `plain.txt` (not encrypted), `hello.txt` (ZipCrypto, stored) and `big.txt` (ZipCrypto, deflate, CRLF lines). Password `nexus pw`.
- `aes-mixed.zip` (AES-256: `hello.txt` stored, `big.txt` deflate), `aes128.zip`, `encrypted-files.7z` and `encrypted-list.7z` (file list encrypted too, `-mhe=on`) — made with 7-Zip, password `nexus pw`. `big.txt` is 20,000 LF-terminated lines.
- `crypted.rar` (password `unrar`) and `encrypted-list.rar` (encrypted file list, password `password`) — copied from the test data of the [unrar](https://crates.io/crates/unrar) crate (MIT / Apache-2.0); the latter is its `comment-hpw-password.rar`.

These are throwaway test passwords for test files, not secrets.
