use std::fs;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;

use super::{files, profile, InstanceLock};

fn fixture(root: &Path, name: &str) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, "test data").unwrap();
}

#[test]
fn clears_state_backups_and_caches_and_can_run_again() {
    let sandbox = tempfile::tempdir().unwrap();
    let root = sandbox.path().join("Klippo");
    for name in ["settings.json", "downloads.json", "instance.json", "torrent-dht.json"] {
        for ext in ["", ".bak", ".bad", ".tmp"] {
            fixture(&root, &format!("{name}{ext}"));
        }
    }
    for name in [
        "backup-1.8.0-2026-12-17/settings.json",
        "backup-1.8.0-2026-12-17/downloads.json.bak",
        "Temp/clip.mp4.1234abcd.hls_parts/audio.bin",
        "Temp/clip.mp4.1234abcd.yt_parts/state.json",
        "Temp/clip.mp4.1234abcd.torrent_parts/session/test.part",
        "Temp/sample.tmp",
        "Temp/01.part",
        "Temp/klippo-update-0123456789abcdef0123456789abcdef.msi",
        "settings.json.0123456789abcdef.protecting",
        "downloads.json.bak.0123456789abcdef.protecting",
        "settings.json.bad.0123456789abcdef.protecting",
        "downloads.json.tmp.0123456789abcdef.protecting",
    ] {
        fixture(&root, name);
    }
    for suffix in [".json", ".moz.json"] {
        fixture(&root, &format!("native-host/{}{suffix}", profile::HOST_NAME));
    }
    fixture(&root, &format!("torrents/{}.torrent", "a".repeat(40)));
    files::clear(&root).unwrap();
    assert!(!root.exists());
    files::clear(&root).unwrap();
}

#[test]
fn keeps_user_files_and_does_not_follow_settings_or_saved_download_paths() {
    let sandbox = tempfile::tempdir().unwrap();
    let root = sandbox.path().join("Klippo");
    let video = sandbox.path().join("Downloads/movie.mp4");
    let unrelated = [
        "movie.mp4",
        "Temp/clip.mp4",
        "Temp/klippo-update-personal.msi",
        "Temp/other.msi",
        "torrents/my.torrent",
        "backup-other/personal.txt",
        "settings.json.personal.protecting",
        "movie.mp4.0123456789abcdef.protecting",
        "downloads.json.0123456789abcdef0.protecting",
    ];
    for name in unrelated {
        fixture(&root, name);
    }
    fixture(sandbox.path(), "Downloads/movie.mp4");
    fixture(sandbox.path(), "elsewhere/data.tmp");
    fs::write(root.join("downloads.json"), format!(r#"[{{"save_path":{:?}}}]"#, video)).unwrap();
    fs::write(
        root.join("settings.json"),
        format!(r#"{{"temp_dir":{:?}}}"#, sandbox.path().join("elsewhere")),
    )
    .unwrap();
    files::clear(&root).unwrap();
    assert!(video.exists());
    assert!(sandbox.path().join("elsewhere/data.tmp").exists());
    for name in unrelated {
        assert!(root.join(name).is_file());
    }
    assert!(!root.join("downloads.json").exists());
    assert!(!root.join("settings.json").exists());
}

#[test]
fn rejects_wrong_roots_and_reports_locked_data() {
    let sandbox = tempfile::tempdir().unwrap();
    fixture(sandbox.path(), "downloads.json");
    assert!(files::clear(sandbox.path()).is_err());
    assert!(files::clear(Path::new("Klippo")).is_err());
    assert!(sandbox.path().join("downloads.json").exists());

    let root = sandbox.path().join("Klippo");
    fixture(&root, "settings.json");
    fixture(&root, "torrent-dht.json");
    let guard = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(root.join("settings.json"))
        .unwrap();
    assert!(files::clear(&root).is_err());
    assert!(!root.join("torrent-dht.json").exists());
    drop(guard);
    files::clear(&root).unwrap();
    assert!(!root.exists());
}

#[test]
fn profile_lock_excludes_a_running_app() {
    let sandbox = tempfile::tempdir().unwrap();
    let root = sandbox.path().join("Klippo");
    let running = InstanceLock::for_profile(&root).unwrap();
    assert!(!running.handle.is_null());
    assert!(InstanceLock::for_profile(&root).is_none());
    drop(running);
    assert!(InstanceLock::for_profile(&root).is_some());
}
