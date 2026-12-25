//! QuickXorHash, the checksum OneDrive reports for files. It finds damage, not tampering.

const BITS: u64 = 160;

#[derive(Clone)]
pub struct QuickXor {
    /// The 160 bits, lowest first.
    bits: [u8; 20],
    at: u64,
    len: u64,
}

impl QuickXor {
    pub fn new() -> Self {
        Self { bits: [0; 20], at: 0, len: 0 }
    }

}

impl crate::cloud::Hash for QuickXor {
    fn update(&mut self, data: &[u8]) {
        // Every 160 bytes the pattern starts over: fold first, then place each byte once.
        let mut fold = [0u8; 160];
        for block in data.chunks(160) {
            for (f, b) in fold.iter_mut().zip(block) {
                *f ^= b;
            }
        }
        for (i, b) in fold.iter().enumerate().take(data.len()) {
            let at = (self.at + 11 * i as u64) % BITS;
            let (cell, shift) = ((at / 8) as usize, at % 8);
            let two = (*b as u16) << shift;
            self.bits[cell] ^= two as u8;
            self.bits[(cell + 1) % 20] ^= (two >> 8) as u8;
        }
        self.at = (self.at + 11 * (data.len() as u64 % BITS)) % BITS;
        self.len += data.len() as u64;
    }

    fn text(&self) -> String {
        use base64::Engine;
        let mut out = self.bits;
        for (o, l) in out[12..].iter_mut().zip(self.len.to_le_bytes()) {
            *o ^= l;
        }
        base64::engine::general_purpose::STANDARD.encode(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud::Hash;

    /// Computed with the code Microsoft publishes.
    #[test]
    fn matches_microsofts_code() {
        for (n, want) in [
            (0, "AAAAAAAAAAAAAAAAAAAAAAAAAAA="),
            (1, "AwAAAAAAAAAAAAAAAQAAAAAAAAA="),
            (3, "A1BABAAAAAAAAAAAAwAAAAAAAAA="),
            (160, "vnAtdECewbZ+9jHWkjLgoJ92Dmw="),
            (161, "yXAtdECewbZ+9jHWkzLgoJ92Dmw="),
            (1000, "XwCwWw+SPjp9D8+NCRe+PKCPYvw="),
            (100_000, "bC4C0YWwhdKXl9c5pkpdtk7DhRE="),
        ] {
            let data: Vec<u8> = (0..n).map(|i| ((i * 7 + 3) % 251) as u8).collect();
            for step in [1, 7, 160, 4096] {
                let mut h = QuickXor::new();
                data.chunks(step).for_each(|c| h.update(c));
                assert_eq!(h.text(), want, "{n} bytes in steps of {step}");
            }
        }
    }
}
