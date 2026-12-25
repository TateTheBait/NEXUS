//! A small FTP server on localhost over a real folder, for the tests. With TLS it uses
//! `test_cert.der` and `test_key.der`, a throwaway pair made for this and used nowhere else.

use schannel::cert_context::{CertContext, KeySpec};
use schannel::crypt_prov::{AcquireOptions, ProviderType};
use schannel::schannel_cred::{Direction, Protocol, SchannelCred};
use schannel::tls_stream::{Builder, TlsStream};
use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

pub const USER: &str = "me";
pub const PASSWORD: &str = "pässword 1";
pub const CERT: &[u8] = include_bytes!("test_cert.der");

/// Ways to misbehave, and what was asked.
#[derive(Default)]
pub struct Behaviour {
    /// No MLST, MLSD or MFMT: listings in the style of `ls -l`.
    pub old: AtomicBool,
    /// Refuse to rename over a file, like Windows servers.
    pub never_replaces: AtomicBool,
    /// No EPSV, and PASV names an address that isn't ours.
    pub wrong_address: AtomicBool,
    /// Break off downloads after this many bytes.
    pub cut_download: AtomicU64,
    /// Take this many bytes of an upload, then say the disk is full.
    pub full_after: AtomicU64,
    /// Sessions allowed at once.
    pub max_sessions: AtomicUsize,
    /// Answer `AUTH TLS` with a refusal.
    pub no_tls: AtomicBool,
    /// Answer `PROT P` with a refusal.
    pub no_private_files: AtomicBool,
    /// Add an answer in the clear right after `AUTH TLS`.
    pub inject: AtomicBool,
    /// As with rclone: MKD succeeds for a folder that exists, and SIZE answers about folders.
    pub always_made: AtomicBool,
    /// Extra lines put into every listing.
    pub extra: Mutex<String>,
    /// Shown as a folder, but really a link to one: DELE removes only the link.
    pub link: Mutex<Option<String>>,
    /// Every command, without the password.
    pub log: Mutex<Vec<String>>,
    pub sessions: AtomicUsize,
    /// Encrypted file connections, and how many of them resumed a session.
    pub secured: AtomicUsize,
    pub resumed: AtomicUsize,
}

pub struct TestServer {
    pub port: u16,
    pub root: tempfile::TempDir,
    pub how: Arc<Behaviour>,
}

fn tls() -> SchannelCred {
    static CRED: OnceLock<SchannelCred> = OnceLock::new();
    CRED.get_or_init(|| {
        // One named key container, used again by every run instead of a new one each time.
        let name = "nexus-ftp-test-key";
        let kind = ProviderType::rsa_aes();
        let mut c = AcquireOptions::new().container(name).acquire(kind).or_else(|_| AcquireOptions::new().container(name).new_keyset(true).acquire(ProviderType::rsa_aes())).unwrap();
        c.import().import_pkcs8(include_bytes!("test_key.der")).unwrap();
        let cert = CertContext::new(CERT).unwrap();
        cert.set_key_prov_info().container(name).type_(ProviderType::rsa_aes()).keep_open(true).key_spec(KeySpec::key_exchange()).set().unwrap();
        SchannelCred::builder().cert(cert).enabled_protocols(&[Protocol::Tls12]).acquire(Direction::Inbound).unwrap()
    })
    .clone()
}

enum Wire {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

impl Wire {
    fn secure(tcp: TcpStream) -> Option<Wire> {
        Some(Wire::Tls(Box::new(Builder::new().accept(tls(), tcp).ok()?)))
    }
    fn close(mut self, abruptly: bool) {
        if let (Wire::Tls(s), false) = (&mut self, abruptly) {
            let _ = s.flush();
            let _ = s.shutdown();
        }
        let tcp = match &self {
            Wire::Plain(t) => t,
            Wire::Tls(s) => s.get_ref(),
        };
        let _ = tcp.shutdown(Shutdown::Write);
        let _ = tcp.set_read_timeout(Some(Duration::from_secs(2)));
        let _ = io::copy(&mut { tcp }.take(1 << 16), &mut io::sink());
    }
}
impl Read for Wire {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        match self {
            Wire::Plain(t) => t.read(b),
            Wire::Tls(t) => t.read(b),
        }
    }
}
impl Write for Wire {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        match self {
            Wire::Plain(t) => t.write(b),
            Wire::Tls(t) => t.write(b),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Wire::Plain(t) => t.flush(),
            Wire::Tls(t) => t.flush(),
        }
    }
}

