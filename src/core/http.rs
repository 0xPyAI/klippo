//! HTTP client construction and response-metadata helpers shared by the
//! segmented engine, the HLS grabber and the GUI probe.

use std::path::{Path, PathBuf};
use std::time::Duration;

use percent_encoding::percent_decode_str;
use reqwest::header::{HeaderMap, HeaderValue, ACCEPT_ENCODING, CONTENT_TYPE, RETRY_AFTER, USER_AGENT};
use reqwest::{Client, RequestBuilder};

/// Browser-like agent string; some servers refuse unknown agents.
pub const DEFAULT_USER_AGENT: &str = concat!(
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36 Klippo/",
    env!("CARGO_PKG_VERSION")
);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProxyConfig {
    /// Proxy for `http://` URLs, e.g. `http://host:8080`.
    pub http: Option<String>,
    /// Proxy for `https://` URLs.
    pub https: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
    /// Comma or semicolon separated hosts that bypass the proxy.
    pub bypass: Option<String>,
}

/// The body of a form that answered with a file (a POST download).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostBody {
    pub data: Vec<u8>,
    /// `application/x-www-form-urlencoded`, `multipart/form-data; boundary=...`, ...
    pub content_type: String,
}

/// Everything needed to build a request: client options plus per-download headers.
#[derive(Debug, Clone)]
pub struct RequestOptions {
    /// Browser and login credentials belong to the original site, even if
    /// a media playlist or the HTTP probe later selects a different server.
    pub credential_origin: Option<url::Origin>,
    /// In-memory progress for a private transfer. Never sent in an HTTP request.
    pub private_session: Option<super::resume::PrivateSession>,
    pub user_agent: String,
    pub headers: HeaderMap,
    pub basic_auth: Option<(String, String)>,
    pub proxy: Option<ProxyConfig>,
    pub connect_timeout: Duration,
    pub read_timeout: Duration,
    /// Submit the form once when the transfer starts.
    pub post: Option<PostBody>,
}

impl Default for RequestOptions {
    fn default() -> Self {
        Self {
            credential_origin: None,
            private_session: None,
            user_agent: DEFAULT_USER_AGENT.to_string(),
            headers: HeaderMap::new(),
            basic_auth: None,
            proxy: None,
            connect_timeout: Duration::from_secs(20),
            read_timeout: Duration::from_secs(30),
            post: None,
        }
    }
}

impl RequestOptions {
    pub(crate) fn scope_credentials(&mut self, address: &str) {
        if self.credential_origin.is_none() && (!self.headers.is_empty() || self.basic_auth.is_some() || self.post.is_some()) {
            self.credential_origin = url::Url::parse(address).ok().map(|u| u.origin());
        }
    }

    fn same_site(&self, address: &str) -> bool {
        self.credential_origin.as_ref().is_none_or(|origin| url::Url::parse(address).is_ok_and(|url| &url.origin() == origin))
    }

    pub fn build_client(&self) -> reqwest::Result<Client> {
        let form = self.post.is_some();
        self.client_with_redirects(reqwest::redirect::Policy::custom(move |attempt| {
            if let Some(previous) = attempt.previous().last() {
                let insecure = previous.scheme() == "https" && attempt.url().scheme() != "https";
                let repeat_form = form && matches!(attempt.status().as_u16(), 307 | 308) && previous.origin() != attempt.url().origin();
                if insecure || repeat_form {
                    return attempt.stop();
                }
            }
            reqwest::redirect::Policy::limited(15).redirect(attempt)
        }))
    }

    /// Keep the configured proxy and timeouts for requests with a stricter redirect policy.
    pub(crate) fn client_with_redirects(&self, policy: reqwest::redirect::Policy) -> reqwest::Result<Client> {
        // No total timeout: a large segment can stream for hours. The read
        // timeout catches stalled connections instead.
        let mut builder = Client::builder()
            .connect_timeout(self.connect_timeout)
            .read_timeout(self.read_timeout)
            .referer(false)
            .redirect(policy);

        if let Some(ref proxy) = self.proxy {
            let bypass = proxy
                .bypass
                .as_deref()
                .map(|b| b.replace(';', ","))
                .and_then(|b| reqwest::NoProxy::from_string(&b));
            let add = |builder: reqwest::ClientBuilder, p: reqwest::Result<reqwest::Proxy>| -> reqwest::Result<reqwest::ClientBuilder> {
                let mut p = p?;
                if let Some(ref user) = proxy.username {
                    if !user.is_empty() {
                        p = p.basic_auth(user, proxy.password.as_deref().unwrap_or(""));
                    }
                }
                p = p.no_proxy(bypass.clone());
                Ok(builder.proxy(p))
            };
            if let Some(ref http) = proxy.http {
                builder = add(builder, reqwest::Proxy::http(http))?;
            }
            if let Some(ref https) = proxy.https {
                builder = add(builder, reqwest::Proxy::https(https))?;
            }
        }

        builder.build()
    }

