//! A completed segment is reusable only when the **whole** selected stream
//! still has the same ordered resources and ranges. The on-disk marker holds
//! a digest, never a URL, session credential, video title or encryption key.
use crate::core::hls::HlsSegment;
use sha2::{Digest, Sha256};
use std::{fs, io, path::Path};

pub const CHANGED: &str =
    "The saved parts do not match this stream. Refresh the link with the original format, or choose Start over to download it again.";
const STAMP: &str = "stream.revision";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    Hls,
    Youtube,
}

#[derive(Default)]
pub(crate) struct Revision(Sha256);
impl Revision {
    fn field(&mut self, bytes: &[u8]) {
        self.0.update((bytes.len() as u64).to_le_bytes());
        self.0.update(bytes);
    }
    fn link(&mut self, link: &str) {
        self.field(super::identity(link).as_deref().unwrap_or(link).as_bytes());
    }
    pub(crate) fn initialization(&mut self, header: &[u8]) {
        self.field(b"smooth-init");
        self.field(header);
    }
    pub fn segment(&mut self, track: &str, index: usize, part: &HlsSegment, key: Option<&[u8; 16]>) {
        self.field(track.as_bytes());
        self.field(&(index as u64).to_le_bytes());
        self.link(&part.url);
        if let Some((offset, len)) = part.byte_range {
            self.field(&offset.to_le_bytes());
            self.field(&len.to_le_bytes());
        } else {
            self.field(&[]);
        }
        if let Some(k) = &part.key {
            self.link(&k.uri);
            self.field(&k.iv);
            if let Some(key) = key {
                self.field(key);
            }
        } else {
            self.field(&[]);
        }
    }
    pub fn youtube(spec: &crate::core::YoutubeSpec) -> Self {
        let mut revision = Self::default();
        revision.field(spec.video_id.as_bytes());
        for f in spec.video.iter().chain(std::iter::once(&spec.audio)) {
            revision.field(&f.itag.to_le_bytes());
            revision.field(&f.lmt.to_le_bytes());
            revision.field(f.xtags.as_bytes());
            revision.field(f.mime.as_bytes());
            revision.field(&f.size.unwrap_or(0).to_le_bytes());
        }
        revision
    }

    pub fn check(self, dir: &Path, source: Source, session: Option<&crate::core::resume::PrivateSession>) -> io::Result<()> {
        fs::create_dir_all(dir)?;
        let expected = format!("1:{:x}", self.0.finalize());
        let marker = dir.join(STAMP);
        let (existing, _) = inspect_dir(dir, source)?;
        if let Some(session) = session {
            let mut known = session.revision.lock().map_err(|_| io::Error::other("Private session unavailable"))?;
            if marker.exists() || (existing && known.as_ref() != Some(&expected)) {
                return Err(io::Error::new(io::ErrorKind::InvalidData, CHANGED));
            }
            if !existing {
                session.save(None)?;
            }
            *known = Some(expected);
            return Ok(());
        }
        if existing && fs::read_to_string(&marker).ok().as_deref() != Some(expected.as_str()) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, CHANGED));
        }
        if !existing {
            if marker.exists() {
                fs::remove_file(&marker)?;
            }
            use io::Write;
            let mut file = fs::File::create_new(marker)?;
            file.write_all(expected.as_bytes())?;
            file.sync_data()?;
        }
        Ok(())
    }
}

fn stream_part(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".part").or_else(|| name.strip_suffix(".tmp")) else {
        return false;
    };
    let Some(n) = stem.strip_prefix("v_").or_else(|| stem.strip_prefix("a_")) else {
        return false;
    };
    n.len() >= 5 && n.bytes().all(|c| c.is_ascii_digit())
}

fn inspect_dir(dir: &Path, source: Source) -> io::Result<(bool, Vec<std::path::PathBuf>)> {
    let invalid = || {
        io::Error::new(io::ErrorKind::InvalidData, "The temporary folder contains unrelated files. Choose another download name or folder.")
    };
    let folder = fs::symlink_metadata(dir)?;
    if !folder.is_dir() || folder.is_symlink() {
        return Err(invalid());
    }
    let mut existing = false;
    let mut paths = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        paths.push(entry.path());
        let ty = entry.file_type()?;
        if !ty.is_file() || ty.is_symlink() {
            return Err(invalid());
        }
        let name = entry.file_name();
        let name = name.to_str().ok_or_else(invalid)?;
        if name == STAMP {
            if entry.metadata()?.len() > 128 {
                return Err(invalid());
            }
            continue;
        }
        let allowed = match source {
            Source::Hls => stream_part(name) || matches!(name, "joined.ts" | "video.bin" | "audio.bin" | "joined.mkv"),
            Source::Youtube => matches!(name, "video.mp4" | "audio.m4a" | "state.json" | "state.tmp" | "joined.mkv"),
        };
        if !allowed {
            return Err(invalid());
        }
        existing |= !name.ends_with(".tmp") && entry.metadata()?.len() > 0;
    }
    Ok((existing, paths))
}

