//! Bundles both extension downloads and adds the Windows icon and version details.
//!
//! Explorer, the taskbar, shortcuts and Task Manager read them from the
//! program file. No resource compiler is necessary: this script writes the
//! resource data itself, as a COFF object for the GNU linker and as a `.res`
//! file for the Microsoft linker.
//!
//! `KLIPPO_NO_RESOURCES=1` builds the program without them.

use std::env;
use std::fs;
use std::io::Write;
use std::path::PathBuf;

const ICON: &str = "assets/klippo.ico";

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const RT_VERSION: u16 = 16;
/// The number of the icon group. `gui::ICON_RESOURCE` is the same number.
const ICON_ID: u16 = 1;
/// English (United States).
const LANG: u16 = 0x0409;

struct Resource {
    kind: u16,
    id: u16,
    data: Vec<u8>,
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let mut revision = None;
    for browser in ["chromium", "firefox"] {
        package_extension(browser).expect("Could not package the bundled browser extension");
        let script = fs::read_to_string(format!("extension/{browser}/background.js")).expect("extension background script");
        let build: u32 = script.lines().find_map(|line| line.strip_prefix("const EXTENSION_BUILD = ")?.strip_suffix(';')?.parse().ok())
            .expect("extension build number");
        assert_eq!(*revision.get_or_insert(build), build, "both extensions must ship the same build");
    }
    println!("cargo:rustc-env=KLIPPO_EXTENSION_BUILD={}", revision.unwrap());
    println!("cargo:rerun-if-changed={ICON}");
    println!("cargo:rerun-if-env-changed=KLIPPO_NO_RESOURCES");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") || env::var_os("KLIPPO_NO_RESOURCES").is_some() {
        return;
    }
    let made = fs::read(ICON).map_err(|e| e.to_string()).and_then(|ico| {
        let mut resources = icon_resources(&ico)?;
        resources.push(Resource { kind: RT_VERSION, id: 1, data: version_info() });
        resources.sort_by_key(|r| (r.kind, r.id));
        let out_dir = PathBuf::from(env::var_os("OUT_DIR").ok_or("no OUT_DIR")?);
        let (path, bytes) = if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            (out_dir.join("klippo.res"), res_file(&resources))
        } else {
            let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
            (out_dir.join("klippo_resources.o"), coff_object(&resources, &arch)?)
        };
        fs::write(&path, bytes).map_err(|e| e.to_string())?;
        Ok::<_, String>(path)
    });
    match made {
        Ok(path) => println!("cargo:rustc-link-arg-bins={}", path.display()),
        // The program works without its icon: a problem here must not stop the build.
        Err(e) => println!("cargo:warning=klippo.exe gets no icon: {e}"),
    }
}

