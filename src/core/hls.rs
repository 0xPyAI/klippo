use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt;
use reqwest::header::{CONTENT_RANGE, RANGE};
use reqwest::Client;
use tokio::sync::{watch, Semaphore};
use tokio::task::JoinSet;
use url::Url;

use super::dash;
use super::video::resume::{self, Revision, Source};
use super::engine::{wait_for_true, DownloadStopped};
use super::http::{self, RequestOptions};
use super::tracks::{self, StreamTracks, Track};
use super::{mkvmux, mp4mux};

#[cfg(test)]
mod capture_tests;
mod live;
mod partial;
pub(crate) use partial::playlist_url;
mod periods;
mod renewal;
use renewal::Parent;
pub(crate) mod variables;
use variables::Definitions;

/// A live manifest requires a deliberate recording request, never a background download.
pub const LIVE_STREAM: &str = "For a live HLS or DASH stream, choose Record live in Download File Info.";

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// One media resource of a playlist, optionally a byte range of a larger file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HlsSegment {
    pub url: String,
    /// (offset, length)
    pub byte_range: Option<(u64, u64)>,
    /// AES-128 key when the segment is encrypted (`#EXT-X-KEY:METHOD=AES-128`).
    pub key: Option<SegmentKey>,
    pub(crate) mirrors: Option<Arc<dash::Mirrors>>,
}

/// Where the AES-128 key of a segment is, and its IV.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SegmentKey {
    pub uri: String,
    /// From the playlist's IV attribute, or the segment's media sequence number.
    pub iv: [u8; 16],
}

/// IV from `0x...` hex text (shorter values are left-padded with zeros).
fn parse_iv(text: &str) -> Option<[u8; 16]> {
    let hex = text.trim().trim_start_matches("0x").trim_start_matches("0X");
    if hex.is_empty() || hex.len() > 32 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let padded = format!("{:0>32}", hex);
    let mut iv = [0u8; 16];
    for (i, byte) in iv.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&padded[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(iv)
}

/// AES-128-CBC with PKCS#7 padding, as HLS encrypts whole segments.
pub fn decrypt_segment(data: &[u8], key: &[u8; 16], iv: &[u8; 16]) -> Result<Vec<u8>, String> {
    use cbc::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
    cbc::Decryptor::<aes::Aes128>::new(key.into(), iv.into())
        .decrypt_padded_vec_mut::<Pkcs7>(data)
        .map_err(|_| "the segment does not decrypt with its key".to_string())
}

#[derive(Debug, Clone, Default)]
pub struct MediaPlaylist {
    /// Smooth Streaming embeds codec configuration in the XML.
    pub(crate) smooth_header: Option<Arc<Vec<u8>>>,
    /// `#EXT-X-MAP` initialization section (fragmented MP4 streams).
    pub init: Option<HlsSegment>,
    /// A new initialization section applies starting at this media segment.
    /// Keep map entries out of the media sequence and duration arrays.
    pub(crate) map_changes: BTreeMap<usize, HlsSegment>,
    /// A sliding window may start exactly where timestamps were reset.
    pub(crate) begins_section: bool,
    /// Each index identifies a full segment, or the unfinished one at the edge.
    pub(crate) partial: partial::LowLatency,
    // Preserve the playlist's sequence, ranges and map positions even when
    // a segment was explicitly declared unavailable.
    pub(crate) gaps: BTreeSet<usize>,
    pub(crate) parent: Option<Arc<Parent>>,
    pub segments: Vec<HlsSegment>,
    /// The playlist is still growing.
    pub live: bool,
    /// The selected rendition, as opposed to the master playlist.
    pub source: String,
    pub sequence: Option<u64>,
    pub target_seconds: u64,
    pub durations_ms: Vec<u64>,
    pub(crate) imports: Definitions,
    /// End part indices, including each period's own initialization section.
    pub(crate) period_ends: Vec<usize>,
    pub(crate) dash: Option<Box<dash::Window>>,
    /// DRM metadata of the stream (ContentProtection, PSSH, license URL).
    pub drm: Option<super::drm::DrmInfo>,
}

impl MediaPlaylist {
    fn apply_map(&mut self, pending: &mut Option<HlsSegment>, discontinuity: &mut bool) -> Result<(), BoxError> {
        let index = self.segments.len();
        let boundary = std::mem::take(discontinuity);
        if boundary && pending.is_none() {
            *pending = self.map_at(index).cloned();
        }
        if let Some(map) = pending.take() {
            if index == 0 {
                self.begins_section = boundary;
                self.init = Some(map);
            } else if boundary || self.map_at(index) != Some(&map) {
                if self.map_changes.len() >= 4096 {
                    return Err("This HLS playlist has too many initialization sections.".into());
                }
                self.map_changes.insert(index, map);
            }
        }
        Ok(())
    }

    fn parts(&self) -> impl Iterator<Item = &HlsSegment> {
        self.init.iter().chain(self.segments.iter().enumerate().flat_map(|(i, segment)| {
            self.map_changes.get(&i).into_iter().chain(std::iter::once(segment))
        }))
    }

    fn map_at(&self, index: usize) -> Option<&HlsSegment> {
        self.map_changes.range(..=index).next_back().map(|(_, map)| map).or(self.init.as_ref())
    }

    fn has_sections(&self) -> bool {
        !self.period_ends.is_empty() || !self.map_changes.is_empty()
    }

    /// Only a playlist with a length for every part describes its total bytes.
    pub(crate) fn range_bytes(&self) -> Option<u64> {
        self.parts()
            .try_fold(0u64, |sum, part| sum.checked_add(part.byte_range?.1))
            .filter(|&n| n > 0)
    }
}

/// A video segment and an audio segment can differ greatly in size. Sample
/// finished segments of each track separately, counting initialization once.
#[derive(Debug, Default)]
struct TrackProgress {
    segments: u64,
    init_indices: Vec<usize>,
    init_bytes: u64,
    done: u64,
    bytes: u64,
}

impl TrackProgress {
    fn new(playlist: &MediaPlaylist) -> Self {
        let mut init_indices = Vec::new();
        if playlist.init.is_some() {
            init_indices.push(0);
        }
        for &index in playlist.map_changes.keys() {
            init_indices.push(index + init_indices.len());
        }
        Self { segments: playlist.segments.len() as u64, init_indices, ..Self::default() }
    }

    fn estimate(&self) -> Option<u64> {
        if self.segments == 0 {
            return Some(0);
        }
        if self.done < self.segments.min(3) {
            return None;
        }
        self.bytes.checked_mul(self.segments)?.checked_div(self.done)?.checked_add(self.init_bytes)
    }
}

/// Live counters for progress displays.
#[derive(Debug, Default)]
pub struct HlsProgress {
    /// Download, then assemble tracks, then optionally remux TS.
    pub(crate) stage: AtomicUsize,
    pub total_parts: AtomicUsize,
    pub done_parts: AtomicUsize,
    pub bytes: AtomicU64,
    pub recorded_ms: AtomicU64,
    /// Known transfer length, before any remux. Zero means unknown.
    pub known_total: AtomicU64,
    /// Playlist or browser estimate. Used only for display and ETA.
    pub(crate) size_hint: AtomicU64,
    tracks: Mutex<[TrackProgress; 2]>,
}

impl HlsProgress {
    pub(crate) const MERGING: usize = 1;
    pub(crate) const CONVERTING: usize = 2;
    pub(crate) const RECORDING: usize = 3;

    pub fn fraction(&self) -> f64 {
        let total = self.total_parts.load(Ordering::Relaxed);
        if total == 0 {
            0.0
        } else {
            self.done_parts.load(Ordering::Relaxed) as f64 / total as f64
        }
    }

    fn begin_playlists(&self, video: &MediaPlaylist, audio: Option<&MediaPlaylist>) {
        let total = video.range_bytes().and_then(|n| match audio {
            Some(a) => n.checked_add(a.range_bytes()?),
            None => Some(n),
        });
        self.known_total.store(total.unwrap_or(0), Ordering::Relaxed);
        *self.tracks.lock().unwrap() = [TrackProgress::new(video), audio.map(TrackProgress::new).unwrap_or_default()];
        self.done_parts.store(0, Ordering::Relaxed);
        self.bytes.store(0, Ordering::Relaxed);
    }

    fn finish_part(&self, stream: Stream, index: usize, bytes: u64) {
        let mut tracks = self.tracks.lock().unwrap();
        let track = &mut tracks[stream as usize];
        if track.init_indices.binary_search(&index).is_ok() {
            track.init_bytes = track.init_bytes.saturating_add(bytes);
        } else {
            track.done += 1;
            track.bytes = track.bytes.saturating_add(bytes);
        }
        self.done_parts.fetch_add(1, Ordering::Relaxed);
    }

    /// In-flight bytes contribute to transfer speed, never to the average
    /// segment size. Prefer a full-playlist estimate over an early sample.
    pub fn estimated_total(&self) -> Option<u64> {
        if self.stage.load(Ordering::Relaxed) == Self::RECORDING {
            return None;
        }
        let known = self.known_total.load(Ordering::Relaxed);
        if known > 0 {
            return Some(known);
        }
        let bytes = self.bytes.load(Ordering::Relaxed);
        let total = self.total_parts.load(Ordering::Relaxed);
        if total > 0 && self.done_parts.load(Ordering::Relaxed) >= total {
            return Some(bytes);
        }
        let hint = self.size_hint.load(Ordering::Relaxed);
        if hint > bytes {
            return Some(hint);
        }
        let tracks = self.tracks.lock().unwrap();
        let estimate = tracks[0].estimate()?.checked_add(tracks[1].estimate()?)?;
        // If the estimate is already too small, show bytes received until the
        // next sample instead of reporting 100% with unfinished parts.
        (estimate > bytes).then_some(estimate)
    }
}

#[derive(Clone)]
pub struct HlsControl {
    cancel_tx: Arc<watch::Sender<bool>>,
    finish_tx: Option<Arc<watch::Sender<bool>>>,
}

impl HlsControl {
    /// True when Stop will finalize a recording instead of pausing a download.
    pub fn records_live(&self) -> bool {
        self.finish_tx.is_some()
    }

    pub(crate) fn cancellation(&self) -> watch::Receiver<bool> {
        self.cancel_tx.subscribe()
    }

    pub(crate) fn new(cancel_tx: Arc<watch::Sender<bool>>) -> Self {
        Self { cancel_tx, finish_tx: None }
    }

    pub fn stop(&self) {
        if let Some(finish) = &self.finish_tx {
            finish.send_replace(true);
        } else {
            self.cancel();
        }
    }

    /// Removing or replacing an item discards an unfinished recording.
    pub(crate) fn cancel(&self) {
        self.cancel_tx.send_replace(true);
    }
}

/// The separate audio of a video: an address still to read, or DASH segments.
enum AudioSource {
    Url(String, Definitions, Option<Arc<Parent>>),
    Segments(Box<MediaPlaylist>),
}

/// Which stream a part belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stream {
    Video,
    Audio,
}

