//! DRM support: content keys, Widevine license exchange, manifest metadata
//! and FFmpeg decryption. Klippo decrypts protected streams only with keys the
//! user supplies (a `kid:key` list or a Widevine device file) or with a
//! license the user's own device identity obtains from the site's license
//! server. It never extracts keys from a browser CDM.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use aes::cipher::{BlockDecrypt, BlockEncrypt, KeyInit};
use base64::Engine;
use serde::{Deserialize, Serialize};
use sha1::Sha1;
use sha2::Sha256;

use super::protobuf::{self, Writer};

pub const WIDEVINE_SYSTEM_ID: [u8; 16] = [
    0xed, 0xef, 0x8b, 0xa9, 0x79, 0xd6, 0x4a, 0xce, 0xa3, 0xc8, 0x27, 0xdc, 0xd5, 0x1d, 0x21, 0xed,
];
pub const PLAYREADY_SYSTEM_ID: [u8; 16] = [
    0x9a, 0x04, 0xf0, 0x79, 0x98, 0x40, 0x42, 0x86, 0xab, 0x92, 0xe6, 0x5b, 0xe0, 0x88, 0x5f, 0x95,
];

/// DRM metadata of one stream, from the manifest or the browser extension.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DrmInfo {
    /// `widevine`, `playready`, `fairplay`, `clearkey` or empty.
    pub system: String,
    pub license_url: String,
    #[serde(alias = "headers")]
    pub license_headers: BTreeMap<String, String>,
    /// Base64 PSSH boxes or Widevine PSSH data.
    pub pssh: Vec<String>,
    /// `cenc`, `cbcs`, `cens` or `cbc1`.
    pub scheme: String,
}

impl DrmInfo {
    pub fn is_empty(&self) -> bool {
        self.system.is_empty() && self.license_url.is_empty() && self.pssh.is_empty() && self.license_headers.is_empty() && self.scheme.is_empty()
    }

    /// Keep known values; fill gaps from `other`.
    pub fn merge(&mut self, other: &DrmInfo) {
        if self.system.is_empty() { self.system = other.system.clone(); }
        if self.license_url.is_empty() { self.license_url = other.license_url.clone(); }
        if self.scheme.is_empty() { self.scheme = other.scheme.clone(); }
        for (k, v) in &other.license_headers {
            self.license_headers.entry(k.clone()).or_insert_with(|| v.clone());
        }
        for p in &other.pssh {
            if !p.is_empty() && !self.pssh.contains(p) && self.pssh.len() < 16 { self.pssh.push(p.clone()); }
        }
        if self.system.is_empty() {
            if self.pssh.iter().any(|p| p.contains("widevine") || widevine_pssh_data(p).is_ok()) { self.system = "widevine".into(); }
        }
    }
}

/// One content key. `kid` is 32 hex characters, or empty for a default key.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DrmKey {
    pub kid: String,
    pub key: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DrmKeys {
    pub keys: Vec<DrmKey>,
}

impl DrmKeys {
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    pub fn extend(&mut self, other: &DrmKeys) {
        for key in &other.keys {
            if self.keys.iter().any(|k| k.kid.eq_ignore_ascii_case(&key.kid) && k.key.eq_ignore_ascii_case(&key.key)) { continue; }
            if !key.kid.is_empty() {
                // A KID has one content key in practice; a later license key replaces an older one.
                self.keys.retain(|k| k.kid.is_empty() || !k.kid.eq_ignore_ascii_case(&key.kid));
            }
            self.keys.push(key.clone());
        }
    }

    /// Lines or comma-separated items: `KID:KEY`, `KID=KEY` or a bare `KEY`.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut keys = DrmKeys::default();
        for raw in text.split(['\n', '\r', ',', ';']) {
            let token = raw.trim();
            if token.is_empty() || token.starts_with('#') { continue; }
            let (kid, key) = if let Some((a, b)) = token.split_once('=').or_else(|| token.split_once(':')) {
                (Some(clean_hex(a)), clean_hex(b))
            } else {
                (None, clean_hex(token))
            };
            let key_bytes = hex_bytes(&key).filter(|b| b.len() == 16).ok_or_else(|| format!("Invalid DRM key '{key}': use 32 hex characters."))?;
            let kid = match kid {
                Some(k) => {
                    let b = hex_bytes(&k).filter(|b| b.len() == 16).ok_or_else(|| format!("Invalid key ID '{k}': use 32 hex characters."))?;
                    hex_encode(&b)
                }
                None => String::new(),
            };
            keys.keys.push(DrmKey { kid, key: hex_encode(&key_bytes) });
        }
        Ok(keys)
    }

    pub fn add(&mut self, kid: Option<[u8; 16]>, key: [u8; 16]) {
        let kid = kid.filter(|k| k.iter().any(|b| *b != 0)).map(|k| hex_encode(&k)).unwrap_or_default();
        self.extend(&DrmKeys { keys: vec![DrmKey { kid, key: hex_encode(&key) }] });
    }

    /// FFmpeg input options for the keys. Keys without a KID use `-decryption_key`.
    pub fn ffmpeg_args(&self) -> Result<Vec<String>, String> {
        let mut by_kid = Vec::new();
        let mut bare: Option<String> = None;
        for key in &self.keys {
            let raw = hex_bytes(&strip_hex_prefix(&key.key)).filter(|b| b.len() == 16).ok_or("A DRM key is not 16 bytes.")?;
            let hex = hex_encode(&raw);
            if key.kid.is_empty() {
                bare.get_or_insert(hex);
                continue;
            }
            let kid = hex_bytes(&strip_hex_prefix(&key.kid)).filter(|b| b.len() == 16).ok_or("A DRM key ID is not 16 bytes.")?;
            by_kid.push(format!("{}={hex}", hex_encode(&kid)));
        }
        let mut args = Vec::new();
        if !by_kid.is_empty() {
            args.push("-decryption_keys".to_string());
            args.push(by_kid.join(":"));
        }
        if let Some(key) = bare {
            args.push("-decryption_key".to_string());
            args.push(key);
        }
        if args.is_empty() {
            return Err("No DRM keys are available.".into());
        }
        Ok(args)
    }
}

/// Credentials used to obtain content keys for a protected stream.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DrmOptions {
    pub keys: DrmKeys,
    pub widevine_device: Option<PathBuf>,
}

pub fn strip_hex_prefix(text: &str) -> String {
    text.trim().trim_start_matches("0x").trim_start_matches("0X").replace([' ', '-', '_'], "")
}

fn clean_hex(text: &str) -> String {
    strip_hex_prefix(text)
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 15) as usize] as char);
    }
    out
}

pub fn hex_bytes(text: &str) -> Option<Vec<u8>> {
    let text = strip_hex_prefix(text);
    if text.len() % 2 != 0 || !text.chars().all(|c| c.is_ascii_hexdigit()) { return None; }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok()).collect()
}

fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.is_empty() { return None; }
    for engine in [
        base64::engine::general_purpose::STANDARD,
        base64::engine::general_purpose::STANDARD_NO_PAD,
        base64::engine::general_purpose::URL_SAFE,
        base64::engine::general_purpose::URL_SAFE_NO_PAD,
    ] {
        if let Ok(bytes) = engine.decode(&compact) { return Some(bytes); }
    }
    None
}

// ---------------------------------------------------------------------------
// PSSH boxes
// ---------------------------------------------------------------------------

