//! OAuth 2.0 for native apps (RFC 8252): system browser, PKCE, loopback redirect.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::RngCore;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

use crate::config::{Account, OAuthClient, OAuthClients, Provider};
use crate::net::Rejected;
use crate::secrets::{Secrets, Tokens};

/// What an access token is for. Microsoft issues one token per API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Resource {
    /// IMAP, and SMTP where OAuth works for it.
    Mail,
    /// Microsoft Graph `sendMail`.
    Graph,
}

struct Endpoints {
    auth: &'static str,
    token: &'static str,
    /// Everything we ask consent for.
    consent: &'static str,
    redirect_host: &'static str,
}

const GOOGLE: Endpoints = Endpoints {
    auth: "https://accounts.google.com/o/oauth2/v2/auth",
    token: "https://oauth2.googleapis.com/token",
    // The only scope Google accepts for IMAP and SMTP.
    consent: "https://mail.google.com/",
    redirect_host: "127.0.0.1",
};

const MS_IMAP: &str = "https://outlook.office.com/IMAP.AccessAsUser.All offline_access";
const MS_GRAPH: &str = "https://graph.microsoft.com/Mail.Send offline_access";

const MICROSOFT: Endpoints = Endpoints {
    // Not `common`: that rejects apps registered for personal accounts only,
    // and those are the only accounts this is for.
    auth: "https://login.microsoftonline.com/consumers/oauth2/v2.0/authorize",
    token: "https://login.microsoftonline.com/consumers/oauth2/v2.0/token",
    consent: "https://outlook.office.com/IMAP.AccessAsUser.All https://graph.microsoft.com/Mail.Send offline_access",
    // Entra matches `http://localhost` on any port.
    redirect_host: "localhost",
};

fn endpoints(provider: Provider) -> Result<&'static Endpoints> {
    match provider {
        Provider::Gmail => Ok(&GOOGLE),
        Provider::Outlook => Ok(&MICROSOFT),
        Provider::Custom => bail!("OAuth is only supported for Gmail and Outlook"),
    }
}

/// The scope for a token request; `None` means "whatever was consented to".
fn scope(provider: Provider, resource: Resource) -> Option<&'static str> {
    match (provider, resource) {
        (Provider::Outlook, Resource::Mail) => Some(MS_IMAP),
        (Provider::Outlook, Resource::Graph) => Some(MS_GRAPH),
        _ => None,
    }
}

/// Client IDs come from the config file, or are baked in at build time.
fn client(clients: &OAuthClients, provider: Provider) -> Result<OAuthClient> {
    let (configured, id, secret, section) = match provider {
        Provider::Gmail => (&clients.google, option_env!("DAKIYA_GOOGLE_CLIENT_ID"), option_env!("DAKIYA_GOOGLE_CLIENT_SECRET"), "google"),
        _ => (&clients.microsoft, option_env!("DAKIYA_MICROSOFT_CLIENT_ID"), None, "microsoft"),
    };
    configured
        .clone()
        .or_else(|| id.map(|id| OAuthClient { client_id: id.into(), client_secret: secret.map(Into::into) }))
        .with_context(|| format!("no {section} OAuth client configured; set it with `dakiya oauth {section} <client-id>` (see README)"))
}

/// Whether signing in with this provider can work at all.
pub fn is_configured(clients: &OAuthClients, provider: Provider) -> bool {
    client(clients, provider).is_ok()
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    expires_in: Option<u64>,
    refresh_token: Option<String>,
}

#[derive(Deserialize)]
struct TokenError {
    error: String,
    #[serde(default)]
    error_description: String,
}

/// Issues access tokens, refreshing and caching them in memory.
pub struct Tokenizer {
    http: reqwest::Client,
    secrets: Secrets,
    cache: Mutex<HashMap<(String, Resource), (String, Instant)>>,
}