impl Stream {
    fn prefix(self) -> &'static str {
        match self {
            Stream::Video => "v",
            Stream::Audio => "a",
        }
    }
}

/// Downloads an HLS stream (or a plain media file) and, when the video has a
/// separate audio stream (`#EXT-X-MEDIA:TYPE=AUDIO`, or a DASH-style audio
/// file), the audio too; then joins everything into one file. Fragmented MP4
/// (CMAF) streams become one regular MP4; MPEG-TS streams with H.264 and AAC
/// become MP4 too (`ts_to_mp4`), other MPEG-TS streams are joined as `.ts`.
pub struct HLSGrabber {
    m3u8_url: String,
    audio_url: Option<String>,
    ts_to_mp4: bool,
    ffmpeg: String,
    /// Audio languages in order of choice (empty: the stream's default).
    audio_langs: Vec<String>,
    /// Subtitles by language when none were chosen (None: no subtitles; empty: all).
    subtitle_langs: Option<Vec<String>>,
    /// The subtitles chosen in the dialog (None: by `subtitle_langs`).
    subtitles: Option<Vec<Track>>,
    /// The master playlist of the quality in `m3u8_url` (the browser sends it).
    master_url: Option<String>,
    /// Problems that did not stop the download (a subtitle file that failed).
    notes: std::sync::Mutex<Vec<String>>,
    output_path: PathBuf,
    connections: usize,
    temp_dir: PathBuf,
    request: RequestOptions,
    progress: Arc<HlsProgress>,
    finish_tx: Option<Arc<watch::Sender<bool>>>,
    cancel_tx: Arc<watch::Sender<bool>>,
    cancel_rx: watch::Receiver<bool>,
    /// Content keys supplied by the user (`drm-keys.txt`, settings or CLI).
    drm_keys: super::drm::DrmKeys,
    /// Optional Widevine device file for license requests.
    widevine_device: Option<PathBuf>,
    /// DRM metadata sent by the browser extension.
    drm_info: Option<super::drm::DrmInfo>,
}

impl HLSGrabber {
    pub const PART_RETRIES: u32 = 4;

    pub fn new<P: AsRef<Path>>(m3u8_url: &str, output_path: P, connections: usize) -> Self {
        let out = output_path.as_ref().to_path_buf();
        let (cancel_tx, cancel_rx) = watch::channel(false);
        Self {
            m3u8_url: m3u8_url.to_string(),
            audio_url: None,
            ts_to_mp4: true,
            ffmpeg: String::new(),
            audio_langs: Vec::new(),
            subtitle_langs: None,
            subtitles: None,
            master_url: None,
            notes: std::sync::Mutex::new(Vec::new()),
            temp_dir: Self::temp_dir_for(&out),
            output_path: out,
            connections: connections.clamp(1, 16),
            request: RequestOptions::default(),
            progress: Arc::new(HlsProgress::default()),
            finish_tx: None,
            cancel_tx: Arc::new(cancel_tx),
            cancel_rx,
            drm_keys: super::drm::DrmKeys::default(),
            widevine_device: None,
            drm_info: None,
        }
    }

    /// DRM credentials and the browser's license metadata for this download.
    pub fn set_drm(&mut self, keys: super::drm::DrmKeys, widevine_device: Option<PathBuf>, info: Option<super::drm::DrmInfo>) {
        self.drm_keys = keys;
        self.widevine_device = widevine_device.filter(|p| p.is_file());
        self.drm_info = info;
    }

    /// Folder that holds downloaded parts until they are merged.
    pub fn temp_dir_for(output_path: &Path) -> PathBuf {
        super::parts::parts_dir(output_path, ".hls_parts")
    }

    pub fn set_request_options(&mut self, mut options: RequestOptions) {
        options.scope_credentials(&self.m3u8_url);
        self.request = options;
    }

    /// The separate audio stream (an HLS playlist or a plain audio file).
    pub fn set_audio_url(&mut self, url: Option<String>) {
        self.audio_url = url.filter(|u| !u.trim().is_empty());
    }

    /// Save an MPEG-TS stream (H.264 and AAC) as MP4 (on by default); off keeps `.ts`.
    pub fn set_ts_to_mp4(&mut self, on: bool) {
        self.ts_to_mp4 = on;
    }

    /// The audio languages to choose first, and the subtitle languages to
    /// download (None: no subtitles; an empty list: all of them).
    pub fn set_languages(&mut self, audio: Vec<String>, subtitles: Option<Vec<String>>) {
        self.audio_langs = audio;
        self.subtitle_langs = subtitles;
    }

    /// The subtitles chosen by the user. Some (also an empty list) means the
    /// user chose the audio and subtitles: `set_languages` does not change them.
    pub fn set_subtitles(&mut self, subtitles: Option<Vec<Track>>) {
        self.subtitles = subtitles;
    }

    /// The master playlist of a quality playlist: its audio languages and
    /// subtitles are used when the user did not choose them.
    pub fn set_master_url(&mut self, url: Option<String>) {
        self.master_url = url.filter(|u| u.starts_with("http://") || u.starts_with("https://"));
    }