/// ISO BMFF box slices at the start of `data` (top level only).
fn top_boxes(data: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while at + 8 <= data.len() && out.len() < 1024 {
        let size32 = u32::from_be_bytes(data[at..at + 4].try_into().unwrap()) as usize;
        let (size, header) = if size32 == 1 {
            if at + 16 > data.len() { break; }
            let size64 = u64::from_be_bytes(data[at + 8..at + 16].try_into().unwrap());
            if size64 < 16 || size64 > (data.len() - at) as u64 { break; }
            (size64 as usize, 16)
        } else if size32 == 0 {
            (data.len() - at, 8)
        } else {
            if size32 < 8 || at + size32 > data.len() { break; }
            (size32, 8)
        };
        if header == 8 && size32 == 1 { break; }
        out.push(&data[at..at + size]);
        at += size;
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PsshInfo {
    pub system_id: [u8; 16],
    pub kids: Vec<[u8; 16]>,
    pub data: Vec<u8>,
}

pub fn parse_pssh_box(bytes: &[u8]) -> Option<PsshInfo> {
    if bytes.len() < 32 || &bytes[4..8] != b"pssh" { return None; }
    let version = bytes[8];
    let mut at = 12;
    let system_id: [u8; 16] = bytes.get(at..at + 16)?.try_into().ok()?;
    at += 16;
    let mut kids = Vec::new();
    if version > 0 {
        let count = u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?) as usize;
        at += 4;
        if count > 64 { return None; }
        for _ in 0..count {
            let kid: [u8; 16] = bytes.get(at..at + 16)?.try_into().ok()?;
            kids.push(kid);
            at += 16;
        }
    }
    let len = u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?) as usize;
    at += 4;
    let data = bytes.get(at..at.checked_add(len)?)?.to_vec();
    Some(PsshInfo { system_id, kids, data })
}

/// All `pssh` boxes in an initialization section, segment or MP4 header.
/// Container boxes are searched to a bounded depth.
pub fn pssh_boxes(data: &[u8]) -> Vec<Vec<u8>> {
    const CONTAINERS: [&[u8; 4]; 8] = [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"moof", b"traf", b"mvex"];
    fn collect(data: &[u8], depth: usize, out: &mut Vec<Vec<u8>>) {
        if depth > 6 || out.len() >= 16 { return; }
        for b in top_boxes(data) {
            if b.len() < 8 { continue; }
            if &b[4..8] == b"pssh" {
                if out.len() < 16 { out.push(b.to_vec()); }
            } else if CONTAINERS.iter().any(|c| *c == &b[4..8]) && b.len() > 8 {
                collect(&b[8..], depth + 1, out);
            }
        }
    }
    let mut out = Vec::new();
    collect(data, 0, &mut out);
    out
}

/// Obtain content keys for `info`: user keys first, then a Widevine license
/// request with the configured device when the stream gives a license URL.
/// `init` supplies PSSH boxes when the metadata has none.
pub async fn obtain_keys(
    client: &reqwest::Client,
    request: &super::http::RequestOptions,
    info: &mut DrmInfo,
    options: &DrmOptions,
    init: Option<&[u8]>,
) -> Result<DrmKeys, String> {
    if info.pssh.is_empty() {
        if let Some(bytes) = init {
            use base64::Engine;
            for b in pssh_boxes(bytes) {
                if info.pssh.len() < 16 { info.pssh.push(base64::engine::general_purpose::STANDARD.encode(b)); }
            }
        }
    }
    let mut keys = options.keys.clone();
    let mut license_error = None;
    if let Some(device) = options.widevine_device.as_deref().filter(|p| p.is_file()) {
        if !info.license_url.is_empty() && !info.pssh.is_empty() {
            match request_widevine_keys(client, request, &info.license_url, &info.license_headers, device, &info.pssh).await {
                Ok(licensed) => keys.extend(&licensed),
                Err(error) => license_error = Some(error),
            }
        }
    }
    if keys.is_empty() {
        if let Some(error) = license_error { return Err(format!("DRM license request failed: {error}")); }
        return Err("This stream is DRM-protected. Add content keys (KID:KEY or KEY) in Settings > Downloads > Video streams or %APPDATA%\\Klippo\\drm-keys.txt, add a Widevine device file, or play the video in your browser so Klippo can capture the license request.".into());
    }
    Ok(keys)
}

/// Widevine `WidevinePsshData` bytes from a base64 PSSH box or raw header.
pub fn widevine_pssh_data(entry: &str) -> Result<Vec<u8>, String> {
    let bytes = decode_base64(entry).ok_or("The PSSH value is not valid base64.")?;
    for b in top_boxes(&bytes) {
        if let Some(info) = parse_pssh_box(b) {
            if info.system_id == WIDEVINE_SYSTEM_ID { return Ok(info.data); }
        }
    }
    if bytes.len() >= 8 && &bytes[4..8] == b"pssh" {
        return Err("The PSSH box is not for Widevine.".into());
    }
    if bytes.is_empty() { return Err("The PSSH value is empty.".into()); }
    // A bare WidevinePsshData (WidevineCencHeader) message.
    Ok(bytes)
}

// ---------------------------------------------------------------------------
// Manifest metadata
// ---------------------------------------------------------------------------

/// A small XML scan for DRM elements: returns `(attributes, inner text)` for
/// every element whose name ends with `suffix` (case-insensitive).
fn xml_elements<'a>(xml: &'a str, suffix: &str) -> Vec<(&'a str, &'a str)> {
    let bytes = xml.as_bytes();
    let suffix = suffix.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut at = 0usize;
    while let Some(rel) = xml[at..].find('<') {
        let start = at + rel;
        at = start + 1;
        if at >= bytes.len() { break; }
        if matches!(bytes[at], b'/' | b'!' | b'?') {
            while at < bytes.len() && bytes[at] != b'>' { at += 1; }
            at += 1;
            continue;
        }
        let name_start = at;
        while at < bytes.len() && !bytes[at].is_ascii_whitespace() && !matches!(bytes[at], b'>' | b'/') { at += 1; }
        let name = &xml[name_start..at];
        let self_closing = at < bytes.len() && bytes[at] == b'/';
        let attr_start = at;
        let mut end = at;
        while end < bytes.len() && bytes[end] != b'>' { end += 1; }
        if end >= bytes.len() { break; }
        let attrs = &xml[attr_start..end];
        let open_end = end + 1;
        if name.to_ascii_lowercase().ends_with(&suffix) && !self_closing {
            let rest = &xml[open_end..];
            let (text, next) = match rest.find('<') {
                Some(close) => {
                    let tag = &rest[close..];
                    // Closing tags start with "</" (optional prefix before "pssh" etc.).
                    if tag.starts_with("</") {
                        let close_end = rest[close..].find('>').map(|p| close + p + 1).unwrap_or(rest.len());
                        (rest[..close].trim(), open_end + close_end)
                    } else {
                        ("", open_end)
                    }
                }
                None => (rest.trim(), xml.len()),
            };
            out.push((attrs, text));
            at = next.max(open_end);
        } else {
            at = open_end;
        }
        if out.len() >= 64 { break; }
    }
    out
}