impl Tokenizer {
    pub fn new(secrets: Secrets) -> Result<Self> {
        crate::net::install_crypto();
        let http = reqwest::Client::builder().timeout(Duration::from_secs(30)).build()?;
        Ok(Self { http, secrets, cache: Mutex::default() })
    }

    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }

    /// Sign in through the browser. `open` receives the URL to show the user.
    pub async fn login(&self, account: &Account, clients: &OAuthClients, open: impl FnOnce(&str)) -> Result<()> {
        let ep = endpoints(account.provider)?;
        let client = client(clients, account.provider)?;

        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let redirect = format!("http://{}:{}", ep.redirect_host, listener.local_addr()?.port());
        let verifier = random_token();
        let state = random_token();
        open(authorize_url(ep, &client, account, &redirect, &verifier, &state)?.as_str());

        let code = tokio::time::timeout(Duration::from_secs(300), wait_for_code(&listener, &state))
            .await
            .context("timed out waiting for the browser sign-in")??;

        let mut form =
            vec![("grant_type", "authorization_code"), ("code", &code), ("redirect_uri", &redirect), ("code_verifier", &verifier)];
        if let Some(s) = scope(account.provider, Resource::Mail) {
            form.push(("scope", s));
        }
        let res = self.request(ep, &client, form).await?;
        let refresh = res.refresh_token.clone().context("the server did not return a refresh token")?;
        self.secrets.set_tokens(&account.id, &Tokens { refresh })?;
        self.forget(&account.id);
        self.remember(&account.id, Resource::Mail, &res);
        Ok(())
    }

    pub async fn token(&self, account: &Account, clients: &OAuthClients, resource: Resource) -> Result<String> {
        if let Some((token, expires)) = self.cache.lock().unwrap().get(&(account.id.clone(), resource))
            && *expires > Instant::now()
        {
            return Ok(token.clone());
        }
        let ep = endpoints(account.provider)?;
        let client = client(clients, account.provider)?;
        // The Keychain may stop to ask the user for permission.
        let (secrets, id) = (self.secrets.clone(), account.id.clone());
        let saved = tokio::task::spawn_blocking(move || secrets.tokens(&id)).await??;
        let mut form = vec![("grant_type", "refresh_token"), ("refresh_token", &saved.refresh)];
        if let Some(s) = scope(account.provider, resource) {
            form.push(("scope", s));
        }
        let res = self.request(ep, &client, form).await.inspect_err(|e| {
            if e.is::<Rejected>() {
                self.secrets.reread(&account.id);
            }
        })?;
        // Microsoft rotates refresh tokens; Google doesn't return a new one.
        if let Some(refresh) = &res.refresh_token
            && *refresh != saved.refresh
        {
            self.secrets.set_tokens(&account.id, &Tokens { refresh: refresh.clone() })?;
        }
        self.remember(&account.id, resource, &res);
        Ok(res.access_token)
    }

    pub fn forget(&self, account: &str) {
        self.cache.lock().unwrap().retain(|(id, _), _| id != account);
    }

    fn remember(&self, account: &str, resource: Resource, res: &TokenResponse) {
        // Renew a minute early so a token can't expire mid-login.
        let life = Duration::from_secs(res.expires_in.unwrap_or(3600).saturating_sub(60));
        let entry = (res.access_token.clone(), Instant::now() + life);
        self.cache.lock().unwrap().insert((account.into(), resource), entry);
    }

    async fn request(&self, ep: &Endpoints, client: &OAuthClient, mut form: Vec<(&str, &str)>) -> Result<TokenResponse> {
        form.push(("client_id", &client.client_id));
        if let Some(secret) = &client.client_secret {
            form.push(("client_secret", secret));
        }
        let res = self.http.post(ep.token).form(&form).send().await.context("contacting the OAuth server")?;
        let status = res.status();
        let body = res.bytes().await?;
        if status.is_success() {
            return serde_json::from_slice(&body).context("unexpected token response");
        }
        match serde_json::from_slice::<TokenError>(&body) {
            Ok(e) if e.error == "invalid_grant" => {
                Err(Rejected(format!("the sign-in has expired or was revoked; sign in again ({})", e.error_description)).into())
            }
            Ok(e) => bail!("OAuth error {}: {}", e.error, e.error_description),
            Err(_) => bail!("OAuth server returned {status}"),
        }
    }
}

fn authorize_url(ep: &Endpoints, client: &OAuthClient, account: &Account, redirect: &str, verifier: &str, state: &str) -> Result<Url> {
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let mut url = Url::parse(ep.auth)?;
    url.query_pairs_mut()
        .append_pair("client_id", &client.client_id)
        .append_pair("response_type", "code")
        .append_pair("redirect_uri", redirect)
        .append_pair("scope", ep.consent)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", state)
        .append_pair("login_hint", &account.email);
    if account.provider == Provider::Gmail {
        // Without these Google only returns a refresh token the first time.
        url.query_pairs_mut().append_pair("access_type", "offline").append_pair("prompt", "consent");
    }
    Ok(url)
}

