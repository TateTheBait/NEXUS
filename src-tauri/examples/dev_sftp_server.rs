//! A real SSH/SFTP server on 127.0.0.1 for trying NEXUS's SFTP support
//! without installing OpenSSH Server. Development only.
//!
//!   cargo run --example dev_sftp_server --features dev-sftp-server -- <folder> [port] [authorized .pub file]
//!
//! Sign in with user `nexus` and the password printed at start-up. A new host
//! key is generated each run, so NEXUS will (correctly) ask you to confirm it.

use nexus_lib::sftp::{session::fingerprint, test_server};

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let Some(folder) = args.next() else {
        eprintln!("usage: dev_sftp_server <folder to serve> [port, default 2222]");
        std::process::exit(2);
    };
    let port: u16 = args.next().and_then(|p| p.parse().ok()).unwrap_or(2222);
    // Optional: an OpenSSH public key (e.g. id_ed25519.pub) allowed to sign in as `nexus`.
    let authorized = args.next().map(|f| {
        let text = std::fs::read_to_string(&f).expect("public key file must be readable");
        russh::keys::PublicKey::from_openssh(text.trim()).expect("not an OpenSSH public key")
    });
    let key_auth = authorized.is_some();
    let root = std::fs::canonicalize(&folder).expect("folder must exist");
    let password = std::env::var("NEXUS_DEV_SFTP_PASSWORD").unwrap_or_else(|_| "nexus-dev".into());
    let server = test_server::start(root.clone(), "nexus", &password, authorized, port).await.expect("could not listen");
    println!("Serving {} over SFTP", root.display());
    println!("  host      127.0.0.1");
    println!("  port      {}", server.port);
    println!("  user      nexus");
    println!("  password  (from NEXUS_DEV_SFTP_PASSWORD, default nexus-dev)");
    if key_auth {
        println!("  key       the private key matching the given .pub file is also accepted");
    }
    println!("  host key  ssh-ed25519 {}", fingerprint(&server.host_key));
    println!("Press Ctrl+C to stop.");
    let _ = tokio::signal::ctrl_c().await;
}
