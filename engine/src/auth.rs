//! Volatile in-memory credential & Bearer/custom-header store, plus cURL/fetch parser.
//! Secrets NEVER enter SQLite or diagnostic logs.

use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

pub const MAX_CONTEXTS: usize = 128;
pub const MAX_CONTEXT_BYTES: usize = 65_536;
pub const MAX_CONTEXT_RECEIPTS: usize = 10_000;

pub const FORBIDDEN_CUSTOM_HEADERS: &[&str] = &[
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "keep-alive",
    "upgrade",
    "te",
    "trailer",
    "cookie",
    "range",
    "proxy-authorization",
    "proxy-connection",
];

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BrowserCookie {
    pub domain: String,
    #[serde(default = "default_path")]
    pub path: String,
    pub name: String,
    pub value: String,
    #[serde(default)]
    pub secure: bool,
    #[serde(default, rename = "expirationDate")]
    pub expiration_date: Option<f64>,
}

fn default_path() -> String {
    "/".to_owned()
}

#[derive(Clone, Debug, Deserialize)]
pub struct AuthCreateParams {
    pub instance_id: String,
    pub url: String,
    #[serde(default)]
    pub job_id: Option<String>,
    #[serde(default)]
    pub cookies: Vec<BrowserCookie>,
    #[serde(default)]
    pub user_agent: Option<String>,
    #[serde(default)]
    pub referer: Option<String>,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    #[serde(default)]
    pub allowed_header_hosts: Vec<String>,
    #[serde(default = "default_ttl")]
    pub ttl_seconds: u64,
}

fn default_ttl() -> u64 {
    300
}

#[derive(Clone, Debug, Serialize)]
pub struct AuthReference {
    pub reference: String,
    pub instance_id: String,
    pub expires_at: f64,
}

#[derive(Clone)]
pub struct AuthContext {
    pub identity: String,
    pub scope_url: String,
    pub job_id: Option<String>,
    pub expires_at: f64,
    pub cookies: Vec<BrowserCookie>,
    pub user_agent: Option<String>,
    pub referer: Option<String>,
    pub headers: HashMap<String, String>,
    pub allowed_header_hosts: Vec<String>,
}

impl std::fmt::Debug for AuthContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthContext")
            .field("scope_url", &"[redacted]")
            .field("job_id", &self.job_id)
            .field("expires_at", &self.expires_at)
            .field("cookie_count", &self.cookies.len())
            .field("header_names", &self.headers.keys().collect::<Vec<_>>())
            .field("allowed_header_hosts", &self.allowed_header_hosts)
            .finish()
    }
}

#[derive(Debug, Clone)]
pub struct AuthError {
    pub code: &'static str,
    pub message: String,
}

impl AuthError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

pub fn now_epoch_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

fn origin_tuple(raw: &str) -> Option<(String, String, u16)> {
    let parsed = Url::parse(raw).ok()?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    let port = parsed.port_or_known_default()?;
    Some((scheme, host, port))
}

pub fn validate_http_url(raw: &str) -> Result<Url, AuthError> {
    if raw.is_empty() || raw.len() > 16_384 || raw.bytes().any(|b| b < 32 || b == 127) {
        return Err(AuthError::new("BAD_REQUEST", "Media URLs cannot contain control characters"));
    }
    let parsed = Url::parse(raw)
        .map_err(|_| AuthError::new("BAD_REQUEST", "An HTTP(S) URL without embedded credentials is required"))?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(AuthError::new("BAD_REQUEST", "An HTTP(S) URL without embedded credentials is required"));
    }
    Ok(parsed)
}

pub fn validate_custom_headers(headers: &HashMap<String, String>) -> Result<(), AuthError> {
    if headers.len() > 16 {
        return Err(AuthError::new("BAD_REQUEST", "At most 16 custom request headers are allowed"));
    }
    let mut seen = HashSet::new();
    for (name, val) in headers {
        if name.is_empty()
            || name.len() > 64
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
        {
            return Err(AuthError::new("BAD_REQUEST", "Invalid HTTP header name"));
        }
        let lower = name.to_ascii_lowercase();
        if FORBIDDEN_CUSTOM_HEADERS.contains(&lower.as_str())
            || lower.starts_with("sec-fetch-")
            || lower.starts_with("sec-ch-")
            || !seen.insert(lower)
        {
            return Err(AuthError::new(
                "BAD_REQUEST",
                format!("Header '{name}' is not permitted in custom auth headers"),
            ));
        }
        if val.len() > 8192 || val.bytes().any(|b| b < 32 || b == 127) {
            return Err(AuthError::new(
                "BAD_REQUEST",
                "Header values cannot exceed 8192 bytes or contain control characters",
            ));
        }
    }
    Ok(())
}

