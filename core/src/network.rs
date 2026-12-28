//! Unified HTTP client, SOCKS5 loopback bridge, PAC evaluator, and DoH resolver.
//! Shared by both initial metadata probes and transfer workers (R07).

use crate::settings::{DownloadEngineSettings, NetworkSettings, PerHostSetting};
use reqwest::{Client, Proxy, Url};
use serde::Deserialize;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

#[derive(Clone, Debug)]
pub struct TransferPolicy {
    pub host: String,
    pub threads: u32,
    pub user_agent: String,
    pub basic_auth: Option<(String, Option<String>)>,
    pub host_speed_limit: u64,
}

/// Keeps an ephemeral local SOCKS5-to-HTTP/CONNECT bridge alive while a job uses it.
#[derive(Debug)]
pub struct Socks5Bridge {
    pub local_port: u16,
    shutdown_tx: Option<oneshot::Sender<()>>,
}

impl Drop for Socks5Bridge {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

#[derive(Clone, Debug)]
pub struct ResolvedClient {
    pub client: Client,
    pub bridge: Option<Arc<Socks5Bridge>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PacAction {
    Direct,
    Proxy { scheme: String, host: String, port: u16 },
    Socks5 { host: String, port: u16 },
}

#[derive(Deserialize)]
struct DohResponse {
    #[serde(default, rename = "Answer")]
    answer: Vec<DohAnswer>,
}

#[derive(Deserialize)]
struct DohAnswer {
    #[serde(default, rename = "type")]
    record_type: u16,
    #[serde(default)]
    data: String,
}

pub fn extract_host(url_str: &str) -> String {
    Url::parse(url_str)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
        .unwrap_or_default()
}

pub fn resolve_transfer_policy(
    url_str: &str,
    engine: &DownloadEngineSettings,
    per_host: &[PerHostSetting],
) -> TransferPolicy {
    let parsed = Url::parse(url_str).ok();
    let host = parsed
        .as_ref()
        .and_then(|u| u.host_str())
        .map(|h| h.to_ascii_lowercase())
        .unwrap_or_default();
    let host_with_port = parsed
        .as_ref()
        .and_then(|u| u.port().map(|p| format!("{host}:{p}")));

    let matched = per_host.iter().find(|entry| {
        let candidate = entry.host.trim().to_ascii_lowercase();
        !candidate.is_empty()
            && (candidate == host || host_with_port.as_deref() == Some(candidate.as_str()))
    });

    let threads = matched
        .and_then(|m| m.threads)
        .unwrap_or(engine.default_threads)
        .clamp(1, 32);

    let default_ua = if !engine.custom_user_agent.trim().is_empty() {
        engine.custom_user_agent.clone()
    } else {
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36".to_string()
    };

    let user_agent = matched
        .and_then(|m| m.user_agent.as_ref())
        .map(|ua| ua.trim().to_string())
        .filter(|ua| !ua.is_empty())
        .unwrap_or(default_ua);

    let basic_auth = matched.and_then(|m| {
        m.username
            .as_ref()
            .filter(|u| !u.is_empty())
            .map(|u| (u.clone(), m.password.clone()))
    });

    let host_speed_limit = matched.and_then(|m| m.speed_limit).unwrap_or(0);

    TransferPolicy {
        host,
        threads,
        user_agent,
        basic_auth,
        host_speed_limit,
    }
}

fn default_doh_url(network: &NetworkSettings) -> Result<String, String> {
    if let Some(ref custom) = network.doh_url {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.to_string());
        }
    }
    match network.doh_provider.trim().to_ascii_lowercase().as_str() {
        "" | "cloudflare" => Ok("https://cloudflare-dns.com/dns-query".to_string()),
        "google" => Ok("https://dns.google/resolve".to_string()),
        "quad9" => Ok("https://dns.quad9.net:5053/dns-query".to_string()),
        "custom" => Err("DoH provider 'Custom' requires a non-empty doh_url".to_string()),
        other => Err(format!("Unsupported DoH provider '{other}'")),
    }
}