fn xml_attr(attrs: &str, wanted: &str) -> Option<String> {
    let bytes = attrs.as_bytes();
    let mut at = 0usize;
    while at < bytes.len() {
        while at < bytes.len() && (bytes[at].is_ascii_whitespace() || matches!(bytes[at], b'/' | b',')) { at += 1; }
        let name_start = at;
        while at < bytes.len() && !bytes[at].is_ascii_whitespace() && !matches!(bytes[at], b'=' | b'>' | b'/' | b',') { at += 1; }
        let name = &attrs[name_start..at];
        while at < bytes.len() && bytes[at].is_ascii_whitespace() { at += 1; }
        if at >= bytes.len() || bytes[at] != b'=' {
            if name.is_empty() { break; }
            continue;
        }
        at += 1;
        while at < bytes.len() && bytes[at].is_ascii_whitespace() { at += 1; }
        let quote = bytes.get(at).copied().unwrap_or(b'"');
        let value = if matches!(quote, b'"' | b'\'') {
            at += 1;
            let start = at;
            while at < bytes.len() && bytes[at] != quote { at += 1; }
            let v = &attrs[start..at];
            at += 1;
            v
        } else {
            let start = at;
            while at < bytes.len() && !bytes[at].is_ascii_whitespace() && !matches!(bytes[at], b'>' | b',') { at += 1; }
            &attrs[start..at]
        };
        if name.eq_ignore_ascii_case(wanted) {
            return Some(value.replace("&amp;", "&").replace("&quot;", "\"").trim().to_string());
        }
    }
    None
}

/// DRM metadata from a DASH MPD (ContentProtection, cenc:pssh and Laurl).
pub fn drm_from_dash(xml: &str) -> Option<DrmInfo> {
    if !xml.contains("ContentProtection") && !xml.contains("pssh") { return None; }
    let lower = xml.to_ascii_lowercase();
    let mut info = DrmInfo::default();
    if lower.contains("edef8ba9-79d6-4ace-a3c8-27dcd51d21ed") || lower.contains("4146e8ed-b8e9-4f7d-ae3c-0a9e3f2e6a7b") {
        info.system = "widevine".into();
    } else if lower.contains("9a04f079-9840-4286-ab92-e65be0885f95") {
        info.system = "playready".into();
    } else if lower.contains("e2719d58-a985-b3c9-781a-b030af78d30e") {
        info.system = "clearkey".into();
    }
    for (attrs, _) in xml_elements(xml, "ContentProtection") {
        let scheme = xml_attr(attrs, "schemeIdUri").unwrap_or_default().to_ascii_lowercase();
        if scheme.contains("mp4protection") {
            if let Some(v) = xml_attr(attrs, "value") {
                let v = v.to_ascii_lowercase();
                if matches!(v.as_str(), "cenc" | "cbcs" | "cens" | "cbc1") { info.scheme = v; }
            }
        }
    }
    for (_, text) in xml_elements(xml, "pssh") {
        let value: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        if !value.is_empty() && decode_base64(&value).is_some() && info.pssh.len() < 16 { info.pssh.push(value); }
    }
    for (_, text) in xml_elements(xml, "Laurl") {
        let url = text.trim();
        if info.license_url.is_empty() && (url.starts_with("http://") || url.starts_with("https://")) { info.license_url = url.to_string(); }
    }
    if info.is_empty() { None } else { Some(info) }
}

/// DRM metadata from `#EXT-X-KEY` or `#EXT-X-SESSION-KEY` attributes.
pub fn drm_from_hls_attrs(attrs: &str) -> Option<DrmInfo> {
    let method = xml_attr(attrs, "METHOD").unwrap_or_default().to_ascii_uppercase();
    if method == "NONE" || method.is_empty() { return None; }
    let format = xml_attr(attrs, "KEYFORMAT").unwrap_or_else(|| "identity".into());
    if method == "AES-128" && format.eq_ignore_ascii_case("identity") { return None; }
    let f = format.to_ascii_lowercase();
    if !method.starts_with("SAMPLE-AES") && f == "identity" { return None; }
    let mut info = DrmInfo::default();
    if f.contains("edef8ba9") || f.contains("widevine") {
        info.system = "widevine".into();
    } else if f.contains("9a04f079") || f.contains("playready") {
        info.system = "playready".into();
    } else if f.contains("fairplay") || f.contains("skd") {
        info.system = "fairplay".into();
    } else {
        info.system = "unknown".into();
    }
    info.scheme = if method == "SAMPLE-AES-CTR" || method == "SAMPLE-AES-CENC" { "cenc".into() } else { "cbcs".into() };
    if let Some(uri) = xml_attr(attrs, "URI") {
        if uri.to_ascii_lowercase().starts_with("skd://") {
            info.system = "fairplay".into();
        } else if let Some((_, b64)) = uri.split_once(";base64,") {
            let value: String = b64.chars().filter(|c| !c.is_whitespace()).collect();
            if decode_base64(&value).is_some() { info.pssh.push(value); }
        }
    }
    Some(info)
}

// ---------------------------------------------------------------------------
// AES helpers
// ---------------------------------------------------------------------------

fn aes_block(key: &[u8; 16], block: &[u8; 16], encrypt: bool) -> [u8; 16] {
    let cipher = aes::Aes128::new(key.into());
    let mut b = aes::Block::clone_from_slice(block);
    if encrypt { cipher.encrypt_block(&mut b); } else { cipher.decrypt_block(&mut b); }
    let mut out = [0u8; 16];
    out.copy_from_slice(&b);
    out
}

fn xor16(a: &[u8; 16], b: &[u8; 16]) -> [u8; 16] {
    let mut out = [0u8; 16];
    for i in 0..16 { out[i] = a[i] ^ b[i]; }
    out
}

fn shift_left(key: &[u8; 16]) -> [u8; 16] {
    let msb = key[0] & 0x80 != 0;
    let mut out = [0u8; 16];
    for i in 0..16 {
        out[i] = (key[i] << 1) | if i + 1 < 16 { key[i + 1] >> 7 } else { 0 };
    }
    if msb { out[15] ^= 0x87; }
    out
}

/// AES-CMAC (RFC 4493).
fn cmac(key: &[u8; 16], msg: &[u8]) -> [u8; 16] {
    let l = aes_block(key, &[0u8; 16], true);
    let k1 = shift_left(&l);
    let k2 = shift_left(&k1);
    let blocks = msg.len().div_ceil(16).max(1);
    let complete = !msg.is_empty() && msg.len() % 16 == 0;
    let mut x = [0u8; 16];
    for i in 0..blocks.saturating_sub(1) {
        let mut block = [0u8; 16];
        block.copy_from_slice(&msg[i * 16..i * 16 + 16]);
        x = aes_block(key, &xor16(&x, &block), true);
    }
    let start = blocks.saturating_sub(1) * 16;
    let mut last = [0u8; 16];
    if complete {
        last.copy_from_slice(&msg[start..start + 16]);
        last = xor16(&last, &k1);
    } else {
        let rest = msg.get(start..).unwrap_or(&[]);
        last[..rest.len()].copy_from_slice(rest);
        last[rest.len()] = 0x80;
        last = xor16(&last, &k2);
    }
    aes_block(key, &xor16(&x, &last), true)
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    use sha2::Digest as _;
    let mut block = [0u8; 64];
    if key.len() > 64 {
        let digest = Sha256::digest(key);
        block[..32].copy_from_slice(&digest);
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    let mut ipad = [0x36u8; 64];
    for i in 0..64 { ipad[i] ^= block[i]; }
    inner.update(ipad);
    inner.update(data);
    let inner = inner.finalize();
    let mut outer = Sha256::new();
    let mut opad = [0x5cu8; 64];
    for i in 0..64 { opad[i] ^= block[i]; }
    outer.update(opad);
    outer.update(inner);
    outer.finalize().into()
}

fn aes_cbc_decrypt_pkcs7(key: &[u8; 16], iv: &[u8; 16], data: &[u8]) -> Result<Vec<u8>, String> {
    use cbc::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
    cbc::Decryptor::<aes::Aes128>::new(key.into(), iv.into())
        .decrypt_padded_vec_mut::<Pkcs7>(data)
        .map_err(|_| "The license key could not be decrypted.".to_string())
}

fn aes_cbc_encrypt_pkcs7(key: &[u8; 16], iv: &[u8; 16], data: &[u8]) -> Vec<u8> {
    use cbc::cipher::{block_padding::Pkcs7, BlockEncryptMut, KeyIvInit};
    cbc::Encryptor::<aes::Aes128>::new(key.into(), iv.into()).encrypt_padded_vec_mut::<Pkcs7>(data)
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() { return false; }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) { diff |= x ^ y; }
    diff == 0
}