    /// Problems that did not stop the download (a subtitle file that failed).
    pub fn take_notes(&self) -> Vec<String> {
        std::mem::take(&mut *self.notes.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn progress(&self) -> Arc<HlsProgress> {
        self.progress.clone()
    }

    pub fn control(&self) -> HlsControl {
        HlsControl { cancel_tx: self.cancel_tx.clone(), finish_tx: self.finish_tx.clone() }
    }

    /// Joins streams with separate DASH periods or HLS initialization sections.
    pub fn set_ffmpeg(&mut self, configured: &str) {
        self.ffmpeg = configured.to_string();
    }

    /// Enable before obtaining the control so Stop will finalize the recording.
    pub fn set_record_live(&mut self, enabled: bool) {
        self.finish_tx = enabled.then(|| Arc::new(watch::channel(false).0));
    }

    pub fn output_path(&self) -> &Path {
        &self.output_path
    }

    /// Redirect only the assembled media. Resume parts keep their stable path.
    pub(crate) fn set_assembly_path(&mut self, path: PathBuf) {
        self.output_path = path;
    }

    /// Media segment URLs of the playlist (the best variant of a master playlist).
    pub async fn fetch_playlist(&self) -> Result<Vec<String>, BoxError> {
        let playlist = self.resolve_playlist().await?;
        Ok(playlist.segments.into_iter().enumerate().filter_map(|(i, s)| (!playlist.gaps.contains(&i)).then_some(s.url)).collect())
    }

    pub async fn resolve_playlist(&self) -> Result<MediaPlaylist, BoxError> {
        let client = self.request.build_client()?;
        Ok(self.resolve_source(&client, &self.m3u8_url).await?.0)
    }

    fn dash_tracks(&self, text: &str, base: &Url, source: &str) -> Result<(MediaPlaylist, Option<MediaPlaylist>, StreamTracks), BoxError> {
        let (height, audio_choice) = dash::fragment_choice(base);
        let langs: Vec<String> = audio_choice.into_iter().chain(self.audio_langs.iter().cloned()).collect();
        let mpd = if self.finish_tx.is_some() { dash::inspect(text, base)? } else { dash::parse(text, base)? };
        let (video, selected) = mpd.choose(height, &langs)?;
        if mpd.multi_period() && height.is_some_and(|h| h != video.height) {
            return Err("This quality is not available throughout the DASH video.".into());
        }
        let playlist = |rep| if self.finish_tx.is_some() { mpd.recording_playlist(rep) } else { mpd.playlist(rep) };
        let mut picture = playlist(video)?;
        picture.source = source.to_string();
        let mut sound = selected.map(playlist).transpose()?;
        if selected.is_some_and(|r| r.is_webm() != video.is_webm()) && !picture.live && picture.period_ends.is_empty() {
            // The section joiner uses local files only and can copy
            // unlike MP4/WebM tracks into a single Matroska container.
            if let Some(track) = sound.as_mut() {
                for list in [&mut picture, track] {
                    list.period_ends.push(list.segments.len() + usize::from(list.init.is_some()));
                }
            }
        }
        Ok((picture, sound, mpd.tracks_for(height, &langs)))
    }

    /// A playlist's segments, or one "segment" for a plain media file. A master
    /// playlist resolves to its best variant and that variant's audio stream
    /// (in the first language of `audio_langs` that it has); a DASH manifest
    /// to its best MP4 video (or the height in `#height=720`) and its audio
    /// (`#audio=es` chooses the language). The tracks are the stream's audio
    /// and subtitle choices.
    async fn resolve_source(&self, client: &Client, url: &str) -> Result<(MediaPlaylist, Option<AudioSource>, StreamTracks), BoxError> {
        let master = self.master_url.as_ref().filter(|m| *m != url).map(|m| Parent::new(m.clone(), Definitions::new()));
        self.resolve_with_parent(client, url, Definitions::new(), master, Stream::Video).await
    }

    async fn resolve_with_parent(&self, client: &Client, url: &str, mut parent: Definitions, mut master: Option<Arc<Parent>>, stream: Stream)
        -> Result<(MediaPlaylist, Option<AudioSource>, StreamTracks), BoxError> {
        let mut url = url.to_string();
        let mut audio = None;
        let mut found = StreamTracks::default();
        // Master playlists can nest; three levels is plenty.
        for _ in 0..3 {
            let mut response = fetch_if_playlist(&self.request, client, &url).await;
            // Capture the actual stable IDs while a live browser choice is
            // still current. Successful ordinary VOD needs no extra GET.
            let need_parent = response.as_ref().ok().and_then(Option::as_ref).is_none_or(|(text, _)| {
                self.finish_tx.is_some() || variables::imports(text)
            });
            if let Some(previous) = master.as_ref().filter(|m| !m.known() && need_parent) {
                if let Ok((snapshot, defs)) = previous.read(&self.request, client).await {
                    master = Some(snapshot);
                    parent = defs;
                }
            }
            if !matches!(response, Ok(Some(_))) {
                if let Some(snapshot) = master.as_ref() {
                    for alternative in snapshot.backups(&url, stream) {
                        if let Ok(Some(body)) = fetch_if_playlist(&self.request, client, &alternative).await {
                            if !body.0.trim_start_matches('\u{feff}').trim_start().starts_with("#EXTM3U") { continue; }
                            url = alternative;
                            response = Ok(Some(body));
                            break;
                        }
                    }
                }
            }
            let Some((text, parsed)) = response? else {
                return Ok((MediaPlaylist { segments: vec![HlsSegment { url, mirrors: None, byte_range: None, key: None }], ..Default::default() }, audio, found));
            };
            if dash::adaptive_manifest(&text) {
                let (video, audio, tracks) = self.dash_tracks(&text, &parsed, &url)?;
                return Ok((video, audio.map(Box::new).map(AudioSource::Segments), tracks));
            }
            let (expanded, defs) = variables::expand(&text, &parsed, &parent)?;
            match parse_expanded(&expanded, &parsed, &self.audio_langs, None)? {
                Playlist::Master { video, audio: a, tracks } => {
                    master = Some(Parent::capture(url, parent, &expanded, &parsed));
                    url = video;
                    parent = defs;
                    audio = audio.or_else(|| a.map(|url| AudioSource::Url(url, parent.clone(), master.clone())));
                    if found == StreamTracks::default() {
                        found = tracks;
                    }
                }
                Playlist::Media(mut media) => {
                    media.finish_parts()?;
                    if !media.live && !media.gaps.is_empty() {
                        self.note(format!("Skipped {} unavailable HLS segment(s) marked by the playlist.", media.gaps.len()));
                        media.omit_gaps();
                    }
                    media.parent = master;
                    // Let the original address issue a new redirect on reload.
                    media.source = url;
                    media.imports = parent;
                    return Ok((*media, audio, found));
                }
            }
        }
        Err("Too many nested master playlists".into())
    }
}

/// A browser selection belongs to this download. Fragments are local
/// instructions, so the signed HTTP request remains unchanged.
pub(crate) fn pinned_audio(url: &str) -> Option<&str> {
    url.split_once('#')?.1.split('&').filter_map(|s| s.strip_prefix("klippo-audio="))
        .find(|value| matches!(*value, "embedded" | "selected"))
}

/// The audio and subtitle choices of a stream, for the download dialog. With
/// `master_url` (the master playlist of a variant that the browser chose),
/// they are the variant's own; else the stream at `url` (a master playlist or
/// a DASH manifest) gives them. A plain media playlist has none.
pub async fn stream_tracks(url: &str, master_url: Option<&str>, request: &RequestOptions) -> Result<StreamTracks, BoxError> {
    stream_tracks_for(url, master_url, request, &[], false).await
}

pub(crate) async fn stream_tracks_for(
    url: &str, master_url: Option<&str>, request: &RequestOptions, languages: &[String], check_live: bool,
) -> Result<StreamTracks, BoxError> {
    let client = request.build_client()?;
    if let Some(master) = master_url.filter(|m| !m.is_empty() && *m != url) {
        if let Some((text, base)) = fetch_if_playlist(request, &client, master).await? {
            if let Ok((expanded, defs)) = variables::expand(&text, &base, &Definitions::new()) {
                if let Ok(Playlist::Master { mut tracks, .. }) = parse_expanded(&expanded, &base, &[], Some(url)) {
                    if check_live {
                        tracks.live = is_live_playlist(request, &client, url, &defs).await;
                    }
                    return Ok(tracks);
                }
            }
        }
    }
    let Some((text, parsed)) = fetch_if_playlist(request, &client, url).await? else { return Ok(StreamTracks::default()) };
    if dash::adaptive_manifest(&text) {
        let (height, audio) = dash::fragment_choice(&parsed);
        let langs: Vec<_> = audio.into_iter().chain(languages.iter().cloned()).collect();
        return Ok(dash::inspect(&text, &parsed)?.tracks_for(height, &langs));
    }
    let (expanded, defs) = variables::expand(&text, &parsed, &Definitions::new())?;
    Ok(match parse_expanded(&expanded, &parsed, &[], None)? {
        Playlist::Master { mut tracks, video, .. } => {
            if check_live && super::video::discover::related(&parsed, &video).is_some() {
                tracks.live = is_live_playlist(request, &client, &video, &defs).await;
            }
            tracks
        }
        Playlist::Media(p) => StreamTracks { live: p.live, ..Default::default() },
    })
}

async fn is_live_playlist(request: &RequestOptions, client: &Client, url: &str, parent: &Definitions) -> bool {
    let Ok(Some((text, base))) = fetch_if_playlist(request, client, url).await else { return false };
    let Ok((expanded, _)) = variables::expand(&text, &base, parent) else { return false };
    matches!(parse_expanded(&expanded, &base, &[], None), Ok(Playlist::Media(list)) if list.live)
}

/// The text of `url` when it is an M3U8 playlist or a DASH manifest; None for media data.
async fn fetch_if_playlist(request: &RequestOptions, client: &Client, url: &str) -> Result<Option<(String, Url)>, BoxError> {
    let resp = request.get(client, &playlist_url(url)).send().await.map_err(|e| http::describe_error(&e))?;
    if !resp.status().is_success() {
        return Err(format!("Request failed: HTTP {}", resp.status().as_u16()).into());
    }
    let mut base = resp.url().clone();
    base.set_fragment(Url::parse(url)?.fragment());
    let mut stream = resp.bytes_stream();
    let mut body = Vec::new();
    while let Some(chunk) = stream.next().await {
        body.extend_from_slice(&chunk.map_err(|e| http::describe_error(&e))?);
        let head = String::from_utf8_lossy(&body[..body.len().min(64)]).trim_start_matches('\u{feff}').trim_start().to_string();
        if head.len() >= 7 && !head.starts_with("#EXTM3U") && !head.starts_with('<') {
            return Ok(None); // media data: the parts loop downloads it
        }
        if body.len() > 16 * 1024 * 1024 {
            return Err("The playlist is too large".into());
        }
    }
    let text = String::from_utf8_lossy(&body).into_owned();
    let trimmed = text.trim_start_matches('\u{feff}').trim_start();
    Ok((trimmed.starts_with("#EXTM3U") || dash::adaptive_manifest(trimmed)).then_some((text, base)))
}

impl HLSGrabber {
    /// Downloads every part and joins them; returns the file written (its
    /// extension follows the content: `.mp4` for MP4 streams). The chosen
    /// subtitles are saved next to it as SRT files.
    pub async fn run(&self) -> Result<PathBuf, BoxError> {
        let mut cancel_rx = self.cancel_rx.clone();
        // Stop before any segments have arrived must also interrupt a stalled
        // master, variant or audio request. Once recording, Stop saves instead.
        let stopped = async {
            if let Some(tx) = &self.finish_tx {
                wait_for_true(&mut tx.subscribe()).await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        tokio::pin!(stopped);
        let client = self.request.build_client()?;
        let (video, master_audio, found) = tokio::select! {
            p = self.resolve_source(&client, &self.m3u8_url) => p?,
            _ = &mut stopped => return Err(Box::new(DownloadStopped)),
            _ = wait_for_true(&mut cancel_rx) => return Err(Box::new(DownloadStopped)),
        };
        if !video.live && video.partial.skipped {
            return Err("This HLS update omits earlier segments. Open the full playlist to save it.".into());
        }
        if video.segments.is_empty() && !video.live {
            return Err("No media segments found in M3U8 playlist.".into());
        }
        // A quality playlist from the browser: its master playlist has the
        // languages and subtitles. The settings choose when the user did not.
        let mut found = found;
        let mut audio_url = self.audio_url.clone();
        let pin = pinned_audio(&self.m3u8_url);
        let wanted = self.subtitle_langs.is_some() || pin.is_none() && !self.audio_langs.is_empty();
        if let Some(master) = self.master_url.as_deref().filter(|_| wanted && self.subtitles.is_none() && found == StreamTracks::default()) {
            let read = tokio::select! {
                t = stream_tracks(&self.m3u8_url, Some(master), &self.request) => t,
                _ = &mut stopped => return Err(Box::new(DownloadStopped)),
                _ = wait_for_true(&mut cancel_rx) => return Err(Box::new(DownloadStopped)),
            };
            match read {
                Ok(t) => found = t,
                Err(e) if self.subtitle_langs.is_some() => self.note(format!("Subtitles not saved: the master playlist could not be read ({})", e)),
                Err(_) => {}
            }
            let preferred = tracks::choose_audio(&found.audio, &self.audio_langs).filter(|t| self.audio_langs.iter().any(|w| tracks::fits(t, w)));
            if let Some(track) = preferred.filter(|_| pin.is_none() && found.audio.len() > 1) {
                audio_url = (!track.url.is_empty()).then(|| track.url.clone());
            }
        }
        let embedded = pin == Some("embedded");
        let selected = audio_url.map(|url| AudioSource::Url(url, video.imports.clone(), video.parent.clone())).or(master_audio);
        let audio = match selected.filter(|a| !embedded || matches!(a, AudioSource::Segments(_))) {
            Some(AudioSource::Url(url, imports, master)) => Some(tokio::select! {
                p = self.resolve_with_parent(&client, &url, imports, master, Stream::Audio) => p?.0,
                _ = &mut stopped => return Err(Box::new(DownloadStopped)),
                _ = wait_for_true(&mut cancel_rx) => return Err(Box::new(DownloadStopped)),
            }),
            Some(AudioSource::Segments(playlist)) => Some(*playlist),
            None => None,
        };

        let drm_keys = self.resolve_drm_keys(&client, &video, audio.as_ref()).await?;
        if let Some(finish) = &self.finish_tx {
            if !video.live {
                return Err("This broadcast is no longer live. Download it as a finished video instead.".into());
            }
            return self.record(&client, video, audio, finish.subscribe(), drm_keys).await;
        }
        if audio.as_ref().is_some_and(|a| a.partial.skipped) {
            return Err("This HLS update omits earlier audio. Open the full playlist to save it.".into());
        }
        if audio.as_ref().is_some_and(|a| !a.live && a.segments.is_empty()) {
            return Err("The audio playlist has no available segments.".into());
        }
        if video.live || audio.as_ref().is_some_and(|a| a.live) {
            return Err(LIVE_STREAM.into());
        }

        let sections = video.has_sections() || audio.as_ref().is_some_and(MediaPlaylist::has_sections);
        if sections {
            self.check_periods(&video, audio.as_ref())?;
        }
        let mut parts: Vec<(Stream, usize, HlsSegment)> = Vec::new();
        for (stream, playlist) in [(Stream::Video, Some(&video)), (Stream::Audio, audio.as_ref())] {
            if let Some(p) = playlist {
                for (i, part) in p.parts().enumerate() {
                    parts.push((stream, i, part.clone()));
                }
            }
        }
        self.progress.total_parts.store(parts.len(), Ordering::Relaxed);
        self.progress.begin_playlists(&video, audio.as_ref());

        // AES-128 keys, fetched once each.
        let mut keys: HashMap<String, [u8; 16]> = HashMap::new();
        self.load_keys(&client, parts.iter().map(|(_, _, p)| p), &mut keys).await?;
        let keys = Arc::new(keys);

        let mut revision = Revision::default();
        for playlist in std::iter::once(&video).chain(audio.as_ref()) {
            if let Some(header) = &playlist.smooth_header { revision.initialization(header); }
        }
        for (stream, index, part) in &parts {
            let key = part.key.as_ref().and_then(|k| keys.get(&k.uri));
            revision.segment(stream.prefix(), *index, part, key);
        }
        revision.check(&self.temp_dir, Source::Hls, self.request.private_session.as_ref())?;
        let semaphore = Arc::new(Semaphore::new(self.connections));
        let mut tasks: JoinSet<Result<(), String>> = JoinSet::new();

        let video_backup = renewal::VodBackup::new(&video, Stream::Video);
        let audio_backup = audio.as_ref().and_then(|a| renewal::VodBackup::new(a, Stream::Audio));
        for (stream, idx, part) in &parts {
            let part_path = self.part_path(*stream, *idx);
            if let Ok(meta) = fs::metadata(&part_path) {
                // Parts are renamed into place only when complete. Never count
                // an empty or truncated range as successfully downloaded.
                if meta.len() == 0 || (part.key.is_none() && part.byte_range.is_some_and(|(_, n)| meta.len() != n)) {
                    return Err(resume::CHANGED.into());
                }
                self.progress.bytes.fetch_add(meta.len(), Ordering::Relaxed);
                self.progress.finish_part(*stream, *idx, meta.len());
                continue;
            }

            let permit = tokio::select! {
                p = semaphore.clone().acquire_owned() => p.expect("semaphore is never closed"),
                _ = wait_for_true(&mut cancel_rx) => break,
            };
            let client = client.clone();
            let request = self.request.clone();
            let part = part.clone();
            let progress = self.progress.clone();
            let mut stop_rx = self.cancel_rx.clone();
            let label = format!("{}{}", stream.prefix(), idx);
            let (stream, idx) = (*stream, *idx);
            let keys = keys.clone();
            let backup = if stream == Stream::Video { video_backup.clone() } else { audio_backup.clone() };
            tasks.spawn(async move {
                let _permit = permit;
                let mut last_err = String::new();
                for attempt in 0..=Self::PART_RETRIES {
                    if attempt > 0 {
                        // The wait before a new attempt (up to 8 s) ends when the user stops the download.
                        tokio::select! {
                            _ = tokio::time::sleep(Duration::from_millis(500 * (1 << attempt))) => {}
                            _ = wait_for_true(&mut stop_rx) => return Ok(()),
                        }
                    }
                    let res = tokio::select! {
                        r = async {
                            let mut result = fetch_part(&client, &request, &part, &part_path, &progress, &keys).await;
                            if let Some(plan) = &backup {
                                let mut start = 0;
                                while matches!(result, Err(PartError::Expired(_) | PartError::Retry(_))) {
                                    let Some((slot, other)) = plan.part(&client, &request, idx, &part, start).await else { break };
                                    start = slot + 1;
                                    result = fetch_part(&client, &request, &other, &part_path, &progress, &keys).await;
                                }
                            }
                            result
                        } => r,
                        _ = wait_for_true(&mut stop_rx) => return Ok(()),
                    };
                    match res {
                        Ok(received) => {
                            progress.finish_part(stream, idx, received);
                            return Ok(());
                        }
                        Err(PartError::Expired(e)) => return Err(format!("Segment {label} failed: {e}")),
                        Err(PartError::Stop(e)) => return Err(format!("Segment {label} failed: {e}")),
                        Err(PartError::Retry(e)) => last_err = e,
                    }
                }
                Err(format!("Segment {} failed: {}", label, last_err))
            });

            // Fail fast instead of queueing the rest behind a broken stream.
            while let Some(done) = tasks.try_join_next() {
                if let Ok(Err(e)) = done {
                    self.cancel_tx.send_replace(true);
                    return Err(e.into());
                }
            }
        }

        while let Some(done) = tasks.join_next().await {
            match done {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    self.cancel_tx.send_replace(true);
                    return Err(e.into());
                }
                Err(e) => return Err(format!("Internal error: {}", e).into()),
            }
        }

        if *self.cancel_rx.borrow() {
            return Err(Box::new(DownloadStopped));
        }

        self.progress.stage.store(HlsProgress::MERGING, Ordering::Relaxed);
        let (path, start) = if !sections {
            self.assemble(&video, audio.as_ref(), drm_keys.as_ref()).await?
        } else {
            (self.assemble_periods(&video, audio.as_ref(), drm_keys.as_ref()).await?, 0.)
        };
        let chosen = match (&self.subtitles, &self.subtitle_langs) {
            (Some(list), _) => list.clone(),
            (None, Some(langs)) => tracks::choose_subtitles(&found.subtitles, langs),
            (None, None) => Vec::new(),
        };
        for note in tracks::save_subtitles(&self.request, &chosen, &path, start).await {
            self.note(note);
        }
        Ok(path)
    }

    fn note(&self, text: String) {
        self.notes.lock().unwrap_or_else(|e| e.into_inner()).push(text);
    }

    /// Merged DRM metadata of the request and the resolved playlists.
    fn drm_metadata(&self, video: &MediaPlaylist, audio: Option<&MediaPlaylist>) -> Option<super::drm::DrmInfo> {
        let mut info = self.drm_info.clone().unwrap_or_default();
        if let Some(drm) = &video.drm { info.merge(drm); }
        if let Some(drm) = audio.and_then(|a| a.drm.as_ref()) { info.merge(drm); }
        (!info.is_empty()).then_some(info)
    }

    async fn fetch_part_bytes(&self, client: &Client, part: &HlsSegment) -> Result<Vec<u8>, String> {
        let mut req = self.request.get(client, &part.url);
        if let Some((offset, len)) = part.byte_range {
            let end = offset.checked_add(len).and_then(|v| v.checked_sub(1)).ok_or("Invalid byte range")?;
            req = req.header(RANGE, format!("bytes={offset}-{end}"));
        }
        let response = req.send().await.map_err(|e| http::describe_error(&e))?;
        if !response.status().is_success() { return Err(format!("HTTP {}", response.status().as_u16())); }
        let bytes = response.bytes().await.map_err(|e| http::describe_error(&e))?;
        if bytes.len() > 8 * 1024 * 1024 { return Err("The initialization segment is too large for a PSSH scan.".into()); }
        Ok(bytes.to_vec())
    }

    /// Resolve content keys for a protected stream before any media is fetched.
    async fn resolve_drm_keys(&self, client: &Client, video: &MediaPlaylist, audio: Option<&MediaPlaylist>) -> Result<Option<super::drm::DrmKeys>, BoxError> {
        let Some(mut info) = self.drm_metadata(video, audio) else { return Ok(None); };
        if info.pssh.is_empty() {
            let source = video.init.as_ref().or_else(|| video.segments.first());
            if let Some(part) = source {
                if let Ok(bytes) = self.fetch_part_bytes(client, part).await {
                    use base64::Engine;
                    for b in super::drm::pssh_boxes(&bytes) {
                        info.pssh.push(base64::engine::general_purpose::STANDARD.encode(b));
                    }
                }
            }
        }
        let mut keys = self.drm_keys.clone();
        if let Some(device) = &self.widevine_device {
            if !info.license_url.is_empty() && !info.pssh.is_empty() {
                let widevine = info.pssh.iter().any(|p| super::drm::widevine_pssh_data(p).is_ok());
                match super::drm::request_widevine_keys(client, &self.request, &info.license_url, &info.license_headers, device, &info.pssh).await {
                    Ok(licensed) => keys.extend(&licensed),
                    Err(error) if keys.is_empty() && widevine => return Err(format!("DRM license request failed: {error}").into()),
                    Err(error) => self.note(format!("DRM license request failed. {error}")),
                }
            }
        }
        if keys.is_empty() {
            return Err("This stream is DRM-protected. Add content keys (KID:KEY or KEY) in Settings > Downloads > Video streams or %APPDATA%\\Klippo\\drm-keys.txt, add a Widevine device file, or play the video in your browser so Klippo can capture the license request.".into());
        }
        Ok(Some(keys))
    }

    async fn decrypt_file(&self, path: &Path, keys: &super::drm::DrmKeys) -> Result<(), BoxError> {
        if !path.is_file() { return Ok(()); }
        let mut temporary = path.as_os_str().to_os_string();
        temporary.push(".dec.mp4");
        let temporary = PathBuf::from(temporary);
        let _ = fs::remove_file(&temporary);
        super::drm::decrypt_media(&self.ffmpeg, path, &temporary, keys).await?;
        fs::remove_file(path)?;
        fs::rename(&temporary, path)?;
        Ok(())
    }

    async fn decrypt_tracks(&self, dir: &Path, keys: &super::drm::DrmKeys) -> Result<(), BoxError> {
        self.decrypt_file(&dir.join("video.bin"), keys).await?;
        self.decrypt_file(&dir.join("audio.bin"), keys).await?;
        Ok(())
    }

    async fn decrypt_sections(&self, dir: &Path, stream: Stream, count: usize, keys: &super::drm::DrmKeys) -> Result<(), BoxError> {
        for index in 0..count {
            self.decrypt_file(&dir.join(periods::section_name(stream, index)), keys).await?;
        }
        Ok(())
    }

    /// Fetches the AES-128 keys of `segments` that are not loaded yet.
    async fn load_keys<'a>(
        &self,
        client: &Client,
        segments: impl Iterator<Item = &'a HlsSegment>,
        keys: &mut HashMap<String, [u8; 16]>,
    ) -> Result<(), BoxError> {
        for part in segments {
            let Some(ref k) = part.key else { continue };
            if keys.contains_key(&k.uri) {
                continue;
            }
            let resp = self.request.get(client, &k.uri).send().await.map_err(|e| http::describe_error(&e))?;
            if !resp.status().is_success() {
                return Err(format!("The stream's AES-128 key could not be loaded (HTTP {})", resp.status().as_u16()).into());
            }
            let bytes = resp.bytes().await.map_err(|e| http::describe_error(&e))?;
            let key: [u8; 16] = bytes.as_ref().try_into().map_err(|_| "The stream's AES-128 key is not 16 bytes long")?;
            keys.insert(k.uri.clone(), key);
        }
        Ok(())
    }

    /// Joins the downloaded parts into the output file. Also returns the
    /// stream's first time (seconds), where the file starts: subtitles count from it.
    async fn assemble(&self, video: &MediaPlaylist, audio: Option<&MediaPlaylist>, drm_keys: Option<&super::drm::DrmKeys>) -> Result<(PathBuf, f64), BoxError> {
        if let Some(parent) = self.output_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        self.concat(Stream::Video, video, &self.temp_dir.join("video.bin"))?;
        if let Some(sound) = audio {
            self.concat(Stream::Audio, sound, &self.temp_dir.join("audio.bin"))?;
        }
        if let Some(keys) = drm_keys {
            self.decrypt_tracks(&self.temp_dir, keys).await?;
        }
        let has_audio = audio.is_some();
        let result = self.assemble_files(&self.temp_dir, has_audio).await?;
        let _ = resume::clear(&self.temp_dir, Source::Hls);
        Ok(result)
    }

    async fn assemble_files(&self, dir: &Path, has_audio: bool) -> Result<(PathBuf, f64), BoxError> {
        let video_file = dir.join("video.bin");
        let audio_file = dir.join("audio.bin");
        let mut start = 0.0;
        let staged = super::parts::stage(&self.output_path)?;
        let ext = if mkvmux::looks_like_webm(&video_file) {
            let mut inputs = vec![video_file.clone()];
            if has_audio {
                if !mkvmux::looks_like_webm(&audio_file) {
                    return Err("The separate audio stream is not WebM and cannot be joined to WebM video.".into());
                }
                inputs.push(audio_file.clone());
            }
            let target = staged.to_path_buf();
            tokio::task::spawn_blocking(move || {
                let refs: Vec<&Path> = inputs.iter().map(PathBuf::as_path).collect();
                mkvmux::remux(&refs, &target)
            })
            .await
            .map_err(|e| format!("Internal error: {}", e))?
            .map_err(|e| format!("Cannot join the stream into one WebM file: {}", e))?
        } else if mp4mux::looks_like_mp4(&video_file) {
            start = mp4mux::start_seconds(&video_file).unwrap_or(0.0);
            let mut inputs = vec![video_file.clone()];
            if has_audio {
                if !mp4mux::looks_like_mp4(&audio_file) {
                    return Err("The separate audio stream is not MP4 and cannot be joined to MP4 video.".into());
                }
                inputs.push(audio_file.clone());
            }
            let target = staged.to_path_buf();
            tokio::task::spawn_blocking(move || {
                let refs: Vec<&Path> = inputs.iter().map(PathBuf::as_path).collect();
                mp4mux::remux(&refs, &target)
            })
            .await
            .map_err(|e| format!("Internal error: {}", e))?
            .map_err(|e| format!("Cannot join the stream into one MP4 file: {}", e))?;
            "mp4"
        } else {
            // A separate audio stream first goes into the TS (on a thread for blocking work).
            let ts_file = if has_audio {
                let joined = dir.join("joined.ts");
                let (video, audio, target) = (video_file.clone(), audio_file.clone(), joined.clone());
                tokio::task::spawn_blocking(move || super::ts::merge(&video, &audio, &target))
                    .await
                    .map_err(|e| format!("Internal error: {}", e))?
                    .map_err(|e| format!("Cannot join the video and audio streams: {}", e))?;
                joined
            } else {
                video_file.clone()
            };
            start = super::ts2mp4::start_seconds(&ts_file).unwrap_or(0.0);
            let converted = if self.ts_to_mp4 {
                self.progress.stage.store(HlsProgress::CONVERTING, Ordering::Relaxed);
                self.ts_as_mp4(&ts_file, &staged).await
            } else {
                None
            };
            match converted {
                Some(ext) => ext,
                None => {
                    fs::rename(&ts_file, &staged).or_else(|_| fs::copy(&ts_file, &staged).map(|_| ()))?;
                    "ts"
                }
            }
        };

        let wanted = with_extension(&self.output_path, ext);
        let final_path = if self.finish_tx.is_some() {
            if *self.cancel_rx.borrow() {
                return Err(Box::new(DownloadStopped));
            }
            super::parts::publish_new(staged, &wanted)?
        } else {
            super::parts::publish(staged, &self.output_path, &wanted)?
        };
        Ok((final_path, start))
    }

    /// Saves the TS stream as MP4 (M4A without video). None when the stream
    /// has other codecs than H.264 and AAC, or cannot be read: it stays TS.
    async fn ts_as_mp4(&self, ts_file: &Path, staged: &Path) -> Option<&'static str> {
        let input = ts_file.to_path_buf();
        let audio_only = super::ts2mp4::is_audio_only(&input).ok()?;
        let target = staged.to_path_buf();
        tokio::task::spawn_blocking(move || super::ts2mp4::convert(&input, &target)).await.ok()?.ok()?;
        Some(if audio_only { "m4a" } else { "mp4" })
    }

    /// Joins the parts of one stream in order.
    fn concat(&self, stream: Stream, list: &MediaPlaylist, to: &Path) -> io::Result<()> {
        self.concat_range(stream, 0..list.parts().count(), to, list.smooth_header.as_deref().map(Vec::as_slice))
    }

    fn concat_range(&self, stream: Stream, parts: std::ops::Range<usize>, to: &Path, header: Option<&[u8]>) -> io::Result<()> {
        let mut out = io::BufWriter::with_capacity(1 << 20, File::create(to)?);
        if let Some(bytes) = header { out.write_all(bytes)?; }
        for idx in parts {
            let mut part = File::open(self.part_path(stream, idx))?;
            io::copy(&mut part, &mut out)?;
        }
        out.flush()
    }

    fn part_path(&self, stream: Stream, idx: usize) -> PathBuf {
        self.temp_dir.join(format!("{}_{:05}.part", stream.prefix(), idx))
    }
}

/// `path` with another extension, unless it already has a fitting one. Only a
/// media extension is replaced: "Part 1.5" becomes "Part 1.5.mp4".
fn with_extension(path: &Path, ext: &str) -> PathBuf {
    let current = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let fits = match ext {
        "mp4" => matches!(current.as_str(), "mp4" | "m4v" | "m4a" | "mov"),
        _ => current == ext,
    };
    if fits {
        return path.to_path_buf();
    }
    if matches!(current.as_str(), "ts" | "m3u8" | "m3u" | "mp4" | "m4v" | "m4a" | "mov" | "mkv" | "webm" | "bin" | "mpd") {
        path.with_extension(ext)
    } else {
        let mut name = path.as_os_str().to_os_string();
        name.push(".");
        name.push(ext);
        PathBuf::from(name)
    }
}

enum PartError {
    Expired(renewal::Expired),
    Stop(String),
    Retry(String),
}

impl From<String> for PartError {
    fn from(reason: String) -> Self {
        Self::Retry(reason)
    }
}

/// Downloads one part to `path` (through a temporary name), counting bytes as
/// they arrive; encrypted parts are decrypted before they are stored.
async fn fetch_part(
    client: &Client,
    request: &RequestOptions,
    part: &HlsSegment,
    path: &Path,
    progress: &HlsProgress,
    keys: &HashMap<String, [u8; 16]>,
) -> Result<u64, PartError> {
    let Some(mirrors) = &part.mirrors else {
        return fetch_at(client, request, part, &part.url, path, progress, keys).await;
    };
    let mut failure = PartError::Stop("No usable DASH mirror.".into());
    for (index, url) in mirrors.candidates() {
        match fetch_at(client, request, part, url.as_str(), path, progress, keys).await {
            Ok(bytes) => {
                mirrors.succeeded(index);
                return Ok(bytes);
            }
            Err(error) => failure = error,
        }
    }
    Err(failure)
}

async fn fetch_at(
    client: &Client,
    request: &RequestOptions,
    part: &HlsSegment,
    url: &str,
    path: &Path,
    progress: &HlsProgress,
    keys: &HashMap<String, [u8; 16]>,
) -> Result<u64, PartError> {
    let mut req = request.get(client, url);
    let range = if let Some((start, len)) = part.byte_range {
        let end = len.checked_sub(1).and_then(|n| start.checked_add(n)).ok_or_else(|| PartError::Stop("Invalid byte range".into()))?;
        req = req.header(RANGE, format!("bytes={start}-{end}"));
        Some((start, end))
    } else {
        None
    };
    let resp = if part.mirrors.is_some() {
        tokio::time::timeout(Duration::from_secs(5), req.send()).await.map_err(|_| PartError::Retry("DASH mirror timed out.".into()))?
    } else {
        req.send().await
    }.map_err(|e| http::describe_error(&e))?;
    if matches!(resp.status().as_u16(), 401 | 403 | 410) {
        return Err(PartError::Expired(renewal::Expired(format!("HTTP {}. Refresh the download address.", resp.status().as_u16()))));
    }
    if !resp.status().is_success() {
        return Err(PartError::Retry(format!("HTTP {}", resp.status().as_u16())));
    }
    if let Some(reason) = http::unexpected_page(false, true, &resp) {
        return Err(PartError::Expired(renewal::Expired(reason.to_owned())));
    }
    if range.is_some() {
        let actual = resp.headers().get(CONTENT_RANGE).and_then(|v| v.to_str().ok()).and_then(http::parse_content_range);
        if resp.status() != reqwest::StatusCode::PARTIAL_CONTENT || actual.and_then(|(bytes, _)| bytes) != range {
            return Err(PartError::Stop("Server returned a different media range".into()));
        }
    }
    let tmp = path.with_extension("tmp");
    let mut file = io::BufWriter::new(File::create(&tmp).map_err(|e| e.to_string())?);
    let mut stream = resp.bytes_stream();
    let mut received = 0u64;
    // Encrypted parts are small segments: keep them in memory until decrypted.
    let mut encrypted = Vec::new();
    let result: Result<(), String> = async {
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| http::describe_error(&e))?;
            if received == 0 && http::html_prefix(&chunk) {
                return Err("The media address returned a webpage.".into());
            }
            if part.key.is_some() {
                encrypted.extend_from_slice(&chunk);
            } else {
                file.write_all(&chunk).map_err(|e| e.to_string())?;
            }
            received += chunk.len() as u64;
            progress.bytes.fetch_add(chunk.len() as u64, Ordering::Relaxed);
        }
        if let Some(ref k) = part.key {
            let key = keys.get(&k.uri).ok_or("missing AES-128 key")?;
            file.write_all(&decrypt_segment(&encrypted, key, &k.iv)?).map_err(|e| e.to_string())?;
        }
        file.flush().map_err(|e| e.to_string())
    }
    .await;
    if let Err(e) = result {
        progress.bytes.fetch_sub(received, Ordering::Relaxed);
        return Err(e.into());
    }
    if received == 0 {
        return Err(PartError::Retry("Empty media segment".into()));
    }
    if let Some((_, len)) = part.byte_range {
        if received != len {
            progress.bytes.fetch_sub(received, Ordering::Relaxed);
            return Err(PartError::Retry(format!("expected {} bytes, got {}", len, received)));
        }
    }
    drop(file);
    fs::rename(&tmp, path).map_err(|e| PartError::Stop(e.to_string()))?;
    Ok(received)
}

