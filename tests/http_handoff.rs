//! The first HTTP response can be the only chance to save a file.
use std::sync::{Arc, Mutex};
use std::time::Duration;

use klippo::core::engine::{DownloadEngine, EngineStatus};
use klippo::core::http::{PostBody, RequestOptions};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const FILE: &str = "200 OK\r\nContent-Length: 6\r\n\r\nPKdata";
const PROBE: &str = "206 Partial Content\r\nContent-Range: bytes 0-0/6\r\nContent-Length: 1\r\nETag: \"one\"\r\n\r\nP";
const FORBIDDEN: &str = "403 Forbidden\r\nContent-Length: 0\r\n\r\n";
const CUT: &str = "200 OK\r\nContent-Length: 6\r\n\r\nPKd";

struct Outcome {
    requests: Vec<String>,
    status: EngineStatus,
    error: String,
    file: Option<Vec<u8>>,
}

// Use a fresh server and folder for each case. After the scripted replies,
// every further request is forbidden (the ticket has already been spent).
async fn fetch<const N: usize>(
    path: &str,
    replies: [&'static str; N],
    post: bool,
    retries: u32,
) -> Outcome {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/{path}", listener.local_addr().unwrap());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = requests.clone();
    let mut replies = replies.into_iter();
    let server = tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut request = vec![];
            let mut buf = [0; 4096];
            while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                let n = socket.read(&mut buf).await.unwrap();
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..n]);
            }
            seen.lock()
                .unwrap()
                .push(String::from_utf8_lossy(&request).to_ascii_lowercase());
            let reply = replies.next().unwrap_or(FORBIDDEN);
            let _ = socket
                .write_all(format!("HTTP/1.1 {reply}").as_bytes())
                .await;
            let _ = socket.shutdown().await;
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let mut engine = DownloadEngine::new(&url, Some(dir.path()), None, 1, 0);
    engine.set_max_retries(retries);
    if post {
        engine.set_request_options(RequestOptions {
            post: Some(PostBody {
                data: b"field=1".to_vec(),
                content_type: "application/x-www-form-urlencoded".into(),
            }),
            ..Default::default()
        });
    }
    let result = tokio::time::timeout(Duration::from_secs(5), engine.run())
        .await
        .expect("bounded retries");
    server.abort();
    let status = *engine.status.read().await;
    let requests = requests.lock().unwrap().clone();
    Outcome {
        requests,
        status,
        file: std::fs::read(engine.output_path()).ok(),
        error: result.err().map(|e| e.to_string()).unwrap_or_default(),
    }
}

#[tokio::test]
async fn full_response_is_used_without_spending_a_second_ticket() {
    for reply in [FILE, "200 OK\r\nConnection: close\r\n\r\nPKdata"] {
        let out = fetch("report.zip", [reply], false, 0).await;
        assert_eq!(out.status, EngineStatus::Completed, "{}", out.error);
        assert_eq!(out.file.as_deref(), Some(b"PKdata".as_slice()));
        assert_eq!(out.requests.len(), 1);
    }
}

#[tokio::test]
async fn explicit_single_use_requests_do_not_send_ranges_or_replay_a_failure() {
    for (url, post) in [
        ("export.zip", true),
        ("export.zip?one_time_token=sample", false),
    ] {
        for answer in [FILE, CUT, "503 Busy\r\nContent-Length: 0\r\n\r\n"] {
            let out = fetch(url, [answer, FILE], post, 1).await;
            assert_eq!(out.requests.len(), 1, "{url} {answer}");
            assert!(!out.requests[0].contains("\r\nrange:"));
            assert_eq!(out.requests[0].starts_with("post "), post);
            assert_eq!(out.status == EngineStatus::Completed, answer == FILE);
        }
    }
}

#[tokio::test]
async fn refusing_the_probe_does_not_create_an_empty_file() {
    for refusal in [
        "416 Range Not Satisfiable\r\nContent-Length: 0\r\n\r\n",
        "416 Range Not Satisfiable\r\nContent-Range: bytes */6\r\nContent-Length: 0\r\n\r\n",
        "416 Range Not Satisfiable\r\nContent-Range: bytes */bad\r\nContent-Length: 0\r\n\r\n",
        "206 Partial Content\r\nContent-Range: bytes 0-0/*\r\nContent-Length: 1\r\n\r\nP",
    ] {
        let out = fetch("report.zip", [refusal, FILE], false, 0).await;
        assert_eq!(out.file.as_deref(), Some(b"PKdata".as_slice()), "{refusal}");
        assert_eq!(out.requests.len(), 2);
        assert!(out.requests[0].contains("\r\nrange: bytes=0-0"));
        assert!(!out.requests[1].contains("\r\nrange:"));
        let failed = fetch("report.zip", [refusal, refusal], false, 0).await;
        assert_eq!(failed.status, EngineStatus::Failed, "{refusal}");
        assert!(failed.file.is_none());
        assert_eq!(failed.requests.len(), 2);
    }
}