// ---------------------------------------------------------------------------
// Widevine device and license exchange
// ---------------------------------------------------------------------------

/// A license server's service certificate for Widevine privacy mode.
#[derive(Clone)]
pub struct ServiceCertificate {
    pub provider_id: String,
    pub serial: Vec<u8>,
    pub public_key: rsa::RsaPublicKey,
}

/// Parse a SERVICE_CERTIFICATE SignedMessage (or a bare SignedDrmCertificate).
pub fn service_certificate_from_message(message: &[u8]) -> Result<ServiceCertificate, String> {
    use rsa::pkcs1::DecodeRsaPublicKey;
    use rsa::pkcs8::DecodePublicKey;
    use rsa::traits::PublicKeyParts;
    let fields = protobuf::parse(message).ok_or("The license server did not return a service certificate.")?;
    let body = if protobuf::varint(&fields, 1) == Some(5) {
        protobuf::bytes(&fields, 2).ok_or("The service certificate response is empty.")?
    } else {
        message
    };
    let signed = protobuf::parse(body).ok_or("The service certificate is not valid.")?;
    let certificate = protobuf::bytes(&signed, 1).ok_or("The service certificate has no certificate.")?;
    let cert = protobuf::parse(certificate).ok_or("The service certificate is not valid.")?;
    let serial = protobuf::bytes(&cert, 2).unwrap_or(&[]).to_vec();
    let provider_id = protobuf::bytes(&cert, 7).map(|value| String::from_utf8_lossy(value).into_owned()).unwrap_or_default();
    let public = protobuf::bytes(&cert, 4).ok_or("The service certificate has no public key.")?;
    let public_key = rsa::RsaPublicKey::from_pkcs1_der(public).or_else(|_| rsa::RsaPublicKey::from_public_key_der(public))
        .map_err(|_| "The service certificate public key is not valid RSA DER.".to_string())?;
    if public_key.size() < 128 { return Err("The service certificate key is too small.".into()); }
    Ok(ServiceCertificate { provider_id, serial, public_key })
}

/// A Widevine device identity from a `.wvd` file (client ID and RSA key).
#[derive(Clone)]
pub struct WidevineDevice {
    pub device_type: u8,
    pub client_id: Vec<u8>,
    private_key: rsa::RsaPrivateKey,
}

/// State of one license challenge needed to verify and decrypt the response.
pub struct LicenseSession {
    pub request_id: Vec<u8>,
    enc_context: Vec<u8>,
    mac_context: Vec<u8>,
}

impl WidevineDevice {
    pub fn load(path: &Path) -> Result<Self, String> {
        let data = std::fs::read(path).map_err(|e| format!("Could not read the Widevine device file {}. {e}", path.display()))?;
        Self::from_wvd(&data)
    }

    pub fn from_wvd(data: &[u8]) -> Result<Self, String> {
        if data.len() < 10 || &data[..3] != b"WVD" { return Err("The Widevine device file is not a .wvd file.".into()); }
        let version = data[3];
        if version != 1 && version != 2 { return Err(format!("Unsupported .wvd version {version}.")); }
        let device_type = data[4];
        let mut at = 7usize;
        let key_len = u16::from_be_bytes([data[at], data[at + 1]]) as usize;
        at += 2;
        let key_der = data.get(at..at + key_len).ok_or("The .wvd file is incomplete.")?.to_vec();
        at += key_len;
        if at + 2 > data.len() { return Err("The .wvd file is incomplete.".into()); }
        let client_len = u16::from_be_bytes([data[at], data[at + 1]]) as usize;
        at += 2;
        let client_id = data.get(at..at + client_len).ok_or("The .wvd file is incomplete.")?.to_vec();
        let private_key = parse_rsa_private_key(&key_der)?;
        if client_id.is_empty() { return Err("The .wvd file has no client ID.".into()); }
        Ok(Self { device_type, client_id, private_key })
    }

    /// Build a LicenseRequest and the SignedMessage that carries it.
    pub fn license_request(&self, pssh_data: &[u8]) -> Result<(Vec<u8>, LicenseSession), String> {
        self.license_request_all(&[pssh_data.to_vec()])
    }

    /// Build one license request that covers several Widevine PSSH entries
    /// (for example key rotation or separate audio/video key IDs).
    pub fn license_request_all(&self, pssh_datas: &[Vec<u8>]) -> Result<(Vec<u8>, LicenseSession), String> {
        self.build_license_request(pssh_datas, None)
    }

    /// Build a license request in privacy mode: the client ID is encrypted
    /// to the license server's service certificate (provider ID, serial and
    /// RSA public key) instead of being sent in plain text.
    pub fn license_request_encrypted(&self, pssh_datas: &[Vec<u8>], certificate: &ServiceCertificate) -> Result<(Vec<u8>, LicenseSession), String> {
        let mut privacy_key = [0u8; 16];
        let mut iv = [0u8; 16];
        getrandom::fill(&mut privacy_key).map_err(|e| e.to_string())?;
        getrandom::fill(&mut iv).map_err(|e| e.to_string())?;
        let encrypted_client_id = aes_cbc_encrypt_pkcs7(&privacy_key, &iv, &self.client_id);
        let encrypted_privacy_key = certificate.public_key
            .encrypt(&mut rsa::rand_core::OsRng, rsa::Oaep::new::<Sha1>(), &privacy_key)
            .map_err(|_| "Could not encrypt the privacy key with the service certificate.".to_string())?;
        let mut eci = Writer::new();
        eci.bytes(1, certificate.provider_id.as_bytes());
        eci.bytes(2, &certificate.serial);
        eci.bytes(3, &encrypted_client_id);
        eci.bytes(4, &iv);
        eci.bytes(5, &encrypted_privacy_key);
        self.build_license_request(pssh_datas, Some(eci.finish()))
    }

    fn build_license_request(&self, pssh_datas: &[Vec<u8>], encrypted_client_id: Option<Vec<u8>>) -> Result<(Vec<u8>, LicenseSession), String> {
        if pssh_datas.is_empty() { return Err("The stream has no Widevine PSSH data for a license request.".into()); }
        let mut request_id = vec![0u8; 16];
        if self.device_type == 2 {
            // OEMCrypto request IDs are 16 bytes shown as 32 upper-case hex characters.
            let mut raw = [0u8; 16];
            getrandom::fill(&mut raw[..4]).map_err(|e| e.to_string())?;
            raw[12..].copy_from_slice(&1u64.to_le_bytes());
            request_id = hex_encode(&raw).to_ascii_uppercase().into_bytes();
        } else {
            getrandom::fill(&mut request_id).map_err(|e| e.to_string())?;
        }
        let mut nonce_bytes = [0u8; 4];
        getrandom::fill(&mut nonce_bytes).map_err(|e| e.to_string())?;
        let nonce = (u32::from_le_bytes(nonce_bytes) & 0x7fff_ffff).max(1);
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);

