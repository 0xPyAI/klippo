//! Translate a clear Smooth Streaming manifest into our timed representation
//! model. No external XML resolution or player-supplied executable is used.
use super::{document_element, Arc, Bases, BoxError, Mpd, Representation, Template, Url};
use crate::core::{ts2mp4, video::discover::related};
use roxmltree::{Document, Node, ParsingOptions};

const BAD: &str = "Invalid Smooth Streaming manifest.";
const UNSUPPORTED: &str = "Smooth Streaming requires H.264 video and compatible AAC-LC audio.";
const SCALE: u32 = 10_000_000;

pub(super) fn looks_like(text: &str) -> bool {
    document_element(text) == Some("SmoothStreamingMedia")
}

fn number<T: std::str::FromStr>(tag: &Node<'_, '_>, key: &str) -> Result<Option<T>, BoxError> {
    tag.attribute(key).map(str::parse).transpose().map_err(|_| BAD.into())
}

fn codec_data(tag: &Node<'_, '_>) -> Option<Vec<u8>> {
    let hex = tag.attribute("CodecPrivateData").unwrap_or_default();
    if hex.len() > 16384 || !hex.len().is_multiple_of(2) || !hex.is_ascii() {
        return None;
    }
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok())
        .collect()
}

fn pattern(tag: &Node<'_, '_>, base: &Url) -> Result<String, BoxError> {
    let raw = tag.attribute("Url").ok_or(BAD)?;
    if raw.contains('$') || raw.len() > 4096 {
        return Err(BAD.into());
    }
    let mut result = raw.to_string();
    for key in ["{bitrate}", "{Bitrate}", "{BitRate}"] {
        result = result.replace(key, "$Bandwidth$");
    }
    for key in ["{start time}", "{start_time}", "{startTime}", "{starttime}", "{StartTime}"] {
        result = result.replace(key, "$Time$");
    }
    if result.contains(['{', '}']) || !result.contains("$Time$") || related(base, &result).is_none() {
        return Err(BAD.into());
    }
    Ok(result)
}

fn add_stream(
    mpd: &mut Mpd,
    base: &Url,
    scale: u32,
    stream: &Node<'_, '_>,
    qualities: &[Node<'_, '_>],
    chunks: &[Node<'_, '_>],
) -> Result<(), BoxError> {
    let audio = stream.attribute("Type") == Some("audio");
    let timescale = number(stream, "TimeScale")?.unwrap_or(scale);
    let target = pattern(stream, base)?;
    if timescale == 0 || chunks.is_empty() || qualities.is_empty() {
        return Err(BAD.into());
    }
    let mut timeline = Vec::with_capacity(chunks.len());
    let mut next = 0u64;
    let mut count = 0u64;
    for (i, chunk) in chunks.iter().enumerate() {
        let start = number(chunk, "t")?.unwrap_or(next);
        let repeat = number::<u64>(chunk, "r")?.unwrap_or(1);
        if repeat == 0 || repeat > 200_000 || count + repeat > 200_000 || i != 0 && start != next {
            return Err(BAD.into());
        }
        let d = match number::<u64>(chunk, "d")? {
            Some(n) => n,
            None => {
                let end = match chunks.get(i + 1) {
                    Some(tag) => number::<u64>(tag, "t")?.ok_or(BAD)?,
                    None => (mpd.duration * f64::from(timescale)).round() as u64,
                };
                end.checked_sub(start).ok_or(BAD)? / repeat
            }
        };
        if d == 0 {
            return Err(BAD.into());
        }
        next = start.checked_add(d.checked_mul(repeat).ok_or(BAD)?).ok_or(BAD)?;
        count += repeat;
        timeline.push((Some(start), d, repeat as i64 - 1));
    }
    if number::<u64>(stream, "Chunks")?.is_some_and(|n| n != 0 && n != count) {
        return Err(BAD.into());
    }
    let template = Template {
        media: Some(target),
        timescale: timescale.into(),
        start_number: 1,
        timeline: Arc::new(timeline),
        ..Default::default()
    };
    for tag in qualities {
        let fourcc = tag
            .attribute("FourCC")
            .or(stream.attribute("FourCC"))
            .unwrap_or("")
            .to_ascii_uppercase();
        let Some(rate) = number::<u32>(tag, "Bitrate")?.filter(|n| *n > 0) else {
            continue;
        };
        let Some(private) = codec_data(tag) else { continue };
        let sound = if audio {
            if !matches!(fourcc.as_str(), "AAC" | "AACL" | "AACP" | "MP4A" | "") {
                continue;
            }
            Some((
                number(tag, "SamplingRate")?.unwrap_or(0),
                number(tag, "Channels")?.unwrap_or(0),
                rate,
            ))
        } else {
            if !matches!(fourcc.as_str(), "H264" | "AVC1" | "DAVC" | "X264") {
                continue;
            }
            None
        };
        let Some(header) = ts2mp4::smooth_header(timescale, &private, sound) else {
            continue;
        };
        let dimension = |key| -> Result<u32, BoxError> {
            number::<u32>(tag, key)?
                .or(number(stream, key)?)
                .filter(|v| *v > 0 && *v <= 16384)
                .ok_or(BAD.into())
        };
        let language = stream.attribute("Language").unwrap_or_default().to_owned();
        if mpd.representations.len() >= 128 {
            return Err(BAD.into());
        }
        mpd.representations.push(Representation {
            id: format!("{}-{rate}-{language}", if audio { "audio" } else { "video" }),
            bandwidth: rate.into(),
            lang: language,
            width: if audio { 0 } else { dimension("MaxWidth")? },
            height: if audio { 0 } else { dimension("MaxHeight")? },
            mime: if audio { "audio/mp4" } else { "video/mp4" }.into(),
            codecs: if audio { "mp4a.40.2" } else { "avc1" }.into(),
            template: Some(template.clone()),
            base: Bases::root(base),
            smooth_header: Some(Arc::new(header)),
            ..Default::default()
        });
    }
    Ok(())
}

