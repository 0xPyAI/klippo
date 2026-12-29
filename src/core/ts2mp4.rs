//! Saves an MPEG-TS stream (most HLS streams) as a regular MP4 file without
//! re-encoding: H.264 video and AAC audio (ADTS) keep their frames and times.
//!
//! The TS file is read two times. The first pass finds the frames, their
//! sizes and times; then the MP4 index (moov) goes at the start of the file,
//! and the second pass writes the frames in half-second chunks. Other codecs
//! (H.265, AC-3, MP3, ...) give an `Unsupported` error: the caller keeps the
//! stream as `.ts`.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Write};
use std::path::Path;

use super::mp4mux::{full_box, make_box, runs};
use super::ts::{self, Packet};

const CLOCK: u64 = 90_000;
/// Frames of one track are written together for this long (90 kHz ticks).
const CHUNK_TICKS: u64 = CLOCK / 2;
const MOVIE_TIMESCALE: u64 = 1000;
const AAC_FRAME: u64 = 1024;
const SAMPLE_RATES: [u32; 13] = [96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350];
const VIDEO: usize = 0;
const AUDIO: usize = 1;
/// A damaged stream must not fill the memory: no frame is this large.
const MAX_PES: usize = 64 << 20;

fn unsupported(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, msg.into())
}

fn invalid(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

// ---------------------------------------------------------------------------
// H.264
// ---------------------------------------------------------------------------

/// NAL units of an Annex B byte stream (start codes and trailing zeros removed).
fn split_annexb(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut nals = Vec::with_capacity(starts.len());
    for (k, &s) in starts.iter().enumerate() {
        let mut end = starts.get(k + 1).map_or(data.len(), |next| next - 3);
        while end > s && data[end - 1] == 0 {
            end -= 1;
        }
        if end > s {
            nals.push(&data[s..end]);
        }
    }
    nals
}

fn nal_type(nal: &[u8]) -> u8 {
    nal.first().map_or(0, |b| b & 0x1F)
}

/// The NAL payload without emulation prevention bytes (00 00 03 -> 00 00).
fn unescape(nal: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(nal.len());
    let mut zeros = 0;
    for &b in nal {
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
    out
}

/// Reads bits and Exp-Golomb codes.
struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn bit(&mut self) -> Option<u32> {
        let byte = *self.data.get(self.pos / 8)?;
        let bit = (byte >> (7 - self.pos % 8)) & 1;
        self.pos += 1;
        Some(u32::from(bit))
    }

    fn bits(&mut self, n: u32) -> Option<u32> {
        let mut v = 0;
        for _ in 0..n {
            v = (v << 1) | self.bit()?;
        }
        Some(v)
    }

    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        let rest = self.bits(zeros)?;
        Some(((1u64 << zeros) - 1 + u64::from(rest)).min(u64::from(u32::MAX)) as u32)
    }

    fn se(&mut self) -> Option<i32> {
        let k = self.ue()?;
        Some(if k % 2 == 1 { k.div_ceil(2) as i32 } else { -((k / 2) as i32) })
    }
}

/// What the MP4 needs from a sequence parameter set.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SpsInfo {
    profile: u8,
    compat: u8,
    level: u8,
    chroma_format: u32,
    bit_depth_luma_minus8: u32,
    bit_depth_chroma_minus8: u32,
    width: u32,
    height: u32,
}

fn skip_scaling_list(b: &mut Bits, size: usize) -> Option<()> {
    let (mut last, mut next) = (8i32, 8i32);
    for _ in 0..size {
        if next != 0 {
            next = (last + b.se()? + 256) % 256;
        }
        if next != 0 {
            last = next;
        }
    }
    Some(())
}

/// Parses an SPS NAL unit (with its header byte).
fn parse_sps(nal: &[u8]) -> Option<SpsInfo> {
    let rbsp = unescape(nal.get(1..)?);
    let mut b = Bits::new(&rbsp);
    let profile = b.bits(8)? as u8;
    let compat = b.bits(8)? as u8;
    let level = b.bits(8)? as u8;
    b.ue()?; // seq_parameter_set_id
    let (mut chroma_format, mut separate_planes, mut depth_luma, mut depth_chroma) = (1, 0, 0, 0);
    if matches!(profile, 100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135) {
        chroma_format = b.ue()?;
        if chroma_format == 3 {
            separate_planes = b.bit()?;
        }
        depth_luma = b.ue()?;
        depth_chroma = b.ue()?;
        b.bit()?; // qpprime_y_zero_transform_bypass_flag
        if b.bit()? == 1 {
            for i in 0..if chroma_format == 3 { 12 } else { 8 } {
                if b.bit()? == 1 {
                    skip_scaling_list(&mut b, if i < 6 { 16 } else { 64 })?;
                }
            }
        }
    }
    b.ue()?; // log2_max_frame_num_minus4
    match b.ue()? {
        0 => {
            b.ue()?; // log2_max_pic_order_cnt_lsb_minus4
        }
        1 => {
            b.bit()?;
            b.se()?;
            b.se()?;
            for _ in 0..b.ue()?.min(255) {
                b.se()?;
            }
        }
        _ => {}
    }
    b.ue()?; // max_num_ref_frames
    b.bit()?; // gaps_in_frame_num_value_allowed_flag
    let width_mbs = b.ue()?.checked_add(1)?;
    let height_units = b.ue()?.checked_add(1)?;
    let frame_mbs_only = b.bit()?;
    if frame_mbs_only == 0 {
        b.bit()?; // mb_adaptive_frame_field_flag
    }
    b.bit()?; // direct_8x8_inference_flag
    let (mut left, mut right, mut top, mut bottom) = (0, 0, 0, 0);
    if b.bit()? == 1 {
        (left, right, top, bottom) = (b.ue()?, b.ue()?, b.ue()?, b.ue()?);
    }
    let chroma_array = if separate_planes == 1 { 0 } else { chroma_format };
    let (sub_w, sub_h) = match chroma_array {
        1 => (2, 2),
        2 => (2, 1),
        _ => (1, 1),
    };
    let crop_x = if chroma_array == 0 { 1 } else { sub_w };
    let crop_y = (if chroma_array == 0 { 1 } else { sub_h }) * (2 - frame_mbs_only);
    let full_w = width_mbs.checked_mul(16)?;
    let full_h = height_units.checked_mul(16)?.checked_mul(2 - frame_mbs_only)?;
    let width = full_w.checked_sub(left.checked_add(right)?.checked_mul(crop_x)?)?;
    let height = full_h.checked_sub(top.checked_add(bottom)?.checked_mul(crop_y)?)?;
    if width == 0 || height == 0 || width > 16384 || height > 16384 {
        return None;
    }
    Some(SpsInfo { profile, compat, level, chroma_format, bit_depth_luma_minus8: depth_luma, bit_depth_chroma_minus8: depth_chroma, width, height })
}

fn avcc(sps: &[u8], pps: &[u8], info: &SpsInfo) -> Vec<u8> {
    let mut p = vec![1, info.profile, info.compat, info.level, 0xFF, 0xE1];
    p.extend_from_slice(&(sps.len() as u16).to_be_bytes());
    p.extend_from_slice(sps);
    p.push(1);
    p.extend_from_slice(&(pps.len() as u16).to_be_bytes());
    p.extend_from_slice(pps);
    if matches!(info.profile, 100 | 110 | 122 | 144) {
        p.push(0xFC | (info.chroma_format as u8 & 3));
        p.push(0xF8 | (info.bit_depth_luma_minus8 as u8 & 7));
        p.push(0xF8 | (info.bit_depth_chroma_minus8 as u8 & 7));
        p.push(0);
    }
    make_box(b"avcC", &p)
}