    /// GET request with the agent, identity encoding, custom headers and credentials.
    pub fn get(&self, client: &Client, url: &str) -> RequestBuilder {
        self.finish(client.get(url), self.same_site(url))
    }

    /// POST to the site's license server with the download's credentials.
    pub(crate) fn post(&self, client: &Client, url: &str) -> RequestBuilder {
        self.finish(client.post(url), true)
    }

    /// The initial file request can be a GET or an explicit form POST.
    pub fn download(&self, client: &Client, url: &str) -> RequestBuilder {
        match self.post {
            Some(ref post) if self.same_site(url) => self.finish(client.post(url), true).header(CONTENT_TYPE, &post.content_type).body(post.data.clone()),
            _ => self.get(client, url),
        }
    }

    fn finish(&self, req: RequestBuilder, same_site: bool) -> RequestBuilder {
        // Identity encoding keeps byte offsets valid for range requests.
        let mut req = req.header(USER_AGENT, &self.user_agent).header(ACCEPT_ENCODING, "identity");
        if !same_site {
            // Only the public page origin may be needed for a separate CDN.
            if let Some(page) = self.headers.get(reqwest::header::REFERER).and_then(|h| h.to_str().ok()).and_then(super::video::web_url) {
                req = req.header(reqwest::header::REFERER, format!("{}/", page.origin().ascii_serialization()));
            }
            return req;
        }
        for (k, v) in &self.headers {
            req = req.header(k, v);
        }
        if let Some((ref user, ref pass)) = self.basic_auth {
            req = req.basic_auth(user, Some(pass));
        }
        req
    }
}

pub(crate) const FLATICON_HELP: &str =
    "Use Download on the original Flaticon icon page in your browser. Copying the numbered download link can cause HTTP 403.";

/// A public icon page can be reopened, but the download it generates belongs to
/// that browser transfer. Keep only the page for the same icon, without tracking.
pub(crate) struct FlaticonIcon {
    pub id: String,
    pub page: Option<String>,
}

pub(crate) fn flaticon_icon(address: &str) -> Option<FlaticonIcon> {
    let url = super::video::web_url(address)?;
    let host = url.host_str()?;
    if !matches!(host.strip_suffix('.').unwrap_or(host), "www.flaticon.com" | "flaticon.com") {
        return None;
    }
    let path = url.path().strip_suffix('/').unwrap_or(url.path());
    let (prefix, name) = path.rsplit_once('/')?;
    let (id, page) = match prefix {
        "/download/icon" => (name, None),
        "/free-icon" | "/free-animated-icon" => {
            let (slug, id) = name.rsplit_once('_')?;
            if slug.is_empty() || !slug.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')) {
                return None;
            }
            (id, Some(format!("{}{}", url.origin().ascii_serialization(), url.path())))
        }
        _ => return None,
    };
    (!id.is_empty() && id.bytes().all(|c| c.is_ascii_digit())).then(|| FlaticonIcon { id: id.into(), page })
}

pub(crate) fn browser_download_help(address: &str) -> Option<&'static str> {
    if torupload_page(address) {
        Some(TORUPLOAD_HELP)
    } else {
        flaticon_icon(address).map(|_| FLATICON_HELP)
    }
}

pub(crate) const TORUPLOAD_HELP: &str =
    "Complete TorUpload’s download steps in your browser. With capture enabled, Klippo imports the file when the browser finishes.";

fn torupload_host(url: &url::Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some_and(|host| {
            let host = host.trim_end_matches('.');
            host == "torupload.com" || host.ends_with(".torupload.com")
        })
}