#[tokio::test]
async fn empty_status_and_bad_segments_are_never_reported_as_complete() {
    for invalid in [
        "204 No Content\r\n\r\n",
        "206 Partial Content\r\nContent-Length: 6\r\n\r\nPKdata",
        "206 Partial Content\r\nContent-Range: bytes 0-5/99\r\nContent-Length: 6\r\n\r\nPKdata",
        "206 Partial Content\r\nContent-Range: bytes 0-4/6\r\nContent-Length: 6\r\n\r\nPKdata",
        "206 Partial Content\r\nContent-Range: bytes 1-6/6\r\nContent-Length: 6\r\n\r\nPKdata",
        "206 Partial Content\r\nContent-Range: bytes 0-5/6\r\nContent-Length: 6\r\nETag: \"two\"\r\n\r\nPKdata",
        "200 OK\r\nContent-Length: 8\r\n\r\nPKlonger",
    ] {
        let out = fetch("report.zip", [PROBE, invalid], false, 0).await;
        assert_eq!(out.status, EngineStatus::Failed, "{invalid}");
        assert!(!out.error.is_empty());
    }
    for response in [
        "204 No Content\r\n\r\n",
        "205 Reset Content\r\nContent-Length: 0\r\n\r\n",
        FORBIDDEN,
    ] {
        let out = fetch("report.zip", [response], false, 2).await;
        assert_eq!(out.status, EngineStatus::Failed, "{response}");
        assert_eq!(out.requests.len(), 1);
        assert!(out.file.is_none());
    }
}

#[tokio::test]
async fn lost_non_resumable_bytes_do_not_reset_the_retry_limit() {
    let out = fetch("report.zip", [CUT, CUT, CUT, FILE], false, 1).await;
    assert_eq!(out.status, EngineStatus::Failed);
    assert_eq!(out.requests.len(), 2, "one initial request and one retry");
    assert_eq!(
        out.file.as_deref(),
        Some(b"PKd".as_slice()),
        "do not retain preallocated zeroes"
    );
    let changed = fetch(
        "report.zip",
        [CUT, "200 OK\r\nContent-Length: 8\r\n\r\nPKlonger"],
        false,
        1,
    )
    .await;
    assert_eq!(
        changed.status,
        EngineStatus::Failed,
        "never truncate a changed file to its previous size"
    );
}

#[tokio::test]
async fn a_valid_capped_range_continues_without_spending_a_retry() {
    let first = "206 Partial Content\r\nContent-Range: bytes 0-2/6\r\nContent-Length: 3\r\n\r\nPKd";
    let last = "206 Partial Content\r\nContent-Range: bytes 3-5/6\r\nContent-Length: 3\r\n\r\nata";
    let out = fetch("file.zip", [PROBE, first, last], false, 0).await;
    assert_eq!(out.status, EngineStatus::Completed, "{}", out.error);
    assert_eq!(out.file.as_deref(), Some(b"PKdata".as_slice()));
    assert_eq!(out.requests.len(), 3);
    assert!(out.requests[1].contains("\r\nif-range: \"one\""));
    assert!(out.requests[2].contains("\r\nrange: bytes=3-5"));
    let out = fetch(
        "icon.svg",
        [
            PROBE,
            "206 Partial Content\r\nContent-Range: bytes 0-2/6\r\nContent-Length: 3\r\n\r\n<ht",
            "206 Partial Content\r\nContent-Range: bytes 3-5/6\r\nContent-Length: 3\r\n\r\nml>",
        ],
        false,
        0,
    )
    .await;
    assert!(out.error.contains("web page"), "{}", out.error);
    assert_eq!(out.status, EngineStatus::Failed);
}

#[tokio::test]
async fn an_explicit_one_byte_response_needs_no_second_request() {
    let reply = "206 Partial Content\r\nContent-Range: bytes 0-0/1\r\nContent-Length: 1\r\n\r\nX";
    let out = fetch("flag.bin", [reply], false, 0).await;
    assert_eq!(out.status, EngineStatus::Completed, "{}", out.error);
    assert_eq!(out.file.as_deref(), Some(b"X".as_slice()));
    assert_eq!(out.requests.len(), 1);
}

#[tokio::test]
async fn disguised_sign_in_pages_are_not_icons_or_archives() {
    for path in [
        "favicon.ico",
        "art.svg",
        "image.avif",
        "backup.tgz",
        "template.psd",
    ] {
        for body in [
            "200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n<html>login",
            "200 OK\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n<!-- login -->\n<BODY class='error'>Sign in",
            "200 OK\r\nConnection: close\r\n\r\n<?xml version='1.0'?>\n<html lang='en'>",
        ] {
            let out = fetch(path, [body], false, 0).await;
            assert!(out.error.contains("web page"), "{path} {}", out.error);
            assert_eq!(out.status, EngineStatus::Failed);
            assert_eq!(out.requests.len(), 1);
        }
    }
    let svg = "200 OK\r\nContent-Type: image/svg+xml\r\nConnection: close\r\n\r\n<?xml version='1.0'?><!--icon--><svg/>";
    let out = fetch("art.svg", [svg], false, 0).await;
    assert_eq!(out.status, EngineStatus::Completed);
    assert!(out.file.unwrap().ends_with(b"<svg/>"));
}