        let mut pssh = Writer::new();
        for data in pssh_datas.iter().take(16) {
            if !data.is_empty() { pssh.bytes(1, data); }
        }
        pssh.varint(2, 1); // STREAMING
        pssh.bytes(3, &request_id);
        let mut content = Writer::new();
        content.bytes(1, &pssh.finish());
        let mut request = Writer::new();
        if let Some(encrypted) = encrypted_client_id {
            request.bytes(8, &encrypted);
        } else {
            request.bytes(1, &self.client_id);
        }
        request.bytes(2, &content.finish());
        request.varint(3, 1); // NEW
        request.varint(4, now);
        request.varint(6, 21); // VERSION_2_1
        request.varint(7, u64::from(nonce));
        let request_bytes = request.finish();

        use rsa::signature::{RandomizedSigner, SignatureEncoding};
        let signing_key = rsa::pss::SigningKey::<Sha1>::new(self.private_key.clone());
        let signature = signing_key.sign_with_rng(&mut rsa::rand_core::OsRng, &request_bytes);
        let mut signed = Writer::new();
        signed.varint(1, 1); // LICENSE_REQUEST
        signed.bytes(2, &request_bytes);
        signed.bytes(3, &signature.to_bytes());
        let (enc_context, mac_context) = derive_context(&request_bytes);
        Ok((signed.finish(), LicenseSession { request_id, enc_context, mac_context }))
    }

    /// Verify and decrypt a Widevine license response into content keys.
    pub fn parse_license(&self, session: &LicenseSession, message: &[u8]) -> Result<DrmKeys, String> {
        let fields = protobuf::parse(message).ok_or("The license server response is not a Widevine SignedMessage.")?;
        let kind = protobuf::varint(&fields, 1).unwrap_or(0);
        if kind != 2 {
            return Err(if kind == 3 { "The license server returned an error instead of a license.".into() } else { format!("Unexpected license message type {kind}.") });
        }
        let msg = protobuf::bytes(&fields, 2).ok_or("The license response has no message.")?;
        let signature = protobuf::bytes(&fields, 3).ok_or("The license response is not signed.")?;
        let encrypted_session_key = protobuf::bytes(&fields, 4).ok_or("The license response has no session key.")?;
        let extra = protobuf::bytes(&fields, 9).unwrap_or(&[]);

        let session_key_vec = self.private_key.decrypt(rsa::Oaep::new::<Sha1>(), encrypted_session_key)
            .map_err(|_| "The license session key does not decrypt with this device key.".to_string())?;
        let session_key: [u8; 16] = session_key_vec.as_slice().try_into().map_err(|_| "The license session key has the wrong length.")?;

        let mut enc_input = vec![1u8];
        enc_input.extend_from_slice(&session.enc_context);
        let enc_key = cmac(&session_key, &enc_input);
        let mut mac1 = vec![1u8];
        mac1.extend_from_slice(&session.mac_context);
        let mut mac2 = vec![2u8];
        mac2.extend_from_slice(&session.mac_context);
        let mut mac_key = Vec::with_capacity(32);
        mac_key.extend_from_slice(&cmac(&session_key, &mac1));
        mac_key.extend_from_slice(&cmac(&session_key, &mac2));

        let mut signed_data = extra.to_vec();
        signed_data.extend_from_slice(msg);
        let expected = hmac_sha256(&mac_key, &signed_data);
        if !constant_time_eq(signature, &expected) { return Err("The license signature is not valid for this license request.".into()); }

        let license = protobuf::parse(msg).ok_or("The license response is not a Widevine License message.")?;
        if let Some(id) = protobuf::message(&license, 1) {
            if let Some(request_id) = protobuf::bytes(&id, 1) {
                if !request_id.is_empty() && request_id != session.request_id.as_slice() {
                    return Err("The license belongs to a different request.".into());
                }
            }
        }
        let mut keys = DrmKeys::default();
        for field in license.iter().filter(|f| f.number == 3) {
            let protobuf::Value::Bytes(container) = &field.value else { continue };
            let Some(kc) = protobuf::parse(container) else { continue };
            let key_type = protobuf::varint(&kc, 4).unwrap_or(2);
            // 2 = CONTENT. Signing and key-control entries do not decrypt media.
            if key_type != 2 { continue; }
            let Some(iv) = protobuf::bytes(&kc, 2) else { continue };
            let Some(key_cipher) = protobuf::bytes(&kc, 3) else { continue };
            if iv.len() != 16 || key_cipher.is_empty() { continue; }
            let iv: [u8; 16] = iv.try_into().unwrap();
            let plain = aes_cbc_decrypt_pkcs7(&enc_key, &iv, key_cipher)?;
            let key: [u8; 16] = plain.as_slice().try_into().map_err(|_| "A license content key has the wrong length.")?;
            let kid = protobuf::bytes(&kc, 1).unwrap_or(&[]);
            let mut kid16 = [0u8; 16];
            let take = kid.len().min(16);
            kid16[..take].copy_from_slice(&kid[..take]);
            if kid.len() > 16 { return Err("A license key ID has the wrong length.".into()); }
            keys.add(Some(kid16), key);
        }
        if keys.is_empty() { return Err("The license response contained no content keys.".into()); }
        Ok(keys)
    }

    /// Write a `.wvd` file from this device (used by tests and device tools).
    pub fn to_wvd(&self) -> Result<Vec<u8>, String> {
        use rsa::pkcs1::EncodeRsaPrivateKey;
        use rsa::pkcs8::EncodePrivateKey;
        let key = self.private_key.to_pkcs8_der().map(|d| d.as_bytes().to_vec())
            .or_else(|_| self.private_key.to_pkcs1_der().map(|d| d.as_bytes().to_vec()))
            .map_err(|e| format!("Cannot encode device key: {e}"))?;
        if key.len() > u16::MAX as usize || self.client_id.len() > u16::MAX as usize { return Err("Device data is too large.".into()); }
        let mut out = Vec::new();
        out.extend_from_slice(b"WVD");
        out.push(2);
        out.push(self.device_type);
        out.push(3); // security level
        out.push(0); // flags
        out.extend_from_slice(&(key.len() as u16).to_be_bytes());
        out.extend_from_slice(&key);
        out.extend_from_slice(&(self.client_id.len() as u16).to_be_bytes());
        out.extend_from_slice(&self.client_id);
        Ok(out)
    }

    #[cfg(test)]
    pub fn test_device(client_id: Vec<u8>, private_key: rsa::RsaPrivateKey) -> Self {
        Self { device_type: 1, client_id, private_key }
    }
}

fn parse_rsa_private_key(der: &[u8]) -> Result<rsa::RsaPrivateKey, String> {
    use rsa::pkcs1::DecodeRsaPrivateKey;
    use rsa::pkcs8::DecodePrivateKey;
    if let Ok(key) = rsa::RsaPrivateKey::from_pkcs8_der(der) { return Ok(key); }
    rsa::RsaPrivateKey::from_pkcs1_der(der).map_err(|_| "The .wvd private key is not valid RSA DER.".into())
}

fn derive_context(message: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let mut enc = b"ENCRYPTION\0".to_vec();
    enc.extend_from_slice(message);
    enc.extend_from_slice(&(128u32).to_be_bytes());
    let mut mac = b"AUTHENTICATION\0".to_vec();
    mac.extend_from_slice(message);
    mac.extend_from_slice(&(512u32).to_be_bytes());
    (enc, mac)
}