/// Resolves a hostname through DNS-over-HTTPS JSON API (Cloudflare/Google/Quad9/Custom).
pub async fn resolve_via_doh(host: &str, network: &NetworkSettings) -> Result<IpAddr, String> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(ip);
    }

    let endpoint = default_doh_url(network)?;
    #[cfg(feature = "test-harness")]
    {
        let parsed = Url::parse(&endpoint).map_err(|e| format!("Invalid DoH URL: {e}"))?;
        if parsed.host_str() != Some("127.0.0.1") {
            return Err(format!(
                "Isolated test harness restricts DoH URL to 127.0.0.1, got '{endpoint}'"
            ));
        }
    }

    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| format!("Failed to build DoH client: {e}"))?;

    let sep = if endpoint.contains('?') { '&' } else { '?' };
    let query_url = format!("{endpoint}{sep}name={}&type=A", urlencoding::encode(host));

    let resp = client
        .get(&query_url)
        .header("Accept", "application/dns-json")
        .send()
        .await
        .map_err(|e| format!("DoH lookup failed for '{host}': {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("DoH server returned HTTP {} for '{host}'", resp.status()));
    }

    let body: DohResponse = resp
        .json()
        .await
        .map_err(|e| format!("Invalid DoH JSON response for '{host}': {e}"))?;

    // Prefer IPv4 (type 1) then IPv6 (type 28).
    for answer in body.answer.iter().filter(|a| a.record_type == 1) {
        if let Ok(ip) = answer.data.trim().parse::<IpAddr>() {
            return Ok(ip);
        }
    }
    for answer in body.answer.iter().filter(|a| a.record_type == 28) {
        if let Ok(ip) = answer.data.trim().parse::<IpAddr>() {
            return Ok(ip);
        }
    }

    Err(format!("DoH returned no A/AAAA records for '{host}'"))
}

