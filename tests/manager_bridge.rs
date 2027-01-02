//! The GUI's download supervisor, driven without a window.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use klippo::core::http::RequestOptions;
use klippo::core::resume::ResumeManager;
use klippo::gui::manager::{DownloadManagerBridge, DownloadRequest, GuiEvent};
use klippo::gui::state::{DownloadKind, DownloadStatus};

/// Blocking range server; each response is sent in 16 KB pieces with a pause.
fn serve(data: Arc<Vec<u8>>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let data = data.clone();
            thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut range: Option<(usize, usize)> = None;
                let mut first = String::new();
                if reader.read_line(&mut first).is_err() {
                    return;
                }
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).is_err() || line == "\r\n" || line.is_empty() {
                        break;
                    }
                    let lower = line.to_lowercase();
                    if let Some(spec) = lower.strip_prefix("range: bytes=") {
                        let (s, e) = spec.trim().split_once('-').unwrap();
                        let s: usize = s.parse().unwrap();
                        let e: usize = if e.is_empty() { data.len() - 1 } else { e.parse().unwrap() };
                        range = Some((s, e.min(data.len() - 1)));
                    }
                }
                let mut out = stream;
                let disposition = if first.contains("/named") {
                    "Content-Disposition: attachment; filename=\"Server Name.bin\"\r\n"
                } else {
                    ""
                };
                let (head, body) = match range {
                    Some((s, e)) => (
                        format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {}-{}/{}\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\n{}Connection: close\r\n\r\n",
                            s, e, data.len(), e - s + 1, disposition
                        ),
                        &data[s..=e],
                    ),
                    None => (
                        format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n{}Connection: close\r\n\r\n", data.len(), disposition),
                        &data[..],
                    ),
                };
                if out.write_all(head.as_bytes()).is_err() {
                    return;
                }
                for chunk in body.chunks(16 * 1024) {
                    if out.write_all(chunk).is_err() {
                        return;
                    }
                    thread::sleep(Duration::from_millis(15));
                }
            });
        }
    });
    format!("http://{}", addr)
}

fn request(id: u64, url: &str, path: PathBuf) -> DownloadRequest {
    DownloadRequest {
        id,
        kind: DownloadKind::Http,
        url: url.to_string(),
        save_path: path,
        filename_auto: false,
        connections: 4,
        speed_limit_bps: 0,
        request: RequestOptions::default(),
        fresh: false,
        protect_partial: false,
        max_retries: 3,
        ignore_time_changes: true,
        set_file_time: false,
        youtube: None,
        stream_estimate: None,
        record_live: false,
        ffmpeg: String::new(),
        chapter_plan: None,
        audio_url: None,
        ftp: Default::default(),
        ts_to_mp4: true,
        audio_langs: Vec::new(),
        subtitle_langs: None,
        subtitles: None,
        master_url: None,
        drm: Default::default(),
        drm_info: None,
        torrent_hash: None,
        torrent_files: None,
        torrent: Default::default(),
    }
}

/// Collects events until `done` returns true or the timeout passes.
fn wait(bridge: &DownloadManagerBridge, timeout: Duration, mut done: impl FnMut(&GuiEvent) -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        while let Some(ev) = bridge.try_recv_event() {
            if done(&ev) {
                return true;
            }
        }
        thread::sleep(Duration::from_millis(20));
    }
    false
}

#[test]
fn direct_video_saves_multiple_caption_languages_and_keeps_going_after_an_invalid_track() {
    use klippo::core::tracks::Track;
    let movie = Arc::new(vec![42; 120_000]);
    let server = serve(movie.clone());
    let folder = tempfile::tempdir().unwrap();
    let video = folder.path().join("Example.mp4");
    let mut job = request(17, &format!("{server}/clip.mp4"), video.clone());
    let track = |lang: &str, text: &str| Track {
        lang: lang.into(),
        url: format!("{}/captions", serve(Arc::new(text.as_bytes().to_owned()))),
        external: true,
        ..Default::default()
    };
    job.subtitles = Some(vec![
        track("en", "WEBVTT\n\n00:00.500 --> 00:03.400\nHello\n"),
        track("de", "invalid captions"),
        track("ta", "1\r\n00:00:01,000 --> 00:00:02,500\r\nவணக்கம்\r\n"),
    ]);
    std::fs::write(folder.path().join("Example.en.srt"), "mine").unwrap();
    let bridge = DownloadManagerBridge::new();
    bridge.start_download(job);
    let mut warned = false;
    assert!(wait(&bridge, Duration::from_secs(8), |ev| {
        if let GuiEvent::Note { id: 17, text } = ev {
            warned |= text.contains("Subtitles");
        }
        matches!(ev, GuiEvent::Completed { id: 17, .. })
    }));
    assert!(warned);
    assert_eq!(std::fs::read(&video).unwrap(), *movie);
    let read = |name: &str| std::fs::read_to_string(folder.path().join(name)).unwrap();
    assert_eq!(read("Example.en.srt"), "mine");
    assert!(read("Example.en.2.srt").contains("Hello"));
    assert!(read("Example.ta.srt").contains("வணக்கம்"));
    assert!(!folder.path().join("Example.de.srt").exists());
    bridge.shutdown(Duration::from_secs(2));
}