pub(super) fn inspect(xml: &str, base: &Url) -> Result<Mpd, BoxError> {
    if xml.len() > 8 * 1024 * 1024 {
        return Err(BAD.into());
    }
    let options = ParsingOptions {
        allow_dtd: false,
        nodes_limit: 500_000,
    };
    let doc = Document::parse_with_options(xml, options).map_err(|_| BAD)?;
    let root = doc.root_element();
    if !root.has_tag_name("SmoothStreamingMedia") {
        return Err(BAD.into());
    }
    if root
        .descendants()
        .any(|n| matches!(n.tag_name().name(), "Protection" | "ProtectionHeader" | "ContentProtection"))
    {
        return Err("Protected Smooth Streaming video cannot be downloaded.".into());
    }
    let scale = number(&root, "TimeScale")?.unwrap_or(SCALE);
    if scale == 0 {
        return Err(BAD.into());
    }
    let live = root.attribute("IsLive").is_some_and(|v| v.eq_ignore_ascii_case("true") || v == "1");
    let duration = number::<u64>(&root, "Duration")?.unwrap_or(0) as f64 / f64::from(scale);
    let mut mpd = Mpd {
        live,
        duration,
        period_duration: duration,
        period_closed: !live,
        update_secs: 2,
        ..Default::default()
    };
    let mut audio = false;
    for stream in root.children().filter(|n| n.has_tag_name("StreamIndex")) {
        if !matches!(stream.attribute("Type"), Some("video" | "audio")) {
            continue;
        }
        audio |= stream.attribute("Type") == Some("audio");
        let qualities: Vec<_> = stream.children().filter(|n| n.has_tag_name("QualityLevel")).take(129).collect();
        let chunks: Vec<_> = stream.children().filter(|n| n.has_tag_name("c")).take(200_001).collect();
        if qualities.len() > 128 || chunks.len() > 200_000 {
            return Err(BAD.into());
        }
        add_stream(&mut mpd, base, scale, &stream, &qualities, &chunks)?;
    }
    if !mpd.representations.iter().any(Representation::is_video) || audio && !mpd.representations.iter().any(Representation::is_audio) {
        return Err(UNSUPPORTED.into());
    }
    Ok(mpd)
}