// ---------------------------------------------------------------------------
// AAC (ADTS)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AdtsHeader {
    object_type: u8,
    freq_index: u8,
    channels: u8,
    header_len: usize,
    frame_len: usize,
    blocks: u8,
}

fn adts_header(d: &[u8]) -> Option<AdtsHeader> {
    if d.len() < 7 || d[0] != 0xFF || d[1] & 0xF6 != 0xF0 {
        return None;
    }
    let header_len = if d[1] & 1 == 1 { 7 } else { 9 };
    let frame_len = (usize::from(d[3] & 3) << 11) | (usize::from(d[4]) << 3) | usize::from(d[5] >> 5);
    let freq_index = (d[2] >> 2) & 0xF;
    if frame_len <= header_len || usize::from(freq_index) >= SAMPLE_RATES.len() {
        return None;
    }
    Some(AdtsHeader {
        object_type: ((d[2] >> 6) & 3) + 1,
        freq_index,
        channels: ((d[2] & 1) << 2) | (d[3] >> 6),
        header_len,
        frame_len,
        blocks: (d[6] & 3) + 1,
    })
}

fn esds(header: &AdtsHeader, track_id: u16, max_frame: u32, bitrate: u32) -> Vec<u8> {
    let asc = [(header.object_type << 3) | (header.freq_index >> 1), ((header.freq_index & 1) << 7) | (header.channels << 3)];
    let descriptor = |tag: u8, body: &[u8]| -> Vec<u8> {
        let mut d = vec![tag, body.len() as u8];
        d.extend_from_slice(body);
        d
    };
    let mut config = vec![0x40, 0x15];
    config.extend_from_slice(&max_frame.min(0xFF_FFFF).to_be_bytes()[1..]);
    config.extend_from_slice(&bitrate.to_be_bytes());
    config.extend_from_slice(&bitrate.to_be_bytes());
    config.extend(descriptor(0x05, &asc));
    let mut es = track_id.to_be_bytes().to_vec();
    es.push(0);
    es.extend(descriptor(0x04, &config));
    es.extend(descriptor(0x06, &[0x02]));
    full_box(b"esds", 0, 0, &descriptor(0x03, &es))
}

// ---------------------------------------------------------------------------
// Demultiplexing
// ---------------------------------------------------------------------------

/// One frame for the MP4.
struct Frame {
    track: usize,
    /// Decode time in the track's timescale (90 kHz video, sample rate audio).
    media_time: u64,
    /// Composition offset (video B-frames), in the track's timescale.
    cto: u64,
    /// Decode time in 90 kHz ticks, to put the tracks together.
    clock: u64,
    key: bool,
    data: Vec<u8>,
}

/// Makes the times of one stream continuous: a 33-bit wrap counts on, and a
/// jump (an HLS discontinuity) continues right after the previous frame.
#[derive(Default)]
struct Clock {
    last_raw: Option<u64>,
    wrap: u64,
    shift: i64,
    prev: Option<i64>,
}

impl Clock {
    fn place(&mut self, raw: u64, step: u64) -> u64 {
        if let Some(last) = self.last_raw {
            if raw + (1 << 32) < last {
                self.wrap += 1 << 33;
            }
        }
        self.last_raw = Some(raw);
        let mut t = (raw + self.wrap) as i64 + self.shift;
        if let Some(prev) = self.prev {
            if t < prev - CLOCK as i64 || t > prev + 10 * CLOCK as i64 {
                let target = prev + step as i64;
                self.shift += target - t;
                t = target;
            }
        }
        let t = t.max(0);
        self.prev = Some(t);
        t as u64
    }
}

/// The start of an access unit: its times and payload (it can go on in more PES packets).
struct VideoAu {
    dts: u64,
    pts: u64,
    payload: Vec<u8>,
}

struct Demuxer {
    reader: BufReader<File>,
    pmt_pid: Option<u16>,
    video_pid: Option<u16>,
    audio_pid: Option<u16>,
    pes: [Vec<u8>; 2],
    out: VecDeque<Frame>,
    // video
    last_sps: Option<Vec<u8>>,
    last_pps: Option<Vec<u8>>,
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
    au: Option<VideoAu>,
    video_clock: Clock,
    video_step: u64,
    // audio
    adts: Option<AdtsHeader>,
    carry: Vec<u8>,
    audio_clock: Clock,
    /// The next audio frame's position, in samples.
    audio_next: Option<u64>,
    done: bool,
}

impl Demuxer {
    fn open(path: &Path) -> io::Result<Self> {
        Ok(Self {
            reader: BufReader::with_capacity(1 << 20, File::open(path)?),
            pmt_pid: None,
            video_pid: None,
            audio_pid: None,
            pes: [Vec::new(), Vec::new()],
            out: VecDeque::new(),
            last_sps: None,
            last_pps: None,
            sps: None,
            pps: None,
            au: None,
            video_clock: Clock::default(),
            video_step: 3000,
            adts: None,
            carry: Vec::new(),
            audio_clock: Clock::default(),
            audio_next: None,
            done: false,
        })
    }

    /// The next frame in file order.
    fn next_frame(&mut self) -> io::Result<Option<Frame>> {
        loop {
            if let Some(frame) = self.out.pop_front() {
                return Ok(Some(frame));
            }
            if self.done {
                return Ok(None);
            }
            match ts::read_packet(&mut self.reader)? {
                Some(p) => self.packet(&p)?,
                None => {
                    self.done = true;
                    for track in [VIDEO, AUDIO] {
                        let data = std::mem::take(&mut self.pes[track]);
                        self.pes_done(track, &data)?;
                    }
                    if let Some(au) = self.au.take() {
                        self.video_au_done(au);
                    }
                }
            }
        }
    }

    fn packet(&mut self, p: &Packet) -> io::Result<()> {
        let pid = ts::pid_of(p);
        if pid == 0 {
            if let Some(s) = ts::section(p) {
                self.pmt_pid = ts::parse_pat(s).or(self.pmt_pid);
            }
            return Ok(());
        }
        if Some(pid) == self.pmt_pid {
            if let Some((_, streams)) = ts::section(p).and_then(ts::parse_pmt) {
                self.choose_streams(&streams)?;
            }
            return Ok(());
        }
        let track = if Some(pid) == self.video_pid {
            VIDEO
        } else if Some(pid) == self.audio_pid {
            AUDIO
        } else {
            return Ok(());
        };
        let start = p[1] & 0x40 != 0;
        if start {
            let data = std::mem::take(&mut self.pes[track]);
            self.pes_done(track, &data)?;
        }
        if start || !self.pes[track].is_empty() {
            if self.pes[track].len() > MAX_PES {
                return Err(invalid("a PES packet is larger than 64 MB"));
            }
            self.pes[track].extend_from_slice(ts::payload(p));
        }
        Ok(())
    }

    fn choose_streams(&mut self, streams: &[ts::Es]) -> io::Result<()> {
        if self.video_pid.is_some() || self.audio_pid.is_some() {
            return Ok(()); // the first PMT decides
        }
        let video = streams.iter().find(|s| s.stream_type == 0x1B);
        let audio = streams.iter().find(|s| s.stream_type == 0x0F);
        if video.is_none() {
            if let Some(other) = streams.iter().find(|s| matches!(s.stream_type, 0x01 | 0x02 | 0x10 | 0x24 | 0x42 | 0xEA)) {
                return Err(unsupported(format!("video stream type 0x{:02X} is not H.264", other.stream_type)));
            }
        }
        if audio.is_none() {
            if let Some(other) = streams.iter().find(|s| matches!(s.stream_type, 0x03 | 0x04 | 0x11 | 0x81 | 0x87)) {
                return Err(unsupported(format!("audio stream type 0x{:02X} is not AAC (ADTS)", other.stream_type)));
            }
        }
        if video.is_none() && audio.is_none() {
            return Err(unsupported("the stream has no H.264 video and no AAC audio"));
        }
        self.video_pid = video.map(|s| s.pid);
        self.audio_pid = audio.map(|s| s.pid);
        Ok(())
    }