pub(crate) enum Playlist {
    /// The chosen variant (the highest bandwidth), its separate audio stream,
    /// if any, and the variant's audio and subtitle choices.
    Master { video: String, audio: Option<String>, tracks: StreamTracks },
    Media(Box<MediaPlaylist>),
}

/// A media playlist (a master playlist is an error here).
pub(crate) fn media_playlist(text: &str, base: &Url) -> Result<MediaPlaylist, BoxError> {
    match parse_playlist(text, base)? {
        Playlist::Media(media) => Ok(*media),
        Playlist::Master { .. } => Err("a master playlist where a media playlist was expected".into()),
    }
}

pub(crate) fn attr_value(attrs: &str, key: &str) -> Option<String> {
    // Attribute lists are KEY=VALUE pairs; quoted values may contain commas.
    let mut rest = attrs;
    while !rest.is_empty() {
        let (k, after) = rest.split_once('=')?;
        let (value, next) = if let Some(stripped) = after.strip_prefix('"') {
            let end = stripped.find('"')?;
            (&stripped[..end], stripped[end + 1..].trim_start_matches(','))
        } else {
            match after.split_once(',') {
                Some((v, n)) => (v, n),
                None => (after, ""),
            }
        };
        if k.trim().eq_ignore_ascii_case(key) {
            return Some(value.to_string());
        }
        rest = next;
    }
    None
}