// ---------------------------------------------------------------------------
// Network and FFmpeg
// ---------------------------------------------------------------------------

async fn post_license(
    client: &reqwest::Client, request: &super::http::RequestOptions, license_url: &str,
    headers: &BTreeMap<String, String>, body: Vec<u8>,
) -> Result<Vec<u8>, String> {
    let mut rb = request.post(client, license_url);
    for (name, value) in headers {
        let name = name.trim();
        if name.is_empty() || name.len() > 128 || value.len() > 8192 { continue; }
        let lower = name.to_ascii_lowercase();
        if matches!(lower.as_str(), "host" | "content-length" | "connection" | "transfer-encoding" | "accept-encoding" | "range") { continue; }
        rb = rb.header(name, value.as_str());
    }
    let response = rb.header(reqwest::header::CONTENT_TYPE, "application/octet-stream").body(body).send().await
        .map_err(|e| format!("The license server could not be reached. {}", super::http::describe_error(&e)))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("The license server refused the request (HTTP {}). Check the license URL, sign-in and device.", status.as_u16()));
    }
    if response.content_length().is_some_and(|n| n > 4 * 1024 * 1024) { return Err("The license response is too large.".into()); }
    let bytes = response.bytes().await.map_err(|e| super::http::describe_error(&e))?;
    if bytes.len() > 4 * 1024 * 1024 { return Err("The license response is too large.".into()); }
    Ok(bytes.to_vec())
}

/// Ask the license server for content keys with a Widevine device identity.
/// Plain client ID is tried first; servers that require privacy mode are
/// retried with the service certificate they offer.
pub async fn request_widevine_keys(
    client: &reqwest::Client,
    request: &super::http::RequestOptions,
    license_url: &str,
    headers: &BTreeMap<String, String>,
    device_path: &Path,
    pssh_entries: &[String],
) -> Result<DrmKeys, String> {
    let device = WidevineDevice::load(device_path)?;
    let mut pssh_datas: Vec<Vec<u8>> = Vec::new();
    for entry in pssh_entries {
        if let Ok(data) = widevine_pssh_data(entry) {
            if !data.is_empty() && !pssh_datas.contains(&data) && pssh_datas.len() < 16 { pssh_datas.push(data); }
        }
    }
    if pssh_datas.is_empty() { return Err("The stream has no Widevine PSSH for the license request.".into()); }
    let (body, session) = device.license_request_all(&pssh_datas)?;
    let first_error = match post_license(client, request, license_url, headers, body).await {
        Ok(bytes) => match device.parse_license(&session, &bytes) {
            Ok(keys) => return Ok(keys),
            Err(error) => error,
        },
        Err(error) => error,
    };
    // Privacy mode: ask for the service certificate and encrypt the client ID to it.
    let certificate_bytes = post_license(client, request, license_url, headers, vec![0x08, 0x04]).await.unwrap_or_default();
    let certificate = match service_certificate_from_message(&certificate_bytes) {
        Ok(certificate) => certificate,
        Err(_) => return Err(first_error),
    };
    let (private_body, private_session) = device.license_request_encrypted(&pssh_datas, &certificate)?;
    let response = post_license(client, request, license_url, headers, private_body).await.map_err(|_| first_error.clone())?;
    device.parse_license(&private_session, &response).map_err(|_| first_error)
}

/// Decrypt an encrypted fragmented MP4 with FFmpeg (`mov` demuxer keys).
/// `ffmpeg` uses the same setting as other Klippo video tools.
pub async fn decrypt_media(ffmpeg: &str, input: &Path, output: &Path, keys: &DrmKeys) -> Result<(), String> {
    let args = keys.ffmpeg_args()?;
    let mut cmd = crate::core::video::tools::command(ffmpeg, "ffmpeg")?;
    cmd.args(["-hide_banner", "-nostdin", "-v", "error", "-y"]);
    for arg in args { cmd.arg(arg); }
    cmd.arg("-i").arg(input);
    cmd.args(["-map", "0", "-c", "copy", "-movflags", "+faststart"]).arg(output);
    let status = cmd.status().await.map_err(|e| format!("Cannot start FFmpeg. {e}"))?;
    if !status.success() {
        let _ = tokio::fs::remove_file(output).await;
        return Err("FFmpeg could not decrypt this stream. Check the content keys and use a fragmented MP4 stream. Encrypted MPEG-TS streams need the browser tab recorder.".into());
    }
    let size = tokio::fs::metadata(output).await.map(|m| m.len()).unwrap_or(0);
    if size == 0 {
        let _ = tokio::fs::remove_file(output).await;
        return Err("FFmpeg did not write a decrypted file.".into());
    }
    Ok(())
}

/// Default DRM credentials: keys from settings and, when set, a `.wvd` file.
pub fn default_device_path(app_data: &Path) -> PathBuf {
    app_data.join("widevine").join("device.wvd")
}

pub fn default_keys_path(app_data: &Path) -> PathBuf {
    app_data.join("drm-keys.txt")
}

/// Read `KID:KEY` lines from a file when it exists.
pub fn load_keys_file(path: &Path) -> DrmKeys {
    match std::fs::read_to_string(path) {
        Ok(text) => DrmKeys::parse(&text).unwrap_or_default(),
        Err(_) => DrmKeys::default(),
    }
}

/// Keys from the settings field and `drm-keys.txt` in the Klippo profile.
pub fn settings_keys(video: &crate::core::video::Preferences, app_data: &Path) -> DrmKeys {
    let mut keys = DrmKeys::parse(&video.drm_keys).unwrap_or_default();
    keys.extend(&load_keys_file(&default_keys_path(app_data)));
    keys
}

/// The configured `.wvd` file, else `%APPDATA%\Klippo\widevine\device.wvd`.
pub fn settings_device(video: &crate::core::video::Preferences, app_data: &Path) -> Option<PathBuf> {
    let configured = video.widevine_device.trim().trim_matches('"');
    if !configured.is_empty() {
        let path = PathBuf::from(configured);
        return path.is_file().then_some(path);
    }
    let fallback = default_device_path(app_data);
    fallback.is_file().then_some(fallback)
}

/// True when Klippo has content keys or a Widevine device for protected streams.
pub fn credentials_available(video: &crate::core::video::Preferences, app_data: &Path) -> bool {
    !settings_keys(video, app_data).is_empty() || settings_device(video, app_data).is_some()
}