/// These are interactive file pages, including when the address has a fragment.
pub(crate) fn torupload_page(address: &str) -> bool {
    let Ok(url) = url::Url::parse(address.trim()) else { return false };
    if !torupload_host(&url) || !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    let path = url.path().trim_end_matches('/');
    let Some((prefix, id)) = path.rsplit_once('/') else { return false };
    matches!(prefix, "/filedl" | "/file") && !id.is_empty() && id.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

pub(crate) fn torupload_address(address: &str) -> bool {
    url::Url::parse(address).is_ok_and(|url| torupload_host(&url))
}

pub(crate) const WEBPAGE_HELP: &str =
    "The server returned a web page or an error message instead of the file. Refresh the link or enable Always finish in browser in the Klippo extension.";

/// A one-use ticket or an explicit export should go straight to the
/// download worker. Other signed links can still support range requests.
pub(crate) fn single_use_link(url: &url::Url) -> bool {
    url.query_pairs().any(|(key, _)| {
        matches!(
            key.to_ascii_lowercase().as_str(),
            "one-time-token" | "one_time_token" | "onetimetoken"
        )
    })
}

/// Avoid a speculative request while a temporary file URL is in the dialog.
/// Match complete decoded query names, never arbitrary text in the URL.
pub(crate) fn temporary_link(url: &url::Url) -> bool {
    single_use_link(url) || url.query_pairs().any(|(key, _)| temporary_parameter(&key))
}

pub(crate) fn temporary_parameter(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "token" | "download-token" | "download_token" | "downloadtoken"
            | "signature" | "sig" | "expire" | "expires" | "expiry" | "exp" | "policy" | "key-pair-id" | "hdnea" | "hdnts"
            | "auth_key" | "auth-key" | "authkey" | "access_token" | "access-token" | "accesstoken"
            | "x-amz-signature" | "x-amz-credential" | "x-amz-security-token" | "x-amz-expires" | "x-amz-date"
            | "x-goog-signature" | "x-goog-credential" | "x-goog-security-token" | "x-goog-expires" | "x-goog-date"
    )
}

/// Keep intentional web page and plain text downloads working.
pub(crate) fn expects_binary(name: &str) -> bool {
    let Some((_, ext)) = name.rsplit_once('.') else { return false };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "zip" | "7z" | "rar" | "gz" | "xz" | "bz2" | "tar" | "iso" | "exe" | "msi" | "apk" | "bin" | "pdf" | "docx" | "xlsx" | "pptx"
            | "mp4" | "m4v" | "mkv" | "mov" | "webm" | "avi" | "flv" | "wmv" | "ts" | "m2ts" | "mpg" | "mpeg" | "ogv" | "3gp" | "m4a" | "mp3" | "wav"
            | "flac" | "ogg" | "aac" | "opus" | "jpg" | "jpeg" | "png" | "gif" | "webp" | "torrent"
            | "ico" | "icns" | "svg" | "svgz" | "avif" | "heic" | "heif" | "bmp" | "tif" | "tiff" | "psd" | "eps" | "ai"
            | "tgz" | "tbz" | "tbz2" | "txz" | "zst" | "cab" | "dmg" | "deb" | "rpm" | "msix" | "epub"
            | "doc" | "xls" | "ppt" | "docm" | "xlsm" | "pptm" | "odt" | "ods" | "odp"
    )
}

pub(crate) fn html_mime(mime: &str) -> bool {
    let mime = mime.split(';').next().unwrap_or("").trim();
    mime.eq_ignore_ascii_case("text/html") || mime.eq_ignore_ascii_case("application/xhtml+xml")
}

/// Some hosts even label a sign-in page application/octet-stream.
pub(crate) fn html_prefix(bytes: &[u8]) -> bool {
    let mut prefix = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes).trim_ascii_start();
    // A login page may start with a comment or an XML declaration. Skip
    // only complete preambles so a real SVG or XML document remains valid.
    loop {
        let end = if prefix.starts_with(b"<!--") {
            b"-->".as_slice()
        } else if prefix.get(..5).is_some_and(|s| s.eq_ignore_ascii_case(b"<?xml")) {
            b"?>".as_slice()
        } else {
            break;
        };
        let Some(pos) = prefix.windows(end.len()).position(|s| s == end) else { return false };
        prefix = prefix[pos + end.len()..].trim_ascii_start();
    }
    [b"<!doctype html".as_slice(), b"<html", b"<head", b"<body"].iter().any(|tag| {
        prefix.get(..tag.len()).is_some_and(|first| first.eq_ignore_ascii_case(tag))
            && prefix.get(tag.len()).is_some_and(|c| c.is_ascii_whitespace() || *c == b'>')
    })
}

pub(crate) fn expects_video(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, ext)| matches!(ext.to_ascii_lowercase().as_str(),
        "mp4" | "m4v" | "mkv" | "mov" | "webm" | "avi" | "flv" | "wmv" | "ts" | "m2ts" | "mpg" | "mpeg" | "3gp" | "ogv"))
}