#[test]
fn bridge_reports_speed_pauses_resumes_and_removes() {
    let data: Arc<Vec<u8>> = Arc::new((0..4 * 1024 * 1024).map(|i| (i % 253) as u8).collect());
    let base = serve(data.clone());
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("bridge.bin");
    let url = format!("{}/bridge.bin", base);

    let bridge = DownloadManagerBridge::new();
    bridge.start_download(request(1, &url, target.clone()));

    // Live progress with a measured speed and the "Downloading" status.
    let mut downloading = false;
    let mut speed_seen = false;
    assert!(wait(&bridge, Duration::from_secs(10), |ev| {
        match ev {
            GuiEvent::StatusChanged { status: DownloadStatus::Downloading, .. } => downloading = true,
            GuiEvent::Progress { speed_bps, total, .. } if *speed_bps > 0.0 && *total == Some(4 * 1024 * 1024) => speed_seen = true,
            _ => {}
        }
        downloading && speed_seen
    }), "expected Downloading status and a non-zero speed");

    // Pause really stops the engine and keeps resume data.
    bridge.pause_download(1);
    assert!(wait(&bridge, Duration::from_secs(5), |ev| matches!(ev, GuiEvent::StatusChanged { status: DownloadStatus::Paused, .. })));
    assert!(ResumeManager::new(&target).exists());

    // Resume to completion.
    bridge.start_download(request(1, &url, target.clone()));
    assert!(wait(&bridge, Duration::from_secs(30), |ev| matches!(ev, GuiEvent::Completed { .. })), "download should complete");
    assert_eq!(std::fs::read(&target).unwrap(), *data);
    assert!(!ResumeManager::new(&target).exists());

    // Remove deletes the given files after the task stopped.
    bridge.remove_download(1, vec![target.clone()]);
    let deadline = Instant::now() + Duration::from_secs(5);
    while target.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(50));
    }
    assert!(!target.exists());
}

#[test]
fn automatic_resume_waits_for_the_same_version_before_reusing_bytes() {
    let data = Arc::new(b"unchanged file".to_vec());
    let wrong = serve(Arc::new(b"short".to_vec()));
    let original = serve(data.clone());
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("partial.bin");
    let mut part = klippo::core::Segment::new(0, 0, data.len() as u64 - 1);
    part.current_offset = 4;
    std::fs::write(&target, &data[..4]).unwrap();
    let saved = ResumeManager::new(&target);
    saved.save_state("", Some(data.len() as u64), None, None, &[part]).unwrap();

    let bridge = DownloadManagerBridge::new();
    let mut req = request(1, &format!("{wrong}/file"), target.clone());
    req.protect_partial = true;
    bridge.start_download(req.clone());
    assert!(wait(&bridge, Duration::from_secs(5), |ev| {
        assert!(!matches!(ev, GuiEvent::Progress { downloaded: 0, .. } | GuiEvent::Completed { .. }));
        matches!(ev, GuiEvent::StatusChanged { status: DownloadStatus::Failed, error: Some(e), .. } if e.contains("saved parts"))
    }));
    assert_eq!(std::fs::read(&target).unwrap(), data[..4]);
    assert!(saved.exists());
    req.url = format!("{original}/file");
    bridge.start_download(req);
    assert!(wait(&bridge, Duration::from_secs(5), |ev| matches!(ev, GuiEvent::Completed { .. })));
    assert_eq!(std::fs::read(&target).unwrap(), *data);
    assert!(!saved.exists());
}

#[test]
fn bridge_restart_waits_for_previous_run() {
    // Starting the same id twice must not run two engines on one file.
    let data: Arc<Vec<u8>> = Arc::new((0..2 * 1024 * 1024).map(|i| (i % 241) as u8).collect());
    let base = serve(data.clone());
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("twice.bin");
    let url = format!("{}/twice.bin", base);

    let bridge = DownloadManagerBridge::new();
    bridge.start_download(request(7, &url, target.clone()));
    thread::sleep(Duration::from_millis(300));
    let mut fresh = request(7, &url, target.clone());
    fresh.fresh = true;
    bridge.start_download(fresh);

    let mut completed = 0;
    let mut paused = 0;
    wait(&bridge, Duration::from_secs(30), |ev| {
        match ev {
            GuiEvent::Completed { .. } => completed += 1,
            GuiEvent::StatusChanged { status: DownloadStatus::Paused, .. } => paused += 1,
            _ => {}
        }
        completed >= 1
    });
    assert_eq!(completed, 1);
    assert_eq!(paused, 1, "the first run is stopped before the second starts");
    assert_eq!(std::fs::read(&target).unwrap(), *data);
}