    fn pes_done(&mut self, track: usize, data: &[u8]) -> io::Result<()> {
        if data.len() < 9 || data[..3] != [0, 0, 1] {
            return Ok(());
        }
        let flags = data[7] >> 6;
        let start = 9 + usize::from(data[8]);
        let declared = usize::from(u16::from_be_bytes([data[4], data[5]]));
        let end = if declared > 0 { (6 + declared).min(data.len()) } else { data.len() };
        if end < start {
            return Ok(());
        }
        let pts = (flags & 2 != 0 && data.len() >= 14).then(|| ts::read_timestamp(&data[9..14]));
        let dts = (flags == 3 && data.len() >= 19).then(|| ts::read_timestamp(&data[14..19]));
        let payload = &data[start..end];
        if track == VIDEO {
            self.video_pes(pts, dts, payload)
        } else {
            self.audio_pes(pts, payload)
        }
    }

    fn video_pes(&mut self, pts: Option<u64>, dts: Option<u64>, payload: &[u8]) -> io::Result<()> {
        let Some(pts) = pts else {
            // No time: the access unit goes on.
            if let Some(au) = self.au.as_mut() {
                if au.payload.len() > MAX_PES {
                    return Err(invalid("a video frame is larger than 64 MB"));
                }
                au.payload.extend_from_slice(payload);
            }
            return Ok(());
        };
        if let Some(au) = self.au.take() {
            self.video_au_done(au);
        }
        self.au = Some(VideoAu { dts: dts.unwrap_or(pts), pts, payload: payload.to_vec() });
        Ok(())
    }

    fn video_au_done(&mut self, au: VideoAu) {
        let nals = split_annexb(&au.payload);
        let mut key = false;
        for nal in &nals {
            match nal_type(nal) {
                5 => key = true,
                7 => self.last_sps = Some(nal.to_vec()),
                8 => self.last_pps = Some(nal.to_vec()),
                _ => {}
            }
        }
        if self.sps.is_none() {
            // The file starts at the first key frame with its parameter sets.
            if !key || self.last_sps.is_none() || self.last_pps.is_none() {
                return;
            }
            self.sps = self.last_sps.clone();
            self.pps = self.last_pps.clone();
        }
        let mut data = Vec::with_capacity(au.payload.len() + 16);
        for nal in nals {
            let t = nal_type(nal);
            // Access unit delimiters go; parameter sets that the sample entry has go too.
            if t == 9 || (t == 7 && self.sps.as_deref() == Some(nal)) || (t == 8 && self.pps.as_deref() == Some(nal)) {
                continue;
            }
            data.extend_from_slice(&(nal.len() as u32).to_be_bytes());
            data.extend_from_slice(nal);
        }
        if data.is_empty() {
            return;
        }
        let cto = au.pts.wrapping_sub(au.dts) & ((1 << 33) - 1);
        let cto = if cto > 10 * CLOCK { 0 } else { cto };
        let dts = self.video_clock.place(au.dts, self.video_step);
        if let Some(prev) = self.out.iter().rev().find(|f| f.track == VIDEO).map(|f| f.media_time) {
            if dts > prev && dts - prev < CLOCK {
                self.video_step = dts - prev;
            }
        }
        self.out.push_back(Frame { track: VIDEO, media_time: dts, cto, clock: dts, key, data });
    }