pub fn validate_allowed_hosts(hosts: &[String]) -> Result<Vec<String>, AuthError> {
    if hosts.len() > 16 {
        return Err(AuthError::new("BAD_REQUEST", "At most 16 allowed header host patterns are supported"));
    }
    let mut cleaned = Vec::with_capacity(hosts.len());
    for raw in hosts {
        let host = raw.trim().to_ascii_lowercase();
        if host.is_empty() || host.len() > 253 || host.bytes().any(|b| b <= 32 || b == 127) {
            return Err(AuthError::new("BAD_REQUEST", "Invalid allowed header host pattern"));
        }
        let candidate = host.strip_prefix("*.").unwrap_or(&host);
        if candidate.is_empty() || candidate.contains('/') || candidate.contains(':') || candidate.contains('*') {
            return Err(AuthError::new(
                "BAD_REQUEST",
                "Allowed header hosts must be hostnames or '*.domain' patterns",
            ));
        }
        cleaned.push(host);
    }
    Ok(cleaned)
}

impl AuthContext {
    pub fn host_allowed_for_headers(&self, target_url: &str) -> bool {
        let Some(src) = origin_tuple(&self.scope_url) else {
            return false;
        };
        let Some(dst) = origin_tuple(target_url) else {
            return false;
        };
        if src == dst {
            return true;
        }
        if self.allowed_header_hosts.is_empty() {
            return false;
        }
        // Never downgrade HTTPS credentials to plain HTTP on a different host.
        if src.0 == "https" && dst.0 != "https" {
            return false;
        }
        for pattern in &self.allowed_header_hosts {
            if let Some(base) = pattern.strip_prefix("*.") {
                if dst.1 == base || dst.1.ends_with(&format!(".{base}")) {
                    return true;
                }
            } else if dst.1 == *pattern {
                return true;
            }
        }
        false
    }

    pub fn build_headers_for_url(&self, target_url: &str) -> HeaderMap {
        let mut map = HeaderMap::new();
        if let Some(ua) = &self.user_agent {
            if let Ok(val) = HeaderValue::from_str(ua) {
                map.insert(reqwest::header::USER_AGENT, val);
            }
        }
        let same_origin = origin_tuple(&self.scope_url) == origin_tuple(target_url);
        let headers_allowed = self.host_allowed_for_headers(target_url);

        if headers_allowed {
            if let Some(referer) = &self.referer {
                if let Ok(val) = HeaderValue::from_str(referer) {
                    map.insert(reqwest::header::REFERER, val);
                }
            }
            for (k, v) in &self.headers {
                if let (Ok(name), Ok(val)) = (HeaderName::from_bytes(k.as_bytes()), HeaderValue::from_str(v)) {
                    map.insert(name, val);
                }
            }
        }

        // Cookies remain strictly scoped to exact origin + secure flag.
        if same_origin && !self.cookies.is_empty() {
            let is_https = target_url.starts_with("https://");
            let cookie_str = self
                .cookies
                .iter()
                .filter(|c| !c.secure || is_https)
                .map(|c| format!("{}={}", c.name, c.value))
                .collect::<Vec<_>>()
                .join("; ");
            if !cookie_str.is_empty() {
                if let Ok(val) = HeaderValue::from_str(&cookie_str) {
                    map.insert(reqwest::header::COOKIE, val);
                }
            }
        }

        map
    }

    /// Encode cookies in Netscape format for optional yt-dlp sidecar usage.
    pub fn netscape_cookies(&self) -> Option<String> {
        if self.cookies.is_empty() {
            return None;
        }
        let mut lines = vec!["# Netscape HTTP Cookie File".to_owned()];
        for c in &self.cookies {
            let include_sub = if c.domain.starts_with('.') { "TRUE" } else { "FALSE" };
            let secure = if c.secure { "TRUE" } else { "FALSE" };
            let expiry = c.expiration_date.map(|e| e as i64).unwrap_or(0);
            lines.push(format!(
                "{}\t{}\t{}\t{}\t{}\t{}\t{}",
                c.domain, include_sub, c.path, secure, expiry, c.name, c.value
            ));
        }
        Some(lines.join("\n"))
    }
}