// A working link can expire between Check and the download. Some CDNs
// still return HTTP 200 with video/mp4 for short JSON or plain text errors.
pub(crate) fn video_error_prefix(bytes: &[u8]) -> bool {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    if bytes.len() < 6 || bytes.iter().any(|b| b.is_ascii_control() && !b.is_ascii_whitespace()) {
        return false;
    }
    let Ok(text) = std::str::from_utf8(bytes) else { return false };
    let text = text.trim_start().to_ascii_lowercase();
    text.starts_with("{\"") || text.starts_with("[{") || text.starts_with("<error") ||
        ["no longer active", "access denied", "permission denied", "not found", "forbidden", "unauthorized", "sign in", "log in",
            "expired", "too many requests", "try again", "not available", "server error", "invalid token", "invalid signature"]
            .iter().any(|pattern| text.contains(pattern))
}

pub(crate) fn saved_webpage(path: &Path) -> std::io::Result<bool> {
    use std::io::Read;
    if !path.file_name().and_then(|n| n.to_str()).is_some_and(expects_binary) {
        return Ok(false);
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)?.take(512).read_to_end(&mut bytes)?;
    Ok(html_prefix(&bytes) || path.file_name().and_then(|n| n.to_str()).is_some_and(expects_video) && video_error_prefix(&bytes))
}

pub(crate) fn unexpected_page(from_torupload: bool, expects_file: bool, response: &reqwest::Response) -> Option<&'static str> {
    let mime = response.headers().get(CONTENT_TYPE).and_then(|h| h.to_str().ok()).unwrap_or("");
    if !html_mime(mime) || !response.status().is_success() {
        return None;
    }
    if from_torupload || torupload_host(response.url()) {
        return Some(TORUPLOAD_HELP);
    }
    expects_file.then_some(WEBPAGE_HELP)
}

/// Short readable text for a reqwest error (timeouts, refused connections, ...).
pub fn describe_error(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "Connection timed out".to_string()
    } else if e.is_connect() {
        let mut msg = "Cannot connect to the server".to_string();
        let mut source = std::error::Error::source(e);
        while let Some(s) = source {
            msg = format!("Cannot connect to the server: {}", s);
            source = s.source();
        }
        msg
    } else if e.is_body() || e.is_decode() {
        "The connection was interrupted".to_string()
    } else if e.is_redirect() {
        "Too many redirects".to_string()
    } else {
        e.to_string()
    }
}

/// The text of a header as servers send it: UTF-8 when the bytes are correct
/// UTF-8, ISO-8859-1 (the HTTP default) when they are not. `HeaderValue::to_str`
/// gives nothing for a value with one non-ASCII byte, which loses file names
/// such as `filename="résumé.pdf"`.
pub fn header_text(value: &HeaderValue) -> String {
    match std::str::from_utf8(value.as_bytes()) {
        Ok(text) => text.to_string(),
        Err(_) => value.as_bytes().iter().map(|&b| b as char).collect(),
    }
}

/// The pause that a server asks for with `Retry-After`: a number of seconds
/// or an HTTP date. None when the header is absent or not readable.
pub fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let value = headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }
    let at = chrono::DateTime::parse_from_rfc2822(value).ok()?;
    let wait = at.with_timezone(&chrono::Utc) - chrono::Utc::now();
    Some(wait.to_std().unwrap_or(Duration::ZERO))
}

/// Parses `Content-Range: bytes START-END/TOTAL` (TOTAL may be `*`).
/// (served range, total size) of a Content-Range header.
pub type ContentRange = (Option<(u64, u64)>, Option<u64>);

pub fn parse_content_range(value: &str) -> Option<ContentRange> {
    let (unit, rest) = value.trim().split_once(char::is_whitespace)?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (range, total) = rest.split_once('/')?;
    let number = |value: &str| {
        let value = value.trim();
        if value.bytes().all(|c| c.is_ascii_digit()) { value.parse::<u64>().ok() } else { None }
    };
    let total = if total.trim() == "*" { None } else { Some(number(total)?) };
    let range = range.trim();
    if range == "*" {
        return Some((None, total));
    }
    let (s, e) = range.split_once('-')?;
    Some((Some((number(s)?, number(e)?)), total))
}

fn identity_encoding(headers: &HeaderMap) -> bool {
    headers.get_all(reqwest::header::CONTENT_ENCODING).iter().all(|value| {
        value.to_str().is_ok_and(|encoding| encoding.trim().eq_ignore_ascii_case("identity"))
    })
}

fn content_length(headers: &HeaderMap) -> Option<u64> {
    headers.get(reqwest::header::CONTENT_LENGTH)?.to_str().ok()?.trim().parse().ok()
}