#[test]
fn bridge_probe_reports_name_size_and_resume_support() {
    let data: Arc<Vec<u8>> = Arc::new(vec![7u8; 123_456]);
    let base = serve(data);
    let dir = tempfile::tempdir().unwrap();
    let bridge = DownloadManagerBridge::new();
    bridge.probe(5, format!("{}/named?id=1", base), dir.path().to_path_buf(), RequestOptions::default());

    let mut info = None;
    assert!(wait(&bridge, Duration::from_secs(10), |ev| {
        if let GuiEvent::ProbeResult { probe_id: 5, result } = ev {
            info = Some(result.clone());
            return true;
        }
        false
    }));
    let info = info.unwrap().expect("probe should succeed");
    assert_eq!(info.filename, "Server Name.bin");
    assert_eq!(info.total_size, Some(123_456));
    assert!(info.resumable);
}

#[test]
fn bridge_runs_hls_streams() {
    // Playlist plus two parts served by a tiny blocking server.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut first = String::new();
                let _ = reader.read_line(&mut first);
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).is_err() || line == "\r\n" || line.is_empty() {
                        break;
                    }
                }
                let path = first.split_whitespace().nth(1).unwrap_or("/").to_string();
                let body: Vec<u8> = match path.as_str() {
                    "/live/index.m3u8" => b"#EXTM3U\n#EXTINF:2,\na.ts\n#EXTINF:2,\nb.ts\n#EXT-X-ENDLIST\n".to_vec(),
                    "/live/a.ts" => vec![1u8; 4000],
                    "/live/b.ts" => vec![2u8; 3000],
                    _ => Vec::new(),
                };
                let status = if body.is_empty() { "404 Not Found" } else { "200 OK" };
                let mut out = stream;
                let _ = out.write_all(format!("HTTP/1.1 {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", status, body.len()).as_bytes());
                let _ = out.write_all(&body);
            });
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("stream.ts");
    let mut req = request(9, &format!("http://{}/live/index.m3u8", addr), target.clone());
    req.kind = DownloadKind::Hls;
    req.stream_estimate = Some(12_000); // deliberately different from the 7000-byte output

    let bridge = DownloadManagerBridge::new();
    bridge.start_download(req);
    let mut final_total = None;
    assert!(wait(&bridge, Duration::from_secs(15), |ev| {
        if let GuiEvent::Progress { total, .. } = ev {
            final_total = *total;
        }
        matches!(ev, GuiEvent::Completed { .. })
    }));
    let data = std::fs::read(&target).unwrap();
    assert_eq!(data.len(), 7000);
    assert_eq!(final_total, Some(7000));
    assert!(data[..4000].iter().all(|&b| b == 1) && data[4000..].iter().all(|&b| b == 2));
}

async fn sample_media(path: &std::path::Path) {
    use klippo::core::video::tools;
    let mut cmd = tools::command("", "ffmpeg").unwrap();
    cmd.args([
        "-v",
        "error",
        "-nostdin",
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=192x108:rate=16",
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=440:sample_rate=44100",
        "-t",
        "2",
        "-threads",
        "1",
        "-c:v",
        "libx264",
        "-bf",
        "0",
        "-g",
        "16",
        "-c:a",
        "aac",
        "-n",
    ])
    .arg(path);
    tools::capture(&mut cmd, 512, 20, "sample media").await.unwrap();
}