pub struct CredentialStore {
    instance_id: String,
    contexts: HashMap<String, AuthContext>,
    receipts: HashMap<String, ([u8; 32], AuthReference)>,
}

impl CredentialStore {
    pub fn new(instance_id: String) -> Self {
        Self {
            instance_id,
            contexts: HashMap::new(),
            receipts: HashMap::new(),
        }
    }

    fn prune(&mut self, now: f64) {
        self.contexts.retain(|_, ctx| ctx.expires_at > now);
    }

    pub fn create(&mut self, params: AuthCreateParams, idempotency_key: &str) -> Result<AuthReference, AuthError> {
        let now = now_epoch_secs();
        self.prune(now);

        if params.instance_id != self.instance_id {
            return Err(AuthError::new(
                "AUTH_CONTEXT_EXPIRED",
                "The engine changed; share a fresh browser context",
            ));
        }
        let parsed_url = validate_http_url(&params.url)?;
        let url_host = parsed_url.host_str().unwrap_or_default().to_ascii_lowercase();

        if let Some(ua) = &params.user_agent {
            if ua.is_empty() || ua.len() > 1024 || ua.bytes().any(|b| b < 32 || b == 127) {
                return Err(AuthError::new("BAD_REQUEST", "User agents cannot contain control characters"));
            }
        }
        if let Some(referer) = &params.referer {
            validate_http_url(referer)?;
        }
        validate_custom_headers(&params.headers)?;
        let allowed_hosts = validate_allowed_hosts(&params.allowed_header_hosts)?;

        if !(30..=900).contains(&params.ttl_seconds) {
            return Err(AuthError::new("BAD_REQUEST", "ttl_seconds must be between 30 and 900"));
        }
        if params.cookies.len() > 128 {
            return Err(AuthError::new("BAD_REQUEST", "At most 128 cookies are supported"));
        }

        // Validate cookies belong to target site and are unexpired.
        let mut min_expiry = now + params.ttl_seconds as f64;
        for cookie in &params.cookies {
            for field in [&cookie.domain, &cookie.path, &cookie.name, &cookie.value] {
                if field.bytes().any(|b| matches!(b, 0 | b'\r' | b'\n' | b'\t')) {
                    return Err(AuthError::new("BAD_REQUEST", "Cookie fields cannot contain row separators"));
                }
            }
            let domain = cookie.domain.trim_start_matches('.').to_ascii_lowercase();
            if domain.is_empty() || !(url_host == domain || url_host.ends_with(&format!(".{domain}"))) {
                return Err(AuthError::new(
                    "BAD_REQUEST",
                    "Browser cookies must be fresh and belong to the selected media site",
                ));
            }
            if let Some(exp) = cookie.expiration_date {
                if exp > 0.0 && exp <= now {
                    return Err(AuthError::new(
                        "BAD_REQUEST",
                        "Browser cookies have expired; share a fresh context",
                    ));
                }
                if exp > 0.0 && exp < min_expiry {
                    min_expiry = exp;
                }
            }
        }

        if params.cookies.is_empty()
            && params.user_agent.is_none()
            && params.referer.is_none()
            && params.headers.is_empty()
        {
            return Err(AuthError::new("BAD_REQUEST", "An empty browser context has no request purpose"));
        }

        let canonical_json = serde_json::json!({
            "instance_id": params.instance_id,
            "url": params.url,
            "job_id": params.job_id,
            "cookies": params.cookies,
            "user_agent": params.user_agent,
            "referer": params.referer,
            "headers": params.headers,
            "allowed_header_hosts": allowed_hosts,
            "ttl_seconds": params.ttl_seconds,
        });
        let encoded = serde_json::to_vec(&canonical_json)
            .map_err(|_| AuthError::new("BAD_REQUEST", "Failed to serialize context"))?;
        if encoded.len() > MAX_CONTEXT_BYTES {
            return Err(AuthError::new("MESSAGE_TOO_LARGE", "The browser context exceeds its supported size"));
        }
        let digest: [u8; 32] = Sha256::digest(&encoded).into();

        if let Some((prev_digest, prev_ref)) = self.receipts.get(idempotency_key) {
            if *prev_digest != digest {
                return Err(AuthError::new(
                    "IDEMPOTENCY_CONFLICT",
                    "This key was used for a different browser context",
                ));
            }
            if !self.contexts.contains_key(&prev_ref.reference) {
                return Err(AuthError::new(
                    "AUTH_CONTEXT_EXPIRED",
                    "Share a fresh browser context with a new key",
                ));
            }
            return Ok(prev_ref.clone());
        }

        if self.contexts.len() >= MAX_CONTEXTS || self.receipts.len() >= MAX_CONTEXT_RECEIPTS {
            return Err(AuthError::new(
                "CAPACITY_EXCEEDED",
                "The bounded browser-context capacity has been reached",
            ));
        }

        let mut token_bytes = [0u8; 24];
        getrandom::fill(&mut token_bytes)
            .map_err(|_| AuthError::new("INTERNAL_ERROR", "Entropy generator failed"))?;
        let reference: String = token_bytes.iter().map(|b| format!("{b:02x}")).collect();

        let auth_ref = AuthReference {
            reference: reference.clone(),
            instance_id: self.instance_id.clone(),
            expires_at: min_expiry,
        };
        self.contexts.insert(
            reference.clone(),
            AuthContext {
                identity: reference,
                scope_url: params.url,
                job_id: params.job_id,
                expires_at: min_expiry,
                cookies: params.cookies,
                user_agent: params.user_agent,
                referer: params.referer,
                headers: params.headers,
                allowed_header_hosts: allowed_hosts,
            },
        );
        self.receipts
            .insert(idempotency_key.to_owned(), (digest, auth_ref.clone()));
        Ok(auth_ref)
    }