/// The start, inclusive end and total length must all describe one file.
pub(crate) fn response_range(response: &reqwest::Response) -> Option<(u64, u64, u64)> {
    let headers = response.headers();
    if !identity_encoding(headers) {
        return None;
    }
    let mut ranges = headers.get_all(reqwest::header::CONTENT_RANGE).iter();
    let (range, total) = parse_content_range(ranges.next()?.to_str().ok()?)?;
    let (start, end) = range?;
    let total = total.filter(|&size| start <= end && end < size)?;
    if ranges.next().is_some() || content_length(headers).is_some_and(|length| length != end - start + 1) {
        return None;
    }
    Some((start, end, total))
}

/// For both GET and HEAD, a 206 Content-Length is only the size of the slice.
/// Never fall back to it when the full length is missing or inconsistent.
pub(crate) fn response_file_size(response: &reqwest::Response) -> Option<u64> {
    let headers = response.headers();
    if response.status() == reqwest::StatusCode::PARTIAL_CONTENT || headers.contains_key(reqwest::header::CONTENT_RANGE) {
        return response_range(response).map(|(_, _, size)| size);
    }
    if response.status() != reqwest::StatusCode::OK || !identity_encoding(headers) {
        return None;
    }
    content_length(headers)
}

/// Extracts the file name from a Content-Disposition header.
/// RFC 6266 `filename*` (RFC 5987 encoded) wins over plain `filename`.
pub fn parse_content_disposition(value: &str) -> Option<String> {
    let mut plain: Option<String> = None;
    let mut extended: Option<String> = None;

    for part in split_header_params(value) {
        let Some((key, val)) = part.split_once('=') else { continue };
        let key = key.trim().to_ascii_lowercase();
        let val = val.trim();
        if key == "filename*" {
            // charset'lang'percent-encoded
            let encoded = val.trim_matches('"');
            let mut pieces = encoded.splitn(3, '\'');
            let charset = pieces.next().unwrap_or("");
            let _lang = pieces.next();
            if let Some(data) = pieces.next() {
                let bytes: Vec<u8> = percent_decode_str(data).collect();
                let decoded = if charset.eq_ignore_ascii_case("utf-8") || charset.is_empty() {
                    String::from_utf8_lossy(&bytes).into_owned()
                } else {
                    bytes.iter().map(|&b| b as char).collect()
                };
                if !decoded.trim().is_empty() {
                    extended = Some(decoded);
                }
            }
        } else if key == "filename" {
            let unquoted = if val.len() >= 2 && val.starts_with('"') && val.ends_with('"') {
                val[1..val.len() - 1].replace("\\\"", "\"")
            } else {
                val.trim_matches('"').to_string()
            };
            // Some servers percent-encode the plain form as well.
            let decoded = percent_decode_str(&unquoted).decode_utf8_lossy().into_owned();
            if !decoded.trim().is_empty() {
                plain = Some(decoded);
            }
        }
    }

    extended.or(plain).map(|n| sanitize_filename(&n)).filter(|n| !n.is_empty())
}

/// Splits `a; b="x;y"; c` on semicolons outside quotes.
fn split_header_params(value: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut escaped = false;
    for c in value.chars() {
        if escaped {
            current.push(c);
            escaped = false;
            continue;
        }
        match c {
            '\\' if in_quotes => {
                current.push(c);
                escaped = true;
            }
            '"' => {
                in_quotes = !in_quotes;
                current.push(c);
            }
            ';' if !in_quotes => parts.push(std::mem::take(&mut current)),
            _ => current.push(c),
        }
    }
    parts.push(current);
    parts
}

/// Last path segment of a URL, percent-decoded and made safe for the file system.
pub fn filename_from_url(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url.trim()).ok()?;
    let last = parsed.path_segments()?.rfind(|s| !s.is_empty())?.to_string();
    let decoded = percent_decode_str(&last).decode_utf8_lossy().into_owned();
    let clean = sanitize_filename(&decoded);
    if clean.is_empty() { None } else { Some(clean) }
}

/// Removes characters Windows does not allow and blocks path traversal.
pub fn sanitize_filename(name: &str) -> String {
    // Keep only the final component of anything that looks like a path.
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let mut out: String = base
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '|' | '?' | '*' => '_',
            c if (c as u32) < 32 => '_',
            c => c,
        })
        .collect();
    // Windows strips trailing dots and spaces; leading dots hide files.
    out = out.trim().trim_end_matches(['.', ' ']).trim_start_matches('.').to_string();

    const RESERVED: [&str; 22] = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    let stem = out.split('.').next().unwrap_or("").to_ascii_uppercase();
    if RESERVED.contains(&stem.as_str()) {
        out = format!("_{}", out);
    }
    if out.chars().count() > 200 {
        let ext = Path::new(&out).extension().and_then(|e| e.to_str()).map(|e| e.to_string());
        let mut short: String = out.chars().take(180).collect();
        if let Some(ext) = ext {
            if ext.len() < 16 {
                short = format!("{}.{}", short, ext);
            }
        }
        out = short;
    }
    out
}