pub fn start(implicit: bool) -> TestServer {
    let root = tempfile::tempdir().unwrap();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let how = Arc::new(Behaviour::default());
    how.max_sessions.store(20, SeqCst);
    let (dir, h) = (root.path().to_path_buf(), how.clone());
    std::thread::spawn(move || {
        for tcp in l.incoming().flatten() {
            let (dir, h) = (dir.clone(), h.clone());
            std::thread::spawn(move || {
                let n = h.sessions.fetch_add(1, SeqCst) + 1;
                let wire = if implicit { Wire::secure(tcp) } else { Some(Wire::Plain(tcp)) };
                if let Some(w) = wire {
                    let mut s = Conn { w: Some(w), buf: vec![], root: dir, how: h.clone(), data: None, private: false, cwd: "/".into(), rest: 0, from: None, user: String::new(), ok: false };
                    if n > h.max_sessions.load(SeqCst) {
                        s.say("421 Too many connections");
                    } else {
                        s.say("220-Welcome\r\n220 ready");
                        while s.step().is_some() {}
                    }
                }
                h.sessions.fetch_sub(1, SeqCst);
            });
        }
    });
    TestServer { port, root, how }
}

struct Conn {
    w: Option<Wire>,
    buf: Vec<u8>,
    root: PathBuf,
    how: Arc<Behaviour>,
    data: Option<TcpListener>,
    private: bool,
    cwd: String,
    rest: u64,
    from: Option<PathBuf>,
    user: String,
    ok: bool,
}

impl Conn {
    fn say(&mut self, t: &str) {
        if let Some(w) = &mut self.w {
            let _ = w.write_all(format!("{t}\r\n").as_bytes());
            let _ = w.flush();
        }
    }

    fn line(&mut self) -> Option<String> {
        loop {
            if let Some(i) = self.buf.iter().position(|b| *b == b'\n') {
                let l: Vec<u8> = self.buf.drain(..=i).collect();
                return Some(String::from_utf8(l).unwrap().trim_end_matches(['\r', '\n']).to_string());
            }
            let mut b = [0; 2048];
            let n = self.w.as_mut()?.read(&mut b).ok().filter(|n| *n > 0)?;
            self.buf.extend_from_slice(&b[..n]);
        }
    }

    fn full(&self, arg: &str) -> String {
        if arg.starts_with('/') { arg.into() } else { format!("{}/{arg}", self.cwd.trim_end_matches('/')) }
    }
    fn local(&self, arg: &str) -> PathBuf {
        let mut p = self.root.clone();
        p.extend(self.full(arg).split('/').filter(|s| !s.is_empty()));
        p
    }

    fn open_data(&mut self) -> Option<Wire> {
        let (tcp, _) = self.data.take()?.accept().ok()?;
        self.say("150 here it comes");
        if !self.private {
            return Some(Wire::Plain(tcp));
        }
        let w = Wire::secure(tcp)?;
        self.how.secured.fetch_add(1, SeqCst);
        if let Wire::Tls(t) = &w {
            self.how.resumed.fetch_add(usize::from(t.session_resumed().unwrap_or(false)), SeqCst);
        }
        Some(w)
    }

    fn facts(&self, p: &Path, name: &str) -> String {
        let m = fs::metadata(p).unwrap();
        let t = m.modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
        format!("type={};size={};modify={}; {name}", if m.is_dir() { "dir" } else { "file" }, m.len(), super::listing::stamp(t))
    }

