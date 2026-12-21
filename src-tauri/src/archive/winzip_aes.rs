//! WinZip AES encryption for ZIP entries (AE-1 and AE-2), the "AES-256" option
//! of 7-Zip, WinZip and most other ZIP tools. Specification:
//! <https://www.winzip.com/en/support/aes-encryption/>
//!
//! Entry data is: salt (8/12/16 bytes) · password check (2 bytes) · encrypted
//! data · authentication code (10 bytes). Keys come from PBKDF2-HMAC-SHA1 with
//! 1000 rounds; the data is AES in CTR mode with a little-endian counter
//! starting at 1, authenticated with HMAC-SHA1 over the encrypted bytes.
//! NEXUS only reads it, and the derived keys are wiped when the reader is dropped.

use super::wrong_password;
use aes::cipher::{BlockCipherEncrypt, KeyInit};
use hmac::{Hmac, Mac};
use sha1::Sha1;
use std::io::{self, Read};
use zeroize::{Zeroize, Zeroizing};

const ROUNDS: u32 = 1000;
pub const AUTH_LEN: u64 = 10;
const CHECK_LEN: usize = 2;

/// The AES extra field (0x9901) of a ZIP entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AesField {
    /// 1 (AE-1: the CRC-32 is stored) or 2 (AE-2: the CRC-32 is zero, the MAC alone checks the data).
    pub vendor_version: u16,
    /// 1, 2, 3 = AES-128, -192, -256.
    pub strength: u8,
    /// The compression method actually used under the encryption.
    pub method: u16,
}

impl AesField {
    pub fn parse(mut extra: &[u8]) -> Option<AesField> {
        while extra.len() >= 4 {
            let id = u16::from_le_bytes([extra[0], extra[1]]);
            let len = u16::from_le_bytes([extra[2], extra[3]]) as usize;
            let data = extra.get(4..4 + len)?;
            if id == 0x9901 {
                if data.len() < 7 {
                    return None;
                }
                return Some(AesField { vendor_version: u16::from_le_bytes([data[0], data[1]]), strength: data[4], method: u16::from_le_bytes([data[5], data[6]]) });
            }
            extra = &extra[4 + len..];
        }
        None
    }

    /// Key and salt length in bytes, if the strength is one the format defines.
    pub fn key_len(self) -> Option<usize> {
        match self.strength {
            1 => Some(16),
            2 => Some(24),
            3 => Some(32),
            _ => None,
        }
    }

    /// Bytes the encryption adds to the stored data (salt, password check, MAC).
    pub fn overhead(self) -> u64 {
        self.key_len().map(|k| (k / 2 + CHECK_LEN) as u64 + AUTH_LEN).unwrap_or(0)
    }
}

enum Cipher {
    A128(aes::Aes128),
    A192(aes::Aes192),
    A256(aes::Aes256),
}

impl Cipher {
    fn new(key: &[u8]) -> Option<Cipher> {
        Some(match key.len() {
            16 => Cipher::A128(aes::Aes128::new_from_slice(key).ok()?),
            24 => Cipher::A192(aes::Aes192::new_from_slice(key).ok()?),
            32 => Cipher::A256(aes::Aes256::new_from_slice(key).ok()?),
            _ => return None,
        })
    }
    fn encrypt(&self, block: &mut aes::Block) {
        match self {
            Cipher::A128(c) => c.encrypt_block(block),
            Cipher::A192(c) => c.encrypt_block(block),
            Cipher::A256(c) => c.encrypt_block(block),
        }
    }
}

pub struct AesReader<R> {
    inner: R,
    /// Encrypted bytes not read yet (the MAC follows them).
    remaining: u64,
    cipher: Cipher,
    mac: Option<Hmac<Sha1>>,
    counter: u128,
    keystream: [u8; 16],
    used: usize,
    name: String,
}

impl<R: Read> AesReader<R> {
    /// `inner` yields the entry's stored bytes (`stored_len` of them). Reads the salt,
    /// derives the keys and checks the 2-byte password check, which catches nearly
    /// every wrong password at once (the MAC at the end catches the rest).
    pub fn open(mut inner: R, stored_len: u64, field: AesField, password: &[u8], name: &str) -> io::Result<Self> {
        let damaged = || io::Error::new(io::ErrorKind::InvalidData, format!("\"{name}\" is damaged (its encryption header is incomplete)."));
        let klen = field.key_len().ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, format!("\"{name}\" uses an unknown AES key length.")))?;
        let remaining = stored_len.checked_sub(field.overhead()).ok_or_else(damaged)?;
        let mut salt = vec![0u8; klen / 2];
        let mut check = [0u8; CHECK_LEN];
        inner.read_exact(&mut salt).map_err(|_| damaged())?;
        inner.read_exact(&mut check).map_err(|_| damaged())?;
        let mut keys = Zeroizing::new(vec![0u8; 2 * klen + CHECK_LEN]);
        pbkdf2::pbkdf2_hmac::<Sha1>(password, &salt, ROUNDS, &mut keys);
        if keys[2 * klen..] != check {
            return Err(wrong_password());
        }
        let cipher = Cipher::new(&keys[..klen]).ok_or_else(damaged)?;
        let mac = <Hmac<Sha1> as KeyInit>::new_from_slice(&keys[klen..2 * klen]).map_err(|_| damaged())?;
        Ok(Self { inner, remaining, cipher, mac: Some(mac), counter: 0, keystream: [0; 16], used: 16, name: name.to_string() })
    }

    /// Compare the stored MAC once all encrypted bytes have been read.
    fn verify(&mut self) -> io::Result<()> {
        let Some(mac) = self.mac.take() else { return Ok(()) };
        let mut stored = [0u8; AUTH_LEN as usize];
        self.inner.read_exact(&mut stored).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, format!("\"{}\" is damaged (its authentication code is missing).", self.name)))?;
        let tag = mac.finalize().into_bytes();
        // Constant-time comparison of the truncated tag.
        let diff = tag[..AUTH_LEN as usize].iter().zip(stored).fold(0u8, |d, (a, b)| d | (a ^ b));
        if diff != 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("\"{}\" failed its AES authentication check: the password is wrong, or the archive is damaged.", self.name)));
        }
        Ok(())
    }
}

impl<R: Read> Read for AesReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.remaining == 0 {
            self.verify()?;
            return Ok(0);
        }
        let want = buf.len().min(self.remaining.min(usize::MAX as u64) as usize);
        let n = self.inner.read(&mut buf[..want])?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, format!("\"{}\" is shorter than the archive declares; the archive is damaged.", self.name)));
        }
        self.remaining -= n as u64;
        if let Some(mac) = &mut self.mac {
            mac.update(&buf[..n]);
        }
        for b in &mut buf[..n] {
            if self.used == 16 {
                self.counter = self.counter.wrapping_add(1);
                let mut block = aes::Block::from(self.counter.to_le_bytes());
                self.cipher.encrypt(&mut block);
                self.keystream.copy_from_slice(&block);
                block.fill(0);
                self.used = 0;
            }
            *b ^= self.keystream[self.used];
            self.used += 1;
        }
        Ok(n)
    }
}

impl<R> Drop for AesReader<R> {
    fn drop(&mut self) {
        self.keystream.zeroize();
    }
}