    fn audio_pes(&mut self, pts: Option<u64>, payload: &[u8]) -> io::Result<()> {
        let carried = self.carry.len();
        let mut data = std::mem::take(&mut self.carry);
        data.extend_from_slice(payload);
        let mut time = pts;
        let mut pos = 0;
        while pos < data.len() {
            let Some(header) = adts_header(&data[pos..]) else {
                // Lost the frame start: look for the next one.
                match data[pos + 1..].windows(2).position(|w| w[0] == 0xFF && w[1] & 0xF6 == 0xF0) {
                    Some(skip) => {
                        pos += 1 + skip;
                        continue;
                    }
                    None => break,
                }
            };
            if pos + header.frame_len > data.len() {
                self.carry = data[pos..].to_vec();
                break;
            }
            match self.adts {
                None => {
                    if header.channels == 0 {
                        return Err(unsupported("AAC with a program config element (no channel count)"));
                    }
                    if header.blocks != 1 {
                        return Err(unsupported("ADTS frames with more than one AAC block"));
                    }
                    self.adts = Some(header);
                }
                Some(first) if (first.object_type, first.freq_index, first.channels) != (header.object_type, header.freq_index, header.channels) => {
                    return Err(unsupported("the AAC format changes inside the stream"));
                }
                _ => {}
            }
            let rate = u64::from(SAMPLE_RATES[usize::from(header.freq_index)]);
            // The PES time belongs to the first frame that starts in this PES.
            if pos >= carried {
                if let Some(raw) = time.take() {
                    let ticks = self.audio_clock.place(raw, AAC_FRAME * CLOCK / rate);
                    let at = ticks * rate / CLOCK;
                    match self.audio_next {
                        Some(next) if next.abs_diff(at) < AAC_FRAME / 2 => {}
                        _ => self.audio_next = Some(at),
                    }
                }
            }
            if let Some(at) = self.audio_next {
                // Audio before the first video frame is kept; the edit list lines them up.
                let raw = data[pos + header.header_len..pos + header.frame_len].to_vec();
                self.out.push_back(Frame { track: AUDIO, media_time: at, cto: 0, clock: at * CLOCK / rate, key: true, data: raw });
                self.audio_next = Some(at + AAC_FRAME);
            }
            pos += header.frame_len;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Layout and MP4 boxes
// ---------------------------------------------------------------------------

/// Puts frames of each track together in chunks of about half a second.
/// The same frames in the same order always give the same chunks.
struct Chunker<T> {
    pending: [Vec<(u64, T)>; 2],
}

impl<T> Chunker<T> {
    fn new() -> Self {
        Self { pending: [Vec::new(), Vec::new()] }
    }

    fn span(list: &[(u64, T)]) -> u64 {
        match (list.first(), list.last()) {
            (Some((a, _)), Some((b, _))) => b.saturating_sub(*a),
            _ => 0,
        }
    }

    /// Adds a frame; returns the chunks to write now (video first).
    fn push(&mut self, track: usize, clock: u64, item: T) -> Vec<(usize, Vec<T>)> {
        self.pending[track].push((clock, item));
        if Self::span(&self.pending[VIDEO]) >= CHUNK_TICKS || Self::span(&self.pending[AUDIO]) >= CHUNK_TICKS {
            self.flush()
        } else {
            Vec::new()
        }
    }

    fn flush(&mut self) -> Vec<(usize, Vec<T>)> {
        let mut out = Vec::new();
        for track in [VIDEO, AUDIO] {
            let list = std::mem::take(&mut self.pending[track]);
            if !list.is_empty() {
                out.push((track, list.into_iter().map(|(_, t)| t).collect()));
            }
        }
        out
    }
}

#[derive(Debug, Clone, Copy)]
struct SampleRec {
    media_time: u64,
    cto: u64,
    size: u32,
    key: bool,
}

/// What the first pass found.
struct Plan {
    samples: [Vec<SampleRec>; 2],
    /// Chunks in file order: (track, frames, bytes).
    chunks: Vec<(usize, u32, u64)>,
    first_clock: [Option<u64>; 2],
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
    adts: Option<AdtsHeader>,
}

fn first_pass(input: &Path) -> io::Result<Plan> {
    let mut demux = Demuxer::open(input)?;
    let mut samples: [Vec<SampleRec>; 2] = [Vec::new(), Vec::new()];
    let mut first_clock = [None, None];
    let mut chunks = Vec::new();
    let mut chunker: Chunker<u32> = Chunker::new();
    let record = |list: Vec<(usize, Vec<u32>)>, chunks: &mut Vec<(usize, u32, u64)>| {
        for (track, sizes) in list {
            chunks.push((track, sizes.len() as u32, sizes.iter().map(|s| u64::from(*s)).sum()));
        }
    };
    while let Some(frame) = demux.next_frame()? {
        let size = u32::try_from(frame.data.len()).map_err(|_| invalid("a frame is larger than 4 GB"))?;
        let presented = if frame.track == VIDEO { frame.clock + frame.cto } else { frame.clock };
        let first = &mut first_clock[frame.track];
        *first = Some(first.map_or(presented, |f: u64| f.min(presented)));
        samples[frame.track].push(SampleRec { media_time: frame.media_time, cto: frame.cto, size, key: frame.key });
        let flushed = chunker.push(frame.track, frame.clock, size);
        record(flushed, &mut chunks);
    }
    record(chunker.flush(), &mut chunks);
    if samples[VIDEO].is_empty() && samples[AUDIO].is_empty() {
        return Err(invalid("no H.264 key frame or AAC frame found in the stream"));
    }
    Ok(Plan { samples, chunks, first_clock, sps: demux.sps, pps: demux.pps, adts: demux.adts })
}

/// Durations from the decode times; the last frame lasts as long as the one before.
fn durations(samples: &[SampleRec], fallback: u64) -> Vec<u32> {
    let mut out = Vec::with_capacity(samples.len());
    let mut last = fallback;
    for w in samples.windows(2) {
        let d = w[1].media_time.saturating_sub(w[0].media_time);
        if d > 0 {
            last = d;
        }
        out.push(last.min(u64::from(u32::MAX)) as u32);
    }
    if !samples.is_empty() {
        out.push(last.min(u64::from(u32::MAX)) as u32);
    }
    out
}

struct TrackOut {
    id: u32,
    timescale: u32,
    durations: Vec<u32>,
    /// Empty time before the track starts, in movie time (ms).
    delay_ms: u64,
    /// Media time where playback starts (the first frame's composition offset).
    media_start: u64,
    handler: &'static [u8; 4],
    sample_entry: Vec<u8>,
    width: u32,
    height: u32,
}

impl TrackOut {
    fn media_duration(&self) -> u64 {
        self.durations.iter().map(|d| u64::from(*d)).sum()
    }

    /// Empty time plus the media time, in movie time. The edit starts at the
    /// first frame's composition time and lasts as long as all the frames: a
    /// shorter edit would cut the last frames.
    fn movie_duration(&self) -> u64 {
        self.delay_ms + self.media_duration() * MOVIE_TIMESCALE / u64::from(self.timescale)
    }
}

fn stbl(track: &TrackOut, samples: &[SampleRec], chunks: &[(u32, u64)]) -> Vec<u8> {
    let mut body = full_box(b"stsd", 0, 0, &[&1u32.to_be_bytes()[..], &track.sample_entry].concat());
    let mut p = Vec::new();
    let stts = runs(track.durations.iter().copied());
    p.extend_from_slice(&(stts.len() as u32).to_be_bytes());
    for (n, d) in &stts {
        p.extend_from_slice(&n.to_be_bytes());
        p.extend_from_slice(&d.to_be_bytes());
    }
    body.extend(full_box(b"stts", 0, 0, &p));
    if samples.iter().any(|s| s.cto != 0) {
        let ctts = runs(samples.iter().map(|s| s.cto.min(u64::from(u32::MAX)) as u32));
        let mut p = (ctts.len() as u32).to_be_bytes().to_vec();
        for (n, c) in &ctts {
            p.extend_from_slice(&n.to_be_bytes());
            p.extend_from_slice(&c.to_be_bytes());
        }
        body.extend(full_box(b"ctts", 0, 0, &p));
    }
    if !samples.iter().all(|s| s.key) {
        let keys: Vec<u32> = samples.iter().enumerate().filter(|(_, s)| s.key).map(|(i, _)| i as u32 + 1).collect();
        let mut p = (keys.len() as u32).to_be_bytes().to_vec();
        for k in keys {
            p.extend_from_slice(&k.to_be_bytes());
        }
        body.extend(full_box(b"stss", 0, 0, &p));
    }
    let per_chunk = runs(chunks.iter().map(|(n, _)| *n));
    let mut p = (per_chunk.len() as u32).to_be_bytes().to_vec();
    let mut first = 1u32;
    for (n, count) in &per_chunk {
        p.extend_from_slice(&first.to_be_bytes());
        p.extend_from_slice(&count.to_be_bytes());
        p.extend_from_slice(&1u32.to_be_bytes());
        first += n;
    }
    body.extend(full_box(b"stsc", 0, 0, &p));
    let mut p = 0u32.to_be_bytes().to_vec();
    p.extend_from_slice(&(samples.len() as u32).to_be_bytes());
    for s in samples {
        p.extend_from_slice(&s.size.to_be_bytes());
    }
    body.extend(full_box(b"stsz", 0, 0, &p));
    let mut p = (chunks.len() as u32).to_be_bytes().to_vec();
    for (_, offset) in chunks {
        p.extend_from_slice(&offset.to_be_bytes());
    }
    body.extend(full_box(b"co64", 0, 0, &p));
    make_box(b"stbl", &body)
}

fn trak(track: &TrackOut, samples: &[SampleRec], chunks: &[(u32, u64)]) -> Vec<u8> {
    let movie = track.movie_duration();
    let mut tkhd = vec![0u8; 16];
    tkhd.extend_from_slice(&track.id.to_be_bytes());
    tkhd.extend_from_slice(&[0u8; 4]);
    tkhd.extend_from_slice(&movie.to_be_bytes());
    tkhd.extend_from_slice(&[0u8; 8]);
    tkhd.extend_from_slice(&[0, 0, 0, 0]); // layer, alternate group
    tkhd.extend_from_slice(&(if track.handler == b"soun" { 0x0100u16 } else { 0 }).to_be_bytes());
    tkhd.extend_from_slice(&[0, 0]);
    for v in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
        tkhd.extend_from_slice(&v.to_be_bytes());
    }
    tkhd.extend_from_slice(&(track.width << 16).to_be_bytes());
    tkhd.extend_from_slice(&(track.height << 16).to_be_bytes());
    let mut body = full_box(b"tkhd", 1, 7, &tkhd);

    let mut elst = Vec::new();
    let mut entries = 0u32;
    if track.delay_ms > 0 {
        entries += 1;
        elst.extend_from_slice(&track.delay_ms.to_be_bytes());
        elst.extend_from_slice(&(-1i64).to_be_bytes());
        elst.extend_from_slice(&[0, 1, 0, 0]);
    }
    entries += 1;
    elst.extend_from_slice(&(movie - track.delay_ms).to_be_bytes());
    elst.extend_from_slice(&(track.media_start as i64).to_be_bytes());
    elst.extend_from_slice(&[0, 1, 0, 0]);
    body.extend(make_box(b"edts", &full_box(b"elst", 1, 0, &[&entries.to_be_bytes()[..], &elst].concat())));

    let mut mdhd = vec![0u8; 16];
    mdhd.extend_from_slice(&track.timescale.to_be_bytes());
    mdhd.extend_from_slice(&track.media_duration().to_be_bytes());
    mdhd.extend_from_slice(&0x55C4u16.to_be_bytes()); // "und"
    mdhd.extend_from_slice(&[0, 0]);
    let mut hdlr = vec![0u8; 4];
    hdlr.extend_from_slice(track.handler);
    hdlr.extend_from_slice(&[0u8; 12]);
    hdlr.extend_from_slice(if track.handler == b"vide" { b"VideoHandler\0" } else { b"SoundHandler\0" });
    let media_header = if track.handler == b"vide" { full_box(b"vmhd", 0, 1, &[0u8; 8]) } else { full_box(b"smhd", 0, 0, &[0u8; 4]) };
    let dinf = make_box(b"dinf", &full_box(b"dref", 0, 0, &[&1u32.to_be_bytes()[..], &full_box(b"url ", 0, 1, &[])].concat()));
    let minf = make_box(b"minf", &[media_header, dinf, stbl(track, samples, chunks)].concat());
    let mdia = make_box(b"mdia", &[full_box(b"mdhd", 1, 0, &mdhd), full_box(b"hdlr", 0, 0, &hdlr), minf].concat());
    body.extend(mdia);
    make_box(b"trak", &body)
}

fn mvhd(duration: u64, next_track: u32) -> Vec<u8> {
    let mut p = vec![0u8; 16];
    p.extend_from_slice(&(MOVIE_TIMESCALE as u32).to_be_bytes());
    p.extend_from_slice(&duration.to_be_bytes());
    p.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    p.extend_from_slice(&0x0100u16.to_be_bytes());
    p.extend_from_slice(&[0u8; 10]);
    for v in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
        p.extend_from_slice(&v.to_be_bytes());
    }
    p.extend_from_slice(&[0u8; 24]);
    p.extend_from_slice(&next_track.to_be_bytes());
    full_box(b"mvhd", 1, 0, &p)
}

fn avc1_entry(width: u32, height: u32, avcc: Vec<u8>) -> Vec<u8> {
    let mut p = vec![0u8; 6];
    p.extend_from_slice(&1u16.to_be_bytes());
    p.extend_from_slice(&[0u8; 16]);
    p.extend_from_slice(&(width as u16).to_be_bytes());
    p.extend_from_slice(&(height as u16).to_be_bytes());
    p.extend_from_slice(&0x0048_0000u32.to_be_bytes());
    p.extend_from_slice(&0x0048_0000u32.to_be_bytes());
    p.extend_from_slice(&[0u8; 4]);
    p.extend_from_slice(&1u16.to_be_bytes());
    p.extend_from_slice(&[0u8; 32]);
    p.extend_from_slice(&0x0018u16.to_be_bytes());
    p.extend_from_slice(&(-1i16).to_be_bytes());
    p.extend(avcc);
    make_box(b"avc1", &p)
}

fn mp4a_entry(header: &AdtsHeader, esds: Vec<u8>) -> Vec<u8> {
    let rate = SAMPLE_RATES[usize::from(header.freq_index)];
    let mut p = vec![0u8; 6];
    p.extend_from_slice(&1u16.to_be_bytes());
    p.extend_from_slice(&[0u8; 8]);
    p.extend_from_slice(&u16::from(header.channels).to_be_bytes());
    p.extend_from_slice(&16u16.to_be_bytes());
    p.extend_from_slice(&[0u8; 4]);
    p.extend_from_slice(&(rate.min(0xFFFF) << 16).to_be_bytes());
    p.extend(esds);
    make_box(b"mp4a", &p)
}

/// Smooth Streaming carries H.264 parameter sets or AAC-LC information
/// in the manifest instead of providing a separate MP4 initialization URL.
/// Build a single, empty track for the existing fragmented MP4 remuxer.
pub(crate) fn smooth_header(timescale: u32, private: &[u8], audio: Option<(u32, u8, u32)>) -> Option<Vec<u8>> {
    if timescale == 0 || private.len() > 8192 { return None; }
    let mut track = TrackOut {
        id: 1, timescale, durations: Vec::new(), delay_ms: 0, media_start: 0,
        handler: b"vide", sample_entry: Vec::new(), width: 0, height: 0,
    };
    if let Some((rate, channels, bitrate)) = audio {
        let freq_index = SAMPLE_RATES.iter().position(|&r| r == rate)? as u8;
        if !(1..=7).contains(&channels) { return None; }
        if !private.is_empty() {
            let prefix = u16::from_be_bytes(private.get(..2)?.try_into().ok()?);
            if prefix >> 11 != 2 || (prefix >> 7) & 15 != u16::from(freq_index) ||
                (prefix >> 3) & 15 != u16::from(channels) { return None; }
        }
        let header = AdtsHeader { object_type: 2, freq_index, channels, header_len: 0, frame_len: 0, blocks: 1 };
        track.handler = b"soun";
        track.sample_entry = mp4a_entry(&header, esds(&header, 1, 0, bitrate));
    } else {
        let nals = split_annexb(private);
        let sps = nals.iter().find(|n| nal_type(n) == 7)?;
        let pps = nals.iter().find(|n| nal_type(n) == 8)?;
        let info = parse_sps(sps)?;
        track.width = info.width;
        track.height = info.height;
        track.sample_entry = avc1_entry(info.width, info.height, avcc(sps, pps, &info));
    }
    let mut trex = [0u8; 20];
    trex[3] = 1;
    trex[7] = 1;
    let mvex = make_box(b"mvex", &full_box(b"trex", 0, 0, &trex));
    let moov = make_box(b"moov", &[mvhd(0, 2), trak(&track, &[], &[]), mvex].concat());
    Some([make_box(b"ftyp", b"isom\0\0\x02\0isomiso2mp41"), moov].concat())
}

/// The stream's first time on the MPEG-TS clock, in seconds: the earliest
/// time of the first frames of its audio and video (any codec). Players and
/// the MP4 file show this time as 0; subtitles count from it.
pub fn start_seconds(input: &Path) -> Option<f64> {
    let mut reader = BufReader::new(File::open(input).ok()?);
    let (mut pmt_pid, mut pids) = (None, Vec::<u16>::new());
    let (mut first, mut seen) = (None::<u64>, 0);
    for _ in 0..200_000 {
        let p = ts::read_packet(&mut reader).ok()??;
        let pid = ts::pid_of(&p);
        if pid == 0 {
            if let Some(s) = ts::section(&p) {
                pmt_pid = ts::parse_pat(s).or(pmt_pid);
            }
            continue;
        }
        if Some(pid) == pmt_pid {
            if let Some((_, streams)) = ts::section(&p).and_then(ts::parse_pmt) {
                // Not the metadata (ID3, SCTE-35) streams.
                pids = streams.iter().filter(|s| !matches!(s.stream_type, 0x05 | 0x15 | 0x86)).map(|s| s.pid).collect();
            }
            continue;
        }
        if p[1] & 0x40 == 0 || !pids.contains(&pid) {
            continue;
        }
        let d = ts::payload(&p);
        if d.len() >= 14 && d[..3] == [0, 0, 1] && d[7] & 0x80 != 0 {
            let pts = ts::read_timestamp(&d[9..14]);
            first = Some(first.map_or(pts, |f| f.min(pts)));
            seen += 1;
            if seen >= 64 {
                break;
            }
        }
    }
    first.map(|t| t as f64 / CLOCK as f64)
}

/// True when the TS has only audio (the MP4 is then an .m4a file).
pub fn is_audio_only(input: &Path) -> io::Result<bool> {
    let mut demux = Demuxer::open(input)?;
    for _ in 0..200_000 {
        let Some(p) = ts::read_packet(&mut demux.reader)? else { break };
        demux.packet(&p)?;
        if demux.video_pid.is_some() || demux.audio_pid.is_some() {
            return Ok(demux.video_pid.is_none());
        }
    }
    Err(invalid("no PAT/PMT in the TS stream"))
}

/// Writes the H.264 and AAC frames of the TS file `input` as a regular MP4 file.
pub fn convert(input: &Path, output: &Path) -> io::Result<()> {
    let plan = first_pass(input)?;
    let global = plan.first_clock.iter().flatten().min().copied().unwrap_or(0);
    let mut tracks: Vec<(usize, TrackOut)> = Vec::new();
    let mut next_id = 1;

    if !plan.samples[VIDEO].is_empty() {
        let (sps, pps) = (plan.sps.as_deref().unwrap_or_default(), plan.pps.as_deref().unwrap_or_default());
        let info = parse_sps(sps).ok_or_else(|| unsupported("the H.264 parameter set cannot be read"))?;
        let samples = &plan.samples[VIDEO];
        let first = plan.first_clock[VIDEO].unwrap_or(global);
        tracks.push((
            VIDEO,
            TrackOut {
                id: next_id,
                timescale: CLOCK as u32,
                durations: durations(samples, 3000),
                delay_ms: (first - global) * MOVIE_TIMESCALE / CLOCK,
                media_start: samples[0].cto,
                handler: b"vide",
                sample_entry: avc1_entry(info.width, info.height, avcc(sps, pps, &info)),
                width: info.width,
                height: info.height,
            },
        ));
        next_id += 1;
    }
    if let (false, Some(header)) = (plan.samples[AUDIO].is_empty(), plan.adts) {
        let samples = &plan.samples[AUDIO];
        let rate = u64::from(SAMPLE_RATES[usize::from(header.freq_index)]);
        let first = plan.first_clock[AUDIO].unwrap_or(global);
        let bytes: u64 = samples.iter().map(|s| u64::from(s.size)).sum();
        let seconds = (samples.len() as u64 * AAC_FRAME).max(1) as f64 / rate as f64;
        let bitrate = (bytes as f64 * 8.0 / seconds) as u32;
        let max_frame = samples.iter().map(|s| s.size).max().unwrap_or(0);
        tracks.push((
            AUDIO,
            TrackOut {
                id: next_id,
                timescale: rate as u32,
                durations: durations(samples, AAC_FRAME),
                delay_ms: (first - global) * MOVIE_TIMESCALE / CLOCK,
                media_start: 0,
                handler: b"soun",
                sample_entry: mp4a_entry(&header, esds(&header, next_id as u16, max_frame, bitrate)),
                width: 0,
                height: 0,
            },
        ));
        next_id += 1;
    }

    // Chunk offsets inside mdat, per track, in file order.
    let mut relative: [Vec<(u32, u64)>; 2] = [Vec::new(), Vec::new()];
    let mut pos = 0u64;
    for &(track, count, bytes) in &plan.chunks {
        relative[track].push((count, pos));
        pos += bytes;
    }
    let mdat_len = pos;
    let ftyp = {
        let mut p = b"isom".to_vec();
        p.extend_from_slice(&0x200u32.to_be_bytes());
        for brand in [b"isom", b"iso2", b"avc1", b"mp41"] {
            p.extend_from_slice(brand);
        }
        make_box(b"ftyp", &p)
    };
    let build_moov = |base: u64| -> Vec<u8> {
        let duration = tracks.iter().map(|(_, t)| t.movie_duration()).max().unwrap_or(0);
        let mut body = mvhd(duration, next_id);
        for (kind, t) in &tracks {
            let chunks: Vec<(u32, u64)> = relative[*kind].iter().map(|(n, o)| (*n, o + base)).collect();
            body.extend(trak(t, &plan.samples[*kind], &chunks));
        }
        make_box(b"moov", &body)
    };
    let mdat_header = 16u64;
    let moov_len = build_moov(0).len() as u64;
    let moov = build_moov(ftyp.len() as u64 + moov_len + mdat_header);

    let mut out = BufWriter::with_capacity(1 << 20, File::create(output)?);
    out.write_all(&ftyp)?;
    out.write_all(&moov)?;
    out.write_all(&1u32.to_be_bytes())?;
    out.write_all(b"mdat")?;
    out.write_all(&(mdat_len + mdat_header).to_be_bytes())?;

    // Second pass: the same frames in the same chunks.
    let mut demux = Demuxer::open(input)?;
    let mut chunker: Chunker<Vec<u8>> = Chunker::new();
    let mut planned = plan.chunks.iter();
    let mut write = |list: Vec<(usize, Vec<Vec<u8>>)>, out: &mut BufWriter<File>| -> io::Result<()> {
        for (track, frames) in list {
            let bytes: u64 = frames.iter().map(|f| f.len() as u64).sum();
            if planned.next() != Some(&(track, frames.len() as u32, bytes)) {
                return Err(invalid("the second pass found other frames than the first"));
            }
            for frame in frames {
                out.write_all(&frame)?;
            }
        }
        Ok(())
    };
    while let Some(frame) = demux.next_frame()? {
        let flushed = chunker.push(frame.track, frame.clock, frame.data);
        write(flushed, &mut out)?;
    }
    write(chunker.flush(), &mut out)?;
    out.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes bits and Exp-Golomb codes (to make test parameter sets).
    #[derive(Default)]
    struct BitWriter {
        bytes: Vec<u8>,
        bits: usize,
    }

    impl BitWriter {
        fn bit(&mut self, b: u32) {
            if self.bits.is_multiple_of(8) {
                self.bytes.push(0);
            }
            if b != 0 {
                *self.bytes.last_mut().unwrap() |= 0x80 >> (self.bits % 8);
            }
            self.bits += 1;
        }
        fn bits(&mut self, v: u32, n: u32) {
            for i in (0..n).rev() {
                self.bit((v >> i) & 1);
            }
        }
        fn ue(&mut self, v: u32) {
            let code = v + 1;
            let len = 32 - code.leading_zeros();
            self.bits(0, len - 1);
            self.bits(code, len);
        }
        fn finish(mut self) -> Vec<u8> {
            self.bit(1); // rbsp_stop_one_bit
            self.bytes
        }
    }

    /// A baseline (66) or high (100) profile SPS for a size in macroblocks, with cropping.
    fn sps(profile: u32, width_mbs: u32, height_mbs: u32, crop_bottom: u32) -> Vec<u8> {
        let mut w = BitWriter::default();
        w.bits(profile, 8);
        w.bits(0, 8);
        w.bits(31, 8);
        w.ue(0);
        if profile == 100 {
            w.ue(1); // 4:2:0
            w.ue(0);
            w.ue(0);
            w.bit(0);
            w.bit(0);
        }
        w.ue(0); // log2_max_frame_num_minus4
        w.ue(0); // poc type 0
        w.ue(0);
        w.ue(1); // max_num_ref_frames
        w.bit(0);
        w.ue(width_mbs - 1);
        w.ue(height_mbs - 1);
        w.bit(1); // frame_mbs_only
        w.bit(1); // direct_8x8_inference
        if crop_bottom > 0 {
            w.bit(1);
            w.ue(0);
            w.ue(0);
            w.ue(0);
            w.ue(crop_bottom);
        } else {
            w.bit(0);
        }
        w.bit(0); // vui
        let mut nal = vec![0x67];
        nal.extend(w.finish());
        nal
    }

    #[test]
    fn annexb_splits_on_three_and_four_byte_start_codes() {
        let data = [0, 0, 0, 1, 0x09, 0xF0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 0, 1, 0x65, 9, 0];
        let nals = split_annexb(&data);
        assert_eq!(nals, vec![&[0x09, 0xF0][..], &[0x67, 1, 2][..], &[0x65, 9][..]]);
        assert_eq!(unescape(&[0x67, 0, 0, 3, 1, 0, 0, 3]), vec![0x67, 0, 0, 1, 0, 0]);
    }

    #[test]
    fn the_sps_gives_the_picture_size() {
        let info = parse_sps(&sps(66, 4, 3, 0)).unwrap();
        assert_eq!((info.profile, info.width, info.height), (66, 64, 48));
        // 1920x1080: 120x68 macroblocks with 8 lines cropped (4 crop units of 2 lines).
        let hd = parse_sps(&sps(100, 120, 68, 4)).unwrap();
        assert_eq!((hd.profile, hd.chroma_format, hd.width, hd.height), (100, 1, 1920, 1080));
        assert!(parse_sps(&[0x67, 66]).is_none(), "a cut SPS");
        let avcc = avcc(&sps(100, 120, 68, 4), &[0x68, 0xEE, 0x3C, 0x80], &hd);
        assert_eq!(&avcc[4..8], b"avcC");
        assert_eq!(avcc[9], 100);
        assert_eq!(&avcc[avcc.len() - 4..], &[0xFD, 0xF8, 0xF8, 0], "high profile extension");
    }

    fn adts(payload_len: usize, freq_index: u8, channels: u8) -> Vec<u8> {
        let len = payload_len + 7;
        let mut h = vec![0xFF, 0xF1, (1 << 6) | (freq_index << 2) | (channels >> 2), ((channels & 3) << 6) | ((len >> 11) as u8 & 3), (len >> 3) as u8, ((len & 7) as u8) << 5 | 0x1F, 0xFC];
        h.extend((0..payload_len).map(|i| (i * 7 + payload_len) as u8));
        h
    }

    #[test]
    fn adts_headers_give_the_aac_format() {
        let frame = adts(100, 4, 2);
        let h = adts_header(&frame).unwrap();
        assert_eq!((h.object_type, h.freq_index, h.channels, h.header_len, h.frame_len, h.blocks), (2, 4, 2, 7, 107, 1));
        assert!(adts_header(&[0xFF, 0xF1, 0x50]).is_none());
        let esds = esds(&h, 2, 107, 128_000);
        // AudioSpecificConfig of AAC LC, 44.1 kHz, stereo: 0x12 0x10.
        assert!(esds.windows(4).any(|w| w == [0x05, 0x02, 0x12, 0x10]));
    }

    // --- A small TS file writer for the tests -------------------------------

    fn timestamp(prefix: u8, t: u64) -> [u8; 5] {
        [(prefix << 4) | (((t >> 30) & 7) as u8) << 1 | 1, (t >> 22) as u8, (((t >> 15) & 0x7F) as u8) << 1 | 1, (t >> 7) as u8, ((t & 0x7F) as u8) << 1 | 1]
    }

    fn pes(stream_id: u8, pts: Option<u64>, dts: Option<u64>, payload: &[u8]) -> Vec<u8> {
        let mut header = Vec::new();
        let flags = match (pts, dts) {
            (Some(_), Some(_)) => 0xC0,
            (Some(_), None) => 0x80,
            _ => 0,
        };
        if let Some(p) = pts {
            header.extend(timestamp(if dts.is_some() { 3 } else { 2 }, p));
        }
        if let Some(d) = dts {
            header.extend(timestamp(1, d));
        }
        let mut out = vec![0, 0, 1, stream_id, 0, 0, 0x80, flags, header.len() as u8];
        out.extend(header);
        out.extend_from_slice(payload);
        if stream_id != 0xE0 {
            let len = (out.len() - 6) as u16;
            out[4..6].copy_from_slice(&len.to_be_bytes());
        }
        out
    }

    /// Cuts a PES into TS packets (stuffing in the adaptation field of the last one).
    fn packets(pid: u16, data: &[u8], cc: &mut u8) -> Vec<u8> {
        let mut out = Vec::new();
        let mut rest = data;
        let mut first = true;
        while !rest.is_empty() {
            let room = 184;
            let take = rest.len().min(room);
            let mut p = vec![0x47, ((pid >> 8) as u8 & 0x1F) | if first { 0x40 } else { 0 }, pid as u8];
            if take < room {
                let stuffing = room - take;
                p.push(0x30 | (*cc & 0xF));
                p.push((stuffing - 1) as u8);
                if stuffing > 1 {
                    p.push(0);
                    p.extend(std::iter::repeat_n(0xFF, stuffing - 2));
                }
            } else {
                p.push(0x10 | (*cc & 0xF));
            }
            p.extend_from_slice(&rest[..take]);
            assert_eq!(p.len(), 188);
            out.extend(p);
            rest = &rest[take..];
            first = false;
            *cc = cc.wrapping_add(1);
        }
        out
    }

    fn psi(pid: u16, table: &[u8]) -> Vec<u8> {
        let mut section = table.to_vec();
        let crc = {
            let mut crc = 0xFFFF_FFFFu32;
            for &b in &section {
                crc ^= u32::from(b) << 24;
                for _ in 0..8 {
                    crc = if crc & 0x8000_0000 != 0 { (crc << 1) ^ 0x04C1_1DB7 } else { crc << 1 };
                }
            }
            crc
        };
        section.extend(crc.to_be_bytes());
        let mut p = vec![0x47, 0x40 | (pid >> 8) as u8, pid as u8, 0x10, 0];
        p.extend(section);
        p.resize(188, 0xFF);
        p
    }

    fn tables(streams: &[(u8, u16)]) -> Vec<u8> {
        let pat = [0x00, 0xB0, 13, 0, 1, 0xC1, 0, 0, 0, 1, 0xF0, 0x00];
        let mut pmt = vec![0x02, 0xB0, 0, 0, 1, 0xC1, 0, 0, 0xE1, 0x00, 0xF0, 0];
        for (kind, pid) in streams {
            pmt.extend([*kind, 0xE0 | (pid >> 8) as u8, *pid as u8, 0xF0, 0]);
        }
        let len = (pmt.len() - 3 + 4) as u16;
        pmt[1] = 0xB0 | (len >> 8) as u8;
        pmt[2] = len as u8;
        [psi(0, &pat), psi(0x1000, &pmt)].concat()
    }

    struct TestStream {
        ts: Vec<u8>,
        /// Video frames as the MP4 must hold them (length-prefixed, no AUD, SPS or PPS).
        video: Vec<Vec<u8>>,
        audio: Vec<Vec<u8>>,
    }

    /// 6 video frames (IDR, P, B, B, IDR, P) with B-frame times, and AAC frames in
    /// PES packets of 3, one frame cut across two PES packets.
    fn test_stream(jump_at: Option<usize>) -> TestStream {
        let sps = sps(66, 4, 3, 0);
        let pps = vec![0x68, 0xCE, 0x38, 0x80];
        let mut ts = tables(&[(0x1B, 0x100), (0x0F, 0x101)]);
        let (mut vcc, mut acc) = (0u8, 0u8);
        let mut video = Vec::new();
        // (nal type, dts index, pts index)
        let frames = [(5u8, 0u64, 1u64), (1, 1, 4), (1, 2, 2), (1, 3, 3), (5, 4, 5), (1, 5, 6)];
        let mut audio = Vec::new();
        let audio_frames: Vec<Vec<u8>> = (0..9).map(|i| adts(50 + i * 3, 3, 2)).collect();
        let base = 900_000u64;
        for (i, (kind, d, p)) in frames.iter().enumerate() {
            let back = jump_at.is_some_and(|j| i >= j);
            let at = |k: u64| if back { 4000 + k * 3000 } else { base + k * 3000 };
            let slice = vec![*kind | 0x60, 0x88, i as u8, 0, 0, 3, 1, 0xAB];
            let mut payload = vec![0, 0, 0, 1, 0x09, 0xF0];
            if *kind == 5 {
                payload.extend([0, 0, 0, 1]);
                payload.extend(&sps);
                payload.extend([0, 0, 1]);
                payload.extend(&pps);
            }
            payload.extend([0, 0, 1]);
            payload.extend(&slice);
            let mut expected = (slice.len() as u32).to_be_bytes().to_vec();
            expected.extend(&slice);
            video.push(expected);
            ts.extend(packets(0x100, &pes(0xE0, Some(at(*p)), Some(at(*d)), &payload), &mut vcc));
            // Audio: 3 frames for every 2 video frames; the 2nd PES cuts a frame in two.
            if i % 2 == 1 {
                let group = i / 2;
                let frames3: Vec<u8> = audio_frames[group * 3..group * 3 + 3].concat();
                let audio_time = if back { 4000 + (group as u64 * 3) * 2089 } else { base + (group as u64 * 3) * 2089 };
                if group == 1 {
                    let cut = 30;
                    ts.extend(packets(0x101, &pes(0xC0, Some(audio_time), None, &frames3[..frames3.len() - cut]), &mut acc));
                    ts.extend(packets(0x101, &pes(0xC0, None, None, &frames3[frames3.len() - cut..]), &mut acc));
                } else {
                    ts.extend(packets(0x101, &pes(0xC0, Some(audio_time), None, &frames3), &mut acc));
                }
                for f in &audio_frames[group * 3..group * 3 + 3] {
                    audio.push(f[7..].to_vec());
                }
            }
        }
        TestStream { ts, video, audio }
    }

    /// Box payload ranges of `path` in an MP4 (first match on each level).
    fn find_box<'a>(data: &'a [u8], path: &[&[u8; 4]]) -> Option<&'a [u8]> {
        let (first, rest) = path.split_first()?;
        let mut pos = 0;
        while pos + 8 <= data.len() {
            let size = u32::from_be_bytes(data[pos..pos + 4].try_into().ok()?) as usize;
            let kind = &data[pos + 4..pos + 8];
            let (start, end) = if size == 1 {
                let large = u64::from_be_bytes(data[pos + 8..pos + 16].try_into().ok()?) as usize;
                (pos + 16, pos + large)
            } else {
                (pos + 8, pos + size)
            };
            if size < 8 && size != 1 || end > data.len() {
                return None;
            }
            if kind == *first {
                return if rest.is_empty() { Some(&data[start..end]) } else { find_box(&data[start..end], rest) };
            }
            pos = end;
        }
        None
    }

    fn table(data: &[u8], entry: usize) -> Vec<Vec<u32>> {
        let count = u32::from_be_bytes(data[4..8].try_into().unwrap()) as usize;
        (0..count)
            .map(|i| (0..entry).map(|k| u32::from_be_bytes(data[8 + i * entry * 4 + k * 4..12 + i * entry * 4 + k * 4].try_into().unwrap())).collect())
            .collect()
    }

    /// The samples of track `n` (0-based) read back from the MP4.
    fn read_samples(mp4: &[u8], n: usize) -> Vec<Vec<u8>> {
        let moov = find_box(mp4, &[b"moov"]).unwrap();
        let mut traks = Vec::new();
        let mut pos = 0;
        while pos + 8 <= moov.len() {
            let size = u32::from_be_bytes(moov[pos..pos + 4].try_into().unwrap()) as usize;
            if &moov[pos + 4..pos + 8] == b"trak" {
                traks.push(&moov[pos + 8..pos + size]);
            }
            pos += size;
        }
        let stbl = find_box(traks[n], &[b"mdia", b"minf", b"stbl"]).unwrap();
        let sizes: Vec<u32> = {
            let stsz = find_box(stbl, &[b"stsz"]).unwrap();
            let count = u32::from_be_bytes(stsz[8..12].try_into().unwrap()) as usize;
            (0..count).map(|i| u32::from_be_bytes(stsz[12 + i * 4..16 + i * 4].try_into().unwrap())).collect()
        };
        let stsc = table(find_box(stbl, &[b"stsc"]).unwrap(), 3);
        let co64 = find_box(stbl, &[b"co64"]).unwrap();
        let chunks = u32::from_be_bytes(co64[4..8].try_into().unwrap()) as usize;
        let offsets: Vec<u64> = (0..chunks).map(|i| u64::from_be_bytes(co64[8 + i * 8..16 + i * 8].try_into().unwrap())).collect();
        let mut out = Vec::new();
        let mut sample = 0;
        for (c, offset) in offsets.iter().enumerate() {
            let per = stsc.iter().rev().find(|e| e[0] as usize <= c + 1).unwrap()[1] as usize;
            let mut at = *offset as usize;
            for _ in 0..per {
                let size = sizes[sample] as usize;
                out.push(mp4[at..at + size].to_vec());
                at += size;
                sample += 1;
            }
        }
        out
    }

    fn convert_bytes(ts_bytes: &[u8]) -> io::Result<Vec<u8>> {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("in.ts");
        let output = dir.path().join("out.mp4");
        std::fs::write(&input, ts_bytes).unwrap();
        convert(&input, &output)?;
        Ok(std::fs::read(&output).unwrap())
    }

    #[test]
    fn a_ts_stream_becomes_an_mp4_with_the_same_frames() {
        let stream = test_stream(None);
        let mp4 = convert_bytes(&stream.ts).unwrap();
        assert_eq!(&mp4[4..8], b"ftyp");
        assert_eq!(read_samples(&mp4, 0), stream.video, "video frames: AUD, SPS and PPS out, lengths in");
        assert_eq!(read_samples(&mp4, 1), stream.audio, "audio frames without ADTS headers, also the cut one");

        let moov = find_box(&mp4, &[b"moov"]).unwrap();
        let video = find_box(moov, &[b"trak", b"mdia", b"minf", b"stbl"]).unwrap();
        let avc1 = find_box(video, &[b"stsd"]).unwrap();
        assert!(avc1.windows(4).any(|w| w == b"avcC"));
        assert_eq!(table(find_box(video, &[b"stss"]).unwrap(), 1), vec![vec![1], vec![5]], "the IDR frames are the key frames");
        assert_eq!(table(find_box(video, &[b"stts"]).unwrap(), 2), vec![vec![6, 3000]]);
        let ctts: Vec<u32> = table(find_box(video, &[b"ctts"]).unwrap(), 2).iter().flat_map(|e| std::iter::repeat_n(e[1], e[0] as usize)).collect();
        assert_eq!(ctts, vec![3000, 9000, 0, 0, 3000, 3000], "PTS - DTS of each frame");
        let tkhd = find_box(moov, &[b"trak", b"tkhd"]).unwrap();
        // Payload: version and flags (4), times (16), id (4), 4, duration (8), 8, 8, matrix (36), then width and height.
        assert_eq!((u32::from_be_bytes(tkhd[88..92].try_into().unwrap()) >> 16, u32::from_be_bytes(tkhd[92..96].try_into().unwrap()) >> 16), (64, 48));
    }

    #[test]
    fn a_time_jump_continues_after_the_frame_before() {
        let stream = test_stream(Some(4));
        let mp4 = convert_bytes(&stream.ts).unwrap();
        assert_eq!(read_samples(&mp4, 0), stream.video);
        let moov = find_box(&mp4, &[b"moov"]).unwrap();
        let stts = table(find_box(moov, &[b"trak", b"mdia", b"minf", b"stbl", b"stts"]).unwrap(), 2);
        assert_eq!(stts, vec![vec![6, 3000]], "the second part goes on without a gap or a step back");
    }

    #[test]
    fn other_codecs_are_refused() {
        let hevc = tables(&[(0x24, 0x100), (0x0F, 0x101)]);
        assert_eq!(convert_bytes(&hevc).unwrap_err().kind(), io::ErrorKind::Unsupported);
        let ac3 = tables(&[(0x1B, 0x100), (0x81, 0x101)]);
        assert_eq!(convert_bytes(&ac3).unwrap_err().kind(), io::ErrorKind::Unsupported);
        assert!(convert_bytes(&tables(&[(0x1B, 0x100)])).is_err(), "no frames at all");
    }
}
