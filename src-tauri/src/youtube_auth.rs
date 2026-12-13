use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const ESSENTIAL_COOKIE_NAMES: &[&str] = &[
    "SAPISID",
    "__Secure-1PAPISID",
    "__Secure-3PAPISID",
    "APISID",
    "SID",
    "HSID",
    "SSID",
    "__Secure-1PSID",
    "__Secure-3PSID",
    "__Secure-1PSIDTS",
    "__Secure-3PSIDTS",
    "__Secure-1PSIDCC",
    "__Secure-3PSIDCC",
    "SIDCC",
    "LOGIN_INFO",
    "PREF",
    "YSC",
    "VISITOR_INFO1_LIVE",
    "VISITOR_PRIVACY_METADATA",
    "SOCS",
    "CONSENT",
    "AEC",
    "NID",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct YouTubeAuthSession {
    pub cookie_header: String,
    pub sapisid: String,
    #[serde(default)]
    pub sapisid_1p: Option<String>,
    #[serde(default)]
    pub sapisid_3p: Option<String>,
    #[serde(default = "default_authuser")]
    pub authuser: String,
    #[serde(default)]
    pub account_name: String,
    #[serde(default)]
    pub account_handle: String,
    #[serde(default)]
    pub account_avatar: String,
    #[serde(default)]
    pub channel_id: String,
    #[serde(default)]
    pub connected_at_ms: u64,
    #[serde(default)]
    pub last_synced_at_ms: u64,
}

fn default_authuser() -> String {
    "0".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct YouTubeAuthStatusDto {
    pub signed_in: bool,
    pub account_name: String,
    pub account_handle: String,
    pub account_avatar: String,
    pub connected_at_ms: u64,
    pub last_synced_at_ms: u64,
}

impl YouTubeAuthSession {
    pub fn to_status_dto(&self) -> YouTubeAuthStatusDto {
        YouTubeAuthStatusDto {
            signed_in: true,
            account_name: self.account_name.clone(),
            account_handle: self.account_handle.clone(),
            account_avatar: self.account_avatar.clone(),
            connected_at_ms: self.connected_at_ms,
            last_synced_at_ms: self.last_synced_at_ms,
        }
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(1_700_000_000)
}

fn sanitize_cookie_token(raw: &str) -> String {
    raw.chars()
        .filter(|&c| c != '\r' && c != '\n' && c != '\0')
        .collect::<String>()
        .trim()
        .to_string()
}

pub fn is_youtube_or_google_domain(domain: &str) -> bool {
    let lower = domain.trim().trim_start_matches('.').to_ascii_lowercase();
    lower == "youtube.com"
        || lower.ends_with(".youtube.com")
        || lower == "google.com"
        || lower.ends_with(".google.com")
}

/// Parses either a raw HTTP `Cookie:` header (`NAME=VAL; ...`) or Netscape `cookies.txt` lines.
pub fn parse_cookie_input(raw: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return map;
    }

    let cleaned = trimmed
        .strip_prefix("Cookie:")
        .or_else(|| trimmed.strip_prefix("cookie:"))
        .unwrap_or(trimmed)
        .trim();

    if cleaned.contains('\t') && cleaned.lines().any(|l| l.split('\t').count() >= 7) {
        for line in cleaned.lines() {
            let l = line.trim();
            if l.is_empty() || l.starts_with('#') {
                continue;
            }
            let cols: Vec<&str> = l.split('\t').collect();
            if cols.len() >= 7 {
                let domain = cols[0].trim();
                if !is_youtube_or_google_domain(domain) {
                    continue;
                }
                let name = sanitize_cookie_token(cols[5]);
                let val = sanitize_cookie_token(cols[6]);
                if !name.is_empty() && !val.is_empty() {
                    map.insert(name, val);
                }
            }
        }
        return map;
    }

    for part in cleaned.split(';') {
        let seg = part.trim();
        if seg.is_empty() {
            continue;
        }
        if let Some((k, v)) = seg.split_once('=') {
            let name = sanitize_cookie_token(k);
            let val = sanitize_cookie_token(v);
            if !name.is_empty() && !val.is_empty() {
                map.insert(name, val);
            }
        }
    }
    map
}

/// Validates and builds a clean `YouTubeAuthSession` from collected YouTube/Google cookies.
pub fn build_session_from_cookies(
    raw_cookies: HashMap<String, String>,
) -> Result<YouTubeAuthSession, String> {
    let mut filtered: BTreeMap<String, String> = BTreeMap::new();
    for (k, v) in raw_cookies {
        let name = sanitize_cookie_token(&k);
        let val = sanitize_cookie_token(&v);
        if name.is_empty() || val.is_empty() {
            continue;
        }
        let is_known = ESSENTIAL_COOKIE_NAMES.contains(&name.as_str())
            || name.starts_with("__Secure-")
            || name.starts_with("SID")
            || name.starts_with("SAPISID");
        if is_known {
            filtered.insert(name, val);
        }
    }

    let sapisid_3p = filtered.get("__Secure-3PAPISID").cloned();
    let sapisid_1p = filtered.get("__Secure-1PAPISID").cloned();
    let sapisid = filtered
        .get("SAPISID")
        .cloned()
        .or_else(|| sapisid_3p.clone())
        .or_else(|| sapisid_1p.clone())
        .ok_or_else(|| {
            "Missing YouTube session cookie (SAPISID / __Secure-3PAPISID). Please complete sign-in first."
                .to_string()
        })?;

    let has_login_cookie = filtered.contains_key("SID")
        || filtered.contains_key("__Secure-3PSID")
        || filtered.contains_key("__Secure-1PSID")
        || filtered.contains_key("LOGIN_INFO");
    if !has_login_cookie {
        return Err("YouTube sign-in session is incomplete (missing SID/LOGIN_INFO).".to_string());
    }

    let cookie_header = filtered
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; ");

    Ok(YouTubeAuthSession {
        cookie_header,
        sapisid,
        sapisid_1p,
        sapisid_3p,
        authuser: "0".to_string(),
        account_name: String::new(),
        account_handle: String::new(),
        account_avatar: String::new(),
        channel_id: String::new(),
        connected_at_ms: now_ms(),
        last_synced_at_ms: 0,
    })
}

/// Computes YouTube's `Authorization: SAPISIDHASH ...` header for authenticated InnerTube calls.
pub fn build_sapisidhash_header(
    session: &YouTubeAuthSession,
    origin: &str,
    timestamp_secs: u64,
) -> String {
    let mut parts = Vec::with_capacity(3);
    let clean_origin = origin.trim_end_matches('/');

    if !session.sapisid.is_empty() {
        let digest = sha1_hex(&format!("{timestamp_secs} {} {clean_origin}", session.sapisid));
        parts.push(format!("SAPISIDHASH {timestamp_secs}_{digest}"));
    }
    if let Some(ref p1) = session.sapisid_1p {
        if !p1.is_empty() && p1 != &session.sapisid {
            let digest = sha1_hex(&format!("{timestamp_secs} {p1} {clean_origin}"));
            parts.push(format!("SAPISID1PHASH {timestamp_secs}_{digest}"));
        }
    }
    if let Some(ref p3) = session.sapisid_3p {
        if !p3.is_empty() {
            let digest = sha1_hex(&format!("{timestamp_secs} {p3} {clean_origin}"));
            parts.push(format!("SAPISID3PHASH {timestamp_secs}_{digest}"));
        }
    }
    parts.join(" ")
}

/// RFC 3174 SHA-1 implementation (used strictly for YouTube SAPISIDHASH request signing).
pub fn sha1_hex(input: &str) -> String {
    let bytes = input.as_bytes();
    let bit_len = (bytes.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(bytes.len() + 72);
    padded.extend_from_slice(bytes);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 80];
        for (i, word_bytes) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word_bytes[0], word_bytes[1], word_bytes[2], word_bytes[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDCu32),
                _ => (b ^ c ^ d, 0xCA62_C1D6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }

        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    format!("{h0:08x}{h1:08x}{h2:08x}{h3:08x}{h4:08x}")
}

pub fn load_session_from_disk(path: &Path) -> Option<YouTubeAuthSession> {
    let text = std::fs::read_to_string(path).ok()?;
    let sess: YouTubeAuthSession = serde_json::from_str(&text).ok()?;
    if sess.sapisid.is_empty() || sess.cookie_header.is_empty() {
        return None;
    }
    Some(sess)
}

pub fn save_session_to_disk(path: &Path, session: &YouTubeAuthSession) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("Create data dir failed: {e}"))?;
    }
    let json = serde_json::to_string_pretty(session)
        .map_err(|e| format!("Serialize session failed: {e}"))?;
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, json.as_bytes()).map_err(|e| format!("Write temp session failed: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, path).map_err(|e| format!("Rename session file failed: {e}"))?;
    Ok(())
}

pub fn delete_session_from_disk(path: &Path) {
    let _ = std::fs::remove_file(path);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_rfc3174_sha1_test_vectors() {
        assert_eq!(sha1_hex(""), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(
            sha1_hex("abc"),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            sha1_hex("abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
    }

    #[test]
    fn parses_header_and_netscape_cookies_and_builds_sapisidhash() {
        let map = parse_cookie_input(
            "Cookie: SAPISID=test_sap; SID=test_sid; __Secure-3PAPISID=test_3p; OTHER=ignore",
        );
        let sess = build_session_from_cookies(map).expect("valid session");
        assert_eq!(sess.sapisid, "test_sap");
        assert_eq!(sess.sapisid_3p.as_deref(), Some("test_3p"));
        assert!(sess.cookie_header.contains("SAPISID=test_sap"));
        assert!(!sess.cookie_header.contains("OTHER=ignore"));

        let auth = build_sapisidhash_header(&sess, "https://music.youtube.com", 1_700_000_000);
        assert!(auth.starts_with("SAPISIDHASH 1700000000_"));
        assert!(auth.contains("SAPISID3PHASH 1700000000_"));

        let netscape = "\
# Netscape HTTP Cookie File\n\
.youtube.com\tTRUE\t/\tTRUE\t1800000000\tSAPISID\tns_sap\n\
.youtube.com\tTRUE\t/\tTRUE\t1800000000\tLOGIN_INFO\tns_login\n\
.evil.com\tTRUE\t/\tTRUE\t1800000000\tSID\tbad_sid\n";
        let ns_map = parse_cookie_input(netscape);
        assert_eq!(ns_map.get("SAPISID").map(String::as_str), Some("ns_sap"));
        assert_eq!(ns_map.get("SID"), None);
    }
}
