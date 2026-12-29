use super::*;
use crate::core::video::tools;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::{sleep, timeout};

/// A new response on each request, retaining the last snapshot on repeats.
async fn serve(mut files: HashMap<&'static str, Vec<Vec<u8>>>) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut buf = [0; 4096];
            let n = socket.read(&mut buf).await.unwrap();
            let request = String::from_utf8_lossy(&buf[..n]);
            let Some(path) = request.split_whitespace().nth(1) else { continue };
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
    let (root, server) = serve(files).await;
    let mut job = HLSGrabber::new(&format!("{root}/live.mpd"), dir.path().join("concert.ts"), 2);
    job.set_record_live(true);
    let output = timeout(Duration::from_secs(8), job.run()).await.unwrap().unwrap();
    server.abort();
    assert_eq!(output, dir.path().join("concert.mp4"));
    assert_eq!(job.progress.bytes.load(Ordering::Relaxed), bytes);
    assert!(job.take_notes().is_empty());
    let mut check = tools::command("", "ffmpeg").unwrap();
    check.args(["-v", "error", "-nostdin", "-xerror", "-i"]).arg(output).args(["-map", "0:v:0", "-map", "0:a:0", "-f", "null", "-"]);
    tools::capture(&mut check, 512, 15, "check both tracks").await.unwrap();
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
    files.insert("/live.m3u8", vec![first.as_bytes().to_vec(), last.into_bytes()]);
    // A window can slide past the first section while the header bytes
    // stay identical. The discontinuity still resets the timestamps.
    let slid = "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:41\n#EXT-X-DISCONTINUITY\n#EXT-X-MAP:URI=\"one.init\"\n#EXTINF:1,\ntwo.m4s\n#EXT-X-ENDLIST";
    files.insert("/sliding.m3u8", vec![first.as_bytes().to_vec(), slid.as_bytes().to_vec()]);
    files.insert("/a.m3u8", vec![b"#EXTM3U\n#EXT-X-MAP:URI=\"a.init\"\n#EXTINF:2,\na.m4s\n#EXT-X-ENDLIST".to_vec()]);
    let (root, server) = serve(files).await;
    for kind in ["show", "live", "sliding"] {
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