    pub fn resolve(
        &mut self,
        reference: &str,
        url: &str,
        job_id: Option<&str>,
    ) -> Result<AuthContext, AuthError> {
        let now = now_epoch_secs();
        self.prune(now);
        let Some(ctx) = self.contexts.get(reference) else {
            return Err(AuthError::new(
                "AUTH_CONTEXT_EXPIRED",
                "Share a fresh browser context before continuing",
            ));
        };
        if ctx.scope_url != url || ctx.job_id.as_deref() != job_id {
            return Err(AuthError::new(
                "AUTH_CONTEXT_SCOPE",
                "This browser context belongs to different media or a different job",
            ));
        }
        Ok(ctx.clone())
    }
}

/// Parsed result when a user pastes a `curl ...` command or `fetch(...)` snippet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedRequestSnippet {
    pub url: String,
    pub bearer_token: Option<String>,
    pub referer: Option<String>,
    pub user_agent: Option<String>,
    pub headers: HashMap<String, String>,
}

/// Tokenize shell-style single/double quoted curl arguments cleanly.
fn shell_split(input: &str) -> Vec<String> {
    let cleaned = input.replace("\\\r\n", " ").replace("\\\n", " ");
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut has_token = false;

    for ch in cleaned.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            has_token = true;
            continue;
        }
        if !in_single && ch == '\\' {
            escaped = true;
            continue;
        }
        if !in_double && ch == '\'' {
            in_single = !in_single;
            has_token = true;
            continue;
        }
        if !in_single && ch == '"' {
            in_double = !in_double;
            has_token = true;
            continue;
        }
        if !in_single && !in_double && ch.is_whitespace() {
            if has_token {
                tokens.push(std::mem::take(&mut cur));
                has_token = false;
            }
            continue;
        }
        cur.push(ch);
        has_token = true;
    }
    if has_token {
        tokens.push(cur);
    }
    tokens
}