fn random_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Serve the loopback redirect until a request carries our `state`.
async fn wait_for_code(listener: &TcpListener, state: &str) -> Result<String> {
    loop {
        let (mut sock, _) = listener.accept().await?;
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        // A browser may open a connection it never uses; don't let it block us.
        let read = async {
            while !buf.windows(4).any(|w| w == b"\r\n\r\n") && buf.len() < 64 * 1024 {
                match sock.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => buf.extend_from_slice(&chunk[..n]),
                }
            }
        };
        if tokio::time::timeout(Duration::from_secs(5), read).await.is_err() {
            continue;
        }
        let outcome = parse_redirect(&buf, state);
        let (status, text) = match &outcome {
            Some(Ok(_)) => ("200 OK", "Signed in. You can close this tab and return to dakiya."),
            Some(Err(_)) => ("200 OK", "Sign-in was not completed. Return to dakiya for details."),
            None => ("404 Not Found", "Not found"),
        };
        let page = format!(
            "<!doctype html><meta charset=utf-8><title>dakiya</title><body style=\"font:16px -apple-system,sans-serif;display:grid;place-items:center;height:90vh\">{text}"
        );
        let reply =
            format!("HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}", page.len());
        sock.write_all(reply.as_bytes()).await.ok();
        sock.shutdown().await.ok();
        if let Some(outcome) = outcome {
            return outcome;
        }
    }
}

/// `None` if the request isn't our redirect (favicon, port scans, forged state).
fn parse_redirect(request: &[u8], state: &str) -> Option<Result<String>> {
    let line = std::str::from_utf8(request).ok()?.lines().next()?;
    let path = line.strip_prefix("GET ")?.split(' ').next()?;
    let url = Url::parse("http://localhost").ok()?.join(path).ok()?;
    let params: HashMap<_, _> = url.query_pairs().into_owned().collect();
    if params.get("state").map(String::as_str) != Some(state) {
        return None;
    }
    if let Some(e) = params.get("error") {
        let detail = params.get("error_description").cloned().unwrap_or_default();
        return Some(Err(anyhow::anyhow!("sign-in failed: {e} {detail}")));
    }
    Some(params.get("code").cloned().context("sign-in failed: no code in the redirect"))
}

/// The SASL XOAUTH2 initial response, before base64.
pub fn xoauth2(user: &str, token: &str) -> Result<String> {
    ensure!(!user.contains('\x01') && !token.contains('\x01'), "invalid character in login");
    Ok(format!("user={user}\x01auth=Bearer {token}\x01\x01"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Auth;

    #[test]
    fn redirect_requires_matching_state() {
        let ok = b"GET /?state=abc&code=4%2F0x HTTP/1.1\r\nHost: x\r\n\r\n";
        assert_eq!(parse_redirect(ok, "abc").unwrap().unwrap(), "4/0x");
        assert!(parse_redirect(ok, "other").is_none());
        assert!(parse_redirect(b"GET /favicon.ico HTTP/1.1\r\n\r\n", "abc").is_none());
        assert!(parse_redirect(b"GET /?state=abc&error=access_denied HTTP/1.1\r\n\r\n", "abc").unwrap().is_err());
    }

    #[test]
    fn authorize_url_uses_pkce() {
        let account = Account::gmail("g", "a@gmail.com", "", Auth::OAuth);
        let client = OAuthClient { client_id: "cid".into(), client_secret: None };
        // Verifier and challenge from RFC 7636, appendix B.
        let url =
            authorize_url(&GOOGLE, &client, &account, "http://127.0.0.1:1", "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk", "s").unwrap();
        let q: HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(q["code_challenge"], "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        assert_eq!(q["scope"], "https://mail.google.com/");
        assert_eq!(q["access_type"], "offline");
    }

    #[tokio::test]
    async fn loopback_ignores_strays() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let get = |path: &'static str| async move {
            let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            s.write_all(format!("GET {path} HTTP/1.1\r\n\r\n").as_bytes()).await.unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).await.unwrap();
            out
        };
        let (code, _) = tokio::join!(wait_for_code(&listener, "st"), async {
            assert!(get("/favicon.ico").await.contains("404"));
            assert!(get("/?state=st&code=xyz").await.contains("Signed in"));
        });
        assert_eq!(code.unwrap(), "xyz");
    }
}