// Keep the manifest at the ZIP root. These are the unpacked builds, including
// the fixed Chromium key that the native host recognizes, not the store uploads.
fn package_extension(browser: &str) -> Result<(), Box<dyn std::error::Error>> {
    let src = PathBuf::from("extension").join(browser);
    let out = PathBuf::from(env::var_os("OUT_DIR").ok_or("no OUT_DIR")?).join(format!("{browser}.zip"));
    let mut archive = zip::ZipWriter::new(fs::File::create(out)?);
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for name in [
        "manifest.json", "background.js", "transfers.js", "content.js", "media_urls.js", "player_capture.js", "recording.js", "drm_capture.js", "drm_main.js", "player_recorder.js",
        "playlist_main.js", "playlist_worker.js", "media_head.js", "popup.html", "popup.js", "recorder.html", "recorder.js",
        "youtube_main.js", "icons/icon16.png", "icons/icon32.png", "icons/icon48.png", "icons/icon128.png",
    ] {
        let path = src.join(name);
        println!("cargo:rerun-if-changed={}", path.display());
        archive.start_file(name, options)?;
        archive.write_all(&fs::read(path)?)?;
    }
    archive.finish()?;
    Ok(())
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// The pictures of an `.ico` file as `RT_ICON` resources, and the group that lists them.
fn icon_resources(ico: &[u8]) -> Result<Vec<Resource>, String> {
    let bad = || format!("{ICON} is not an icon file");
    if u16_at(ico, 0) != Some(0) || u16_at(ico, 2) != Some(1) {
        return Err(bad());
    }
    let count = u16_at(ico, 4).ok_or_else(bad)? as usize;
    let mut group = vec![0, 0, 1, 0];
    group.extend_from_slice(&(count as u16).to_le_bytes());
    let mut out = Vec::new();
    for i in 0..count {
        let entry = ico.get(6 + i * 16..22 + i * 16).ok_or_else(bad)?;
        let size = u32_at(entry, 8).ok_or_else(bad)? as usize;
        let offset = u32_at(entry, 12).ok_or_else(bad)? as usize;
        let data = ico.get(offset..offset.checked_add(size).ok_or_else(bad)?).ok_or_else(bad)?;
        let id = ICON_ID + i as u16;
        // A group entry is the file's entry with the picture's number in place of its offset.
        group.extend_from_slice(&entry[..12]);
        group.extend_from_slice(&id.to_le_bytes());
        out.push(Resource { kind: RT_ICON, id, data: data.to_vec() });
    }
    if out.is_empty() {
        return Err(bad());
    }
    out.push(Resource { kind: RT_GROUP_ICON, id: ICON_ID, data: group });
    Ok(out)
}

fn pad4(v: &mut Vec<u8>) {
    while !v.len().is_multiple_of(4) {
        v.push(0);
    }
}

fn wide(text: &str) -> Vec<u8> {
    text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

/// One block of a version resource: its key, its value and the blocks in it.
fn version_block(key: &str, value: &[u8], value_len: u16, is_text: bool, children: &[Vec<u8>]) -> Vec<u8> {
    let mut out = vec![0u8; 6];
    out.extend_from_slice(&wide(key));
    pad4(&mut out);
    out.extend_from_slice(value);
    for child in children {
        pad4(&mut out);
        out.extend_from_slice(child);
    }
    let len = out.len() as u16;
    out[0..2].copy_from_slice(&len.to_le_bytes());
    out[2..4].copy_from_slice(&value_len.to_le_bytes());
    out[4..6].copy_from_slice(&u16::from(is_text).to_le_bytes());
    out
}

/// The name and the version that Explorer (Properties > Details) and Task Manager show.
fn version_info() -> Vec<u8> {
    let part = |name: &str| env::var(name).ok().and_then(|v| v.parse::<u16>().ok()).unwrap_or(0);
    let (major, minor, patch) = (part("CARGO_PKG_VERSION_MAJOR"), part("CARGO_PKG_VERSION_MINOR"), part("CARGO_PKG_VERSION_PATCH"));
    let version = env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let authors = env::var("CARGO_PKG_AUTHORS").unwrap_or_default();
    let ms = (major as u32) << 16 | minor as u32;
    let ls = (patch as u32) << 16;
    // VS_FIXEDFILEINFO: signature, structure version, file and product version,
    // flags mask, flags, system (32-bit Windows), type (program), subtype, date.
    let fixed: Vec<u8> = [0xFEEF_04BD, 0x0001_0000, ms, ls, ms, ls, 0x3F, 0, 0x0004_0004, 1, 0, 0, 0].iter().flat_map(|v: &u32| v.to_le_bytes()).collect();

    let mut strings = vec![
        ("FileDescription", "Klippo Download Manager".to_string()),
        ("FileVersion", version.clone()),
        ("InternalName", "klippo".to_string()),
        ("OriginalFilename", "klippo.exe".to_string()),
        ("ProductName", "Klippo".to_string()),
        ("ProductVersion", version),
    ];
    if !authors.trim().is_empty() {
        strings.insert(0, ("CompanyName", authors.replace(':', ", ")));
    }
    let strings: Vec<Vec<u8>> = strings
        .iter()
        .map(|(key, value)| {
            let text = wide(value);
            version_block(key, &text, (text.len() / 2) as u16, true, &[])
        })
        .collect();
    // "040904B0": English (United States), Unicode.
    let table = version_block("040904B0", &[], 0, true, &strings);
    let string_info = version_block("StringFileInfo", &[], 0, true, &[table]);
    let translation = version_block("Translation", &[0x09, 0x04, 0xB0, 0x04], 4, false, &[]);
    let var_info = version_block("VarFileInfo", &[], 0, true, &[translation]);
    version_block("VS_VERSION_INFO", &fixed, fixed.len() as u16, false, &[string_info, var_info])
}

/// A `.res` file: the Microsoft linker takes it as an input file.
fn res_file(resources: &[Resource]) -> Vec<u8> {
    // The empty first entry says that this is a 32-bit resource file.
    let mut out = vec![0, 0, 0, 0, 0x20, 0, 0, 0, 0xFF, 0xFF, 0, 0, 0xFF, 0xFF, 0, 0];
    out.extend_from_slice(&[0u8; 16]);
    for r in resources {
        out.extend_from_slice(&(r.data.len() as u32).to_le_bytes());
        out.extend_from_slice(&32u32.to_le_bytes()); // size of this header
        out.extend_from_slice(&[0xFF, 0xFF]);
        out.extend_from_slice(&r.kind.to_le_bytes());
        out.extend_from_slice(&[0xFF, 0xFF]);
        out.extend_from_slice(&r.id.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // data version
        out.extend_from_slice(&0x1030u16.to_le_bytes()); // memory flags: moveable, pure, discardable
        out.extend_from_slice(&LANG.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // version
        out.extend_from_slice(&0u32.to_le_bytes()); // characteristics
        out.extend_from_slice(&r.data);
        pad4(&mut out);
    }
    out
}

/// The `.rsrc` section: the directory (type, then number, then language), the
/// data entries and the data. Also returns where the data addresses are: the
/// linker must correct each of them.
fn rsrc_section(resources: &[Resource]) -> (Vec<u8>, Vec<u32>) {
    let mut kinds: Vec<u16> = resources.iter().map(|r| r.kind).collect();
    kinds.dedup();
    const DIR: usize = 16;
    const ENTRY: usize = 8;
    let of_kind = |k: u16| resources.iter().filter(move |r| r.kind == k);
    // Where each part starts.
    let mut kind_dirs = Vec::new();
    let mut at = DIR + ENTRY * kinds.len();
    for &k in &kinds {
        kind_dirs.push(at);
        at += DIR + ENTRY * of_kind(k).count();
    }
    let lang_dirs: Vec<usize> = (0..resources.len()).map(|i| at + i * (DIR + ENTRY)).collect();
    at += resources.len() * (DIR + ENTRY);
    let data_entries: Vec<usize> = (0..resources.len()).map(|i| at + i * 16).collect();
    at += resources.len() * 16;
    let mut data_at = Vec::new();
    for r in resources {
        data_at.push(at);
        at += r.data.len().next_multiple_of(4);
    }

    let mut out = Vec::with_capacity(at);
    let dir = |out: &mut Vec<u8>, ids: usize| {
        out.extend_from_slice(&[0u8; 12]); // characteristics, time, version
        out.extend_from_slice(&0u16.to_le_bytes()); // entries with a name
        out.extend_from_slice(&(ids as u16).to_le_bytes()); // entries with a number
    };
    let entry = |out: &mut Vec<u8>, id: u16, to: usize, is_dir: bool| {
        out.extend_from_slice(&(id as u32).to_le_bytes());
        out.extend_from_slice(&(to as u32 | if is_dir { 0x8000_0000 } else { 0 }).to_le_bytes());
    };
    dir(&mut out, kinds.len());
    for (i, &k) in kinds.iter().enumerate() {
        entry(&mut out, k, kind_dirs[i], true);
    }
    for &k in &kinds {
        dir(&mut out, of_kind(k).count());
        for (i, r) in resources.iter().enumerate().filter(|(_, r)| r.kind == k) {
            entry(&mut out, r.id, lang_dirs[i], true);
        }
    }
    for &data_entry in &data_entries {
        dir(&mut out, 1);
        entry(&mut out, LANG, data_entry, false);
    }
    for (i, r) in resources.iter().enumerate() {
        out.extend_from_slice(&(data_at[i] as u32).to_le_bytes()); // the linker adds the section's address
        out.extend_from_slice(&(r.data.len() as u32).to_le_bytes());
        out.extend_from_slice(&[0u8; 8]); // code page, reserved
    }
    for r in resources {
        out.extend_from_slice(&r.data);
        pad4(&mut out);
    }
    (out, data_entries.iter().map(|&o| o as u32).collect())
}

/// A COFF object with one `.rsrc` section, as `windres` makes it.
fn coff_object(resources: &[Resource], arch: &str) -> Result<Vec<u8>, String> {
    // The machine, and its relocation for "address without the image base".
    let (machine, relocation): (u16, u16) = match arch {
        "x86_64" => (0x8664, 0x0003),
        "x86" => (0x014C, 0x0007),
        "aarch64" => (0xAA64, 0x0002),
        other => return Err(format!("no resource format for the {other} processor")),
    };
    let (section, fixups) = rsrc_section(resources);
    const HEADERS: u32 = 20 + 40;
    let relocations_at = HEADERS + section.len() as u32;
    let symbols_at = relocations_at + fixups.len() as u32 * 10;

    let mut out = Vec::new();
    // File header.
    out.extend_from_slice(&machine.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // sections
    out.extend_from_slice(&0u32.to_le_bytes()); // time
    out.extend_from_slice(&symbols_at.to_le_bytes());
    out.extend_from_slice(&2u32.to_le_bytes()); // symbol records
    out.extend_from_slice(&0u16.to_le_bytes()); // no optional header
    out.extend_from_slice(&0u16.to_le_bytes()); // characteristics
    // Section header.
    out.extend_from_slice(b".rsrc\0\0\0");
    out.extend_from_slice(&[0u8; 8]); // virtual size and address
    out.extend_from_slice(&(section.len() as u32).to_le_bytes());
    out.extend_from_slice(&HEADERS.to_le_bytes());
    out.extend_from_slice(&relocations_at.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // line numbers
    out.extend_from_slice(&(fixups.len() as u16).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0x4030_0040u32.to_le_bytes()); // initialized data, 4-byte alignment, readable
    out.extend_from_slice(&section);
    for at in &fixups {
        out.extend_from_slice(&at.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // symbol 0: the section
        out.extend_from_slice(&relocation.to_le_bytes());
    }
    // The section's symbol, with its record of the section's size.
    out.extend_from_slice(b".rsrc\0\0\0");
    out.extend_from_slice(&0u32.to_le_bytes()); // value
    out.extend_from_slice(&1i16.to_le_bytes()); // section 1
    out.extend_from_slice(&0u16.to_le_bytes()); // type
    out.extend_from_slice(&[3, 1]); // static, one more record
    out.extend_from_slice(&(section.len() as u32).to_le_bytes());
    out.extend_from_slice(&(fixups.len() as u16).to_le_bytes());
    out.extend_from_slice(&[0u8; 12]);
    out.extend_from_slice(&4u32.to_le_bytes()); // an empty string table
    Ok(out)
}