/// Parse a `curl` command (e.g. copied from Chrome/Firefox DevTools) into URL + Bearer + headers.
pub fn parse_curl_command(raw: &str) -> Option<ParsedRequestSnippet> {
    let trimmed = raw.trim();
    if !trimmed.to_ascii_lowercase().starts_with("curl ") {
        return None;
    }
    let tokens = shell_split(trimmed);
    let mut url: Option<String> = None;
    let mut bearer_token: Option<String> = None;
    let mut referer: Option<String> = None;
    let mut user_agent: Option<String> = None;
    let mut headers = HashMap::new();

    let mut i = 1;
    while i < tokens.len() {
        let tok = tokens[i].as_str();
        match tok {
            "-H" | "--header" => {
                if let Some(val) = tokens.get(i + 1) {
                    if let Some((k, v)) = val.split_once(':') {
                        let key = k.trim();
                        let value = v.trim();
                        let lower = key.to_ascii_lowercase();
                        if lower == "authorization" {
                            if let Some(tok_val) = value.strip_prefix("Bearer ").or_else(|| value.strip_prefix("bearer ")) {
                                bearer_token = Some(tok_val.trim().to_owned());
                            }
                            headers.insert("Authorization".to_owned(), value.to_owned());
                        } else if lower == "referer" || lower == "referrer" {
                            referer = Some(value.to_owned());
                        } else if lower == "user-agent" {
                            user_agent = Some(value.to_owned());
                        } else if !FORBIDDEN_CUSTOM_HEADERS.contains(&lower.as_str())
                            && !lower.starts_with("sec-fetch-")
                            && !lower.starts_with("sec-ch-")
                        {
                            headers.insert(key.to_owned(), value.to_owned());
                        }
                    }
                    i += 2;
                    continue;
                }
            }
            "-e" | "--referer" => {
                if let Some(val) = tokens.get(i + 1) {
                    referer = Some(val.clone());
                    i += 2;
                    continue;
                }
            }
            "-A" | "--user-agent" => {
                if let Some(val) = tokens.get(i + 1) {
                    user_agent = Some(val.clone());
                    i += 2;
                    continue;
                }
            }
            "--url" => {
                if let Some(val) = tokens.get(i + 1) {
                    url = Some(val.clone());
                    i += 2;
                    continue;
                }
            }
            "-X" | "--request" | "-b" | "--cookie" | "-d" | "--data" | "--data-raw" | "--data-binary" => {
                i += 2;
                continue;
            }
            t if t.starts_with("http://") || t.starts_with("https://") => {
                if url.is_none() {
                    url = Some(t.to_owned());
                }
            }
            _ => {}
        }
        i += 1;
    }

    let url = url?;
    validate_http_url(&url).ok()?;
    Some(ParsedRequestSnippet {
        url,
        bearer_token,
        referer,
        user_agent,
        headers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_curl_with_bearer_origin_and_referer() {
        let snippet = r#"curl 'https://cdn.example.com/hls/master.m3u8?exp=999' \
          -H 'Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig' \
          -H 'Origin: https://player.example.com' \
          -H 'Referer: https://player.example.com/watch/42' \
          -H 'X-Playback-Session: sess-123' \
          -H 'Host: ignored.invalid'"#;
        let parsed = parse_curl_command(snippet).expect("should parse curl");
        assert_eq!(parsed.url, "https://cdn.example.com/hls/master.m3u8?exp=999");
        assert_eq!(parsed.bearer_token.as_deref(), Some("eyJhbGciOiJIUzI1NiJ9.payload.sig"));
        assert_eq!(parsed.referer.as_deref(), Some("https://player.example.com/watch/42"));
        assert_eq!(parsed.headers.get("Origin").map(String::as_str), Some("https://player.example.com"));
        assert_eq!(parsed.headers.get("X-Playback-Session").map(String::as_str), Some("sess-123"));
        assert!(!parsed.headers.contains_key("Host"));
    }

    #[test]
    fn host_scoping_protects_bearer_tokens_on_foreign_hosts_and_allows_cdn_wildcards() {
        let mut store = CredentialStore::new("eng-1".into());
        let mut headers = HashMap::new();
        headers.insert("Authorization".into(), "Bearer top-secret".into());
        headers.insert("Origin".into(), "https://app.example.com".into());
        let auth_ref = store
            .create(
                AuthCreateParams {
                    instance_id: "eng-1".into(),
                    url: "https://api.example.com/video/master.m3u8".into(),
                    job_id: None,
                    cookies: vec![],
                    user_agent: Some("VidGrabTest/1.0".into()),
                    referer: Some("https://app.example.com/".into()),
                    headers,
                    allowed_header_hosts: vec!["*.cdn.example.com".into()],
                    ttl_seconds: 120,
                },
                "k-1",
            )
            .expect("valid auth context");

        let ctx = store
            .resolve(&auth_ref.reference, "https://api.example.com/video/master.m3u8", None)
            .expect("resolve");
        assert!(ctx.build_headers_for_url("https://api.example.com/seg1.ts").contains_key("authorization"));
        assert!(ctx.build_headers_for_url("https://edge1.cdn.example.com/seg1.ts").contains_key("authorization"));
        // Plain HTTP downgrade MUST be blocked even on matching CDN host!
        assert!(!ctx.build_headers_for_url("http://edge1.cdn.example.com/seg1.ts").contains_key("authorization"));
        // Foreign domain MUST NOT receive Bearer token!
        assert!(!ctx.build_headers_for_url("https://evil.other.com/track.ts").contains_key("authorization"));
    }
}
