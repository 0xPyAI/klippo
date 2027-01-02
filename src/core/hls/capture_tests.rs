use super::*;
use crate::core::video::tools;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::{sleep, timeout};

/// A new response on each request, retaining the last snapshot on repeats.
async fn serve(files: HashMap<&'static str, Vec<Vec<u8>>>) -> (String, tokio::task::JoinHandle<()>) {
    serve_owned(files.into_iter().map(|(key, items)| (key.to_string(), items)).collect()).await
}

async fn serve_owned(mut files: HashMap<String, Vec<Vec<u8>>>) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut buf = [0; 4096];
            let n = socket.read(&mut buf).await.unwrap();
            let request = String::from_utf8_lossy(&buf[..n]);
            let Some(path) = request.split_whitespace().nth(1) else { continue };
            if path.starts_with("/expired/") {
                let _ = socket.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n").await;
                continue;
            }
            let Some(queue) = files.get_mut(path) else {
                let _ = socket.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n").await;
                continue;
            };
            let body = if queue.len() > 1 { queue.remove(0) } else { queue[0].clone() };
            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            if socket.write_all(head.as_bytes()).await.is_ok() {
                let _ = socket.write_all(&body).await;
            }
        }
    });
    (root, server)
}

fn window(kind: &str, start: u32, token: &str) -> Vec<u8> {
    format!(
        r#"<MPD type="{kind}" minimumUpdatePeriod="PT1S"><Period id="lesson">
        <AdaptationSet mimeType="video/mp4"><SegmentTemplate media="$Time$.m4s?v={token}" timescale="10">
        <SegmentTimeline><S t="{start}" d="10" r="1"/></SegmentTimeline></SegmentTemplate>
        <Representation id="hd" height="720"/></AdaptationSet></Period></MPD>"#
    )
    .into_bytes()
}

#[tokio::test]
async fn dash_rotating_links_record_once_then_finish_on_static_snapshot() {
    let (root, server) = serve(HashMap::from([
        ("/live.mpd", vec![window("dynamic", 20, "a"), window("static", 30, "b")]),
        ("/20.m4s?v=a", vec![b"one".to_vec()]),
        ("/30.m4s?v=a", vec![b"two".to_vec()]),
        ("/40.m4s?v=b", vec![b"three".to_vec()]),
    ]))
    .await;
    let dir = tempfile::tempdir().unwrap();
    let mut job = HLSGrabber::new(&format!("{root}/live.mpd#height=720"), dir.path().join("show.ts"), 2);
    job.set_ts_to_mp4(false);
    job.set_record_live(true);
    let saved = timeout(Duration::from_secs(6), job.run()).await.unwrap().unwrap();
    server.abort();
    assert_eq!(fs::read(saved).unwrap(), b"onetwothree");
    assert_eq!(job.progress.recorded_ms.load(Ordering::Relaxed), 3000);
    assert!(job.take_notes().is_empty());
}

#[tokio::test]
async fn live_dash_gaps_or_incompatible_periods_preserve_the_completed_prefix() {
    let first = window("dynamic", 0, "a");
    let next = String::from_utf8(window("static", 0, "b")).unwrap();
    let next = next.replace("id=\"lesson\"", "id=\"next\" start=\"PT2S\"");
    for changed in [next.replace("PT2S", "PT8S"), next.replace("720", "480"), next.replace("next", "lesson")] {
        let (root, server) = serve(HashMap::from([
            ("/live.mpd", vec![first.clone(), changed.into_bytes()]),
            ("/0.m4s?v=a", vec![b"one".to_vec()]),
            ("/10.m4s?v=a", vec![b"two".to_vec()]),
        ]))
        .await;
        let dir = tempfile::tempdir().unwrap();
        let mut job = HLSGrabber::new(&format!("{root}/live.mpd"), dir.path().join("show.ts"), 2);
        job.set_ts_to_mp4(false);
        job.set_record_live(true);
        let saved = timeout(Duration::from_secs(6), job.run()).await.unwrap().unwrap();
        server.abort();
        assert_eq!(fs::read(saved).unwrap(), b"onetwo");
        assert!(job.take_notes().iter().any(|s| s.contains("Recording ended early") && s.contains("DASH")));
    }
}