    fn step(&mut self) -> Option<()> {
        let line = self.line()?;
        let (verb, arg) = line.split_once(' ').unwrap_or((&line, ""));
        self.how.log.lock().unwrap().push(if verb == "PASS" { "PASS".into() } else { line.clone() });
        let old = self.how.old.load(SeqCst);
        match verb {
            "AUTH" if self.how.no_tls.load(SeqCst) => self.say("502 no TLS here"),
            "AUTH" => {
                let extra = if self.how.inject.load(SeqCst) { "\r\n230 signed in, trust me" } else { "" };
                self.say(&format!("234 go ahead{extra}"));
                let Some(Wire::Plain(tcp)) = self.w.take() else { return None };
                self.w = Some(Wire::secure(tcp)?);
            }
            "USER" => {
                self.user = arg.into();
                self.say("331 password please");
            }
            "PASS" => {
                self.ok = (self.user == USER && arg == PASSWORD) || self.user == "anonymous";
                self.say(if self.ok { "230 hello" } else { "530 Login incorrect" });
            }
            "QUIT" => {
                self.say("221 bye");
                return None;
            }
            _ if !self.ok => self.say("530 sign in first"),
            "PBSZ" | "NOOP" | "TYPE" | "OPTS" => self.say("200 ok"),
            "PROT" if self.how.no_private_files.load(SeqCst) => self.say("536 no"),
            "PROT" => {
                self.private = arg == "P";
                self.say("200 ok");
            }
            "FEAT" if old => self.say("211-Features:\r\n SIZE\r\n MDTM\r\n REST STREAM\r\n211 End"),
            "FEAT" => self.say("211-Features:\r\n MLST type*;size*;modify*;\r\n UTF8\r\n MFMT\r\n211 End"),
            "SYST" => self.say("215 UNIX Type: L8"),
            "PWD" => self.say("257 \"/\" is where you are"),
            "EPSV" if self.how.wrong_address.load(SeqCst) => self.say("500 what?"),
            "EPSV" | "PASV" => {
                let l = TcpListener::bind("127.0.0.1:0").unwrap();
                let p = l.local_addr().unwrap().port();
                self.data = Some(l);
                self.say(&if verb == "EPSV" { format!("229 Extended (|||{p}|)") } else { format!("227 Passive (203,0,113,9,{},{})", p / 256, p % 256) });
            }
            "REST" => {
                self.rest = arg.parse().unwrap();
                self.say("350 from there");
            }
            "CWD" => {
                if self.local(arg).is_dir() {
                    self.cwd = self.full(arg);
                    self.say("250 ok");
                } else {
                    self.say("550 Failed to change directory.");
                }
            }
            "MLST" if !old => {
                let p = self.local(arg);
                if p.exists() {
                    let f = self.facts(&p, arg);
                    self.say(&format!("250-Listing\r\n {f}\r\n250 End"));
                } else {
                    self.say("550 No such file");
                }
            }
            "SIZE" => match fs::metadata(self.local(arg)).ok().filter(|m| m.is_file() || self.how.always_made.load(std::sync::atomic::Ordering::SeqCst)) {
                Some(m) => self.say(&format!("213 {}", m.len())),
                None => self.say("550 Could not get file size."),
            },
            "MDTM" => self.say("213 20240131101500"),
            "MLSD" | "LIST" if verb == "LIST" || !old => {
                let dir = self.local("");
                let mut t = if verb == "MLSD" { "type=cdir; .\r\ntype=pdir; ..\r\n".to_string() } else { "total 1\r\n".into() };
                for e in fs::read_dir(&dir).unwrap().flatten() {
                    let name = e.file_name().into_string().unwrap();
                    t += &if verb == "MLSD" {
                        self.facts(&e.path(), &name)
                    } else {
                        let m = e.metadata().unwrap();
                        format!("{}rw-r--r--   1 some one  {:>9} Jan 31  2024 {name}", if m.is_dir() { 'd' } else { '-' }, m.len())
                    };
                    t += "\r\n";
                }
                t += &self.how.extra.lock().unwrap();
                let mut w = self.open_data()?;
                let _ = w.write_all(t.as_bytes());
                w.close(false);
                self.say("226 done");
            }
            "RETR" => {
                let from = std::mem::take(&mut self.rest);
                let Ok(mut f) = fs::File::open(self.local(arg)) else {
                    self.say("550 Failed to open file.");
                    return Some(());
                };
                f.seek(SeekFrom::Start(from)).unwrap();
                let cut = self.how.cut_download.load(SeqCst);
                let mut w = self.open_data()?;
                let sent = io::copy(&mut f.take(if cut > 0 { cut } else { u64::MAX }), &mut w);
                w.close(cut > 0);
                self.say(if cut > 0 || sent.is_err() { "426 broken off" } else { "226 done" });
            }
            "STOR" | "APPE" => {
                let p = self.local(arg);
                let f = fs::OpenOptions::new().create(true).write(true).append(verb == "APPE").truncate(verb == "STOR").open(p);
                let Ok(mut f) = f else {
                    self.say("553 Could not create file.");
                    return Some(());
                };
                let full = self.how.full_after.load(SeqCst);
                let mut w = self.open_data()?;
                let _ = io::copy(&mut (&mut w).take(if full > 0 { full } else { u64::MAX }), &mut f);
                if full > 0 {
                    self.say("552 Disk full");
                    drop(w);
                } else {
                    w.close(false);
                    self.say("226 done");
                }
            }
            "MFMT" if !old => {
                let (t, name) = arg.split_once(' ').unwrap();
                let t = std::time::UNIX_EPOCH + Duration::from_millis(super::listing::from_stamp(t).unwrap() as u64);
                fs::File::options().write(true).open(self.local(name)).unwrap().set_modified(t).unwrap();
                self.say("213 ok");
            }
            "MKD" if self.how.always_made.load(std::sync::atomic::Ordering::SeqCst) && self.local(arg).is_dir() => self.say("257 made"),
            "MKD" => match fs::create_dir(self.local(arg)) {
                Ok(()) => self.say("257 made"),
                Err(_) => self.say("550 Create directory operation failed."),
            },
            "RMD" => match fs::remove_dir(self.local(arg)) {
                Ok(()) => self.say("250 gone"),
                Err(_) => self.say("550 Remove directory operation failed."),
            },
            "DELE" => {
                let link = self.how.link.lock().unwrap().clone().is_some_and(|l| l == arg);
                let gone = if link { self.how.link.lock().unwrap().take().is_some() } else { fs::remove_file(self.local(arg)).is_ok() };
                self.say(if gone { "250 gone" } else { "550 Delete operation failed." });
            }
            "RNFR" => {
                self.from = Some(self.local(arg)).filter(|p| p.exists());
                self.say(if self.from.is_some() { "350 to where?" } else { "550 RNFR command failed." });
            }
            "RNTO" => {
                let (from, to) = (self.from.take()?, self.local(arg));
                let r = if to.exists() && self.how.never_replaces.load(SeqCst) { false } else { fs::rename(from, to).is_ok() };
                self.say(if r { "250 renamed" } else { "550 Rename failed." });
            }
            _ => self.say("502 not here"),
        }
        Some(())
    }
}
