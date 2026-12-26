//! TCP + TLS for IMAP and POP.

use std::fmt::Debug;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use rustls::pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::config::{Security, Server};

pub trait Io: AsyncRead + AsyncWrite + Unpin + Send + Debug {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send + Debug> Io for T {}

pub type Stream = Box<dyn Io>;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

/// reqwest looks up the process-wide provider.
pub fn install_crypto() {
    // Fails if already installed, which is fine.
    rustls::crypto::aws_lc_rs::default_provider().install_default().ok();
}

fn connector() -> TlsConnector {
    static CONFIG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    let config = CONFIG.get_or_init(|| {
        let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        Arc::new(
            rustls::ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .expect("aws-lc-rs supports the default TLS versions")
                .with_root_certificates(roots)
                .with_no_client_auth(),
        )
    });
    TlsConnector::from(config.clone())
}

/// Connect; with [`Security::Tls`] the returned stream is already encrypted.
/// With `StartTls` the caller negotiates, then calls [`upgrade`].
pub async fn connect(server: &Server) -> Result<Stream> {
    ensure!(server.security != Security::None || server.is_loopback(), "refusing an unencrypted connection to {}", server.host);
    let addr = (server.host.as_str(), server.port);
    let tcp = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(addr))
        .await
        .with_context(|| format!("timed out connecting to {}:{}", server.host, server.port))?
        .with_context(|| format!("connecting to {}:{}", server.host, server.port))?;
    tcp.set_nodelay(true)?;
    match server.security {
        Security::Tls => upgrade(Box::new(tcp), &server.host).await,
        Security::StartTls | Security::None => Ok(Box::new(tcp)),
    }
}

pub async fn upgrade(stream: Stream, host: &str) -> Result<Stream> {
    let name = ServerName::try_from(host.to_owned()).with_context(|| format!("invalid host name {host:?}"))?;
    let tls = tokio::time::timeout(CONNECT_TIMEOUT, connector().connect(name, stream))
        .await
        .with_context(|| format!("timed out during the TLS handshake with {host}"))?
        .with_context(|| format!("TLS handshake with {host}"))?;
    Ok(Box::new(tls))
}

/// The server answered, and said no to the credentials.
#[derive(Debug)]
pub struct Rejected(pub String);

impl std::fmt::Display for Rejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Rejected {}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    /// The TLS setup works against the providers we have presets for.
    #[tokio::test]
    #[ignore = "needs the internet"]
    async fn providers_greet() {
        for (host, port, greeting) in [
            ("imap.gmail.com", 993, "* OK"),
            ("smtp.gmail.com", 465, "220"),
            ("outlook.office365.com", 993, "* OK"),
            ("imap.migadu.com", 993, "* OK"),
            ("pop.migadu.com", 995, "+OK"),
            ("smtp.migadu.com", 465, "220"),
        ] {
            let mut s = connect(&Server::tls(host, port)).await.unwrap_or_else(|e| panic!("{host}: {e:#}"));
            let mut buf = [0; 64];
            let n = tokio::time::timeout(CONNECT_TIMEOUT, s.read(&mut buf)).await.unwrap().unwrap();
            let got = String::from_utf8_lossy(&buf[..n]);
            assert!(got.starts_with(greeting), "{host}: {got}");
        }
        // A certificate for another name is refused.
        assert!(connect(&Server::tls("wrong.host.badssl.com", 443)).await.is_err());
    }
}
