//! SSH host certificates, trusted through `@cert-authority` lines in the
//! user's OpenSSH known_hosts file (read only, never written).
//!
//! NEXUS asks a server for a host certificate only when such a line matches
//! the server; otherwise servers present plain keys, checked as before. A
//! certificate is accepted only if it is a host certificate, signed by a
//! matching authority, currently valid, names this host among its principals,
//! and neither it nor its authority is listed under `@revoked`.

use base64::Engine;
use russh::keys::{Certificate, HashAlg, PublicKey};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Authority {
    patterns: Vec<String>,
    key: PublicKey,
}

#[derive(Debug, Clone, Default)]
pub struct HostCas {
    authorities: Vec<Authority>,
    revoked: Vec<PublicKey>,
}

/// ~/.ssh/known_hosts (tests may point elsewhere).
pub fn known_hosts_path() -> Option<PathBuf> {
    #[cfg(test)]
    if let Ok(p) = std::env::var("NEXUS_TEST_KNOWN_HOSTS") {
        return Some(PathBuf::from(p));
    }
    std::env::home_dir().map(|h| h.join(".ssh").join("known_hosts"))
}

impl HostCas {
    pub fn load_default() -> Self {
        known_hosts_path().map(|p| Self::load(&p)).unwrap_or_default()
    }

    pub fn load(path: &Path) -> Self {
        let Ok(text) = std::fs::read_to_string(path) else { return Self::default() };
        let mut out = Self::default();
        for line in text.lines() {
            let mut f = line.split_whitespace();
            match f.next() {
                Some("@cert-authority") => {
                    let (Some(hosts), Some(alg), Some(b64)) = (f.next(), f.next(), f.next()) else { continue };
                    if let Ok(key) = PublicKey::from_openssh(&format!("{alg} {b64}")) {
                        out.authorities.push(Authority { patterns: hosts.split(',').map(str::to_string).collect(), key });
                    }
                }
                Some("@revoked") => {
                    let (Some(_hosts), Some(alg), Some(b64)) = (f.next(), f.next(), f.next()) else { continue };
                    if let Ok(key) = PublicKey::from_openssh(&format!("{alg} {b64}")) {
                        out.revoked.push(key);
                    }
                }
                _ => {}
            }
        }
        out
    }

    /// Authorities trusted for this host.
    pub fn for_host(&self, host: &str, port: u16) -> Vec<&Authority> {
        self.authorities.iter().filter(|a| host_matches(&a.patterns, host, port)).collect()
    }

    /// Check a certificate the server presented. Ok = the authority's fingerprint.
    pub fn verify(&self, cert: &Certificate, host: &str, port: u16, now_unix: u64) -> Result<String, String> {
        let cas = self.for_host(host, port);
        if cas.is_empty() {
            return Err("The server presented a host certificate, but no certificate authority in your OpenSSH known_hosts file is trusted for this host.".into());
        }
        if cert.cert_type() != russh::keys::ssh_key::certificate::CertType::Host {
            return Err("The server presented a user certificate instead of a host certificate.".into());
        }
        let ca_fps: Vec<_> = cas.iter().map(|a| a.key.fingerprint(HashAlg::Sha256)).collect();
        let signer = cert.signature_key();
        if self.revoked.iter().any(|r| r.key_data() == signer || r.key_data() == cert.public_key()) {
            return Err("The server's host certificate, or the authority that signed it, is listed as revoked in your OpenSSH known_hosts file.".into());
        }
        cert.validate_at(now_unix, ca_fps.iter()).map_err(|_| {
            if now_unix < cert.valid_after() || now_unix >= cert.valid_before() {
                "The server's host certificate is expired or not yet valid.".to_string()
            } else {
                "The server's host certificate isn't signed by an authority trusted for this host.".to_string()
            }
        })?;
        let names = [host.to_lowercase(), format!("[{}]:{port}", host.to_lowercase())];
        if !cert.valid_principals().iter().any(|p| names.contains(&p.to_lowercase())) {
            return Err(if cert.valid_principals().is_empty() {
                "The server's host certificate names no hosts, so NEXUS can't tell it belongs to this server.".into()
            } else {
                format!("The server's host certificate is for {}, not {host}.", cert.valid_principals().join(", "))
            });
        }
        let fp = signer.fingerprint(HashAlg::Sha256).to_string();
        Ok(fp)
    }
}

/// OpenSSH host pattern matching: `*`, `?`, `!negation`, `[host]:port`, and
/// hashed `|1|salt|hash` entries. Port 22 matches the bare host name.
pub fn host_matches(patterns: &[String], host: &str, port: u16) -> bool {
    let name = if port == 22 { host.to_lowercase() } else { format!("[{}]:{port}", host.to_lowercase()) };
    let mut matched = false;
    for p in patterns {
        let (neg, pat) = match p.strip_prefix('!') {
            Some(rest) => (true, rest),
            None => (false, p.as_str()),
        };
        let hit = if let Some(h) = pat.strip_prefix("|1|") { hashed_matches(h, &name) } else { glob(&pat.to_lowercase(), &name) };
        if hit {
            if neg {
                return false;
            }
            matched = true;
        }
    }
    matched
}

fn hashed_matches(salt_and_hash: &str, name: &str) -> bool {
    use hmac::{Hmac, KeyInit, Mac};
    let Some((salt, hash)) = salt_and_hash.split_once('|') else { return false };
    let b64 = base64::engine::general_purpose::STANDARD;
    let (Ok(salt), Ok(hash)) = (b64.decode(salt), b64.decode(hash)) else { return false };
    let Ok(mut mac) = <Hmac<sha1::Sha1> as KeyInit>::new_from_slice(&salt) else { return false };
    mac.update(name.as_bytes());
    mac.verify_slice(&hash).is_ok()
}

fn glob(p: &str, s: &str) -> bool {
    let (p, s): (Vec<char>, Vec<char>) = (p.chars().collect(), s.chars().collect());
    let (mut pi, mut si, mut star, mut mark) = (0, 0, None, 0);
    while si < s.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == s[si]) {
            pi += 1;
            si += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = si;
            pi += 1;
        } else if let Some(st) = star {
            pi = st + 1;
            mark += 1;
            si = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns() {
        let p = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(host_matches(&p(&["*.example.com"]), "files.example.com", 22));
        assert!(!host_matches(&p(&["*.example.com"]), "files.example.com", 2222), "other ports need [host]:port");
        assert!(host_matches(&p(&["[files.example.com]:2222"]), "files.example.com", 2222));
        assert!(host_matches(&p(&["[*.example.com]:*"]), "a.example.com", 2022));
        assert!(!host_matches(&p(&["*.example.com", "!secret.example.com"]), "secret.example.com", 22));
        assert!(host_matches(&p(&["FILES.EXAMPLE.COM"]), "files.example.com", 22));
        assert!(host_matches(&p(&["fil?s.example.com"]), "files.example.com", 22));
        // Hashed entry for "files.example.com", made the way ssh-keygen -H does.
        use hmac::{Hmac, KeyInit, Mac};
        let salt = [7u8; 20];
        let mut m = <Hmac<sha1::Sha1> as KeyInit>::new_from_slice(&salt).unwrap();
        m.update(b"files.example.com");
        let b64 = base64::engine::general_purpose::STANDARD;
        let entry = format!("|1|{}|{}", b64.encode(salt), b64.encode(m.finalize().into_bytes()));
        assert!(host_matches(&[entry.clone()], "files.example.com", 22));
        assert!(!host_matches(&[entry], "other.example.com", 22));
    }
}
