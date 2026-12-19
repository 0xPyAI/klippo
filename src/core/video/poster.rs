//! Thumbnail requests are tied to an explicit page inspection or Add dialog.
//! Use a new request without site login data and keep the decoded image small.
use super::{
    discover,
    ffmpeg::{Frames, THUMBNAIL},
    tools, web_url, Media,
};
use crate::core::RequestOptions;
use std::{io::Cursor, process::Stdio, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const MAX_BYTES: usize = 2 * 1024 * 1024;
pub async fn load(info: &Media, options: &RequestOptions, ffmpeg: &str) -> Result<Frames, String> {
    let page = web_url(&info.page).ok_or("No source page.")?;
    let url = discover::related(&page, &info.poster).ok_or("No suitable image.")?;
    let response = discover::client(options)?
        .get(url)
        .header(reqwest::header::USER_AGENT, &options.user_agent)
        .timeout(Duration::from_secs(6))
        .send()
        .await
        .map_err(|_| "Image unavailable.")?;
    if !response.status().is_success() {
        return Err("Image unavailable.".into());
    }
    let data = discover::read_limited(response, MAX_BYTES).await?;
    if data.starts_with(b"RIFF") && data.get(8..12) == Some(&b"WEBP"[..]) {
        return webp(&data, ffmpeg).await;
    }
    decode(&data)
}

fn decode(data: &[u8]) -> Result<Frames, String> {
    if data.len() > MAX_BYTES {
        return Err("Image too large.".into());
    }
    let mut reader = image::ImageReader::new(Cursor::new(data)).with_guessed_format().map_err(|_| "Invalid poster.")?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(40 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().map_err(|_| "Invalid poster.")?;
    let [w, h] = THUMBNAIL;
    let rgb = image.resize_to_fill(w as u32, h as u32, image::imageops::FilterType::Triangle).to_rgb8();
    Ok(Frames { size: THUMBNAIL, data: rgb.into_raw() })
}

// WebP is common for web video thumbnails. Keep the optional decoder on
// pipes and only enable its WebP demuxer.
async fn webp(data: &[u8], ffmpeg: &str) -> Result<Frames, String> {
    let [w, h] = THUMBNAIL;
    let mut cmd = tools::command(ffmpeg, "ffmpeg")?;
    cmd.stdin(Stdio::piped()).args([
        "-nostdin",
        "-v",
        "error",
        "-max_alloc",
        "41943040",
        "-threads",
        "1",
        "-protocol_whitelist",
        "pipe",
        "-f",
        "webp_pipe",
        "-i",
        "pipe:0",
        "-vf",
        &format!("scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h}"),
        "-frames:v",
        "1",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgb24",
        "pipe:1",
    ]);
    let job = async {
        let mut child = cmd.spawn().map_err(|e| e.to_string())?;
        let mut input = child.stdin.take().ok_or("No image input.")?;
        let mut output = child.stdout.take().ok_or("No image output.")?.take((w * h * 3 + 1) as u64);
        let mut bytes = Vec::new();
        let write = async move {
            input.write_all(data).await?;
            input.shutdown().await
        };
        tokio::try_join!(write, output.read_to_end(&mut bytes)).map_err(|_| "Invalid image.")?;
        if bytes.len() != w * h * 3 {
            return Err("Unreadable poster.".into());
        }
        let _ = child.wait().await;
        Ok(Frames { size: THUMBNAIL, data: bytes })
    };
    tokio::time::timeout(Duration::from_secs(6), job).await.map_err(|_| "Poster decoding timed out.".to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_thumbnail_handles_png_and_rejects_invalid_or_large_images() {
        let src = image::RgbImage::from_pixel(120, 60, image::Rgb([120u8, 34, 66]));
        let mut data = Cursor::new(Vec::new());
        src.write_to(&mut data, image::ImageFormat::Png).unwrap();
        let frame = decode(data.get_ref()).unwrap();
        assert_eq!(frame.count(), 1);
        assert_eq!(frame.size, THUMBNAIL);
        assert_eq!(&frame.frame(0).unwrap()[0..3], &[120, 34, 66]);
        assert!(decode(&[0; 4]).is_err());
        assert!(decode(&vec![0; MAX_BYTES + 1]).is_err());
    }
    #[tokio::test]
    async fn optional_webp_frames_are_decoded_through_pipes() {
        if tools::locate("", "ffmpeg").is_none() {
            return;
        }
        let mut cmd = tools::command("", "ffmpeg").unwrap();
        cmd.args([
            "-nostdin",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=size=160x90:color=blue",
            "-frames:v",
            "1",
            "-f",
            "webp",
            "pipe:1",
        ]);
        let Ok(bytes) = tools::capture(&mut cmd, MAX_BYTES, 10, "WebP test").await else {
            return;
        };
        let cover = webp(&bytes, "").await.unwrap();
        assert_eq!(cover.count(), 1);
        assert_eq!(cover.size, THUMBNAIL);
    }
}