#[tokio::test]
async fn bridge_live_master_records_until_stop_then_publishes_a_decodable_video() {
    use klippo::core::video::tools;
    if tools::locate("", "ffmpeg").is_none() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let sample = dir.path().join("input.ts");
    sample_media(&sample).await;
    let data = std::fs::read(sample).unwrap();
    let bytes = data.len() as u64;
    // Both the track probe and the recorder follow the same-origin master.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/master.m3u8", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        for mut socket in listener.incoming().flatten().take(5) {
            let mut input = BufReader::new(&socket);
            let mut request = String::new();
            input.read_line(&mut request).unwrap();
            for header in input.lines() {
                if header.unwrap().is_empty() {
                    break;
                }
            }
            let body: &[u8] = match request.split_whitespace().nth(1).unwrap() {
                "/master.m3u8" => b"#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=192x108\nvideo.m3u8\n",
                "/video.m3u8" => b"#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:100\n#EXTINF:2,\npiece.ts\n",
                "/piece.ts" => &data,
                other => panic!("unexpected request {other}"),
            };
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
            socket.write_all(body).unwrap();
        }
    });
    let bridge = DownloadManagerBridge::new();
    bridge.probe_tracks(21, url.clone(), None, Vec::new(), RequestOptions::default());
    assert!(wait(&bridge, Duration::from_secs(8), |event| {
        if let GuiEvent::Tracks { probe_id: 21, result } = event {
            assert!(result.as_ref().unwrap().live);
            return true;
        }
        false
    }));
    let target = dir.path().join("show.ts");
    let mut req = request(22, &url, target.clone());
    req.kind = DownloadKind::Hls;
    req.record_live = true;
    req.stream_estimate = Some(123_456);
    bridge.start_download(req);
    let (mut recording, mut duration) = (false, 0);
    assert!(wait(&bridge, Duration::from_secs(8), |event| {
        match event {
            GuiEvent::StatusChanged { status: DownloadStatus::Recording, .. } => recording = true,
            GuiEvent::Recorded { seconds, .. } => duration = *seconds,
            GuiEvent::StatusChanged { status: DownloadStatus::Failed, error, .. } => panic!("{error:?}"),
            GuiEvent::Progress { downloaded, total, .. } => {
                assert!(total.is_none());
                return recording && duration == 2 && *downloaded == bytes;
            }
            _ => {}
        }
        false
    }));
    assert!(!target.exists());
    bridge.pause_download(22);
    let mut saved = PathBuf::new();
    let mut finished_size = None;
    assert!(wait(&bridge, Duration::from_secs(10), |event| {
        match event {
            GuiEvent::Completed { save_path, .. } => {
                saved.clone_from(save_path);
                return true;
            }
            GuiEvent::Progress { total, .. } => finished_size = *total,
            GuiEvent::StatusChanged { status: DownloadStatus::Failed, error, .. } => panic!("{error:?}"),
            _ => {}
        }
        false
    }));
    bridge.shutdown(Duration::from_secs(2));
    server.join().unwrap();
    assert_eq!(saved, target.with_extension("mp4"));
    assert_eq!(finished_size, Some(std::fs::metadata(&saved).unwrap().len()));
    let mut cmd = tools::command("", "ffmpeg").unwrap();
    cmd.args(["-v", "error", "-nostdin", "-xerror", "-i"]).arg(saved).args(["-map", "0:v:0", "-map", "0:a:0", "-f", "null", "-"]);
    tools::capture(&mut cmd, 512, 20, "decode recording").await.unwrap();
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
}

#[tokio::test]
async fn bridge_chapters_publish_only_the_chosen_files_and_report_their_combined_size() {
    use klippo::core::video::{chapters::Chapter, tools, Media};
    if tools::locate("", "ffmpeg").is_none() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let sample = dir.path().join("input.mp4");
    sample_media(&sample).await;
    let url = serve(Arc::new(std::fs::read(&sample).unwrap()));
    let bridge = DownloadManagerBridge::new();
    let plan = Media {
        chapters: vec![
            Chapter { title: "Intro".into(), start_ms: 0, end_ms: 500, selected: true },
            Chapter { title: "Middle".into(), start_ms: 500, end_ms: 1500, selected: false },
            Chapter { title: "End".into(), start_ms: 1500, end_ms: 2000, selected: true },
        ],
        ..Default::default()
    };
    let target = dir.path().join("Class.mp4");
    let mut req = request(23, &format!("{url}/named"), target.clone());
    req.chapter_plan = plan.chapter_plan("");
    bridge.start_download(req);
    let mut finished_size = None;
    let mut converted = false;
    let mut steps = Vec::new();
    let folder = dir.path().join("Class - Chapters");
    assert!(wait(&bridge, Duration::from_secs(20), |event| {
        match event {
            GuiEvent::StatusChanged { status: DownloadStatus::Converting, .. } => converted = true,
            GuiEvent::SavingChapter { step, .. } => steps.push(*step),
            GuiEvent::Completed { save_path, .. } => {
                assert_eq!(*save_path, folder);
                return true;
            }
            GuiEvent::StatusChanged { status: DownloadStatus::Failed, error, .. } => panic!("{error:?}"),
            GuiEvent::Progress { total, .. } => finished_size = *total,
            GuiEvent::Info { .. } => panic!("temporary source leaked into history"),
            _ => {}
        }
        false
    }));
    bridge.shutdown(Duration::from_secs(2));
    assert!(converted && !target.exists());
    assert_eq!(steps, [1, 2]);
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 2);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    let size = ["01 - Intro.mp4", "03 - End.mp4"].iter().map(|file| std::fs::metadata(folder.join(file)).unwrap().len()).sum::<u64>();
    assert_eq!(finished_size, Some(size));
}
