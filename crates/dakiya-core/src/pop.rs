//! A small POP3 client (RFC 1939, STLS from RFC 2595).
//!
//! Nothing here deletes mail: the server stays the archive.

use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use crate::config::{Account, Security};
use crate::net::{self, Rejected, Stream};

const TIMEOUT: Duration = Duration::from_secs(90);
/// Refuse to buffer more than this for one message.
const MAX_MESSAGE: usize = 100 * 1024 * 1024;

pub struct Pop {
    stream: BufReader<Stream>,
}

/// A message on the server: its number for this session, and permanent id.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub number: u32,
    pub uidl: String,
    pub size: u64,
}

impl Pop {
    pub async fn connect(account: &Account, password: &str) -> Result<Self> {
        let work = async {
            let server = &account.incoming;
            let mut pop = Self { stream: BufReader::new(net::connect(server).await?) };
            pop.status().await.context("greeting")?;
            if server.security == Security::StartTls {
                pop.command("STLS").await?;
                // A fresh reader, so nothing buffered before TLS survives.
                pop = Self { stream: BufReader::new(net::upgrade(pop.stream.into_inner(), &server.host).await?) };
            }
            let login = account.login();
            ensure!(!login.contains(['\r', '\n']) && !password.contains(['\r', '\n']), "invalid character in the sign-in");
            pop.command(&format!("USER {login}")).await?;
            pop.command(&format!("PASS {password}"))
                .await
                .with_context(|| Rejected(format!("{} rejected the sign-in for {login}", server.host)))?;
            Ok(pop)
        };
        tokio::time::timeout(Duration::from_secs(45), work)
            .await
            .with_context(|| format!("timed out signing in to {}", account.incoming.host))?
    }

    async fn line(&mut self) -> Result<Vec<u8>> {
        let mut buf = Vec::new();
        let limit = MAX_MESSAGE as u64;
        let n =
            tokio::time::timeout(TIMEOUT, (&mut self.stream).take(limit).read_until(b'\n', &mut buf)).await.context("POP timed out")??;
        ensure!(n > 0 && buf.ends_with(b"\n"), "the server closed the connection");
        buf.pop();
        if buf.ends_with(b"\r") {
            buf.pop();
        }
        Ok(buf)
    }

    async fn status(&mut self) -> Result<String> {
        let line = String::from_utf8_lossy(&self.line().await?).into_owned();
        match line.strip_prefix("+OK") {
            Some(rest) => Ok(rest.trim().to_owned()),
            None => bail!("server said: {}", line.strip_prefix("-ERR").unwrap_or(&line).trim()),
        }
    }

    async fn command(&mut self, c: &str) -> Result<String> {
        self.stream.write_all(format!("{c}\r\n").as_bytes()).await?;
        self.stream.flush().await?;
        self.status().await
    }

    /// A dot-terminated response, with dot-stuffing removed.
    async fn multiline(&mut self, c: &str) -> Result<Vec<u8>> {
        self.command(c).await?;
        let mut out = Vec::new();
        loop {
            let line = self.line().await?;
            if line == b"." {
                return Ok(out);
            }
            ensure!(out.len() + line.len() < MAX_MESSAGE, "message is too large");
            out.extend_from_slice(line.strip_prefix(b".").unwrap_or(&line));
            out.extend_from_slice(b"\r\n");
        }
    }

    /// All messages, oldest first.
    pub async fn entries(&mut self) -> Result<Vec<Entry>> {
        let sizes = parse_pairs(&self.multiline("LIST").await?);
        let ids = parse_pairs(&self.multiline("UIDL").await.context("the server doesn't support UIDL, which dakiya needs")?);
        let sizes: std::collections::HashMap<_, _> = sizes.into_iter().collect();
        Ok(ids
            .into_iter()
            .map(|(number, uidl)| Entry { number, uidl, size: sizes.get(&number).and_then(|s| s.parse().ok()).unwrap_or(0) })
            .collect())
    }

    /// Only the headers.
    pub async fn top(&mut self, number: u32) -> Result<Vec<u8>> {
        self.multiline(&format!("TOP {number} 0")).await
    }

    pub async fn retrieve(&mut self, number: u32) -> Result<Vec<u8>> {
        self.multiline(&format!("RETR {number}")).await
    }

    pub async fn quit(mut self) {
        tokio::time::timeout(Duration::from_secs(3), self.command("QUIT")).await.ok();
    }
}

fn parse_pairs(raw: &[u8]) -> Vec<(u32, String)> {
    String::from_utf8_lossy(raw)
        .lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            Some((it.next()?.parse().ok()?, it.next()?.to_owned()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn unstuffs_dots() {
        let (a, mut b) = tokio::io::duplex(1024);
        let mut pop = Pop { stream: BufReader::new(Box::new(a)) };
        b.write_all(b"+OK\r\nA: 1\r\n\r\n..hidden\r\nend\r\n.\r\n-ERR nope\r\n").await.unwrap();
        assert_eq!(pop.retrieve(1).await.unwrap(), b"A: 1\r\n\r\n.hidden\r\nend\r\n");
        assert!(pop.retrieve(2).await.unwrap_err().to_string().contains("nope"));
    }
}