fn glob_match(text: &str, pattern: &str) -> bool {
    let t: Vec<char> = text.to_ascii_lowercase().chars().collect();
    let p: Vec<char> = pattern.to_ascii_lowercase().chars().collect();
    let (mut ti, mut pi) = (0usize, 0usize);
    let (mut star_pi, mut match_ti) = (None, 0usize);

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            ti += 1;
            pi += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            match_ti = ti;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            match_ti += 1;
            ti = match_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn ip_in_net(host: &str, network: &str, mask: &str) -> bool {
    let (Ok(h), Ok(n), Ok(m)) = (
        host.parse::<Ipv4Addr>(),
        network.parse::<Ipv4Addr>(),
        mask.parse::<Ipv4Addr>(),
    ) else {
        return false;
    };
    let hv = u32::from(h);
    let nv = u32::from(n);
    let mv = u32::from(m);
    (hv & mv) == (nv & mv)
}

fn split_args(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(|s| s.trim().trim_matches('"').trim_matches('\'').to_string())
        .collect()
}

fn eval_pac_condition(cond: &str, url: &str, host: &str) -> bool {
    let trimmed = cond.trim();
    if trimmed.is_empty() {
        return false;
    }
    if let Some((lhs, rhs)) = trimmed.split_once("||") {
        return eval_pac_condition(lhs, url, host) || eval_pac_condition(rhs, url, host);
    }
    if let Some((lhs, rhs)) = trimmed.split_once("&&") {
        return eval_pac_condition(lhs, url, host) && eval_pac_condition(rhs, url, host);
    }
    if let Some(inner) = trimmed.strip_prefix('!') {
        return !eval_pac_condition(inner, url, host);
    }
    if let Some(inner) = trimmed.strip_prefix("isPlainHostName(").and_then(|s| s.strip_suffix(')')) {
        let _ = inner;
        return !host.contains('.');
    }
    if let Some(inner) = trimmed.strip_prefix("dnsDomainIs(").and_then(|s| s.strip_suffix(')')) {
        let args = split_args(inner);
        if args.len() == 2 {
            let domain = args[1].to_ascii_lowercase();
            let h = host.to_ascii_lowercase();
            return h == domain || h.ends_with(&format!(".{domain}")) || (domain.starts_with('.') && h.ends_with(&domain));
        }
    }
    if let Some(inner) = trimmed.strip_prefix("localHostOrDomainIs(").and_then(|s| s.strip_suffix(')')) {
        let args = split_args(inner);
        if args.len() == 2 {
            let h = host.to_ascii_lowercase();
            let target = args[1].to_ascii_lowercase();
            return h == target || (!h.contains('.') && target.starts_with(&format!("{h}.")));
        }
    }
    if let Some(inner) = trimmed.strip_prefix("shExpMatch(").and_then(|s| s.strip_suffix(')')) {
        let args = split_args(inner);
        if args.len() == 2 {
            let subject = if args[0].eq_ignore_ascii_case("url") { url } else { host };
            return glob_match(subject, &args[1]);
        }
    }
    if let Some(inner) = trimmed.strip_prefix("isInNet(").and_then(|s| s.strip_suffix(')')) {
        let args = split_args(inner);
        if args.len() == 3 {
            return ip_in_net(host, &args[1], &args[2]);
        }
    }
    false
}

fn parse_pac_directive(raw: &str) -> Result<PacAction, String> {
    for entry in raw.split(';') {
        let token = entry.trim();
        if token.is_empty() {
            continue;
        }
        if token.eq_ignore_ascii_case("DIRECT") {
            return Ok(PacAction::Direct);
        }
        let mut parts = token.split_whitespace();
        let kind = parts.next().unwrap_or("").to_ascii_uppercase();
        let addr = parts.next().unwrap_or("");
        if let Some((h, p_str)) = addr.rsplit_once(':') {
            if let Ok(port) = p_str.parse::<u16>() {
                match kind.as_str() {
                    "PROXY" | "HTTP" => {
                        return Ok(PacAction::Proxy {
                            scheme: "http".to_string(),
                            host: h.trim_matches(['[', ']']).to_string(),
                            port,
                        });
                    }
                    "HTTPS" => {
                        return Ok(PacAction::Proxy {
                            scheme: "https".to_string(),
                            host: h.trim_matches(['[', ']']).to_string(),
                            port,
                        });
                    }
                    "SOCKS5" | "SOCKS" => {
                        return Ok(PacAction::Socks5 {
                            host: h.trim_matches(['[', ']']).to_string(),
                            port,
                        });
                    }
                    _ => {}
                }
            }
        }
    }
    Err(format!("No supported directive found in PAC return value: '{raw}'"))
}

/// Evaluates common `FindProxyForURL(url, host)` PAC scripts without a full JS VM.
pub fn evaluate_pac_script(script: &str, url: &str, host: &str) -> Result<PacAction, String> {
    let mut cleaned = String::with_capacity(script.len());
    for line in script.lines() {
        let without_comment = line.split("//").next().unwrap_or("");
        cleaned.push_str(without_comment);
        cleaned.push(' ');
    }

    let mut pos = 0usize;
    while let Some(rel_if) = cleaned[pos..].find("if") {
        let idx = pos + rel_if;
        let prev_ok = idx == 0 || !cleaned.as_bytes()[idx - 1].is_ascii_alphanumeric();
        let after = cleaned[idx + 2..].trim_start();
        if prev_ok && after.starts_with('(') {
            let cond_start = cleaned[idx + 2..].find('(').unwrap() + idx + 3;
            let mut depth = 1usize;
            let mut cond_end = None;
            for (offset, ch) in cleaned[cond_start..].char_indices() {
                match ch {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            cond_end = Some(cond_start + offset);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            if let Some(ce) = cond_end {
                let cond = &cleaned[cond_start..ce];
                let body_area = cleaned[ce + 1..].trim_start();
                let (ret_scope, next_pos) = if let Some(b_rel) = cleaned[ce + 1..].find('{') {
                    let b_start = ce + 1 + b_rel + 1;
                    if body_area.starts_with('{') {
                        if let Some(b_end_rel) = cleaned[b_start..].find('}') {
                            (&cleaned[b_start..b_start + b_end_rel], b_start + b_end_rel + 1)
                        } else {
                            return Err("Malformed PAC script: unclosed '{'".to_string());
                        }
                    } else if let Some(semi) = cleaned[ce + 1..].find(';') {
                        (&cleaned[ce + 1..ce + 1 + semi + 1], ce + 1 + semi + 1)
                    } else {
                        (&cleaned[ce + 1..], cleaned.len())
                    }
                } else if let Some(semi) = cleaned[ce + 1..].find(';') {
                    (&cleaned[ce + 1..ce + 1 + semi + 1], ce + 1 + semi + 1)
                } else {
                    (&cleaned[ce + 1..], cleaned.len())
                };

                if eval_pac_condition(cond, url, host) {
                    if let Some(val) = extract_return_string(ret_scope) {
                        return parse_pac_directive(&val);
                    }
                }
                pos = next_pos;
                continue;
            }
        }
        pos = idx + 2;
    }

    if let Some(val) = extract_last_return_string(&cleaned) {
        return parse_pac_directive(&val);
    }

    Err("PAC script did not contain a valid return directive".to_string())
}

fn extract_return_string(fragment: &str) -> Option<String> {
    let idx = fragment.find("return")?;
    let rest = fragment[idx + 6..].trim_start();
    let quote = rest.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let inner = &rest[quote.len_utf8()..];
    let end = inner.find(quote)?;
    Some(inner[..end].to_string())
}

fn extract_last_return_string(fragment: &str) -> Option<String> {
    let mut last = None;
    let mut pos = 0;
    while let Some(rel) = fragment[pos..].find("return") {
        let idx = pos + rel;
        if let Some(val) = extract_return_string(&fragment[idx..]) {
            last = Some(val);
        }
        pos = idx + 6;
    }
    last
}

async fn load_pac_script(pac_url: &str) -> Result<String, String> {
    let trimmed = pac_url.trim();
    if trimmed.is_empty() {
        return Err("PAC mode requires a non-empty proxy_pac_url".to_string());
    }

    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        #[cfg(feature = "test-harness")]
        {
            let parsed = Url::parse(trimmed).map_err(|e| format!("Invalid PAC URL: {e}"))?;
            if parsed.host_str() != Some("127.0.0.1") {
                return Err(format!(
                    "Isolated test harness restricts PAC URL to 127.0.0.1, got '{trimmed}'"
                ));
            }
        }
        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(|e| format!("Failed to build PAC fetcher: {e}"))?;
        let resp = client
            .get(trimmed)
            .send()
            .await
            .map_err(|e| format!("Failed to fetch PAC script from '{trimmed}': {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("PAC URL returned HTTP {}", resp.status()));
        }
        return resp
            .text()
            .await
            .map_err(|e| format!("Failed to read PAC script body: {e}"));
    }

    if let Some(path_part) = trimmed.strip_prefix("file:///") {
        let decoded = urlencoding::decode(path_part)
            .map(|c| c.into_owned())
            .unwrap_or_else(|_| path_part.to_string());
        return std::fs::read_to_string(&decoded)
            .map_err(|e| format!("Failed to read PAC file '{decoded}': {e}"));
    }

    std::fs::read_to_string(trimmed)
        .map_err(|e| format!("Failed to read PAC file '{trimmed}': {e}"))
}

async fn socks5_connect(
    socks_host: &str,
    socks_port: u16,
    target_host: &str,
    target_port: u16,
    auth: &Option<(String, String)>,
) -> Result<TcpStream, String> {
    let mut stream = TcpStream::connect((socks_host, socks_port))
        .await
        .map_err(|e| format!("SOCKS5 connect to {socks_host}:{socks_port} failed: {e}"))?;

    // RFC 1928 greeting
    if auth.is_some() {
        stream
            .write_all(&[0x05, 0x02, 0x00, 0x02])
            .await
            .map_err(|e| e.to_string())?;
    } else {
        stream
            .write_all(&[0x05, 0x01, 0x00])
            .await
            .map_err(|e| e.to_string())?;
    }

    let mut method_resp = [0u8; 2];
    stream
        .read_exact(&mut method_resp)
        .await
        .map_err(|e| format!("SOCKS5 greeting reply failed: {e}"))?;
    if method_resp[0] != 0x05 {
        return Err(format!("Invalid SOCKS5 version {}", method_resp[0]));
    }

    match method_resp[1] {
        0x00 => {}
        0x02 => {
            let Some((user, pass)) = auth.as_ref() else {
                return Err("SOCKS5 server requested username/password auth but none provided".to_string());
            };
            let ub = user.as_bytes();
            let pb = pass.as_bytes();
            if ub.len() > 255 || pb.len() > 255 {
                return Err("SOCKS5 credentials exceed 255 bytes".to_string());
            }
            let mut buf = Vec::with_capacity(3 + ub.len() + pb.len());
            buf.push(0x01);
            buf.push(ub.len() as u8);
            buf.extend_from_slice(ub);
            buf.push(pb.len() as u8);
            buf.extend_from_slice(pb);
            stream.write_all(&buf).await.map_err(|e| e.to_string())?;

            let mut auth_resp = [0u8; 2];
            stream
                .read_exact(&mut auth_resp)
                .await
                .map_err(|e| format!("SOCKS5 auth reply failed: {e}"))?;
            if auth_resp[1] != 0x00 {
                return Err("SOCKS5 authentication rejected".to_string());
            }
        }
        other => return Err(format!("SOCKS5 unsupported auth method {other:#x}")),
    }

    // RFC 1928 CONNECT request
    let mut req = vec![0x05, 0x01, 0x00];
    if let Ok(ip) = target_host.parse::<IpAddr>() {
        match ip {
            IpAddr::V4(v4) => {
                req.push(0x01);
                req.extend_from_slice(&v4.octets());
            }
            IpAddr::V6(v6) => {
                req.push(0x04);
                req.extend_from_slice(&v6.octets());
            }
        }
    } else {
        let hb = target_host.as_bytes();
        if hb.len() > 255 {
            return Err("SOCKS5 target hostname exceeds 255 bytes".to_string());
        }
        req.push(0x03);
        req.push(hb.len() as u8);
        req.extend_from_slice(hb);
    }
    req.extend_from_slice(&target_port.to_be_bytes());
    stream.write_all(&req).await.map_err(|e| e.to_string())?;

    let mut hdr = [0u8; 4];
    stream
        .read_exact(&mut hdr)
        .await
        .map_err(|e| format!("SOCKS5 CONNECT reply failed: {e}"))?;
    if hdr[0] != 0x05 || hdr[1] != 0x00 {
        return Err(format!("SOCKS5 CONNECT rejected with code {:#x}", hdr[1]));
    }

    // Consume bound address.
    match hdr[3] {
        0x01 => {
            let mut skip = [0u8; 6];
            stream.read_exact(&mut skip).await.map_err(|e| e.to_string())?;
        }
        0x04 => {
            let mut skip = [0u8; 18];
            stream.read_exact(&mut skip).await.map_err(|e| e.to_string())?;
        }
        0x03 => {
            let mut len = [0u8; 1];
            stream.read_exact(&mut len).await.map_err(|e| e.to_string())?;
            let mut skip = vec![0u8; len[0] as usize + 2];
            stream.read_exact(&mut skip).await.map_err(|e| e.to_string())?;
        }
        other => return Err(format!("SOCKS5 invalid atyp {other:#x}")),
    }

    Ok(stream)
}

fn parse_http_proxy_target(request_line: &str) -> Option<(String, u16, bool)> {
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?;
    let target = parts.next()?;
    if method.eq_ignore_ascii_case("CONNECT") {
        let (h, p) = target.rsplit_once(':')?;
        let port: u16 = p.parse().ok()?;
        Some((h.trim_matches(['[', ']']).to_string(), port, true))
    } else if let Ok(url) = Url::parse(target) {
        let host = url.host_str()?.to_string();
        let port = url.port_or_known_default().unwrap_or(80);
        Some((host, port, false))
    } else {
        None
    }
}

/// Spawns an in-process loopback HTTP/CONNECT proxy that tunnels traffic through RFC 1928 SOCKS5.
pub async fn start_socks5_bridge(
    socks_host: String,
    socks_port: u16,
    auth: Option<(String, String)>,
) -> Result<Arc<Socks5Bridge>, String> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("Failed to bind local SOCKS5 bridge: {e}"))?;
    let local_port = listener
        .local_addr()
        .map_err(|e| e.to_string())?
        .port();
    let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();

    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut shutdown_rx => break,
                accept_res = listener.accept() => {
                    let Ok((mut client_stream, _)) = accept_res else { continue };
                    let sh = socks_host.clone();
                    let a = auth.clone();
                    tokio::spawn(async move {
                        let mut head = Vec::with_capacity(1024);
                        let mut buf = [0u8; 1024];
                        let header_end = loop {
                            let Ok(n) = client_stream.read(&mut buf).await else { return };
                            if n == 0 { return; }
                            head.extend_from_slice(&buf[..n]);
                            if let Some(pos) = head.windows(4).position(|w| w == b"\r\n\r\n") {
                                break pos + 4;
                            }
                            if head.len() > 32 * 1024 { return; }
                        };

                        let header_text = String::from_utf8_lossy(&head[..header_end]);
                        let first_line = header_text.lines().next().unwrap_or("");
                        let Some((target_host, target_port, is_connect)) = parse_http_proxy_target(first_line) else {
                            let _ = client_stream.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
                            return;
                        };

                        let mut remote = match socks5_connect(&sh, socks_port, &target_host, target_port, &a).await {
                            Ok(s) => s,
                            Err(err) => {
                                let msg = format!("HTTP/1.1 502 Bad Gateway\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\n{err}");
                                let _ = client_stream.write_all(msg.as_bytes()).await;
                                return;
                            }
                        };

                        if is_connect {
                            if client_stream.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").await.is_err() {
                                return;
                            }
                            if head.len() > header_end {
                                if remote.write_all(&head[header_end..]).await.is_err() {
                                    return;
                                }
                            }
                        } else {
                            // Forward absolute-URI HTTP request as origin-form over SOCKS5 tunnel.
                            let mut lines = header_text.split("\r\n");
                            let req_line = lines.next().unwrap_or("");
                            let mut rp = req_line.split_whitespace();
                            let method = rp.next().unwrap_or("GET");
                            let full_url = rp.next().unwrap_or("/");
                            let version = rp.next().unwrap_or("HTTP/1.1");
                            let path_and_query = Url::parse(full_url)
                                .ok()
                                .map(|u| {
                                    let mut p = u.path().to_string();
                                    if let Some(q) = u.query() {
                                        p.push('?');
                                        p.push_str(q);
                                    }
                                    p
                                })
                                .unwrap_or_else(|| "/".to_string());
                            let mut forwarded = format!("{method} {path_and_query} {version}\r\n");
                            for line in lines {
                                if line.is_empty() {
                                    continue;
                                }
                                if line.to_ascii_lowercase().starts_with("proxy-connection:") {
                                    continue;
                                }
                                forwarded.push_str(line);
                                forwarded.push_str("\r\n");
                            }
                            forwarded.push_str("\r\n");
                            if remote.write_all(forwarded.as_bytes()).await.is_err() {
                                return;
                            }
                            if head.len() > header_end {
                                if remote.write_all(&head[header_end..]).await.is_err() {
                                    return;
                                }
                            }
                        }

                        let _ = tokio::io::copy_bidirectional(&mut client_stream, &mut remote).await;
                    });
                }
            }
        }
    });

    Ok(Arc::new(Socks5Bridge {
        local_port,
        shutdown_tx: Some(shutdown_tx),
    }))
}

