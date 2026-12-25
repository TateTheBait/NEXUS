//! Dropbox's content hash: the SHA-256 of the SHA-256 of every 4 MiB.

use sha2::{Digest, Sha256};

const BLOCK: usize = 4 << 20;

pub struct ContentHash {
    all: Sha256,
    block: Sha256,
    filled: usize,
}

impl ContentHash {
    pub fn new() -> Self {
        Self { all: Sha256::new(), block: Sha256::new(), filled: 0 }
    }

    pub fn of(data: &[u8]) -> String {
        use crate::cloud::Hash;
        let mut h = Self::new();
        h.update(data);
        h.text()
    }
}

impl crate::cloud::Hash for ContentHash {
    fn update(&mut self, mut data: &[u8]) {
        while !data.is_empty() {
            let n = data.len().min(BLOCK - self.filled);
            self.block.update(&data[..n]);
            self.filled += n;
            data = &data[n..];
            if self.filled == BLOCK {
                self.all.update(self.block.finalize_reset());
                self.filled = 0;
            }
        }
    }

    fn text(&self) -> String {
        let mut all = self.all.clone();
        if self.filled > 0 {
            all.update(self.block.clone().finalize());
        }
        crate::s3::hex(&all.finalize())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud::Hash;

    /// The expected values were computed separately, in Python, from Dropbox's description.
    #[test]
    fn follows_dropboxs_description() {
        for (n, want) in [
            (0, "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"),
            (1, "c942a06c127c2c18022677e888020afb174208d299354f3ecfedb124a1f3fa45"),
            (4_194_304, "e778b044d0f8d74788d6b6eb0e9a083d3abc99b5a3cacaf9c99ccc8b0e5e1450"),
            (4_194_305, "111bce38e12619d0ae855be9f7ddddc2e578ddcfb5be82f8081d058c80b23654"),
            (9_711_423, "e716b9d2fba2dcd6a7215ac811f07a3abd56d6d0f35bd437ce697b34cecbd90d"),
        ] {
            let data: Vec<u8> = (0..n).map(|i| ((i * 7 + 3) % 251) as u8).collect();
            for step in [1_000_003, BLOCK] {
                let mut h = ContentHash::new();
                data.chunks(step).for_each(|c| h.update(c));
                assert_eq!(h.text(), want, "{n} bytes in steps of {step}");
            }
        }
    }
}