fn parse_byte_range(spec: &str, next_offset: u64) -> Option<(u64, u64)> {
    let (len, offset): (u64, u64) = match spec.split_once('@') {
        Some((l, o)) => (l.trim().parse().ok()?, o.trim().parse().ok()?),
        None => (spec.trim().parse().ok()?, next_offset),
    };
    offset.checked_add(len.checked_sub(1)?)?;
    Some((offset, len))
}

fn parse_playlist(text: &str, base: &Url) -> Result<Playlist, BoxError> {
    parse_playlist_with(text, base, &[], None)
}

/// Require positive evidence for an audio-only variant. A missing resolution
/// alone is common in real video playlists.
pub(crate) fn audio_variant(attrs: &str) -> bool {
    if attr_value(attrs, "RESOLUTION").is_some() || attr_value(attrs, "VIDEO").is_some() {
        return false;
    }
    attr_value(attrs, "CODECS").is_some_and(|codecs| {
        codecs.split(',').all(|codec| {
            matches!(codec.trim().to_ascii_lowercase().split('.').next(),
                Some("mp4a" | "ac-3" | "ec-3" | "ac-4" | "opus" | "vorbis" | "flac" | "alac" | "mp3"))
        })
    })
}

/// Prefer video, then AAC compatibility, then bitrate.
type Variant = ((bool, bool, u64), String, Option<String>, Option<String>, Option<String>);
type VariantInfo = ((bool, bool, u64), Option<String>, Option<String>, Option<String>);