fn manual_auth(network: &NetworkSettings) -> Option<(String, String)> {
    network.proxy_username.as_ref().and_then(|u| {
        if u.is_empty() {
            None
        } else {
            Some((u.clone(), network.proxy_password.clone().unwrap_or_default()))
        }
    })
}

/// Validates and builds the shared HTTP client asynchronously, supporting Direct, System,
/// Manual HTTP/HTTPS/SOCKS5, PAC scripts, and DoH JSON resolution.
pub async fn build_http_client_async(
    url_str: &str,
    engine: &DownloadEngineSettings,
    network: &NetworkSettings,
    policy: &TransferPolicy,
) -> Result<ResolvedClient, String> {
    let target = Url::parse(url_str).map_err(|e| format!("Invalid source URL: {e}"))?;
    let target_host = target.host_str().unwrap_or("").to_string();
    let target_port = target.port_or_known_default().unwrap_or(80);

    #[cfg(feature = "test-harness")]
    {
        if target.scheme() != "http" || target.port().is_none() {
            return Err(format!(
                "Isolated test harness allows http://<host>:<port> only: {url_str}"
            ));
        }
        // Non-127.0.0.1 hostnames are permitted only when DoH resolves them to 127.0.0.1.
        if target.host_str() != Some("127.0.0.1") && !network.dns_mode.eq_ignore_ascii_case("DoH") {
            return Err(format!(
                "Isolated test harness allows http://127.0.0.1:<port> only: {url_str}"
            ));
        }
    }

    let mut builder = Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .user_agent(&policy.user_agent);

    if engine.ignore_ssl_certificates {
        builder = builder.danger_accept_invalid_certs(true);
    }

    #[cfg(feature = "test-harness")]
    {
        builder = builder.redirect(reqwest::redirect::Policy::none());
    }

    if network.dns_mode.eq_ignore_ascii_case("DoH") {
        let resolved_ip = resolve_via_doh(&target_host, network).await?;
        #[cfg(feature = "test-harness")]
        {
            if !resolved_ip.is_loopback() {
                return Err(format!(
                    "Isolated test harness rejected non-loopback DoH answer {resolved_ip}"
                ));
            }
        }
        builder = builder.resolve(&target_host, SocketAddr::new(resolved_ip, target_port));
    } else if !network.dns_mode.trim().is_empty() && !network.dns_mode.eq_ignore_ascii_case("System") {
        return Err(format!("Unsupported DNS mode '{}'", network.dns_mode));
    }

    let mut bridge: Option<Arc<Socks5Bridge>> = None;

    match network.proxy_mode.trim().to_ascii_lowercase().as_str() {
        "" | "direct" => {
            builder = builder.no_proxy();
        }
        "system" => {
            #[cfg(feature = "test-harness")]
            {
                builder = builder.no_proxy();
            }
        }
        "pac" => {
            let pac_url = network.proxy_pac_url.as_deref().unwrap_or("");
            let script = load_pac_script(pac_url).await?;
            match evaluate_pac_script(&script, url_str, &target_host)? {
                PacAction::Direct => {
                    builder = builder.no_proxy();
                }
                PacAction::Proxy { scheme, host, port } => {
                    #[cfg(feature = "test-harness")]
                    if host != "127.0.0.1" {
                        return Err(format!("Isolated test harness restricts PAC proxy to 127.0.0.1, got '{host}'"));
                    }
                    let proxy = Proxy::all(&format!("{scheme}://{host}:{port}"))
                        .map_err(|e| format!("Invalid PAC proxy URL: {e}"))?;
                    builder = builder.proxy(proxy);
                }
                PacAction::Socks5 { host, port } => {
                    #[cfg(feature = "test-harness")]
                    if host != "127.0.0.1" {
                        return Err(format!("Isolated test harness restricts PAC SOCKS5 to 127.0.0.1, got '{host}'"));
                    }
                    let b = start_socks5_bridge(host, port, None).await?;
                    let proxy = Proxy::all(&format!("http://127.0.0.1:{}", b.local_port))
                        .map_err(|e| e.to_string())?;
                    builder = builder.proxy(proxy);
                    bridge = Some(b);
                }
            }
        }
        "manual" => {
            let host = network.proxy_host.trim();
            if host.is_empty() || network.proxy_port == 0 {
                return Err(
                    "Invalid manual proxy configuration: proxy_host and proxy_port are required"
                        .to_string(),
                );
            }
            #[cfg(feature = "test-harness")]
            if host != "127.0.0.1" {
                return Err(format!(
                    "Isolated test harness restricts manual proxy to 127.0.0.1, got '{host}'"
                ));
            }
            let ptype = network.proxy_type.trim().to_ascii_lowercase();
            match ptype.as_str() {
                "" | "http" | "https" => {
                    let scheme = if ptype == "https" { "https" } else { "http" };
                    let proxy_url = format!("{scheme}://{host}:{}", network.proxy_port);
                    let mut proxy = Proxy::all(&proxy_url)
                        .map_err(|e| format!("Invalid proxy URL '{proxy_url}': {e}"))?;
                    if let Some((user, pass)) = manual_auth(network) {
                        proxy = proxy.basic_auth(&user, &pass);
                    }
                    builder = builder.proxy(proxy);
                }
                "socks5" | "socks" => {
                    let b = start_socks5_bridge(
                        host.to_string(),
                        network.proxy_port,
                        manual_auth(network),
                    )
                    .await?;
                    let proxy = Proxy::all(&format!("http://127.0.0.1:{}", b.local_port))
                        .map_err(|e| e.to_string())?;
                    builder = builder.proxy(proxy);
                    bridge = Some(b);
                }
                other => {
                    return Err(format!("Unsupported proxy type '{other}'"));
                }
            }
        }
        other => {
            return Err(format!("Unsupported proxy mode '{other}'"));
        }
    }

    let client = builder
        .build()
        .map_err(|e| format!("Failed to construct HTTP client: {e}"))?;

    Ok(ResolvedClient { client, bridge })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_policy_overrides_threads_and_user_agent() {
        let engine = DownloadEngineSettings {
            default_threads: 8,
            custom_user_agent: "DefaultUA".into(),
            ..DownloadEngineSettings::default()
        };
        let per_host = vec![PerHostSetting {
            host: "127.0.0.1".into(),
            username: Some("alice".into()),
            password: Some("secret".into()),
            user_agent: Some("CustomHostUA".into()),
            threads: Some(1),
            speed_limit: Some(4096),
        }];
        let policy = resolve_transfer_policy("http://127.0.0.1:9999/file.bin", &engine, &per_host);
        assert_eq!(policy.threads, 1);
        assert_eq!(policy.user_agent, "CustomHostUA");
        assert_eq!(policy.host_speed_limit, 4096);
        assert_eq!(policy.basic_auth, Some(("alice".into(), Some("secret".into()))));
    }

    #[test]
    fn pac_evaluator_handles_proxy_socks5_and_direct_rules() {
        let script = r#"
            function FindProxyForURL(url, host) {
                if (dnsDomainIs(host, "internal.local") || isPlainHostName(host)) {
                    return "DIRECT";
                }
                if (shExpMatch(host, "*.socks.test")) {
                    return "SOCKS5 127.0.0.1:1080";
                }
                return "PROXY 127.0.0.1:8888; DIRECT";
            }
        "#;
        assert_eq!(
            evaluate_pac_script(script, "http://api.internal.local/a", "api.internal.local").unwrap(),
            PacAction::Direct
        );
        assert_eq!(
            evaluate_pac_script(script, "http://foo.socks.test/b", "foo.socks.test").unwrap(),
            PacAction::Socks5 { host: "127.0.0.1".into(), port: 1080 }
        );
        assert_eq!(
            evaluate_pac_script(script, "http://example.com/c", "example.com").unwrap(),
            PacAction::Proxy { scheme: "http".into(), host: "127.0.0.1".into(), port: 8888 }
        );
    }

    #[tokio::test]
    async fn invalid_proxy_and_unknown_dns_mode_fail_explicitly() {
        let engine = DownloadEngineSettings::default();
        let policy = resolve_transfer_policy("http://127.0.0.1:8080/a.bin", &engine, &[]);

        let mut net = NetworkSettings::default();
        net.proxy_mode = "Manual".into();
        net.proxy_type = "HTTP".into();
        net.proxy_host = "".into();
        net.proxy_port = 0;
        assert!(build_http_client_async("http://127.0.0.1:8080/a.bin", &engine, &net, &policy).await.is_err());

        net.proxy_mode = "Direct".into();
        net.dns_mode = "BogusDNS".into();
        assert!(build_http_client_async("http://127.0.0.1:8080/a.bin", &engine, &net, &policy).await.is_err());

        net.dns_mode = "System".into();
        net.proxy_mode = "PAC".into();
        net.proxy_pac_url = Some("".into());
        assert!(build_http_client_async("http://127.0.0.1:8080/a.bin", &engine, &net, &policy).await.is_err());
    }
}