pub fn discard_directory(dir: &Path) -> io::Result<()> {
    match dir.extension().and_then(|s| s.to_str()) {
        Some("hls_parts") => clear(dir, Source::Hls),
        Some("yt_parts") => clear(dir, Source::Youtube),
        _ => fs::remove_dir_all(dir),
    }
}

/// Only remove known regular files. Refuse to clean up an occupied folder.
pub(crate) fn clear(dir: &Path, source: Source) -> io::Result<()> {
    if !dir.try_exists()? {
        return Ok(());
    }
    let (_, paths) = inspect_dir(dir, source)?;
    for path in paths {
        fs::remove_file(path)?;
    }
    fs::remove_dir(dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::youtube::{YoutubeFormat, YoutubeSpec};

    #[test]
    fn private_parts_only_resume_in_the_current_session() {
        let dir = tempfile::tempdir().unwrap();
        let session = crate::core::resume::PrivateSession::default();
        let check = |s| Revision::default().check(dir.path(), Source::Hls, s);
        check(Some(&session)).unwrap();
        assert!(!dir.path().join(STAMP).exists());
        fs::write(dir.path().join("v_00000.part"), "part").unwrap();
        check(Some(&session)).unwrap();
        assert!(check(None).is_err());
        let unrelated = crate::core::resume::PrivateSession::default();
        assert!(check(Some(&unrelated)).is_err());
    }

    #[test]
    fn renewed_links_can_resume_but_different_segments_and_ranges_cannot() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path();
        let check = |token: &str, second: &str, offset: u64| {
            let mut revision = Revision::default();
            for (i, name) in ["first", second].iter().enumerate() {
                let part =
                    HlsSegment { mirrors: None, url: format!("https://example.com/{name}.ts?token={token}"), byte_range: Some((offset, 23)), key: None };
                revision.segment("v", i, &part, None);
            }
            revision.check(folder, Source::Hls, None)
        };
        check("secret", "second", 0).unwrap();
        let path = folder.join("v_00000.part");
        fs::write(&path, b"partial stream").unwrap();
        assert!(!fs::read_to_string(folder.join(STAMP)).unwrap().contains("secret"));
        check("new", "second", 0).unwrap();
        assert!(check("new", "another", 0).is_err());
        assert!(check("new", "second", 1).is_err());
        fs::remove_file(folder.join(STAMP)).unwrap();
        assert!(check("new", "second", 0).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"partial stream");
        fs::write(folder.join("user.txt"), "unrelated").unwrap();
        assert!(clear(folder, Source::Hls).is_err());
        assert!(path.exists());
    }

    #[test]
    fn youtube_resume_binds_video_variant_language_and_revision_but_not_session() {
        let dir = tempfile::tempdir().unwrap();
        let mut spec = YoutubeSpec {
            video_id: "abcdefghijk".into(),
            sabr_url: "https://example.com/old".into(),
            audio: YoutubeFormat { itag: 140, lmt: 9, size: Some(1234), mime: "audio/mp4".into(), ..Default::default() },
            ..Default::default()
        };
        let check = |s: &YoutubeSpec| Revision::youtube(s).check(dir.path(), Source::Youtube, None);
        check(&spec).unwrap();
        fs::write(dir.path().join("audio.m4a"), "audio").unwrap();
        spec.sabr_url = "https://example.com/new".into();
        spec.template = "another session".into();
        check(&spec).unwrap();
        let mut other = spec.clone();
        other.video_id = "other".into();
        assert!(check(&other).is_err());
        let mut other = spec.clone();
        other.audio.xtags = "dubbed".into();
        assert!(check(&other).is_err());
        spec.audio.lmt += 1;
        assert!(check(&spec).is_err());
    }
}