/// Parses a playlist. For a master playlist, `variant` names the variant to
/// take (else the best one), and `audio_langs` the audio languages to choose first.
fn parse_playlist_with(text: &str, base: &Url, audio_langs: &[String], variant: Option<&str>) -> Result<Playlist, BoxError> {
    let (text, _) = variables::expand(text, base, &Definitions::new())?;
    parse_expanded(&text, base, audio_langs, variant)
}

fn hls_audio_role(attrs: &str, name: &str) -> String {
    let declared = attr_value(attrs, "CHARACTERISTICS").is_some_and(|value| {
        value.split(',').any(|tag| tag.trim().eq_ignore_ascii_case("public.accessibility.describes-video"))
    });
    let lower = name.to_lowercase().replace('-', " ");
    if declared || ["audio description", "audiodescription", "descriptive audio", "described video", "audio described"].iter().any(|s| lower.contains(s))
        || name.split_whitespace().any(|s| s == "(AD)" || s == "AD") {
        "description".into()
    } else if lower.contains("commentary") {
        "commentary".into()
    } else {
        String::new()
    }
}

fn parse_expanded(text: &str, base: &Url, audio_langs: &[String], variant: Option<&str>) -> Result<Playlist, BoxError> {
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty()).peekable();
    match lines.peek() {
        Some(first) if first.trim_start_matches('\u{feff}').starts_with("#EXTM3U") => {}
        _ => return Err("The address is not an M3U8 playlist".into()),
    }

    let mut variants: Vec<Variant> = Vec::new();
    let mut previews = false;
    let mut pending_variant: Option<VariantInfo> = None;
    let mut angles: Vec<(String, String)> = Vec::new();
    // An audio rendition without a URI is already in the video.
    let mut renditions: Vec<(bool, String, Track)> = Vec::new();
    let mut media = MediaPlaylist { source: base.to_string(), ..Default::default() };
    let mut segment_ms = 0;
    let mut pending_map = None;
    let mut discontinuity = false;
    let mut pending_range: Option<String> = None;
    let mut gap = false;
    let mut next_offset = 0u64;
    let mut sequence = 0u64;
    let mut ended = false;
    // Key in effect: (key address, explicit IV).
    let mut key: Option<(String, Option<[u8; 16]>)> = None;
    let key_for = |key: &Option<(String, Option<[u8; 16]>)>, sequence: u64| {
        key.as_ref().map(|(uri, iv)| SegmentKey {
            uri: uri.clone(),
            iv: iv.unwrap_or_else(|| {
                let mut b = [0u8; 16];
                b[8..].copy_from_slice(&sequence.to_be_bytes());
                b
            }),
        })
    };

    for line in lines {
        if matches!(line, "#EXT-X-I-FRAMES-ONLY" | "#EXT-X-IMAGES-ONLY") {
            return Err("This HLS playlist contains only seek previews or thumbnails.".into());
        } else if line.starts_with("#EXT-X-I-FRAME-STREAM-INF:") || line.starts_with("#EXT-X-IMAGE-STREAM-INF:") {
            previews = true;
        } else if let Some(attrs) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            let bandwidth = attr_value(attrs, "BANDWIDTH").and_then(|b| b.parse().ok()).unwrap_or(0);
            // AAC audio joins into MP4 and TS alike; AC-3/E-AC-3 variants come second.
            let codecs = attr_value(attrs, "CODECS").unwrap_or_default().to_ascii_lowercase();
            let aac = !(codecs.contains("ac-3") || codecs.contains("ec-3")) || codecs.contains("mp4a");
            pending_variant =
                Some(((!audio_variant(attrs), aac, bandwidth), attr_value(attrs, "AUDIO"), attr_value(attrs, "SUBTITLES"), attr_value(attrs, "VIDEO")));
        } else if let Some(attrs) = line.strip_prefix("#EXT-X-MEDIA:") {
            let kind = attr_value(attrs, "TYPE").unwrap_or_default().to_ascii_uppercase();
            if kind == "VIDEO" {
                if let (Some(group), Some(uri)) = (attr_value(attrs, "GROUP-ID"), attr_value(attrs, "URI")) {
                    if !uri.is_empty() {
                        angles.push((group, base.join(&uri)?.to_string()));
                    }
                }
            } else if kind == "AUDIO" || kind == "SUBTITLES" {
                let url = match attr_value(attrs, "URI") {
                    Some(uri) if !uri.trim().is_empty() => base.join(&uri)?.to_string(),
                    None if kind == "AUDIO" => String::new(),
                    _ => continue,
                };
                let yes = |key: &str| attr_value(attrs, key).is_some_and(|d| d.eq_ignore_ascii_case("YES"));
                let name = attr_value(attrs, "NAME").unwrap_or_default();
                let track = Track {
                    role: if kind == "AUDIO" { hls_audio_role(attrs, &name) } else { String::new() },
                    name,
                    lang: attr_value(attrs, "LANGUAGE").unwrap_or_default(),
                    url,
                    default: yes("DEFAULT"),
                    forced: yes("FORCED"),
                    ..Default::default()
                };
                renditions.push((kind == "AUDIO", attr_value(attrs, "GROUP-ID").unwrap_or_default(), track));
            }
        } else if let Some(n) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            sequence = n.trim().parse().map_err(|_| "Invalid HLS media sequence")?;
            media.sequence = Some(sequence);
        } else if let Some(attrs) = line.strip_prefix("#EXT-X-SKIP:") {
            if media.partial.skipped || !media.segments.is_empty() || !media.partial.groups.is_empty() {
                return Err("Misplaced HLS delta update.".into());
            }
            let skipped: u64 = attr_value(attrs, "SKIPPED-SEGMENTS").and_then(|n| n.parse().ok()).ok_or("Invalid HLS delta update.")?;
            sequence = sequence.checked_add(skipped).ok_or("Invalid HLS delta sequence.")?;
            media.sequence = Some(sequence);
            media.partial.skipped = true;
        } else if let Some(attrs) = line.strip_prefix("#EXT-X-PART-INF:") {
            media.partial.target_ms = partial::milliseconds(attrs, "PART-TARGET")?;
        } else if let Some(attrs) = line.strip_prefix("#EXT-X-PART:") {
            // AES-128 applies to the complete parent. Wait for that resource
            // rather than treating a partial ciphertext as a whole segment.
            if key.is_some() {
                continue;
            }
            media.apply_map(&mut pending_map, &mut discontinuity)?;
            media.partial.add(media.segments.len(), attrs, base)?;
            media.sequence.get_or_insert(0);
        } else if let Some(n) = line.strip_prefix("#EXT-X-TARGETDURATION:") {
            media.target_seconds = n.trim().parse().unwrap_or(0);
        } else if let Some(n) = line.strip_prefix("#EXTINF:") {
            let secs = n.split(',').next().unwrap_or("").trim().parse::<f64>().unwrap_or(0.);
            segment_ms = (secs.clamp(0., 86400.) * 1000.).round() as u64;
        } else if let Some(attrs) = line.strip_prefix("#EXT-X-SESSION-KEY:") {
            if let Some(info) = super::drm::drm_from_hls_attrs(attrs) {
                match &mut media.drm {
                    Some(drm) => drm.merge(&info),
                    None => media.drm = Some(info),
                }
            }
        } else if line == "#EXT-X-ENDLIST" || line == "#EXT-X-PLAYLIST-TYPE:VOD" {
            ended = true;
        } else if let Some(attrs) = line.strip_prefix("#EXT-X-KEY:") {
            let method = attr_value(attrs, "METHOD").unwrap_or_default();
            let format = attr_value(attrs, "KEYFORMAT").unwrap_or_else(|| "identity".to_string());
            if method.eq_ignore_ascii_case("NONE") {
                key = None;
            } else if method.eq_ignore_ascii_case("AES-128") && format == "identity" {
                let uri = attr_value(attrs, "URI").ok_or("The AES-128 key has no address")?;
                key = Some((base.join(&uri)?.to_string(), attr_value(attrs, "IV").and_then(|v| parse_iv(&v))));
            } else if let Some(info) = super::drm::drm_from_hls_attrs(attrs) {
                // SAMPLE-AES and key systems such as Widevine/PlayReady are DRM.
                // Segments stay encrypted until the content keys decrypt them.
                match &mut media.drm {
                    Some(drm) => drm.merge(&info),
                    None => media.drm = Some(info),
                }
                key = None;
            } else {
                return Err(format!("This HLS stream uses an unsupported encryption method ({method}).").into());
            }
        } else if line == "#EXT-X-GAP" {
            gap = true;
        } else if line == "#EXT-X-DISCONTINUITY" {
            discontinuity = true;
        } else if let Some(attrs) = line.strip_prefix("#EXT-X-MAP:") {
            let uri = attr_value(attrs, "URI").filter(|s| !s.is_empty()).ok_or("The HLS initialization section has no address.")?;
            let byte_range = attr_value(attrs, "BYTERANGE").map(|r| parse_byte_range(&r, 0).ok_or("Invalid map range")).transpose()?;
            pending_map = Some(HlsSegment { url: base.join(&uri)?.to_string(), mirrors: None, byte_range, key: key_for(&key, sequence) });
        } else if let Some(spec) = line.strip_prefix("#EXT-X-BYTERANGE:") {
            pending_range = Some(spec.to_string());
        } else if line.starts_with('#') {
            continue;
        } else if let Some((rank, audio_group, subtitle_group, video_group)) = pending_variant.take() {
            variants.push((rank, base.join(line)?.to_string(), audio_group, subtitle_group, video_group));
        } else {
            let url = base.join(line)?.to_string();
            let byte_range = pending_range.take().map(|r| parse_byte_range(&r, next_offset).ok_or("Invalid segment range")).transpose()?;
            if let Some((offset, len)) = byte_range {
                next_offset = offset.checked_add(len).ok_or("Invalid segment range")?;
            }
            media.apply_map(&mut pending_map, &mut discontinuity)?;
            if std::mem::take(&mut gap) {
                media.gaps.insert(media.segments.len());
            }
            media.segments.push(HlsSegment { url, mirrors: None, byte_range, key: key_for(&key, sequence) });
            media.durations_ms.push(std::mem::take(&mut segment_ms));
            sequence = sequence.checked_add(1).ok_or("Invalid segment sequence")?;
        }
    }

    media.live = !ended;
    if variants.is_empty() {
        if previews { return Err("This HLS master contains only seek previews or thumbnails.".into()); }
        return Ok(Playlist::Media(Box::new(media)));
    }
    // The variant asked for (the same address, or the same without the query), else the best.
    let plain = |u: &str| u.split(['?', '#']).next().unwrap_or(u).to_string();
    let angle = variant.and_then(|want| {
        let (group, url) = angles.iter().find(|(_, url)| url == want)?;
        let owner = variants.iter().find(|v| v.4.as_ref() == Some(group))?;
        Some((owner, url))
    });
    let chosen = variant
        .and_then(|want| {
            variants
                .iter()
                .find(|v| v.1 == want)
                .or_else(|| angle.map(|a| a.0))
                .or_else(|| variants.iter().find(|v| plain(&v.1) == plain(want)))
        })
        .or_else(|| variants.iter().fold(None, |best: Option<&Variant>, v| if best.is_none_or(|b| v.0 > b.0) { Some(v) } else { best }))
        .ok_or("The master playlist has no variant")?;
    let in_group = |audio: bool, group: &Option<String>| -> Vec<Track> {
        let mut out: Vec<Track> = Vec::new();
        for (is_audio, g, track) in &renditions {
            // One entry per address: the same rendition can be named twice.
            if *is_audio == audio && Some(g) == group.as_ref() && !out.iter().any(|t| t.url == track.url) {
                out.push(track.clone());
            }
        }
        out
    };
    let tracks = StreamTracks { audio: in_group(true, &chosen.2), subtitles: in_group(false, &chosen.3), ..Default::default() };
    let audio = tracks::choose_audio(&tracks.audio, audio_langs).filter(|t| !t.url.is_empty()).map(|t| t.url.clone());
    let video = angle.map(|(_, url)| url).unwrap_or(&chosen.1).clone();
    Ok(Playlist::Master { video, audio, tracks })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hls_audio_description_is_an_explicit_mix_and_normal_audio_wins_ties() {
        let base = Url::parse("https://media.example/master").unwrap();
        let text = r#"#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="g",NAME="English",LANGUAGE="en",DEFAULT=YES,CHARACTERISTICS="other,public.accessibility.describes-video",URI="ad"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="g",NAME="English",LANGUAGE="eng",URI="regular"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="g",NAME="Tamil",LANGUAGE="ta",URI="tamil"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="g",NAME="English commentary",LANGUAGE="en",URI="director"
#EXT-X-STREAM-INF:AUDIO="g",BANDWIDTH=800000,RESOLUTION=640x360
video
"#;
        for (wanted, expected) in [("", "regular"), ("en", "regular"), ("ta", "tamil"), ("en:description", "ad"), ("en:commentary", "director")] {
            let languages = tracks::parse_languages(wanted);
            let Playlist::Master { audio, tracks, .. } = parse_playlist_with(text, &base, &languages, None).unwrap() else { panic!() };
            assert_eq!(audio.unwrap(), format!("https://media.example/{expected}"));
            assert_eq!(tracks.audio[0].label(), "English (audio description)");
            assert!(tracks::fits(&tracks.audio[0], "en:description"));
        }
        assert_eq!(hls_audio_role("", "English (Audio Description)"), "description");
        assert_eq!(hls_audio_role("", "English (AD)"), "description");
        assert_eq!(hls_audio_role("", "Radio"), "");
        assert_eq!(pinned_audio("https://example.org/stream?klippo-audio=selected"), None);
        assert_eq!(pinned_audio("https://example.org/stream#height=720&klippo-audio=selected"), Some("selected"));
    }

    #[test]
    fn master_playlist_tracks_and_languages() {
        let base = Url::parse("https://cdn.example.com/show/master.m3u8").unwrap();
        let text = "#EXTM3U\n\
            #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aac\",NAME=\"English\",LANGUAGE=\"en\",DEFAULT=YES,AUTOSELECT=YES,URI=\"audio/en.m3u8\"\n\
            #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aac\",NAME=\"Español\",LANGUAGE=\"es\",URI=\"audio/es.m3u8\"\n\
            #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"ac3\",NAME=\"English 5.1\",LANGUAGE=\"en\",URI=\"audio/en-ac3.m3u8\"\n\
            #EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"subs\",NAME=\"English\",LANGUAGE=\"en\",DEFAULT=NO,URI=\"subs/en.m3u8\"\n\
            #EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"subs\",NAME=\"Français (forced)\",LANGUAGE=\"fr\",FORCED=YES,URI=\"subs/fr-forced.m3u8\"\n\
            #EXT-X-MEDIA:TYPE=CLOSED-CAPTIONS,GROUP-ID=\"cc\",NAME=\"CC\",INSTREAM-ID=\"CC1\"\n\
            #EXT-X-STREAM-INF:BANDWIDTH=900000,RESOLUTION=640x360,AUDIO=\"aac\",SUBTITLES=\"subs\",CLOSED-CAPTIONS=\"cc\"\nlow.m3u8?token=1\n\
            #EXT-X-STREAM-INF:BANDWIDTH=5000000,RESOLUTION=1920x1080,AUDIO=\"aac\",SUBTITLES=\"subs\"\nhigh.m3u8?token=1\n\
            #EXT-X-STREAM-INF:BANDWIDTH=5600000,RESOLUTION=1920x1080,CODECS=\"avc1.640028,ac-3\",AUDIO=\"ac3\"\nhigh-ac3.m3u8\n";
        let Playlist::Master { video, audio, tracks } = parse_playlist(text, &base).unwrap() else { panic!("a master playlist") };
        assert_eq!(video, "https://cdn.example.com/show/high.m3u8?token=1", "AAC before a larger AC-3 copy");
        assert_eq!(audio.as_deref(), Some("https://cdn.example.com/show/audio/en.m3u8"), "the default audio");
        let names: Vec<&str> = tracks.audio.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec!["English", "Español"], "the audio of the variant's own group");
        assert_eq!(tracks.subtitles.len(), 2);
        assert!(tracks.subtitles[1].forced && tracks.subtitles[1].lang == "fr");
        assert_eq!(tracks.subtitles[0].url, "https://cdn.example.com/show/subs/en.m3u8");

        // The first wanted language that the stream has.
        let langs = vec!["de".to_string(), "es".to_string()];
        let Playlist::Master { audio, .. } = parse_playlist_with(text, &base, &langs, None).unwrap() else { panic!() };
        assert_eq!(audio.as_deref(), Some("https://cdn.example.com/show/audio/es.m3u8"));

        // The browser chose the low variant (its token can differ): its own groups.
        let Playlist::Master { video, tracks, .. } = parse_playlist_with(text, &base, &[], Some("https://cdn.example.com/show/low.m3u8?token=2")).unwrap() else { panic!() };
        assert_eq!(video, "https://cdn.example.com/show/low.m3u8?token=1");
        assert_eq!(tracks.subtitles.len(), 2);
        let Playlist::Master { tracks, .. } = parse_playlist_with(text, &base, &[], Some("https://cdn.example.com/show/high-ac3.m3u8")).unwrap() else { panic!() };
        assert_eq!((tracks.audio.len(), tracks.subtitles.len()), (1, 0), "the AC-3 variant has its own audio and no subtitles");
    }

    #[test]
    fn invalid_ranges_do_not_turn_into_whole_segment_downloads() {
        let base = Url::parse("https://example.org/playlist.m3u8").unwrap();
        for spec in ["bad", "0@1", "5@18446744073709551614"] {
            let text = format!("#EXTM3U\n#EXT-X-BYTERANGE:{spec}\ntrack.ts\n#EXT-X-ENDLIST");
            assert!(parse_playlist(&text, &base).is_err());
        }
    }

    #[tokio::test]
    async fn wrong_range_of_the_right_size_is_not_saved() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/clip", server.local_addr().unwrap());
        tokio::spawn(async move {
            let (mut socket, _) = server.accept().await.unwrap();
            let mut buf = [0; 2048];
            assert!(socket.read(&mut buf).await.unwrap() > 0);
            socket.write_all(b"HTTP/1.1 206 Partial Content\r\nContent-Length: 3\r\nContent-Range: bytes 0-2/9\r\n\r\nabc").await.unwrap();
        });
        let part = HlsSegment { url, mirrors: None, byte_range: Some((3, 3)), key: None };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v_00000.part");
        let result = fetch_part(&Client::new(), &RequestOptions::default(), &part, &path, &HlsProgress::default(), &HashMap::new()).await;
        assert!(matches!(result, Err(PartError::Stop(e)) if e.contains("different media range")));
        assert!(!path.exists());
    }

    #[test]
    fn master_playlist_picks_highest_bandwidth() {
        let base = Url::parse("https://cdn.example.com/live/master.m3u8").unwrap();
        let text = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360\nlow/index.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=5000000,CODECS=\"avc1.4d401f,mp4a.40.2\"\nhigh/index.m3u8\n";
        match parse_playlist(text, &base).unwrap() {
            Playlist::Master { video, audio, .. } => {
                assert_eq!(video, "https://cdn.example.com/live/high/index.m3u8");
                assert_eq!(audio, None);
            }
            Playlist::Media(_) => panic!("expected master playlist"),
        }
    }

    #[test]
    fn master_playlist_with_separate_audio() {
        // Reddit's layout: video-only variants, audio in its own playlists.
        let base = Url::parse("https://v.redd.it/abc/HLSPlaylist.m3u8?f=hd").unwrap();
        let text = "#EXTM3U\n\
            #EXT-X-MEDIA:URI=\"CMAF_AUDIO_128.m3u8\",TYPE=AUDIO,GROUP-ID=\"6\",NAME=\"audio 0\",DEFAULT=YES\n\
            #EXT-X-MEDIA:URI=\"CMAF_AUDIO_64.m3u8\",TYPE=AUDIO,GROUP-ID=\"7\",NAME=\"audio 0\",DEFAULT=YES\n\
            #EXT-X-STREAM-INF:BANDWIDTH=1723198,RESOLUTION=720x1280,CODECS=\"avc1.4d401f,mp4a.40.2\",AUDIO=\"6\"\nCMAF_720.m3u8\n\
            #EXT-X-STREAM-INF:BANDWIDTH=111310,RESOLUTION=220x392,AUDIO=\"7\"\nCMAF_220.m3u8\n";
        match parse_playlist(text, &base).unwrap() {
            Playlist::Master { video, audio, .. } => {
                assert_eq!(video, "https://v.redd.it/abc/CMAF_720.m3u8");
                assert_eq!(audio.as_deref(), Some("https://v.redd.it/abc/CMAF_AUDIO_128.m3u8"));
            }
            Playlist::Media(_) => panic!("expected master playlist"),
        }
    }

    #[test]
    fn aac_variants_win_over_ac3() {
        // Apple's advanced example: the AC-3 copies of a quality list a higher bandwidth.
        let base = Url::parse("https://x/ex/master.m3u8").unwrap();
        let text = "#EXTM3U\n\
            #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud1\",DEFAULT=YES,URI=\"a1/prog_index.m3u8\"\n\
            #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud2\",DEFAULT=YES,URI=\"a2/prog_index.m3u8\"\n\
            #EXT-X-STREAM-INF:BANDWIDTH=8178040,CODECS=\"avc1.64002a,mp4a.40.2\",AUDIO=\"aud1\"\nv9/prog_index.m3u8\n\
            #EXT-X-STREAM-INF:BANDWIDTH=8399417,CODECS=\"avc1.64002a,ac-3\",AUDIO=\"aud2\"\nv9/prog_index.m3u8\n";
        match parse_playlist(text, &base).unwrap() {
            Playlist::Master { audio, .. } => assert_eq!(audio.as_deref(), Some("https://x/ex/a1/prog_index.m3u8")),
            Playlist::Media(_) => panic!("expected master playlist"),
        }
    }

    #[test]
    fn progress_uses_completed_media_parts_and_tracks_audio_separately() {
        let part = HlsSegment { url: "https://media.example/part".into(), mirrors: None, byte_range: None, key: None };
        let video = MediaPlaylist { init: Some(part.clone()), segments: vec![part.clone(); 10], ..Default::default() };
        let audio = MediaPlaylist { segments: vec![part; 5], ..Default::default() };
        let progress = HlsProgress::default();
        progress.total_parts.store(16, Ordering::Relaxed);
        progress.begin_playlists(&video, Some(&audio));
        progress.finish_part(Stream::Video, 0, 100);
        // The first few video parts and several concurrent requests are in flight.
        progress.bytes.store(5200, Ordering::Relaxed);
        for i in 1..=3 {
            progress.finish_part(Stream::Video, i, 1000);
        }
        assert_eq!(progress.estimated_total(), None, "no audio measured yet");
        for i in 0..3 {
            progress.finish_part(Stream::Audio, i, 80);
        }
        assert_eq!(progress.estimated_total(), Some(10500));
        progress.size_hint.store(15000, Ordering::Relaxed);
        assert_eq!(progress.estimated_total(), Some(15000));
        progress.bytes.store(17500, Ordering::Relaxed);
        assert_eq!(progress.estimated_total(), None, "discard estimates overtaken by the transfer");
    }

    #[test]
    fn complete_ranges_override_estimates_only_when_both_tracks_are_known() {
        let base = Url::parse("https://media.example/video.m3u8").unwrap();
        let video = media_playlist(
            "#EXTM3U\n#EXT-X-MAP:URI=\"v.mp4\",BYTERANGE=\"128@0\"\n#EXT-X-BYTERANGE:2000@128\nv.mp4\n#EXT-X-BYTERANGE:1500\nv.mp4\n#EXT-X-ENDLIST",
            &base,
        ).unwrap();
        let mut audio = media_playlist("#EXTM3U\n#EXT-X-BYTERANGE:400@0\na.mp4\n#EXT-X-ENDLIST", &base).unwrap();
        let progress = HlsProgress::default();
        progress.size_hint.store(6000, Ordering::Relaxed);
        progress.begin_playlists(&video, Some(&audio));
        assert_eq!(progress.estimated_total(), Some(4028));
        audio.segments[0].byte_range = None;
        progress.begin_playlists(&video, Some(&audio));
        assert_eq!(progress.estimated_total(), Some(6000));
    }

    #[test]
    fn media_playlist_with_map_and_byteranges() {
        let base = Url::parse("https://cdn.example.com/v/index.m3u8").unwrap();
        let text = "#EXTM3U\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:4,\n#EXT-X-BYTERANGE:100@0\nmain.mp4\n#EXTINF:4,\n#EXT-X-BYTERANGE:50\nmain.mp4\n#EXTINF:4,\nseg3.m4s\n#EXT-X-ENDLIST\n";
        match parse_playlist(text, &base).unwrap() {
            Playlist::Media(m) => {
                assert_eq!(m.init.unwrap().url, "https://cdn.example.com/v/init.mp4");
                assert_eq!(m.segments.len(), 3);
                assert_eq!(m.segments[0].byte_range, Some((0, 100)));
                assert_eq!(m.segments[1].byte_range, Some((100, 50)));
                assert_eq!(m.segments[2].byte_range, None);
            }
            Playlist::Master { .. } => panic!("expected media playlist"),
        }
    }

    #[test]
    fn aes128_keys_and_drm() {
        let base = Url::parse("https://x/v/y.m3u8").unwrap();
        let text = "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:7\n#EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\"\n#EXTINF:4,\na.ts\n\
            #EXT-X-KEY:METHOD=AES-128,URI=\"k2\",IV=0x0102\n#EXTINF:4,\nb.ts\n#EXT-X-KEY:METHOD=NONE\n#EXTINF:4,\nc.ts\n";
        let Playlist::Media(m) = parse_playlist(text, &base).unwrap() else { panic!("media playlist") };
        let a = m.segments[0].key.as_ref().unwrap();
        assert_eq!(a.uri, "https://x/v/key.bin");
        assert_eq!(a.iv[15], 7, "IV is the media sequence number");
        let b = m.segments[1].key.as_ref().unwrap();
        assert_eq!((b.iv[14], b.iv[15]), (1, 2));
        assert!(m.segments[2].key.is_none());
        let Playlist::Media(protected) = parse_playlist("#EXTM3U\n#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"skd://x\"\na.ts\n#EXTINF:4,\na.ts\n", &base).unwrap() else { panic!("media playlist") };
        let drm = protected.drm.as_ref().unwrap();
        assert_eq!((drm.system.as_str(), drm.scheme.as_str()), ("fairplay", "cbcs"));
        assert!(protected.segments[0].key.is_none(), "DRM segments decrypt after download");
        assert!(parse_playlist("#EXTM3U\n#EXT-X-KEY:METHOD=UNKNOWN\n#EXTINF:4,\na.ts\n", &base).is_err());
        assert!(parse_playlist("<html></html>", &base).is_err());
    }

    #[test]
    fn live_and_vod_playlists() {
        let base = Url::parse("https://x/live/index.m3u8").unwrap();
        let live = "#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXT-X-MEDIA-SEQUENCE:120\n#EXTINF:6,\n120.ts\n#EXTINF:6,\n121.ts\n";
        let Playlist::Media(m) = parse_playlist(live, &base).unwrap() else { panic!("media playlist") };
        assert!(m.live);
        let vod = format!("{}#EXT-X-ENDLIST\n", live);
        let Playlist::Media(m) = parse_playlist(&vod, &base).unwrap() else { panic!("media playlist") };
        assert!(!m.live);
    }

    #[test]
    fn segment_decryption() {
        use cbc::cipher::{block_padding::Pkcs7, BlockEncryptMut, KeyIvInit};
        let (key, iv) = ([7u8; 16], [9u8; 16]);
        let plain = b"0123456789 media segment bytes".to_vec();
        let enc = cbc::Encryptor::<aes::Aes128>::new(&key.into(), &iv.into()).encrypt_padded_vec_mut::<Pkcs7>(&plain);
        assert_eq!(decrypt_segment(&enc, &key, &iv).unwrap(), plain);
        assert!(decrypt_segment(&enc, &[1u8; 16], &iv).is_err());
    }

    #[test]
    fn output_names_follow_the_content() {
        assert_eq!(with_extension(Path::new("C:/v/Clip.ts"), "mp4"), PathBuf::from("C:/v/Clip.mp4"));
        assert_eq!(with_extension(Path::new("C:/v/Clip.mp4"), "mp4"), PathBuf::from("C:/v/Clip.mp4"));
        assert_eq!(with_extension(Path::new("C:/v/Clip.mp4"), "ts"), PathBuf::from("C:/v/Clip.ts"));
        assert_eq!(with_extension(Path::new("C:/v/Part 1.5"), "mp4"), PathBuf::from("C:/v/Part 1.5.mp4"));
    }
}