#[tokio::test]
async fn live_dash_needs_explicit_recording_and_stop_keeps_complete_parts() {
    let (root, server) = serve(HashMap::from([
        ("/live.mpd", vec![window("dynamic", 20, "a")]),
        ("/20.m4s?v=a", vec![b"one".to_vec()]),
        ("/30.m4s?v=a", vec![b"two".to_vec()]),
    ]))
    .await;
    let dir = tempfile::tempdir().unwrap();
    let url = format!("{root}/live.mpd");
    assert!(stream_tracks(&url, None, &RequestOptions::default()).await.unwrap().live);
    let mut job = HLSGrabber::new(&url, dir.path().join("show.ts"), 2);
    assert_eq!(job.run().await.unwrap_err().to_string(), LIVE_STREAM);
    job.set_ts_to_mp4(false);
    job.set_record_live(true);
    let control = job.control();
    let progress = job.progress();
    let task = tokio::spawn(async move { job.run().await });
    timeout(Duration::from_secs(5), async {
        while progress.done_parts.load(Ordering::Relaxed) < 2 {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    control.stop();
    let result = timeout(Duration::from_secs(2), task).await.unwrap().unwrap().unwrap();
    server.abort();
    assert_eq!(fs::read(result).unwrap(), b"onetwo");
}

#[tokio::test]
async fn variable_hls_supports_master_and_direct_browser_quality_with_imports() {
    let master = "#EXTM3U\n#EXT-X-DEFINE:NAME=\"path\",VALUE=\"lesson\"\n#EXT-X-STREAM-INF:BANDWIDTH=1\n{$path}/list.m3u8?sig=a%252Bb\n";
    let child =
        "#EXTM3U\n#EXT-X-DEFINE:IMPORT=\"path\"\n#EXT-X-DEFINE:QUERYPARAM=\"sig\"\n#EXTINF:2,\n{$path}.ts?sig={$sig}\n#EXT-X-ENDLIST";
    let (root, server) = serve(HashMap::from([
        ("/master.m3u8", vec![master.as_bytes().to_vec()]),
        ("/lesson/list.m3u8?sig=a%252Bb", vec![child.as_bytes().to_vec()]),
        ("/lesson/lesson.ts?sig=a%2Bb", vec![b"ok".to_vec()]),
    ]))
    .await;
    let dir = tempfile::tempdir().unwrap();
    for path in ["master.m3u8", "lesson/list.m3u8?sig=a%252Bb"] {
        let mut job = HLSGrabber::new(&format!("{root}/{path}"), dir.path().join("clip.ts"), 1);
        job.set_ts_to_mp4(false);
        job.set_master_url(Some(format!("{root}/master.m3u8")));
        assert_eq!(fs::read(job.run().await.unwrap()).unwrap(), b"ok");
    }
    server.abort();
}

#[tokio::test]
async fn ffmpeg_joins_complete_dash_periods_including_separate_audio() {
    if tools::locate("", "ffmpeg").is_none() || tools::locate("", "ffprobe").is_none() {
        eprintln!("Optional FFmpeg/FFprobe fixture unavailable");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut files = HashMap::new();
    for (name, source, seconds) in [
        ("/v1.mp4", "color=c=red:s=96x64:r=10", "1"),
        ("/a1.m4a", "anullsrc=r=48000:cl=stereo", "1"),
        ("/v2.mp4", "color=c=blue:s=96x64:r=10", "2"),
        ("/a2.m4a", "anullsrc=r=48000:cl=stereo", "2"),
    ] {
        let path = dir.path().join(&name[1..]);
        let mut cmd = tools::command("", "ffmpeg").unwrap();
        cmd.args(["-v", "error", "-nostdin", "-f", "lavfi", "-i", source, "-t", seconds, "-c:v", "mpeg4", "-c:a", "aac"]).arg(&path);
        tools::capture(&mut cmd, 1024, 15, "FFmpeg").await.unwrap();
        files.insert(name, vec![fs::read(path).unwrap()]);
    }
    let mut xml = String::from("<MPD>");
    for id in 1..=2 {
        xml.push_str(&format!(
            r#"<Period duration="PT{id}S">
            <AdaptationSet mimeType="video/mp4"><Representation height="64"><BaseURL>v{id}.mp4</BaseURL></Representation></AdaptationSet>
            <AdaptationSet mimeType="audio/mp4"><Representation lang="en"><BaseURL>a{id}.m4a</BaseURL></Representation></AdaptationSet>
            </Period>"#
        ));
    }
    xml.push_str("</MPD>");
    files.insert("/show.mpd", vec![xml.into_bytes()]);
    let (root, server) = serve(files).await;
    let job = HLSGrabber::new(&format!("{root}/show.mpd"), dir.path().join("two periods.mp4"), 2);
    let output = job.run().await.unwrap();
    server.abort();
    let mut probe = tools::command("", "ffprobe").unwrap();
    probe.args(["-v", "error", "-show_entries", "stream=codec_type,duration", "-of", "json"]).arg(output);
    let json: serde_json::Value = serde_json::from_slice(&tools::capture(&mut probe, 4096, 10, "FFprobe").await.unwrap()).unwrap();
    for kind in ["video", "audio"] {
        let stream = json["streams"].as_array().unwrap().iter().find(|s| s["codec_type"] == kind).unwrap();
        assert!((stream["duration"].as_str().unwrap().parse::<f64>().unwrap() - 3.).abs() < 0.1, "{stream}");
    }
}

#[tokio::test]
async fn detect_live_imports_for_master_and_browser_rendition() {
    let master = "#EXTM3U\n#EXT-X-DEFINE:NAME=\"slug\",VALUE=\"talk\"\n#EXT-X-STREAM-INF:BANDWIDTH=1\n{$slug}/v.m3u8";
    let child = "#EXTM3U\n#EXT-X-DEFINE:IMPORT=\"slug\"\n#EXT-X-TARGETDURATION:2\n#EXTINF:2,\n{$slug}.ts";
    let (root, server) =
        serve(HashMap::from([("/master.m3u8", vec![master.as_bytes().to_vec()]), ("/talk/v.m3u8", vec![child.as_bytes().to_vec()])])).await;
    let base = format!("{root}/master.m3u8");
    let child = format!("{root}/talk/v.m3u8");
    for (url, parent) in [(base.as_str(), None), (child.as_str(), Some(base.as_str()))] {
        let tracks = stream_tracks_for(url, parent, &RequestOptions::default(), &[], true).await.unwrap();
        assert!(tracks.live);
    }
    server.abort();
}

#[tokio::test]
async fn live_dash_records_video_and_audio_from_one_snapshot_and_finishes_playable() {
    if tools::locate("", "ffmpeg").is_none() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut files = HashMap::new();
    for (init, chunk, source, codec) in [
        ("/v.init", "/v-10.m4s", "testsrc2=size=192x108:rate=16", "libx264"),
        ("/a.init", "/a-10.m4s", "anullsrc=r=48000:cl=stereo", "aac"),
    ] {
        let file = dir.path().join(format!("{codec}.mp4"));
        let mut cmd = tools::command("", "ffmpeg").unwrap();
        cmd.args([
            "-v",
            "error",
            "-nostdin",
            "-f",
            "lavfi",
            "-i",
            source,
            "-t",
            "1",
            "-threads",
            "1",
            "-c",
            codec,
            "-movflags",
            "empty_moov+default_base_moof+frag_keyframe",
            "-n",
        ])
        .arg(&file);
        tools::capture(&mut cmd, 512, 15, "fragmented input").await.unwrap();
        let data = fs::read(&file).unwrap();
        let split = data.windows(4).position(|s| s == b"moof").unwrap() - 4;
        files.insert(init, vec![data[..split].to_vec()]);
        files.insert(chunk, vec![data[split..].to_vec()]);
    }
    let bytes: u64 = files.values().map(|v| v[0].len() as u64).sum();
    let xml = r#"<MPD type="dynamic" minimumUpdatePeriod="PT1S"><Period>
        <SegmentTemplate media="$RepresentationID$-$Time$.m4s" initialization="$RepresentationID$.init" timescale="10">
        <SegmentTimeline><S t="10" d="10"/></SegmentTimeline></SegmentTemplate>
        <AdaptationSet mimeType="video/mp4"><Representation id="v" height="108"/></AdaptationSet>
        <AdaptationSet mimeType="audio/mp4"><Representation id="a" lang="en"/></AdaptationSet></Period></MPD>"#;
    files.insert("/live.mpd", vec![xml.as_bytes().to_vec(), xml.replace("dynamic", "static").into_bytes(), vec![]]);
    // Two independent clocks reset to the same tick, using the same URLs.
    // The first period drops out before the final static refresh.
    let period = xml.split_once("<Period>").unwrap().1.split_once("</Period>").unwrap().0;
    let one = format!(r#"<Period id="first" start="PT0S" duration="PT1S">{period}</Period>"#);
    let two = format!(r#"<Period id="second" start="PT1S" duration="PT1S">{period}</Period>"#);
    let live = |body: &str| format!(r#"<MPD type="dynamic" minimumUpdatePeriod="PT1S">{body}</MPD>"#).into_bytes();
    let both = live(&format!("{one}{two}"));
    let end = format!("<MPD>{two}</MPD>").into_bytes();
    files.insert("/overlap.mpd", vec![live(&one), both.clone(), end.clone()]);
    files.insert("/combined.mpd", vec![both, end.clone()]);
    files.insert("/slide.mpd", vec![live(&one), end]);
    let (root, server) = serve(files).await;
    let mut job = HLSGrabber::new(&format!("{root}/live.mpd"), dir.path().join("concert.ts"), 2);
    job.set_record_live(true);
    let output = timeout(Duration::from_secs(8), job.run()).await.unwrap().unwrap();
    assert_eq!(output, dir.path().join("concert.mp4"));
    assert_eq!(job.progress.bytes.load(Ordering::Relaxed), bytes);
    assert!(job.take_notes().is_empty());
    let mut check = tools::command("", "ffmpeg").unwrap();
    check.args(["-v", "error", "-nostdin", "-xerror", "-i"]).arg(output).args(["-map", "0:v:0", "-map", "0:a:0", "-f", "null", "-"]);
    tools::capture(&mut check, 512, 15, "check both tracks").await.unwrap();

    for kind in ["overlap", "combined", "slide"] {
        let mut job = HLSGrabber::new(&format!("{root}/{kind}.mpd"), dir.path().join(format!("{kind}.mp4")), 2);
        job.set_record_live(true);
        let output = timeout(Duration::from_secs(10), job.run()).await.unwrap().unwrap();
        assert_eq!(job.take_notes(), Vec::<String>::new(), "{kind}");
        assert_eq!(job.progress.bytes.load(Ordering::Relaxed), bytes * 2, "{kind}");
        assert_eq!(job.progress.recorded_ms.load(Ordering::Relaxed), 2000, "{kind}");
        if tools::locate("", "ffprobe").is_some() {
            let mut cmd = tools::command("", "ffprobe").unwrap();
            cmd.args(["-v", "error", "-count_frames", "-show_entries", "stream=codec_type,duration,nb_read_frames", "-of", "json"])
                .arg(output);
            let data = tools::capture(&mut cmd, 4096, 10, "FFprobe").await.unwrap();
            let metadata: serde_json::Value = serde_json::from_slice(&data).unwrap();
            for track in ["video", "audio"] {
                let entry = metadata["streams"].as_array().unwrap().iter().find(|s| s["codec_type"] == track).unwrap();
                assert!((entry["duration"].as_str().unwrap().parse::<f64>().unwrap() - 2.).abs() < 0.1, "{kind} {entry}");
                if track == "video" {
                    assert_eq!(entry["nb_read_frames"], "32");
                }
            }
        }
    }
    server.abort();
}

#[test]
fn map_changes_keep_media_sequence_and_measure_only_used_headers() {
    let base = Url::parse("https://cdn.example.org/video.m3u8").unwrap();
    let text = r#"#EXTM3U
#EXT-X-MEDIA-SEQUENCE:21
#EXT-X-MAP:URI="unused"
#EXT-X-MAP:URI="a",BYTERANGE="1024@0"
#EXTINF:2,
#EXT-X-BYTERANGE:200000@1024
a
#EXT-X-MAP:URI="a",BYTERANGE="1024@0"
#EXTINF:3,
#EXT-X-BYTERANGE:300000
a
#EXT-X-DISCONTINUITY
#EXT-X-MAP:URI="b",BYTERANGE="2048@0"
#EXTINF:4,
#EXT-X-BYTERANGE:600000@2048
b
#EXT-X-MAP:URI="trailing"
#EXT-X-ENDLIST"#;
    let p = media_playlist(text, &base).unwrap();
    assert_eq!(p.sequence, Some(21));
    assert_eq!(p.durations_ms, [2000, 3000, 4000]);
    assert_eq!(p.segments.len(), 3);
    assert_eq!(p.parts().map(|part| part.byte_range.unwrap()).collect::<Vec<_>>(),
        [(0, 1024), (1024, 200000), (201024, 300000), (0, 2048), (2048, 600000)]);
    assert_eq!(p.range_bytes(), Some(1103072));
    assert_eq!(p.map_at(1).unwrap().url, "https://cdn.example.org/a");
    assert_eq!(p.map_at(2).unwrap().url, "https://cdn.example.org/b");
    let progress = TrackProgress::new(&p);
    assert_eq!(progress.segments, 3);
    assert_eq!(progress.init_indices, [0, 3]);
    let no_size = text.replace(",BYTERANGE=\"1024@0\"", "");
    assert_eq!(media_playlist(&no_size, &base).unwrap().range_bytes(), None);
    let repeat = media_playlist(&text.replace("URI=\"b\",BYTERANGE=\"2048@0\"", "URI=\"a\",BYTERANGE=\"1024@0\""), &base).unwrap();
    assert_eq!(repeat.parts().count(), 5, "a discontinuity can reset timestamps with the same init");
}

#[tokio::test]
async fn hls_changed_headers_join_finished_and_live_video_with_one_continuous_audio_track() {
    if tools::locate("", "ffmpeg").is_none() || tools::locate("", "ffprobe").is_none() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut files = HashMap::new();
    for (init, chunk, source, seconds, codec) in [
        ("/one.init", "/one.m4s", "color=c=red:s=96x64:r=10", "1", "libx264"),
        ("/two.init", "/two.m4s", "color=c=blue:s=96x64:r=10", "1", "libx264"),
        ("/a.init", "/a.m4s", "anullsrc=r=48000:cl=stereo", "2", "aac"),
    ] {
        let file = dir.path().join(format!("{}.mp4", &init[1..]));
        let mut cmd = tools::command("", "ffmpeg").unwrap();
        cmd.args(["-v", "error", "-nostdin", "-f", "lavfi", "-i", source, "-t", seconds, "-threads", "1",
            "-c", codec, "-movflags", "empty_moov+default_base_moof+frag_keyframe", "-n"]).arg(&file);
        tools::capture(&mut cmd, 512, 15, "fragmented input").await.unwrap();
        let data = fs::read(&file).unwrap();
        let split = data.windows(4).position(|s| s == b"moof").unwrap() - 4;
        files.insert(init, vec![data[..split].to_vec()]);
        files.insert(chunk, vec![data[split..].to_vec()]);
    }
    let bytes: u64 = files.values().map(|v| v[0].len() as u64).sum();
    let first = "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:40\n#EXT-X-TARGETDURATION:1\n#EXT-X-MAP:URI=\"one.init\"\n#EXTINF:1,\none.m4s\n";
    let last = format!("{first}#EXT-X-DISCONTINUITY\n#EXT-X-MAP:URI=\"two.init\"\n#EXTINF:1,\ntwo.m4s\n#EXT-X-ENDLIST");
    files.insert("/show.m3u8", vec![last.as_bytes().to_vec()]);
    let parts = first.replace("#EXTINF:1,\none.m4s", "#EXT-X-PART:DURATION=1,URI=\"one.m4s\"");
    files.insert("/parts.m3u8", vec![parts.into_bytes(), last.as_bytes().to_vec()]);
    files.insert("/live.m3u8", vec![first.as_bytes().to_vec(), last.into_bytes()]);
    // A window can slide past the first section while the header bytes
    // stay identical. The discontinuity still resets the timestamps.
    let slid = "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:41\n#EXT-X-DISCONTINUITY\n#EXT-X-MAP:URI=\"one.init\"\n#EXTINF:1,\ntwo.m4s\n#EXT-X-ENDLIST";
    files.insert("/sliding.m3u8", vec![first.as_bytes().to_vec(), slid.as_bytes().to_vec()]);
    files.insert("/a.m3u8", vec![b"#EXTM3U\n#EXT-X-MAP:URI=\"a.init\"\n#EXTINF:2,\na.m4s\n#EXT-X-ENDLIST".to_vec()]);
    let (root, server) = serve(files).await;
    for kind in ["show", "live", "sliding", "parts"] {
        let mut job = HLSGrabber::new(&format!("{root}/{kind}.m3u8"), dir.path().join(format!("{kind}.mp4")), 2);
        job.set_audio_url(Some(format!("{root}/a.m3u8")));
        job.set_record_live(kind != "show");
        let output = timeout(Duration::from_secs(12), job.run()).await.unwrap().unwrap();
        assert!(job.take_notes().is_empty());
        assert_eq!(job.progress.bytes.load(Ordering::Relaxed), bytes);
        let mut probe = tools::command("", "ffprobe").unwrap();
        probe.args(["-v", "error", "-count_frames", "-show_entries", "stream=codec_type,duration,nb_read_frames", "-of", "json"]).arg(output);
        let json: serde_json::Value = serde_json::from_slice(&tools::capture(&mut probe, 4096, 10, "FFprobe").await.unwrap()).unwrap();
        for track in ["video", "audio"] {
            let stream = json["streams"].as_array().unwrap().iter().find(|s| s["codec_type"] == track).unwrap();
            assert!((stream["duration"].as_str().unwrap().parse::<f64>().unwrap() - 2.).abs() < 0.1, "{stream}");
            if track == "video" {
                assert_eq!(stream["nb_read_frames"], "20");
            }
        }
    }
    server.abort();
}

#[test]
fn camera_angle_uses_its_own_quality_group_and_matching_audio() {
    let url = Url::parse("https://cdn.example/class/main.m3u8").unwrap();
    let master = r#"#EXTM3U
#EXT-X-MEDIA:TYPE=VIDEO,GROUP-ID="low",NAME="Slides",URI="slides.m3u8?token=two"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="a",NAME="Teacher",URI="teacher.m3u8"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="b",NAME="Room",URI="room.m3u8"
#EXT-X-STREAM-INF:BANDWIDTH=40000,AUDIO="b",VIDEO="high"
main-HD.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=10000,AUDIO="a",VIDEO="low"
main-SD.m3u8"#;
    let target = "https://cdn.example/class/slides.m3u8?token=two";
    let Playlist::Master { video, audio, .. } = parse_playlist_with(master, &url, &[], Some(target)).unwrap() else { panic!() };
    assert_eq!(video, target);
    assert_eq!(audio.unwrap(), "https://cdn.example/class/teacher.m3u8");
    let Playlist::Master { video, .. } = parse_playlist(master, &url).unwrap() else { panic!() };
    assert!(video.ends_with("main-HD.m3u8"));
}

#[test]
fn low_latency_ranges_are_bounded_and_distinct_from_regular_segment_ranges() {
    let base = Url::parse("https://cdn.example/v.m3u8").unwrap();
    let body = r#"#EXTM3U
#EXT-X-MEDIA-SEQUENCE:10
#EXT-X-SKIP:SKIPPED-SEGMENTS=12
#EXT-X-PART-INF:PART-TARGET=0.24
#EXT-X-MAP:URI="init"
#EXT-X-PART:DURATION=0.24,URI="part",BYTERANGE="100@300"
#EXT-X-PART:DURATION=0.24,URI="part",BYTERANGE="150"
#EXTINF:0.48,
#EXT-X-BYTERANGE:250@300
part
#EXT-X-PART:DURATION=0.24,URI="new",GAP=YES
#EXT-X-PRELOAD-HINT:TYPE=PART,URI="not-yet"
"#;
    let p = media_playlist(body, &base).unwrap();
    assert_eq!(p.sequence, Some(22));
    assert_eq!(p.partial.target_ms, 240);
    assert_eq!(p.durations_ms, [480]);
    assert_eq!(p.segments[0].byte_range, Some((300, 250)));
    assert_eq!(p.partial.groups[&0][1].segment.byte_range, Some((400, 150)));
    assert_eq!(p.partial.groups[&1].len(), 1);
    assert!(p.partial.groups[&1][0].gap);
    for invalid in [
        body.replace("100@300", "0@300"),
        body.replace("100@300", "100"),
        body.replace("DURATION=0.24", "DURATION=NaN"),
        body.replace("SKIPPED-SEGMENTS=12", "SKIPPED-SEGMENTS=18446744073709551615"),
        body.replace("URI=\"new\"", "URI=\"file:///test\""),
    ] {
        assert!(media_playlist(&invalid, &base).is_err());
    }
}

const LL: &str = "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:30\n#EXT-X-TARGETDURATION:2\n#EXT-X-PART-INF:PART-TARGET=0.1\n";

#[tokio::test]
async fn low_latency_stages_parts_once_across_repeats_delta_updates_and_complete_parents() {
    let a = "#EXT-X-PART:DURATION=0.1,URI=\"a\",INDEPENDENT=YES\n";
    let b = "#EXT-X-PART:DURATION=0.1,URI=\"b\"\n";
    let c = "#EXT-X-PART:DURATION=0.1,URI=\"c\"\n";
    let first = format!("{LL}{a}#EXT-X-PRELOAD-HINT:TYPE=PART,URI=\"future\"\n");
    let second = format!("{LL}{a}{b}#EXTINF:0.2,\nfull1\n{c}").replace("URI=\"a\"", "URI=\"a?expired\"");
    let end = format!("{LL}#EXT-X-SKIP:SKIPPED-SEGMENTS=1\n#EXTINF:0.2,\nfull2\n#EXTINF:0.2,\nfull3\n#EXT-X-ENDLIST");
    let (root, server) = serve(HashMap::from([
        ("/show.m3u8", vec![first.as_bytes().to_vec(), first.into_bytes(), second.into_bytes(), end.into_bytes()]),
        ("/a", vec![b"first".to_vec()]),
        ("/b", vec![b"second".to_vec()]),
        ("/c", vec![b"partial".to_vec()]),
        ("/full2", vec![b"third".to_vec()]),
        ("/full3", vec![b"fourth".to_vec()]),
    ]))
    .await;
    let dir = tempfile::tempdir().unwrap();
    let mut job = HLSGrabber::new(&format!("{root}/show.m3u8"), dir.path().join("show.ts"), 1);
    job.set_ts_to_mp4(false);
    job.set_record_live(true);
    let saved = timeout(Duration::from_secs(5), job.run()).await.unwrap().unwrap();
    server.abort();
    let bytes = fs::read(saved).unwrap();
    assert_eq!(bytes, b"firstsecondthirdfourth", "{:?}", job.take_notes());
    assert_eq!(job.progress.bytes.load(Ordering::Relaxed), bytes.len() as u64);
    assert_eq!(job.progress.recorded_ms.load(Ordering::Relaxed), 600);
    assert!(job.take_notes().is_empty());
}

#[tokio::test]
async fn stopping_before_full_segment_keeps_only_complete_parts_and_cancel_discards_all() {
    for cancel in [false, true] {
        let body = format!("{LL}#EXT-X-PART:DURATION=0.1,URI=\"a\"\n#EXT-X-PART:DURATION=0.1,URI=\"gap\",GAP=YES\n");
        let (root, server) = serve(HashMap::from([("/live.m3u8", vec![body.into_bytes()]), ("/a", vec![b"complete".to_vec()])])).await;
        let dir = tempfile::tempdir().unwrap();
        let mut job = HLSGrabber::new(&format!("{root}/live.m3u8"), dir.path().join("clip.ts"), 1);
        job.set_ts_to_mp4(false);
        job.set_record_live(true);
        let control = job.control();
        let progress = job.progress();
        let record = tokio::spawn(async move { job.run().await });
        timeout(Duration::from_secs(5), async {
            while progress.done_parts.load(Ordering::Relaxed) == 0 {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        if cancel {
            control.cancel()
        } else {
            control.stop()
        }
        let result = timeout(Duration::from_secs(3), record).await.unwrap().unwrap();
        server.abort();
        if cancel {
            assert!(result.unwrap_err().is::<DownloadStopped>());
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        } else {
            assert_eq!(fs::read(result.unwrap()).unwrap(), b"complete");
            assert_eq!(progress.recorded_ms.load(Ordering::Relaxed), 100);
        }
    }
}

#[tokio::test]
async fn completed_low_latency_tail_keeps_only_parts_without_a_parent() {
    let full = "#EXT-X-PART:DURATION=0.1,URI=\"first\"\n#EXTINF:0.1,\nparent\n";
    let tail = "#EXT-X-PART:DURATION=0.1,URI=\"second\"\n#EXT-X-PART:DURATION=0.1,URI=\"third\"\n";
    let files = HashMap::from([
        ("/complete.m3u8", vec![format!("{LL}{full}{tail}#EXT-X-ENDLIST").into_bytes()]),
        ("/parts.m3u8", vec![format!("{LL}{tail}#EXT-X-ENDLIST").into_bytes()]),
        ("/parent", vec![b"one".to_vec()]),
        ("/second", vec![b"two".to_vec()]),
        ("/third", vec![b"three".to_vec()]),
    ]);
    let (root, server) = serve(files).await;
    let dir = tempfile::tempdir().unwrap();
    for (name, expected) in [("complete", "onetwothree"), ("parts", "twothree")] {
        let mut job = HLSGrabber::new(&format!("{root}/{name}.m3u8"), dir.path().join(format!("{name}.ts")), 2);
        job.set_ts_to_mp4(false);
        let saved = timeout(Duration::from_secs(5), job.run()).await.unwrap().unwrap();
        assert_eq!(fs::read(saved).unwrap(), expected.as_bytes());
    }
    server.abort();
}

#[tokio::test]
async fn expired_parts_wait_for_the_parent_and_delta_updates_keep_the_header() {
    let init = "#EXT-X-MAP:URI=\"header\"\n";
    let old = "#EXT-X-PART:DURATION=0.1,URI=\"expired\"\n";
    let first = "#EXT-X-PART:DURATION=0.1,URI=\"a\"\n";
    let end = format!("{LL}#EXT-X-SKIP:SKIPPED-SEGMENTS=1\n#EXTINF:0.2,\nfinal\n#EXT-X-ENDLIST");
    let (root, server) = serve(HashMap::from([
        (
            "/live.m3u8",
            vec![
                format!("{LL}{init}{old}").into_bytes(),
                format!("{LL}{init}{first}").into_bytes(),
                format!("{LL}{init}{first}{old}#EXTINF:0.2,\nparent\n").into_bytes(),
                end.into_bytes(),
            ],
        ),
        ("/a", vec![b"unfinished".to_vec()]),
        ("/header", vec![b"header-".to_vec()]),
        ("/parent", vec![b"one".to_vec()]),
        ("/final", vec![b"two".to_vec()]),
    ]))
    .await;
    let dir = tempfile::tempdir().unwrap();
    let mut job = HLSGrabber::new(&format!("{root}/live.m3u8"), dir.path().join("test.ts"), 1);
    job.set_ts_to_mp4(false);
    job.set_record_live(true);
    let saved = timeout(Duration::from_secs(5), job.run()).await.unwrap().unwrap();
    server.abort();
    assert_eq!(fs::read(saved).unwrap(), b"header-onetwo");
    assert_eq!(job.progress.recorded_ms.load(Ordering::Relaxed), 400);
    assert!(job.take_notes().is_empty());
}

#[tokio::test]
async fn copied_blocking_reload_requests_full_windows_without_rewriting_the_signature() {
    let first = format!("{LL}#EXT-X-PART:DURATION=0.1,URI=\"one\"\n");
    let end = format!("{LL}#EXTINF:0.1,\nparent\n#EXTINF:0.1,\ntwo\n#EXT-X-ENDLIST");
    let (root, server) = serve(HashMap::from([
        ("/show.m3u8?sig=a%2Bb+z&lang=ta", vec![first.into_bytes(), end.into_bytes()]),
        ("/one", vec![b"one".to_vec()]),
        ("/two", vec![b"two".to_vec()]),
    ]))
    .await;
    let link = format!("{root}/show.m3u8?_HLS_msn=30&sig=a%2Bb+z&_HLS_part=1&lang=ta&_HLS_skip=v2");
    let dir = tempfile::tempdir().unwrap();
    let mut job = HLSGrabber::new(&link, dir.path().join("live.ts"), 1);
    job.set_ts_to_mp4(false);
    job.set_record_live(true);
    let saved = timeout(Duration::from_secs(5), job.run()).await.unwrap().unwrap();
    server.abort();
    assert_eq!(fs::read(saved).unwrap(), b"onetwo");
    assert!(job.take_notes().is_empty());
    assert_eq!(playlist_url("https://cdn.test/list?_HLS_skip=YES#x"), "https://cdn.test/list#x");
    let unrelated = "https://cdn.test/media?id=1&_HLS_part=custom&sig=a%2Bb+z";
    assert_eq!(playlist_url(unrelated), unrelated);
}

#[tokio::test]
async fn live_hls_renews_only_the_selected_track_including_browser_choices() {
    let master = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=300\ncam?view=left&sig=old\n";
    let newer = format!("{}#EXT-X-STREAM-INF:BANDWIDTH=900\ncam?view=right&sig=new\n", master.replace("old", "new"));
    let start = format!("{LL}#EXTINF:1,\na\n");
    let end = format!("{start}#EXTINF:1,\nb\n#EXT-X-ENDLIST");
    for browser in [true, false] {
        let (root, server) = serve(HashMap::from([
            ("/master", if browser { vec![newer.as_bytes().to_vec()] } else { vec![master.as_bytes().to_vec(), newer.as_bytes().to_vec()] }),
            ("/cam?view=left&sig=old", vec![start.as_bytes().to_vec(), b"<html>Expired</html>".to_vec()]),
            ("/cam?view=left&sig=new", vec![end.as_bytes().to_vec()]),
            ("/a", vec![b"A".to_vec()]),
            ("/b", vec![b"B".to_vec()]),
        ])).await;
        let dir = tempfile::tempdir().unwrap();
        let link = if browser { "cam?view=left&sig=old" } else { "master" };
        let mut job = HLSGrabber::new(&format!("{root}/{link}"), dir.path().join("renew.ts"), 1);
        if browser {
            job.set_master_url(Some(format!("{root}/master")));
        }
        job.set_ts_to_mp4(false);
        job.set_record_live(true);
        let saved = timeout(Duration::from_secs(5), job.run()).await.unwrap().unwrap();
        server.abort();
        assert_eq!(fs::read(saved).unwrap(), b"AB");
        assert_eq!(job.progress.recorded_ms.load(Ordering::Relaxed), 2000);
        assert!(job.take_notes().is_empty());
    }
}

#[tokio::test]
async fn hls_declared_gaps_skip_only_absent_bytes_and_keep_the_sequence() {
    let first = format!("{LL}#EXTINF:1,\na\n");
    let next = format!("{first}#EXTINF:1,\n#EXT-X-GAP\nmissing\n");
    let end = format!("{next}#EXTINF:1,\nc\n#EXT-X-ENDLIST");
    let (root, server) = serve(HashMap::from([
        ("/vod", vec![end.as_bytes().to_vec()]),
        ("/live", vec![first.into_bytes(), next.clone().into_bytes(), next.into_bytes(), end.into_bytes()]),
        ("/a", vec![b"A".to_vec()]),
        ("/missing", vec![b"never use me".to_vec()]),
        ("/c", vec![b"C".to_vec()]),
    ])).await;
    let dir = tempfile::tempdir().unwrap();
    for kind in ["live", "vod"] {
        let mut job = HLSGrabber::new(&format!("{root}/{kind}"), dir.path().join(format!("{kind}.ts")), 1);
        job.set_record_live(kind == "live");
        job.set_ts_to_mp4(false);
        let saved = timeout(Duration::from_secs(5), job.run()).await.unwrap().unwrap();
        assert_eq!(fs::read(saved).unwrap(), b"AC");
        assert_eq!(job.take_notes().iter().filter(|s| s.contains("Skipped 1")).count(), 1);
        if kind == "live" {
            assert_eq!(job.progress.recorded_ms.load(Ordering::Relaxed), 2000);
        }
    }
    server.abort();
}

#[test]
fn vod_gaps_preserve_inherited_offsets_and_remap_only_the_last_header() {
    let text = "#EXTM3U\n#EXT-X-MAP:URI=\"old\"\n#EXT-X-GAP\n#EXT-X-BYTERANGE:4@0\nall\n\
        #EXT-X-MAP:URI=\"new\",BYTERANGE=\"10@0\"\n#EXT-X-GAP\n#EXT-X-BYTERANGE:2\nall\n\
        #EXTINF:2,\n#EXT-X-BYTERANGE:3\nall\n#EXT-X-MAP:URI=\"unused\"\n#EXT-X-GAP\nmissing\n#EXT-X-ENDLIST";
    let mut p = media_playlist(text, &Url::parse("https://example.org/v").unwrap()).unwrap();
    p.omit_gaps();
    assert_eq!(p.segments.len(), 1);
    assert_eq!(p.durations_ms, [2000]);
    assert!(p.init.as_ref().unwrap().url.ends_with("/new"));
    assert!(p.map_changes.is_empty());
    assert_eq!(p.segments[0].byte_range, Some((6, 3)));
    assert_eq!(p.range_bytes(), Some(13));
}

#[tokio::test]
async fn dash_independent_mirrors_cover_initialization_media_and_end_number() {
    let xml = br#"<MPD><BaseURL>primary/</BaseURL><BaseURL>backup/</BaseURL><Period>
        <AdaptationSet mimeType="video/mp4"><BaseURL>camera/</BaseURL>
        <SegmentTemplate startNumber="7" endNumber="8" duration="2" initialization="init" media="$Number$.m4s"/>
        <Representation height="720"/></AdaptationSet></Period></MPD>"#;
    let (root, server) = serve(HashMap::from([
        ("/m.mpd", vec![xml.to_vec()]),
        ("/primary/camera/init", vec![b"<html>gone</html>".to_vec()]),
        ("/backup/camera/init", vec![b"H".to_vec()]),
        ("/primary/camera/7.m4s", vec![b"should prefer the working location".to_vec()]),
        ("/backup/camera/7.m4s", vec![b"A".to_vec()]),
        ("/primary/camera/8.m4s", vec![b"B".to_vec()]),
    ])).await;
    let dir = tempfile::tempdir().unwrap();
    let mut job = HLSGrabber::new(&format!("{root}/m.mpd"), dir.path().join("test.ts"), 1);
    job.set_ts_to_mp4(false);
    let parts = job.fetch_playlist().await.unwrap();
    assert_eq!(parts, [format!("{root}/primary/camera/7.m4s"), format!("{root}/primary/camera/8.m4s")]);
    let saved = timeout(Duration::from_secs(6), job.run()).await.unwrap().unwrap();
    server.abort();
    assert_eq!(fs::read(saved).unwrap(), b"HAB");
    assert_eq!(job.progress.bytes.load(Ordering::Relaxed), 3);
}

#[tokio::test]
async fn live_hls_recovers_from_a_forbidden_segment_without_a_second_header_or_repeated_content() {
    let master = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=300\ncam?sig=one\n";
    let start = "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MAP:URI=\"header\"\n#EXTINF:1,\na.ts?sig=one\n";
    let first = format!("{start}#EXTINF:1,\nexpired/b.ts\n");
    let next = format!("{}#EXTINF:1,\nb.ts?sig=two\n#EXT-X-ENDLIST", start.replace("one", "two"));
    let (root, server) = serve(HashMap::from([
        ("/master", vec![master.as_bytes().to_vec(), master.replace("one", "two").into_bytes()]),
        ("/cam?sig=one", vec![first.into_bytes()]),
        ("/cam?sig=two", vec![next.into_bytes()]),
        ("/header", vec![b"H".to_vec()]),
        ("/a.ts?sig=one", vec![b"A".to_vec()]),
        ("/a.ts?sig=two", vec![b"repeated".to_vec()]),
        ("/b.ts?sig=two", vec![b"B".to_vec()]),
    ])).await;
    let dir = tempfile::tempdir().unwrap();
    let mut job = HLSGrabber::new(&format!("{root}/master"), dir.path().join("show.ts"), 1);
    job.set_record_live(true);
    job.set_ts_to_mp4(false);
    let saved = timeout(Duration::from_secs(5), job.run()).await.unwrap().unwrap();
    server.abort();
    assert_eq!(fs::read(saved).unwrap(), b"HAB");
    assert_eq!(job.progress.recorded_ms.load(Ordering::Relaxed), 2000);
    assert!(job.take_notes().is_empty());
}

#[tokio::test]
async fn renewed_audio_imports_the_fresh_masters_definitions_and_keeps_the_language() {
    let master = br#"#EXTM3U
#EXT-X-DEFINE:NAME="revision",VALUE="fresh"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="sound",LANGUAGE="en",URI="audio?lang=en&sig=two"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="sound",LANGUAGE="de",URI="audio?lang=de&sig=two"
#EXT-X-STREAM-INF:BANDWIDTH=300,AUDIO="sound"
cam?sig=two"#;
    let track = b"#EXTM3U\n#EXT-X-DEFINE:IMPORT=\"revision\"\n#EXTINF:1,\n{$revision}.aac\n";
    let (root, server) = serve(HashMap::from([
        ("/master", vec![master.to_vec()]), ("/audio?lang=de&sig=two", vec![track.to_vec()]),
    ])).await;
    let dir = tempfile::tempdir().unwrap();
    let job = HLSGrabber::new(&format!("{root}/master"), dir.path().join("lesson.ts"), 1);
    let parent = Parent::new(format!("{root}/master"), Definitions::new());
    let current = MediaPlaylist { source: format!("{root}/audio?lang=de&sig=one"), parent: Some(parent.clone()), ..Default::default() };
    let next = parent.refresh(&job, &Client::new(), &current, Stream::Audio).await.unwrap();
    server.abort();
    assert!(next.source.ends_with("lang=de&sig=two"));
    assert!(next.segments[0].url.ends_with("/fresh.aac"));
}

#[test]
fn video_choices_exclude_preview_images_and_respect_in_band_audio() {
    let base = Url::parse("https://media.example/movie").unwrap();
    for tag in ["#EXT-X-I-FRAMES-ONLY", "#EXT-X-IMAGES-ONLY"] {
        assert!(media_playlist(&format!("#EXTM3U\n{tag}\n#EXTINF:1,\npreview.ts\n#EXT-X-ENDLIST"), &base).is_err());
    }
    for tag in ["#EXT-X-I-FRAME-STREAM-INF", "#EXT-X-IMAGE-STREAM-INF"] {
        let preview = format!("#EXTM3U\n{tag}:BANDWIDTH=20000,URI=\"seek.m3u8\"\n");
        assert!(parse_playlist(&preview, &base).is_err());
        let full = format!("{preview}#EXT-X-STREAM-INF:BANDWIDTH=90000\nshow.m3u8\n");
        assert!(matches!(parse_playlist(&full, &base), Ok(Playlist::Master { .. })));
    }
    let text = r#"#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="lang",LANGUAGE="de",NAME="German",DEFAULT=NO,URI="de"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="lang",LANGUAGE="en",NAME="Original",DEFAULT=YES
#EXT-X-STREAM-INF:BANDWIDTH=80000,CODECS="avc1.42e01f,mp4a.40.2",AUDIO="lang"
movie.ts
#EXT-X-STREAM-INF:BANDWIDTH=320000,CODECS="mp4a.40.2"
audio.aac"#;
    for (languages, expected) in [(vec![], None), (vec!["de".into()], Some("https://media.example/de"))] {
        let Playlist::Master { video, audio, tracks } = parse_playlist_with(text, &base, &languages, None).unwrap() else { panic!() };
        assert!(video.ends_with("movie.ts"));
        assert_eq!(audio.as_deref(), expected);
        assert_eq!(tracks.audio.len(), 2);
        assert!(tracks.audio[1].url.is_empty());
    }
    assert!(!audio_variant("BANDWIDTH=50"));
    assert!(!audio_variant("RESOLUTION=800x400,CODECS=\"mp4a\""));
}

#[test]
fn dash_hides_seek_tracks_and_recognizes_undeclared_aac() {
    let base = Url::parse("https://media.example/movie.mpd").unwrap();
    for fields in [r#"<ContentComponent contentType="audio"/>"#, ""] {
        let xml = format!(r#"<MPD mediaPresentationDuration="PT3S"><Period>
            <AdaptationSet id="10" mimeType="video/mp4"><Representation height="720" id="movie"><BaseURL>v.mp4</BaseURL></Representation>
                <Representation height="1440" id="seeking"><EssentialProperty schemeIdUri="http://dashif.org/guidelines/trickmode"/></Representation>
            </AdaptationSet>
            <AdaptationSet mimeType="video/mp4"><EssentialProperty schemeIdUri="http://dashif.org/guidelines/trickmode" value="10"/>
                <Representation height="1080" id="preview"/></AdaptationSet>
            <AdaptationSet mimeType="image/jpeg"><Representation height="2160" id="thumbs"/></AdaptationSet>
            <AdaptationSet lang="fr">{fields}<Representation id="sound" codecs="mp4a.40.2" audioSamplingRate="48000" bandwidth="128000">
                <BaseURL>a.m4a</BaseURL></Representation></AdaptationSet>
            <AdaptationSet mimeType="application/mp4" codecs="stpp"><Representation bandwidth="9999999"/></AdaptationSet>
            </Period></MPD>"#);
        let mpd = dash::parse(&xml, &base).unwrap();
        let (v, a) = mpd.choose(None, &[]).unwrap();
        assert_eq!(v.id, "movie");
        assert_eq!(a.unwrap().id, "sound");
        assert_eq!(mpd.representations.iter().filter(|r| r.is_video()).count(), 1);
    }
    let xml = r#"<MPD><Period><AdaptationSet><Representation height="360" mimeType="video/mp4"/></AdaptationSet>
        <AdaptationSet><Representation id="sound" bandwidth="64000"/><ContentComponent contentType="audio"/></AdaptationSet>
        <AdaptationSet mimeType="application/ttml+xml"><Representation height="1080"/></AdaptationSet>
        </Period></MPD>"#;
    let mpd = dash::parse(xml, &base).unwrap();
    let (v, a) = mpd.choose(None, &[]).unwrap();
    assert_eq!(v.height, 360);
    assert_eq!(a.unwrap().id, "sound");
}

const PATHS: &str = r#"#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=300000,RESOLUTION=640x360,PATHWAY-ID="a",STABLE-VARIANT-ID="show"
expired/main
#EXT-X-STREAM-INF:BANDWIDTH=300000,RESOLUTION=640x360,PATHWAY-ID="b",STABLE-VARIANT-ID="show"
backup/main
"#;

#[tokio::test]
async fn hls_failover_uses_only_declared_equivalent_paths() {
    let vod = b"#EXTM3U\n#EXTINF:1,\nsegment\n#EXT-X-ENDLIST\n";
    for signed in [true, false] {
        let master = if signed { PATHS.to_string() } else { PATHS.replace(",STABLE-VARIANT-ID=\"show\"", "") };
        let (root, server) = serve(HashMap::from([
            ("/master", vec![master.into_bytes()]), ("/backup/main", vec![vod.to_vec()]), ("/backup/segment", vec![b"ok".to_vec()]),
        ])).await;
        for browser in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let address = if browser { "expired/main" } else { "master" };
            let mut job = HLSGrabber::new(&format!("{root}/{address}"), dir.path().join("movie.ts"), 1);
            if browser { job.set_master_url(Some(format!("{root}/master"))); }
            job.set_ts_to_mp4(false);
            let saved = job.run().await;
            if signed { assert_eq!(fs::read(saved.unwrap()).unwrap(), b"ok"); } else { assert!(saved.is_err()); }
        }
        server.abort();
    }
}

#[tokio::test]
async fn moved_hls_paths_keep_the_selected_identity_and_sequence() {
    let before = PATHS.split("#EXT-X-STREAM-INF:BANDWIDTH=300000,RESOLUTION=640x360,PATHWAY-ID=\"b\"").next().unwrap().replace("expired/", "old/");
    let start = format!("{LL}#EXTINF:1,\nfirst\n");
    let end = format!("{start}#EXTINF:1,\nsecond\n#EXT-X-ENDLIST");
    for browser in [false, true] {
        let (root, server) = serve(HashMap::from([
            ("/master", vec![before.as_bytes().to_vec(), before.replace("old/", "new/").into_bytes()]),
            ("/old/main", vec![start.as_bytes().to_vec(), vec![]]), ("/old/first", vec![b"A".to_vec()]),
            ("/new/main", vec![end.as_bytes().to_vec()]), ("/new/second", vec![b"B".to_vec()]),
        ])).await;
        let dir = tempfile::tempdir().unwrap();
        let address = if browser { "old/main" } else { "master" };
        let mut job = HLSGrabber::new(&format!("{root}/{address}"), dir.path().join("movie.ts"), 1);
        if browser { job.set_master_url(Some(format!("{root}/master"))); }
        job.set_ts_to_mp4(false);
        job.set_record_live(true);
        let saved = timeout(Duration::from_secs(5), job.run()).await.unwrap().unwrap();
        assert_eq!(fs::read(saved).unwrap(), b"AB");
        assert!(job.take_notes().is_empty());
        server.abort();
    }
}

#[tokio::test]
async fn a_second_verified_path_can_rescue_a_failed_backup_segment() {
    let master = PATHS.replace("expired/main", "first/main") +
        "#EXT-X-STREAM-INF:BANDWIDTH=300000,RESOLUTION=640x360,PATHWAY-ID=\"c\",STABLE-VARIANT-ID=\"show\"\nlast/main\n";
    let main = "#EXTM3U\n#EXTINF:1,\na\n#EXTINF:1,\n/expired/b\n#EXT-X-ENDLIST\n";
    let (root, server) = serve(HashMap::from([
        ("/master", vec![master.into_bytes()]), ("/first/main", vec![main.as_bytes().to_vec()]),
        ("/first/a", vec![b"A".to_vec()]), ("/backup/main", vec![main.replace("/expired/b", "/expired/retry").into_bytes()]),
        ("/last/main", vec![main.replace("/expired/b", "b").into_bytes()]), ("/last/b", vec![b"B".to_vec()]),
    ])).await;
    let dir = tempfile::tempdir().unwrap();
    let mut job = HLSGrabber::new(&format!("{root}/master"), dir.path().join("movie.ts"), 2);
    job.set_ts_to_mp4(false);
    let saved = timeout(Duration::from_secs(5), job.run()).await.unwrap().unwrap();
    assert_eq!(fs::read(saved).unwrap(), b"AB");
    server.abort();
}

#[tokio::test]
async fn a_live_backup_already_known_can_survive_a_master_outage() {
    let master = PATHS.replace("expired/main", "first/main");
    let first = format!("{LL}#EXTINF:1,\na\n");
    let last = format!("{first}#EXTINF:1,\nb\n#EXT-X-ENDLIST");
    let (root, server) = serve(HashMap::from([
        ("/master", vec![master.into_bytes(), vec![]]),
        ("/first/main", vec![first.into_bytes(), vec![]]), ("/first/a", vec![b"A".to_vec()]),
        ("/backup/main", vec![last.into_bytes()]), ("/backup/b", vec![b"B".to_vec()]),
    ])).await;
    let dir = tempfile::tempdir().unwrap();
    let mut job = HLSGrabber::new(&format!("{root}/master"), dir.path().join("live.ts"), 1);
    job.set_record_live(true);
    job.set_ts_to_mp4(false);
    let saved = timeout(Duration::from_secs(5), job.run()).await.unwrap().unwrap();
    assert_eq!(fs::read(saved).unwrap(), b"AB");
    server.abort();
}

#[tokio::test]
async fn hls_failed_vod_part_requires_a_matching_backup_timeline() {
    let master = PATHS.replace("expired/main", "first/main");
    let main = "#EXTM3U\n#EXTINF:1,\na\n#EXTINF:1,\n/expired/b\n#EXT-X-ENDLIST\n";
    for matching in [true, false] {
        let duration = if matching { 1 } else { 2 };
        let backup = main.replace("/expired/b", "b").replace("#EXTINF:1,", &format!("#EXTINF:{duration},"));
        let (root, server) = serve(HashMap::from([
            ("/master", vec![master.as_bytes().to_vec()]), ("/first/main", vec![main.as_bytes().to_vec()]),
            ("/first/a", vec![b"A".to_vec()]), ("/backup/main", vec![backup.into_bytes()]), ("/backup/b", vec![b"B".to_vec()]),
        ])).await;
        let dir = tempfile::tempdir().unwrap();
        let mut job = HLSGrabber::new(&format!("{root}/master"), dir.path().join("movie.ts"), 2);
        job.set_ts_to_mp4(false);
        let saved = job.run().await;
        if matching { assert_eq!(fs::read(saved.unwrap()).unwrap(), b"AB"); } else { assert!(saved.is_err()); }
        server.abort();
    }
}

#[tokio::test]
async fn dash_preserves_the_only_audio_when_containers_differ() {
    if tools::locate("", "ffmpeg").is_none() || tools::locate("", "ffprobe").is_none() { return; }
    let dir = tempfile::tempdir().unwrap();
    let mut files = HashMap::new();
    for (name, input, codec) in [
        ("/v.mp4", "color=c=green:s=96x64:r=10", "mpeg4"),
        ("/a.webm", "anullsrc=r=48000:cl=stereo", "libopus"),
    ] {
        let path = dir.path().join(&name[1..]);
        let mut cmd = tools::command("", "ffmpeg").unwrap();
        cmd.args(["-v", "error", "-nostdin", "-f", "lavfi", "-i", input, "-t", "1", "-c", codec]).arg(&path);
        tools::capture(&mut cmd, 1024, 15, "FFmpeg").await.unwrap();
        files.insert(name, vec![fs::read(path).unwrap()]);
    }
    let xml = br#"<MPD mediaPresentationDuration="PT1S"><Period>
        <AdaptationSet mimeType="video/mp4"><Representation height="64"><BaseURL>v.mp4</BaseURL></Representation></AdaptationSet>
        <AdaptationSet mimeType="audio/webm"><Representation codecs="opus"><BaseURL>a.webm</BaseURL></Representation></AdaptationSet>
        </Period></MPD>"#;
    files.insert("/show.mpd", vec![xml.to_vec()]);
    let (root, server) = serve(files).await;
    let job = HLSGrabber::new(&format!("{root}/show.mpd"), dir.path().join("movie.mp4"), 2);
    let output = job.run().await.unwrap();
    server.abort();
    assert_eq!(output.extension().unwrap(), "mkv");
    let mut probe = tools::command("", "ffprobe").unwrap();
    probe.args(["-v", "error", "-show_entries", "stream=codec_type", "-of", "csv=p=0"]).arg(output);
    let result = String::from_utf8(tools::capture(&mut probe, 4096, 10, "FFprobe").await.unwrap()).unwrap();
    assert!(result.contains("video") && result.contains("audio"), "{result}");
}

const SMOOTH: &str = r#"<SmoothStreamingMedia MajorVersion="2" Duration="20000000">
<StreamIndex Type="video" Chunks="2" Url="levels({bitrate})/video({start time})">
<QualityLevel Bitrate="500000" FourCC="H264" MaxWidth="320" MaxHeight="240" CodecPrivateData="0000000167640014acb20283f60220000003002000000601e285490000000168ebccb22c"/>
<c t="0" d="10000000" r="2"/>
</StreamIndex>
<StreamIndex Type="audio" Language="en" Chunks="2" Url="levels({bitrate})/audio({start_time})">
<QualityLevel Bitrate="96000" FourCC="AACL" SamplingRate="48000" Channels="2" CodecPrivateData="119056e500"/>
<c t="0" d="10000000"/><c d="10000000"/>
</StreamIndex>
</SmoothStreamingMedia>"#;

#[test]
fn smooth_streams_use_media_templates_and_reject_protected_or_inconsistent_manifests() {
    let base = Url::parse("https://cdn.example/lesson.ism/Manifest").unwrap();
    let mpd = dash::parse(SMOOTH, &base).unwrap();
    let (v, a) = mpd.choose(None, &[]).unwrap();
    let audio = mpd.playlist(a.unwrap()).unwrap();
    let video = mpd.playlist(v).unwrap();
    assert_eq!(video.segments[1].url, "https://cdn.example/lesson.ism/levels(500000)/video(10000000)");
    assert_eq!(audio.segments[0].url, "https://cdn.example/lesson.ism/levels(96000)/audio(0)");
    assert_eq!(audio.durations_ms, [1000, 1000]);
    assert!(video.smooth_header.is_some() && audio.smooth_header.is_some());
    let shifted = SMOOTH.replace("t=\"0\"", "t=\"833333\"");
    let mpd = dash::parse(&shifted, &base).unwrap();
    let (v, a) = mpd.choose(None, &[]).unwrap();
    let v = mpd.playlist(v).unwrap();
    let a = mpd.playlist(a.unwrap()).unwrap();
    assert!(v.segments[0].url.ends_with("video(833333)"));
    assert!(v.segments[1].url.ends_with("video(10833333)"));
    assert!(a.segments[1].url.ends_with("audio(10833333)"));
    let live = SMOOTH.replace("Duration=", "IsLive=\"TRUE\" Duration=");
    let mpd = dash::inspect(&live, &base).unwrap();
    assert!(mpd.live);
    assert!(mpd.recording_playlist(mpd.choose(None, &[]).unwrap().0).unwrap().live);
    for bad in [
        SMOOTH.replace("</SmoothStreamingMedia>", "<Protection/><x/></SmoothStreamingMedia>"),
        SMOOTH.replace("r=\"2\"", "r=\"90000000\""),
        SMOOTH.replace("H264", "unknown"), SMOOTH.replace("AACL", "unknown"),
        SMOOTH.replace("levels(", "file:///private/levels("),
        SMOOTH.replace("d=\"10000000\"", "d=\"0\""),
    ] {
        assert!(dash::inspect(&bad, &base).is_err());
    }
}

#[tokio::test]
async fn smooth_streaming_joins_real_h264_and_aac_fragments_without_a_remote_init() {
    if tools::locate("", "ffmpeg").is_none() || tools::locate("", "ffprobe").is_none() { return; }
    let dir = tempfile::tempdir().unwrap();
    for b_frames in ["0", "2"] {
        smooth_fixture(dir.path(), b_frames).await;
    }
}

async fn smooth_fixture(dir: &std::path::Path, b_frames: &str) {
    let root = dir.join(format!("lesson-{b_frames}.ism"));
    let mut cmd = tools::command("", "ffmpeg").unwrap();
    cmd.args(["-v", "error", "-nostdin", "-f", "lavfi", "-i", "testsrc2=duration=3:size=160x120:rate=24",
        "-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo:d=3", "-c:v", "libx264", "-threads", "2",
        "-bf", b_frames, "-af", "asetpts=PTS+1024", "-g", "24", "-keyint_min", "24", "-b:v", "500k",
        // Keep the implicit zero origin in FFmpeg's manifest aligned with its fragment names for B-frames.
        "-c:a", "aac", "-b:a", "96000", "-avoid_negative_ts", "disabled", "-f", "smoothstreaming", "-min_frag_duration", "1000000"]).arg(&root);
    tools::capture(&mut cmd, 1024, 15, "FFmpeg").await.unwrap();
    let mut files = HashMap::new();
    let original = fs::read_to_string(root.join("Manifest")).unwrap();
    let live = original.replace("<SmoothStreamingMedia ", "<SmoothStreamingMedia IsLive=\"TRUE\" ");
    files.insert("/lesson.ism/Manifest".to_string(), vec![original.as_bytes().to_vec(), live.into_bytes(), original.into_bytes()]);
    for folder in ["QualityLevels(500000)", "QualityLevels(96000)"] {
        for entry in fs::read_dir(root.join(folder)).unwrap() {
            let file = entry.unwrap();
            let name = file.file_name().into_string().unwrap();
            if name.starts_with("Fragments(") {
                files.insert(format!("/lesson.ism/{folder}/{name}"), vec![fs::read(file.path()).unwrap()]);
            }
        }
    }
    let (base, server) = serve_owned(files).await;
    for (name, live) in [("lesson.mp4", false), ("live.mp4", true)] {
        let mut job = HLSGrabber::new(&format!("{base}/lesson.ism/Manifest#height=120"), dir.join(format!("{b_frames}-{name}")), 2);
        job.set_record_live(live);
        let output = timeout(Duration::from_secs(12), job.run()).await.unwrap().unwrap();
        check_smooth_output(&output).await;
    }
    server.abort();
}

async fn check_smooth_output(output: &std::path::Path) {
    let mut probe = tools::command("", "ffprobe").unwrap();
    probe.args(["-v", "error", "-count_frames", "-show_entries", "stream=codec_name,duration,nb_read_frames", "-of", "json"]).arg(output);
    let meta: serde_json::Value = serde_json::from_slice(&tools::capture(&mut probe, 4096, 10, "FFprobe").await.unwrap()).unwrap();
    let tracks = meta["streams"].as_array().unwrap();
    assert!(tracks.iter().any(|s| s["codec_name"] == "h264" && s["nb_read_frames"] == "72"), "{meta}");
    assert!(tracks.iter().any(|s| s["codec_name"] == "aac" && s["duration"].as_str().unwrap().parse::<f64>().unwrap() > 2.95), "{meta}");
    let mut decode = tools::command("", "ffmpeg").unwrap();
    decode.args(["-v", "error", "-xerror", "-nostdin", "-i"]).arg(output).args(["-f", "null", "-"]);
    tools::capture(&mut decode, 1024, 10, "FFmpeg").await.unwrap();
}

#[tokio::test]
async fn drm_hls_decrypts_with_content_keys_and_refuses_without_them() {
    if tools::locate("", "ffmpeg").is_none() { return; }
    let dir = tempfile::tempdir().unwrap();
    let plain = dir.path().join("plain.mp4");
    let enc = dir.path().join("enc.mp4");
    let kid = "00112233445566778899aabbccddeeff";
    let key = "ffeeddccbbaa99887766554433221100";
    let run = |args: Vec<String>| async move {
        tokio::task::spawn_blocking(move || {
            std::process::Command::new(tools::locate("", "ffmpeg").unwrap()).args(args)
                .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().unwrap()
        }).await.unwrap()
    };
    let made = run(vec!["-hide_banner".into(), "-loglevel".into(), "error".into(), "-y".into(), "-f".into(), "lavfi".into(),
        "-i".into(), "testsrc=duration=1:size=160x90:rate=10".into(), "-c:v".into(), "libx264".into(), "-pix_fmt".into(), "yuv420p".into(),
        plain.display().to_string()]).await;
    if !made.success() { return; }
    let encrypted = run(vec!["-hide_banner".into(), "-loglevel".into(), "error".into(), "-y".into(), "-i".into(), plain.display().to_string(),
        "-c".into(), "copy".into(), "-encryption_scheme".into(), "cenc-aes-ctr".into(), "-encryption_key".into(), key.into(),
        "-encryption_kid".into(), kid.into(), enc.display().to_string()]).await;
    if !encrypted.success() { return; }
    let bytes = fs::read(&enc).unwrap();
    let playlist = "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"data:text/plain;base64,AAAA\",KEYFORMAT=\"urn:uuid:edef8ba9-79d6-4ace-a3c8-27dcd51d21ed\"\n#EXTINF:1,\nenc.mp4\n#EXT-X-ENDLIST\n";
    let (root, server) = serve(HashMap::from([
        ("/movie.m3u8", vec![playlist.as_bytes().to_vec()]),
        ("/enc.mp4", vec![bytes]),
    ])).await;
    let without = dir.path().join("without.mp4");
    let job = HLSGrabber::new(&format!("{root}/movie.m3u8"), &without, 1);
    let error = job.run().await.unwrap_err().to_string();
    assert!(error.contains("DRM-protected"), "{error}");
    assert!(!without.exists());

    let output = dir.path().join("decrypted.mp4");
    let mut job = HLSGrabber::new(&format!("{root}/movie.m3u8"), &output, 1);
    let keys = crate::core::drm::DrmKeys::parse(&format!("{kid}:{key}")).unwrap();
    job.set_drm(keys, None, None);
    let saved = timeout(Duration::from_secs(20), job.run()).await.unwrap().unwrap();
    server.abort();
    assert_eq!(saved, output);
    assert!(fs::metadata(&output).unwrap().len() > 2000);
    let decoded = run(vec!["-hide_banner".into(), "-loglevel".into(), "error".into(), "-i".into(), output.display().to_string(), "-f".into(), "null".into(), "-".into()]).await;
    assert!(decoded.success());
}

#[tokio::test]
async fn drm_live_hls_decrypts_recorded_segments_with_content_keys() {
    if tools::locate("", "ffmpeg").is_none() { return; }
    let dir = tempfile::tempdir().unwrap();
    let plain = dir.path().join("plain.mp4");
    let enc = dir.path().join("enc.mp4");
    let kid = "00112233445566778899aabbccddeeff";
    let key = "ffeeddccbbaa99887766554433221100";
    let run = |args: Vec<String>| async move {
        tokio::task::spawn_blocking(move || {
            std::process::Command::new(tools::locate("", "ffmpeg").unwrap()).args(args)
                .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().unwrap()
        }).await.unwrap()
    };
    let made = run(vec!["-hide_banner".into(), "-loglevel".into(), "error".into(), "-y".into(), "-f".into(), "lavfi".into(),
        "-i".into(), "testsrc=duration=1:size=160x90:rate=10".into(), "-c:v".into(), "libx264".into(), "-pix_fmt".into(), "yuv420p".into(),
        plain.display().to_string()]).await;
    if !made.success() { return; }
    let encrypted = run(vec!["-hide_banner".into(), "-loglevel".into(), "error".into(), "-y".into(), "-i".into(), plain.display().to_string(),
        "-c".into(), "copy".into(), "-encryption_scheme".into(), "cenc-aes-ctr".into(), "-encryption_key".into(), key.into(),
        "-encryption_kid".into(), kid.into(), enc.display().to_string()]).await;
    if !encrypted.success() { return; }
    let playlist = format!("#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"data:text/plain;base64,AAAA\",KEYFORMAT=\"urn:uuid:edef8ba9-79d6-4ace-a3c8-27dcd51d21ed\"\n#EXTINF:1,\nenc.mp4\n");
    let (root, server) = serve(HashMap::from([
        ("/live.m3u8", vec![playlist.into_bytes()]),
        ("/enc.mp4", vec![fs::read(&enc).unwrap()]),
    ])).await;
    let output = dir.path().join("live.mp4");
    let mut job = HLSGrabber::new(&format!("{root}/live.m3u8"), &output, 1);
    job.set_record_live(true);
    let keys = crate::core::drm::DrmKeys::parse(&format!("{kid}:{key}")).unwrap();
    job.set_drm(keys, None, None);
    let control = job.control();
    let progress = job.progress();
    let task = tokio::spawn(async move { job.run().await });
    timeout(Duration::from_secs(10), async {
        while progress.done_parts.load(Ordering::Relaxed) == 0 { sleep(Duration::from_millis(10)).await; }
    }).await.unwrap();
    control.stop();
    let saved = timeout(Duration::from_secs(20), task).await.unwrap().unwrap().unwrap();
    server.abort();
    assert_eq!(saved, output);
    assert!(fs::metadata(&output).unwrap().len() > 2000);
    let decoded = run(vec!["-hide_banner".into(), "-loglevel".into(), "error".into(), "-i".into(), output.display().to_string(), "-f".into(), "null".into(), "-".into()]).await;
    assert!(decoded.success());
}