/// File extension for common Content-Type values (used when the URL has none).
pub fn extension_for_mime(content_type: &str) -> Option<&'static str> {
    let mime = content_type.split(';').next()?.trim().to_ascii_lowercase();
    Some(match mime.as_str() {
        "text/html" => "html",
        "text/plain" => "txt",
        "text/css" => "css",
        "text/csv" => "csv",
        "application/json" => "json",
        "application/xml" | "text/xml" => "xml",
        "application/pdf" => "pdf",
        "application/zip" | "application/x-zip-compressed" => "zip",
        "application/x-rar-compressed" | "application/vnd.rar" => "rar",
        "application/x-7z-compressed" => "7z",
        "application/gzip" | "application/x-gzip" => "gz",
        "application/x-tar" => "tar",
        "application/x-msdownload" | "application/x-dosexec" => "exe",
        "application/x-msi" => "msi",
        "application/vnd.android.package-archive" => "apk",
        "application/x-iso9660-image" => "iso",
        "audio/mpeg" => "mp3",
        "audio/ogg" => "ogg",
        "audio/wav" | "audio/x-wav" => "wav",
        "audio/flac" => "flac",
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        "video/x-matroska" => "mkv",
        "video/quicktime" => "mov",
        "video/mp2t" => "ts",
        "video/vnd.dlna.mpeg-tts" => "m2ts",
        "video/x-ms-wmv" => "wmv",
        "application/vnd.apple.mpegurl" | "application/x-mpegurl" => "m3u8",
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/svg+xml" => "svg",
        _ => return None,
    })
}

/// Returns `path`, or `name (2).ext`, `name (3).ext`, ... when `taken` says it is used.
pub fn unique_path(path: &Path, mut taken: impl FnMut(&Path) -> bool) -> PathBuf {
    if !taken(path) {
        return path.to_path_buf();
    }
    let parent = path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("download").to_string();
    let ext = path.extension().and_then(|e| e.to_str()).map(|e| e.to_string());
    for n in 2..10_000 {
        let name = match ext {
            Some(ref e) => format!("{} ({}).{}", stem, n, e),
            None => format!("{} ({})", stem, n),
        };
        let candidate = parent.join(name);
        if !taken(&candidate) {
            return candidate;
        }
    }
    path.to_path_buf()
}