/// Keep bounded, safe DRM metadata from an extension message.
pub fn sanitize(info: &DrmInfo) -> Option<DrmInfo> {
    let system = match info.system.to_ascii_lowercase().as_str() {
        "widevine" => "widevine",
        "playready" => "playready",
        "fairplay" => "fairplay",
        "clearkey" => "clearkey",
        _ => "",
    };
    let license_url = if (info.license_url.starts_with("http://") || info.license_url.starts_with("https://")) && info.license_url.len() <= 2048 {
        info.license_url.clone()
    } else {
        String::new()
    };
    let scheme = match info.scheme.to_ascii_lowercase().as_str() {
        "cenc" | "cbcs" | "cens" | "cbc1" => info.scheme.to_ascii_lowercase(),
        _ => String::new(),
    };
    let mut license_headers = BTreeMap::new();
    for (k, v) in &info.license_headers {
        if license_headers.len() >= 32 { break; }
        let name = k.trim();
        if name.is_empty() || name.len() > 128 || v.len() > 8192 || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b)) { continue; }
        license_headers.insert(name.to_string(), v.clone());
    }
    let mut pssh = Vec::new();
    for entry in &info.pssh {
        if pssh.len() >= 16 { break; }
        if entry.len() <= 131_072 && decode_base64(entry).is_some() { pssh.push(entry.clone()); }
    }
    let out = DrmInfo { system: system.to_string(), license_url, license_headers, pssh, scheme };
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_pssh() -> Vec<u8> {
        // WidevinePsshData { key_id: 00112233445566778899aabbccddeeff }
        let mut w = Writer::new();
        w.bytes(2, &hex_bytes("00112233445566778899aabbccddeeff").unwrap());
        w.finish()
    }

    fn wvd_box(pssh_data: &[u8]) -> String {
        let mut out = Vec::new();
        let mut body = Vec::new();
        body.extend_from_slice(&[0, 0, 0, 0]); // version + flags
        body.extend_from_slice(&WIDEVINE_SYSTEM_ID);
        body.extend_from_slice(&(pssh_data.len() as u32).to_be_bytes());
        body.extend_from_slice(pssh_data);
        let size = (body.len() + 8) as u32;
        out.extend_from_slice(&size.to_be_bytes());
        out.extend_from_slice(b"pssh");
        out.extend_from_slice(&body);
        base64::engine::general_purpose::STANDARD.encode(out)
    }

    #[test]
    fn key_list_accepts_kid_key_pairs_and_bare_keys() {
        let keys = DrmKeys::parse("00112233445566778899aabbccddeeff:ffeeddccbbaa99887766554433221100\n# comment\n0102030405060708090a0b0c0d0e0f10=1112131415161718191a1b1c1d1e1f20, aabbccddeeff00112233445566778899").unwrap();
        assert_eq!(keys.keys.len(), 3);
        assert_eq!(keys.keys[0].kid, "00112233445566778899aabbccddeeff");
        assert_eq!(keys.keys[2].kid, "");
        let args = keys.ffmpeg_args().unwrap();
        assert_eq!(args[0], "-decryption_keys");
        assert!(args[1].contains("00112233445566778899aabbccddeeff=ffeeddccbbaa99887766554433221100"));
        assert_eq!(args[2], "-decryption_key");
        assert_eq!(args[3], "aabbccddeeff00112233445566778899");
        assert!(DrmKeys::parse("nope").is_err());
        assert!(DrmKeys::parse("00112233445566778899aabbccddeeff:1234").is_err());
    }

    #[test]
    fn pssh_boxes_and_manifest_metadata_are_parsed() {
        let data = test_pssh();
        let entry = wvd_box(&data);
        assert_eq!(widevine_pssh_data(&entry).unwrap(), data);
        let raw = base64::engine::general_purpose::STANDARD.encode(&data);
        assert_eq!(widevine_pssh_data(&raw).unwrap(), data);
        let full = base64::engine::general_purpose::STANDARD.decode(&entry).unwrap();
        assert_eq!(pssh_boxes(&full), vec![full.clone()]);
        let info = parse_pssh_box(&full).unwrap();
        assert_eq!(info.system_id, WIDEVINE_SYSTEM_ID);
        assert_eq!(info.data, data);

        let mpd = format!(r#"<MPD><Period><AdaptationSet mimeType="video/mp4"><ContentProtection schemeIdUri="urn:mpeg:dash:mp4protection:2011" value="cenc"/><ContentProtection schemeIdUri="urn:uuid:EDEF8BA9-79D6-4ACE-A3C8-27DCD51D21ED"><cenc:pssh>{entry}</cenc:pssh></ContentProtection><ContentProtection schemeIdUri="urn:uuid:xxxx"><dashif:Laurl>https://license.example/wv</dashif:Laurl></ContentProtection></AdaptationSet></Period></MPD>"#);
        let drm = drm_from_dash(&mpd).unwrap();
        assert_eq!(drm.system, "widevine");
        assert_eq!(drm.scheme, "cenc");
        assert_eq!(drm.pssh, vec![entry.clone()]);
        assert_eq!(drm.license_url, "https://license.example/wv");

        let hls = format!(r#"METHOD=SAMPLE-AES,URI="data:text/plain;base64,{entry}",KEYFORMAT="urn:uuid:edef8ba9-79d6-4ace-a3c8-27dcd51d21ed",IV=0x1"#);
        let info = drm_from_hls_attrs(&hls).unwrap();
        assert_eq!(info.system, "widevine");
        assert_eq!(info.scheme, "cbcs");
        assert_eq!(info.pssh, vec![entry]);
        assert!(drm_from_hls_attrs("METHOD=AES-128,URI=\"key.bin\"").is_none());
    }

    #[test]
    fn cmac_matches_rfc_4493() {
        let key: [u8; 16] = hex_bytes("2b7e151628aed2a6abf7158809cf4f3c").unwrap().try_into().unwrap();
        let empty: [u8; 16] = hex_bytes("bb1d6929e95937287fa37d129b756746").unwrap().try_into().unwrap();
        let msg: [u8; 16] = hex_bytes("6bc1bee22e409f96e93d7e117393172a").unwrap().try_into().unwrap();
        let m16: [u8; 16] = hex_bytes("070a16b46b4d4144f79bdd9dd04a287c").unwrap().try_into().unwrap();
        let msg40: Vec<u8> = hex_bytes("6bc1bee22e409f96e93d7e117393172aae2d8a571e03ac9c9eb76fac45af8e5130c81c46a35ce411").unwrap();
        let m40: [u8; 16] = hex_bytes("dfa66747de9ae63030ca32611497c827").unwrap().try_into().unwrap();
        assert_eq!(cmac(&key, &[]), empty);
        assert_eq!(cmac(&key, &msg), m16);
        assert_eq!(cmac(&key, &msg40), m40);
    }

    #[test]
    fn widevine_license_request_verifies_and_decrypts_keys() {
        let key = rsa::RsaPrivateKey::new(&mut rsa::rand_core::OsRng, 2048).unwrap();
        let device = WidevineDevice::test_device(b"client-id-blob".to_vec(), key.clone());
        let (challenge, session) = device.license_request(&test_pssh()).unwrap();
        let signed = protobuf::parse(&challenge).unwrap();
        assert_eq!(protobuf::varint(&signed, 1), Some(1));
        let request = protobuf::bytes(&signed, 2).unwrap();
        let signature = protobuf::bytes(&signed, 3).unwrap();
        let public = rsa::RsaPublicKey::from(&key);
        let verify = rsa::pss::VerifyingKey::<Sha1>::new(public.clone());
        use rsa::signature::Verifier;
        let sig = rsa::pss::Signature::try_from(signature).unwrap();
        verify.verify(request, &sig).unwrap();

        // Several Widevine PSSH entries travel in one license request.
        let (multi, _) = device.license_request_all(&[vec![1, 2, 3], vec![4, 5, 6]]).unwrap();
        let multi_signed = protobuf::parse(&multi).unwrap();
        let multi_request = protobuf::parse(protobuf::bytes(&multi_signed, 2).unwrap()).unwrap();
        let content = protobuf::message(&multi_request, 2).unwrap();
        let pssh_data = protobuf::message(&content, 1).unwrap();
        let pssh_values: Vec<&[u8]> = pssh_data.iter().filter_map(|f| match (&f.value, f.number) { (protobuf::Value::Bytes(b), 1) => Some(b.as_slice()), _ => None }).collect();
        assert_eq!(pssh_values, vec![&[1u8, 2, 3][..], &[4u8, 5, 6][..]]);

        // Build a license response like a Widevine server.
        let session_key = [7u8; 16];
        let enc_key = {
            let mut input = vec![1u8];
            input.extend_from_slice(&session.enc_context);
            cmac(&session_key, &input)
        };
        let content_key = hex_bytes("00112233445566778899aabbccddeeff").unwrap();
        let kid = hex_bytes("ffeeddccbbaa99887766554433221100").unwrap();
        let iv = [3u8; 16];
        let encrypted_key = aes_cbc_encrypt_pkcs7(&enc_key, &iv, &content_key);
        let mut kc = Writer::new();
        kc.bytes(1, &kid);
        kc.bytes(2, &iv);
        kc.bytes(3, &encrypted_key);
        kc.varint(4, 2);
        let mut id = Writer::new();
        id.bytes(1, &session.request_id);
        let mut license = Writer::new();
        license.bytes(1, &id.finish());
        license.bytes(3, &kc.finish());
        let license_bytes = license.finish();
        let mut mac_key = Vec::new();
        let mut mac1 = vec![1u8]; mac1.extend_from_slice(&session.mac_context);
        let mut mac2 = vec![2u8]; mac2.extend_from_slice(&session.mac_context);
        mac_key.extend_from_slice(&cmac(&session_key, &mac1));
        mac_key.extend_from_slice(&cmac(&session_key, &mac2));
        let signature = hmac_sha256(&mac_key, &license_bytes);
        let wrapped = public.encrypt(&mut rsa::rand_core::OsRng, rsa::Oaep::new::<Sha1>(), &session_key).unwrap();
        let mut response = Writer::new();
        response.varint(1, 2);
        response.bytes(2, &license_bytes);
        response.bytes(3, &signature);
        response.bytes(4, &wrapped);
        let keys = device.parse_license(&session, &response.finish()).unwrap();
        assert_eq!(keys.keys.len(), 1);
        assert_eq!(keys.keys[0].kid, "ffeeddccbbaa99887766554433221100");
        assert_eq!(keys.keys[0].key, "00112233445566778899aabbccddeeff");

        // A damaged signature is rejected.
        let mut bad = response.finish();
        let last = bad.len() - 60;
        bad[last] ^= 1;
        assert!(device.parse_license(&session, &bad).is_err());

        // The .wvd round trip keeps the same identity and key.
        let wvd = device.to_wvd().unwrap();
        let again = WidevineDevice::from_wvd(&wvd).unwrap();
        assert_eq!(again.client_id, device.client_id);
        assert_eq!(again.to_wvd().unwrap(), wvd);
    }

    #[test]
    fn privacy_mode_encrypts_the_client_id_with_the_service_certificate() {
        use rsa::pkcs1::EncodeRsaPublicKey;
        let device_key = rsa::RsaPrivateKey::new(&mut rsa::rand_core::OsRng, 2048).unwrap();
        let service_key = rsa::RsaPrivateKey::new(&mut rsa::rand_core::OsRng, 2048).unwrap();
        let device = WidevineDevice::test_device(b"client-identification".to_vec(), device_key);
        let mut cert = Writer::new();
        cert.bytes(2, &[1u8; 16]); // serial number
        cert.bytes(4, rsa::RsaPublicKey::from(&service_key).to_pkcs1_der().unwrap().as_bytes());
        cert.bytes(7, b"service.example");
        let mut signed_cert = Writer::new();
        signed_cert.bytes(1, &cert.finish());
        let mut message = Writer::new();
        message.varint(1, 5);
        message.bytes(2, &signed_cert.finish());
        let parsed = service_certificate_from_message(&message.finish()).unwrap();
        assert_eq!(parsed.provider_id, "service.example");
        assert_eq!(parsed.serial, vec![1u8; 16]);
        let (body, _) = device.license_request_encrypted(&[vec![1, 2, 3]], &parsed).unwrap();
        let signed = protobuf::parse(&body).unwrap();
        let request = protobuf::parse(protobuf::bytes(&signed, 2).unwrap()).unwrap();
        assert!(protobuf::bytes(&request, 1).is_none(), "plain client ID must not be sent in privacy mode");
        let eci = protobuf::parse(protobuf::bytes(&request, 8).unwrap()).unwrap();
        assert_eq!(protobuf::bytes(&eci, 1).unwrap(), b"service.example");
        assert_eq!(protobuf::bytes(&eci, 2).unwrap(), &[1u8; 16]);
        let iv: [u8; 16] = protobuf::bytes(&eci, 4).unwrap().try_into().unwrap();
        let wrapped = protobuf::bytes(&eci, 5).unwrap();
        let privacy_key_vec = service_key.decrypt(rsa::Oaep::new::<Sha1>(), wrapped).unwrap();
        let privacy_key: [u8; 16] = privacy_key_vec.as_slice().try_into().unwrap();
        let decrypted = aes_cbc_decrypt_pkcs7(&privacy_key, &iv, protobuf::bytes(&eci, 3).unwrap()).unwrap();
        assert_eq!(decrypted, b"client-identification");
    }

    #[tokio::test]
    async fn ffmpeg_decrypts_a_cenc_file_when_available() {
        let Some(ffmpeg) = crate::core::video::tools::locate("", "ffmpeg") else { return };
        let dir = tempfile::tempdir().unwrap();
        let plain = dir.path().join("plain.mp4");
        let enc = dir.path().join("enc.mp4");
        let dec = dir.path().join("dec.mp4");
        let kid = "00112233445566778899aabbccddeeff";
        let key = "ffeeddccbbaa99887766554433221100";
        let run = |args: Vec<String>| {
            let ffmpeg = ffmpeg.clone();
            async move {
                tokio::task::spawn_blocking(move || {
                    std::process::Command::new(ffmpeg).args(args).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().unwrap()
                }).await.unwrap()
            }
        };
        let made = run(vec!["-hide_banner".into(), "-loglevel".into(), "error".into(), "-y".into(), "-f".into(), "lavfi".into(), "-i".into(), "testsrc=duration=1:size=160x90:rate=10".into(), "-c:v".into(), "libx264".into(), "-pix_fmt".into(), "yuv420p".into(), "-movflags".into(), "frag_keyframe+empty_moov+default_base_moof".into(), plain.display().to_string()]).await;
        if !made.success() { return; }
        let encrypted = run(vec!["-hide_banner".into(), "-loglevel".into(), "error".into(), "-y".into(), "-i".into(), plain.display().to_string(), "-c".into(), "copy".into(), "-encryption_scheme".into(), "cenc-aes-ctr".into(), "-encryption_key".into(), key.into(), "-encryption_kid".into(), kid.into(), enc.display().to_string()]).await;
        if !encrypted.success() { return; }
        let keys = DrmKeys::parse(&format!("{kid}:{key}")).unwrap();
        decrypt_media("", &enc, &dec, &keys).await.unwrap();
        let plain_size = std::fs::metadata(&plain).unwrap().len();
        assert!(std::fs::metadata(&dec).unwrap().len() > plain_size / 2);
        // The decrypted file decodes.
        let decoded = run(vec!["-hide_banner".into(), "-loglevel".into(), "error".into(), "-i".into(), dec.display().to_string(), "-f".into(), "null".into(), "-".into()]).await;
        assert!(decoded.success());
        // Encrypted input without keys fails cleanly.
        let none = dir.path().join("none.mp4");
        assert!(decrypt_media("", &dec, &none, &DrmKeys::default()).await.is_err());
        assert!(!none.exists());
    }
}