/// Case-insensitive glob match supporting `*` and `?`.
pub fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut mark) = (None::<usize>, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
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
    fn video_extensions_preserve_the_transport_packet_format() {
        assert_eq!(extension_for_mime("video/mp2t"), Some("ts"));
        assert_eq!(extension_for_mime("video/vnd.dlna.mpeg-tts"), Some("m2ts"));
        assert_eq!(extension_for_mime("VIDEO/X-MS-WMV; name=test"), Some("wmv"));
    }

    #[test]
    fn distinguish_unexpected_html_from_documents_and_binary_files() {
        assert!(expects_binary("report.ZIP"));
        assert!(!expects_binary("index.html"));
        assert!(!expects_binary("readme.txt"));
        assert!(html_prefix(b"\xef\xbb\xbf  <!DOCTYPE HTML>\n<html>"));
        assert!(html_prefix(b"\n<html lang=en>"));
        assert!(!html_prefix(b"PK\x03\x04<html>"));
        assert!(!html_prefix(b"<html5-video>"));
        assert!(html_mime("APPLICATION/XHTML+XML; charset=utf-8"));
    }

    #[test]
    fn mislabeled_video_errors_are_not_successful_files() {
        let dir = tempfile::tempdir().unwrap();
        for (name, invalid) in [("lesson.MP4", true), ("show.webm", true), ("readme.txt", false), ("logo.svg", false)] {
            let path = dir.path().join(name);
            std::fs::write(&path, "Your video link is no longer active. Please try again.").unwrap();
            assert_eq!(saved_webpage(&path).unwrap(), invalid);
        }
        assert!(video_error_prefix(br#"{"error":"private"}"#));
        assert!(!video_error_prefix(b"\0\0\0\x18ftypisom\0\0\0\0access denied"));
        assert!(!video_error_prefix(b"\x1a\x45\xdf\xa3not found"));
    }

    #[test]
    fn ticket_detection_uses_whole_query_names_and_preserves_normal_links() {
        let url = |query: &str| url::Url::parse(&format!("https://example.org/export?{query}")).unwrap();
        for query in ["one-time-token=x", "oneTimeToken=x", "one_time_%74oken=x"] {
            assert!(single_use_link(&url(query)));
            assert!(temporary_link(&url(query)));
        }
        for query in ["token=x", "download_token=x", "%74oken=x", "sig=x", "Policy=x", "x-goog-expires=2", "expire=1", "access_token=x", "X-Amz-Credential=x"] {
            assert!(temporary_link(&url(query)));
            assert!(!single_use_link(&url(query)));
        }
        for query in ["design=1", "tokenize=2", "id=sig", "file=report.pdf#?token=x"] {
            assert!(!temporary_link(&url(query)));
        }
        assert!(!html_prefix(b"<!-- an icon --> <svg xmlns='https://example.org'/>"));
        assert!(!html_prefix(b"<header>"));
        assert!(!html_prefix(b"<!-- <html> -->PKdata"));
        assert!(html_prefix(b"<!-- banner -->\n<?xml version='1.0'?> <HEAD lang=en>"));
    }

    #[test]
    fn flaticon_downloads_and_public_pages_are_distinct_from_files_and_lookalikes() {
        let link = "https://www.flaticon.com/download/icon/12345678?token=private#fragment";
        let icon = flaticon_icon(link).unwrap();
        assert_eq!(icon.id, "12345678");
        assert!(icon.page.is_none());
        assert_eq!(browser_download_help(link), Some(FLATICON_HELP));
        for page in ["https://www.flaticon.com/free-animated-icon/clock_12345678", "https://flaticon.com/free-icon/camera_654321"] {
            assert_eq!(flaticon_icon(&format!("{page}?origin=search#private")).unwrap().page.as_deref(), Some(page));
        }
        for unrelated in [
            "https://www.flaticon.com/download/icon/",
            "https://www.flaticon.com/download/icon/12345678.png",
            "https://flaticon.com/download/icon/123/preview",
            "https://cdn-icons-png.flaticon.com/512/654/654321.png",
            "https://flaticon.com.example.org/download/icon/12345678",
            "https://flaticon.com@other.example/download/icon/12345678",
            "https://user@www.flaticon.com/download/icon/12345678",
            "ftp://flaticon.com/download/icon/12345678",
        ] {
            assert!(flaticon_icon(unrelated).is_none(), "{unrelated}");
        }
    }

    #[test]
    fn torupload_pages_are_distinct_from_files_and_other_hosts() {
        assert!(torupload_page("https://torupload.com/filedl/sample_42#fragment"));
        assert!(torupload_page("https://www.torupload.com/file/sample-42/?source=test"));
        assert!(!torupload_page("https://torupload.com/file/report.zip"));
        assert!(!torupload_page("https://cdn.torupload.com/d/sample_42/report.zip"));
        assert!(!torupload_page("https://nottorupload.com/file/sample"));
        assert!(!torupload_page("https://torupload.com.example.org/filedl/sample"));
        assert!(!torupload_page("https://torupload.com@other.example.org/filedl/sample"));
    }

    #[test]
    fn content_disposition_variants() {
        assert_eq!(parse_content_disposition("attachment; filename=\"a b.zip\"; size=3").as_deref(), Some("a b.zip"));
        assert_eq!(parse_content_disposition("attachment; filename=plain.iso").as_deref(), Some("plain.iso"));
        assert_eq!(
            parse_content_disposition("attachment; filename=\"fallback.txt\"; filename*=UTF-8''%E2%82%AC%20rates.txt").as_deref(),
            Some("€ rates.txt")
        );
        assert_eq!(parse_content_disposition("attachment; filename=\"../../evil.exe\"").as_deref(), Some("evil.exe"));
        assert_eq!(parse_content_disposition("inline").as_deref(), None);
        assert_eq!(parse_content_disposition("attachment; filename=\"semi;colon.zip\"").as_deref(), Some("semi;colon.zip"));
    }

    #[test]
    fn url_filenames_are_decoded_and_sanitized() {
        assert_eq!(filename_from_url("https://x.org/a/my%20file.zip?x=1").as_deref(), Some("my file.zip"));
        assert_eq!(filename_from_url("https://x.org/dir/").as_deref(), Some("dir"));
        assert_eq!(filename_from_url("https://x.org/").as_deref(), None);
        assert_eq!(sanitize_filename("a<b>:c?.txt"), "a_b__c_.txt");
        assert_eq!(sanitize_filename("con.txt"), "_con.txt");
    }

    #[test]
    fn header_text_keeps_names_that_are_not_ascii() {
        let utf8 = HeaderValue::from_bytes("attachment; filename=\"r\u{e9}sum\u{e9}.pdf\"".as_bytes()).unwrap();
        assert!(utf8.to_str().is_err(), "the standard conversion drops this header");
        assert_eq!(parse_content_disposition(&header_text(&utf8)).as_deref(), Some("r\u{e9}sum\u{e9}.pdf"));
        // ISO-8859-1 bytes (0xE9 is the letter e with an acute accent) are not correct UTF-8.
        let latin1 = HeaderValue::from_bytes(b"attachment; filename=\"r\xe9sum\xe9.pdf\"").unwrap();
        assert_eq!(parse_content_disposition(&header_text(&latin1)).as_deref(), Some("r\u{e9}sum\u{e9}.pdf"));
        assert_eq!(header_text(&HeaderValue::from_static("bytes 0-0/10")), "bytes 0-0/10");
    }

    #[test]
    fn retry_after_seconds_and_dates() {
        let with = |value: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(RETRY_AFTER, HeaderValue::from_str(value).unwrap());
            retry_after(&headers)
        };
        assert_eq!(retry_after(&HeaderMap::new()), None);
        assert_eq!(with("120"), Some(Duration::from_secs(120)));
        assert_eq!(with(" 0 "), Some(Duration::ZERO));
        assert_eq!(with("soon"), None);
        assert_eq!(with("-5"), None);
        // A date that is past gives no pause.
        assert_eq!(with("Wed, 21 Oct 2015 07:28:00 GMT"), Some(Duration::ZERO));
        let later = (chrono::Utc::now() + chrono::Duration::seconds(90)).to_rfc2822();
        let wait = with(&later).unwrap();
        assert!(wait > Duration::from_secs(80) && wait <= Duration::from_secs(90), "{:?}", wait);
    }

    #[test]
    fn media_requests_keep_credentials_and_form_fields_on_the_original_origin() {
        use reqwest::header::{AUTHORIZATION, COOKIE, REFERER};
        let mut options = RequestOptions {
            post: Some(PostBody { data: b"private=1".to_vec(), content_type: "text/plain".into() }),
            basic_auth: Some(("login".into(), "password".into())),
            ..Default::default()
        };
        options.headers.insert(COOKIE, HeaderValue::from_static("a=b"));
        options.headers.insert(REFERER, HeaderValue::from_static("https://example.org/page?token=secret"));
        options.scope_credentials("https://site.example/master.m3u8");
        let client = options.build_client().unwrap();
        let wanted = options.download(&client, "https://site.example:443/clip").build().unwrap();
        assert!(wanted.headers().contains_key(COOKIE) && wanted.headers().contains_key(AUTHORIZATION));
        assert!(wanted.body().is_some());
        for link in ["https://cdn.example/sound", "https://site.example:444/next", "http://site.example/clip"] {
            let other = options.download(&client, link).build().unwrap();
            assert!(!other.headers().contains_key(COOKIE) && !other.headers().contains_key(AUTHORIZATION));
            assert_eq!(other.headers()[REFERER], "https://example.org/");
            assert!(other.body().is_none());
        }
    }

    #[test]
    fn the_agent_text_has_the_program_version() {
        assert!(DEFAULT_USER_AGENT.ends_with(concat!(" Klippo/", env!("CARGO_PKG_VERSION"))));
        assert!(DEFAULT_USER_AGENT.starts_with("Mozilla/5.0 "));
    }

    #[test]
    fn content_range_parsing() {
        assert_eq!(parse_content_range("bytes 0-0/1234"), Some((Some((0, 0)), Some(1234))));
        assert_eq!(parse_content_range("bytes */1234"), Some((None, Some(1234))));
        assert_eq!(parse_content_range("bytes 5-9/*"), Some((Some((5, 9)), None)));
        assert_eq!(parse_content_range("Bytes 0-1023/10485760"), Some((Some((0, 1023)), Some(10485760))));
        assert_eq!(parse_content_range("bytes0-1023/10485760"), None);
        assert_eq!(parse_content_range("bytes 0-1023/+10485760"), None);
    }

    #[test]
    fn wildcards() {
        assert!(wildcard_match("R0*", "r01"));
        assert!(wildcard_match("*.update.microsoft.com", "dl.update.microsoft.com"));
        assert!(!wildcard_match("ZIP", "zipx"));
        assert!(wildcard_match("f?le", "FILE"));
    }

    #[test]
    fn unique_paths() {
        let taken = ["a.zip", "a (2).zip"];
        let p = unique_path(Path::new("a.zip"), |p| taken.contains(&p.to_str().unwrap()));
        assert_eq!(p, PathBuf::from("a (3).zip"));
    }
}
