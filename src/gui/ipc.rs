//! Single-instance support: later launches (command line, browser native host)
//! hand their request to the running window over a local TCP socket.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui;
use serde::{Deserialize, Serialize};

use super::state::app_data_dir;

/// A request from another Klippo process or the browser.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct IpcMessage {
    /// Download address; empty means "show the window".
    pub url: String,
    pub filename: Option<String>,
    pub dir: Option<String>,
    pub referer: Option<String>,
    pub cookies: Option<String>,
    pub user_agent: Option<String>,
    /// `/n`: add and start without asking.
    pub silent: bool,
    /// `/a`: add to the queue without starting.
    pub queue_only: bool,
    /// `/s`: start the main queue.
    pub start_queue: bool,
    /// `/q`: exit after the downloads finish.
    pub quit_when_done: bool,
    /// The request came from the browser extension.
    pub from_browser: bool,
    /// A toolbar connection check, never a request to open the window.
    pub browser_ping: bool,
    /// The link was copied to the clipboard.
    pub from_clipboard: bool,
    /// The address is an HLS playlist even if its name does not end in `.m3u8`.
    pub hls: bool,
    /// YouTube stream session recorded by the browser extension.
    pub youtube: Option<crate::core::youtube::YoutubeSpec>,
    /// Separate audio stream that belongs to the video (joined into one file).
    pub audio_url: Option<String>,
    /// "Download all links": the links of a page, offered in the batch dialog.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub batch_urls: Vec<String>,
    /// The browser's proxy for this download (use it after download errors).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_proxy: Option<String>,
    /// A download that a form started: the POST body (base64) and its Content-Type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_data: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_type: Option<String>,
    /// A file that the browser saved itself (a blob: or data: download, which
    /// only the page can make): Klippo moves it into its folders.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adopt_path: Option<String>,
    /// The master playlist of an HLS quality (its audio languages and subtitles).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub master_url: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct InstanceFile {
    port: u16,
    token: String,
    pid: u32,
    // Earlier desktop versions would bring their window to the front on an empty message.
    #[serde(default)]
    accepts_browser_ping: bool,
}

#[derive(Debug, Serialize, Deserialize)]
struct Envelope {
    token: String,
    message: IpcMessage,
}

impl IpcMessage {
    /// True when the message asks for more than "show the window".
    pub fn is_request(&self) -> bool {
        self.browser_ping || !self.url.trim().is_empty() || !self.batch_urls.is_empty() || self.start_queue || self.quit_when_done || self.adopt_path.is_some()
    }
}

/// Longest request line. The native host accepts browser messages of 64 MiB
/// (the body of a form comes as base64), and the line is a little longer.
const MAX_REQUEST_BYTES: u64 = 96 * 1024 * 1024;

fn instance_file() -> PathBuf {
    app_data_dir().join("instance.json")
}

/// The secret that a request must show: 32 bytes from the random number
/// generator of the operating system, as hexadecimal text. Another user of the
/// PC can connect to the port, but cannot calculate this value.
fn random_token() -> String {
    let mut bytes = [0u8; 32];
    if getrandom::fill(&mut bytes).is_err() {
        // No random numbers from the system: the time, the process and the thread.
        use sha2::{Digest, Sha256};
        let seed = format!("{:?}{}{:?}", std::time::SystemTime::now(), std::process::id(), thread::current().id());
        bytes.copy_from_slice(&Sha256::digest(seed.as_bytes()));
    }
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

fn read_instance_file() -> Option<InstanceFile> {
    serde_json::from_str(&std::fs::read_to_string(instance_file()).ok()?).ok()
}

fn connect(port: u16) -> Option<TcpStream> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&addr, Duration::from_millis(700)).ok()
}

/// Delivers `message` to a running instance. Returns false when none answers.
pub fn send_to_running_instance(message: &IpcMessage) -> bool {
    read_instance_file().is_some_and(|info| send_to(info.port, &info.token, message))
}

/// Forward only a connection signal. Opening the browser popup must never launch Klippo.
pub fn notify_browser_ping() {
    if let Some(info) = read_instance_file().filter(|info| info.accepts_browser_ping) {
        let ping = IpcMessage { from_browser: true, browser_ping: true, ..Default::default() };
        send_to(info.port, &info.token, &ping);
    }
}

/// True when a running instance listens. Nothing is sent, so its window does
/// not come to the front.
pub fn instance_is_running() -> bool {
    read_instance_file().is_some_and(|info| connect(info.port).is_some())
}

fn send_to(port: u16, token: &str, message: &IpcMessage) -> bool {
    let Some(mut stream) = connect(port) else { return false };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let envelope = Envelope { token: token.to_string(), message: message.clone() };
    let Ok(mut line) = serde_json::to_string(&envelope) else { return false };
    line.push('\n');
    if stream.write_all(line.as_bytes()).is_err() {
        return false;
    }
    // The extension needs the native host's response even when the desktop is busy.
    if message.browser_ping {
        return true;
    }
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply).is_ok() && reply.trim() == "ok"
}

/// Reads the request of one connection. None for a wrong token, for a line
/// that is not a request, and for a line of more than `max_bytes` (a sender
/// cannot make the program hold data without limit).
fn read_request(stream: &TcpStream, token: &str, max_bytes: u64) -> Option<IpcMessage> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let mut reader = BufReader::new(Read::take(stream, max_bytes));
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let envelope: Envelope = serde_json::from_str(&line).ok()?;
    (envelope.token == token).then_some(envelope.message)
}

/// Makes sure that only one Klippo process becomes the main window: a named
/// Windows mutex that lives as long as this value. Without it, two starts at
/// the same moment (two browser downloads while Klippo is closed) both find no
/// running instance and both open the download list, and each overwrites the
/// list of the other.
pub struct InstanceLock {
    #[cfg(windows)]
    handle: windows_sys::Win32::Foundation::HANDLE,
}

impl InstanceLock {
    /// None when another process holds the lock.
    pub fn acquire() -> Option<Self> {
        // One lock for each data folder: a test or a portable copy with its
        // own folder does not collide with the installed program.
        use sha2::{Digest, Sha256};
        let folder = app_data_dir().to_string_lossy().to_lowercase();
        let id: String = Sha256::digest(folder.as_bytes()).iter().take(8).map(|b| format!("{:02x}", b)).collect();
        Self::acquire_named(&format!("Local\\Klippo-{}", id))
    }

    #[cfg(windows)]
    fn acquire_named(name: &str) -> Option<Self> {
        use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
        use windows_sys::Win32::System::Threading::CreateMutexW;
        let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        // SAFETY: `wide` ends with a zero, and the handle is closed one time (here or in `drop`).
        unsafe {
            let handle = CreateMutexW(std::ptr::null(), 0, wide.as_ptr());
            if !handle.is_null() && GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(handle);
                return None;
            }
            // No mutex from Windows (a null handle) must not keep the user out of the program.
            Some(Self { handle })
        }
    }

    #[cfg(not(windows))]
    fn acquire_named(_name: &str) -> Option<Self> {
        Some(Self {})
    }
}

#[cfg(windows)]
impl Drop for InstanceLock {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: the handle came from CreateMutexW and is closed only here.
            unsafe { windows_sys::Win32::Foundation::CloseHandle(self.handle) };
        }
    }
}

/// Starts the GUI if needed and delivers the message (used by the native host).
pub fn deliver_or_launch(message: &IpcMessage) -> bool {
    if send_to_running_instance(message) {
        return true;
    }
    let Ok(exe) = std::env::current_exe() else { return false };
    if spawn_detached(&exe).is_err() {
        return false;
    }
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        thread::sleep(Duration::from_millis(250));
        if send_to_running_instance(message) {
            return true;
        }
    }
    false
}

/// Starts the GUI without the caller's stdio pipes and, when allowed, outside
/// the browser's job object (so closing the browser does not close Klippo).
fn spawn_detached(exe: &std::path::Path) -> std::io::Result<()> {
    use std::process::{Command, Stdio};
    let mut cmd = Command::new(exe);
    // In the notification area: the browser's download shows only its dialog.
    cmd.arg("--startup");
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(CREATE_BREAKAWAY_FROM_JOB | CREATE_NEW_PROCESS_GROUP);
        if cmd.spawn().is_ok() {
            return Ok(());
        }
        // The job may forbid breakaway; start normally then.
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }
    cmd.spawn().map(|_| ())
}

pub struct IpcServer {
    pub rx: Receiver<IpcMessage>,
    ctx: Arc<Mutex<Option<egui::Context>>>,
}

impl IpcServer {
    /// Listens on a random loopback port and records it for later launches.
    pub fn start() -> Option<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).ok()?;
        let port = listener.local_addr().ok()?.port();
        let token = random_token();
        let info = InstanceFile { port, token: token.clone(), pid: std::process::id(), accepts_browser_ping: true };
        let _ = std::fs::create_dir_all(app_data_dir());
        // In one step: a later launch that reads half a file would find no
        // instance and become a second one.
        super::state::replace_file(&instance_file(), &serde_json::to_string(&info).ok()?).ok()?;

        let (tx, rx) = channel();
        let ctx: Arc<Mutex<Option<egui::Context>>> = Arc::new(Mutex::new(None));
        let ctx_thread = ctx.clone();
        thread::Builder::new()
            .name("klippo-ipc".to_string())
            .spawn(move || {
                for stream in listener.incoming().flatten() {
                    let Some(message) = read_request(&stream, &token, MAX_REQUEST_BYTES) else { continue };
                    let _ = (&stream).write_all(b"ok\n");
                    if tx.send(message).is_err() {
                        break;
                    }
                    if let Some(ctx) = ctx_thread.lock().unwrap().as_ref() {
                        ctx.request_repaint();
                    }
                }
            })
            .ok()?;

        Some(Self { rx, ctx })
    }

    pub fn set_repaint_context(&self, ctx: &egui::Context) {
        *self.ctx.lock().unwrap() = Some(ctx.clone());
    }

    /// Removes the instance record if it still belongs to this process.
    pub fn cleanup(&self) {
        if let Ok(data) = std::fs::read_to_string(instance_file()) {
            if let Ok(info) = serde_json::from_str::<InstanceFile>(&data) {
                if info.pid == std::process::id() {
                    let _ = std::fs::remove_file(instance_file());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_long_and_different() {
        let (a, b) = (random_token(), random_token());
        assert_eq!(a.len(), 64);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    /// A server for one connection, with the checks of the real one.
    fn one_request(token: &'static str, max_bytes: u64) -> (u16, Receiver<Option<IpcMessage>>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = channel();
        thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let message = read_request(&stream, token, max_bytes);
            if message.is_some() {
                let _ = (&stream).write_all(b"ok\n");
            }
            let _ = tx.send(message);
        });
        (port, rx)
    }

    #[test]
    fn popup_check_is_a_background_signal_only() {
        let previous: InstanceFile = serde_json::from_str(r#"{"port":1,"pid":2,"token":"example"}"#).unwrap();
        assert!(!previous.accepts_browser_ping);
        let ping = IpcMessage { browser_ping: true, from_browser: true, ..Default::default() };
        assert!(ping.is_request());
        let (port, rx) = one_request("example", 4096);
        assert!(send_to(port, "example", &ping));
        assert_eq!(rx.recv().unwrap(), Some(ping));
    }

    #[test]
    fn a_request_needs_the_token() {
        let message = IpcMessage { url: "https://example.com/a.zip".to_string(), silent: true, ..Default::default() };
        let (port, rx) = one_request("the-secret", 4096);
        assert!(send_to(port, "the-secret", &message));
        assert_eq!(rx.recv().unwrap(), Some(message.clone()));

        let (port, rx) = one_request("the-secret", 4096);
        assert!(!send_to(port, "a-guess", &message), "no answer for a wrong token");
        assert_eq!(rx.recv().unwrap(), None);
    }

    #[test]
    fn a_request_without_end_is_dropped() {
        // The line is longer than the limit: it is not kept and not answered.
        let message = IpcMessage { url: format!("https://example.com/{}", "a".repeat(10_000)), ..Default::default() };
        let (port, rx) = one_request("the-secret", 4096);
        assert!(!send_to(port, "the-secret", &message));
        assert_eq!(rx.recv().unwrap(), None);
        // Text that is not a request.
        let (port, rx) = one_request("the-secret", 4096);
        let mut stream = connect(port).unwrap();
        stream.write_all(b"GET / HTTP/1.1\r\n\r\n").unwrap();
        assert_eq!(rx.recv().unwrap(), None);
    }

    #[test]
    fn only_a_request_keeps_the_window_where_it_is() {
        assert!(!IpcMessage::default().is_request());
        assert!(!IpcMessage { url: "  ".to_string(), silent: true, ..Default::default() }.is_request());
        assert!(IpcMessage { url: "https://example.com/a".to_string(), ..Default::default() }.is_request());
        assert!(IpcMessage { batch_urls: vec!["https://example.com/a".to_string()], ..Default::default() }.is_request());
        assert!(IpcMessage { start_queue: true, ..Default::default() }.is_request());
        assert!(IpcMessage { adopt_path: Some("C:\\x.bin".to_string()), ..Default::default() }.is_request());
    }

    #[test]
    fn the_instance_lock_is_for_one_holder() {
        let name = format!("Local\\Klippo-test-{}-{}", std::process::id(), random_token());
        let first = InstanceLock::acquire_named(&name).expect("nobody holds the lock");
        if cfg!(windows) {
            assert!(InstanceLock::acquire_named(&name).is_none(), "the lock is held");
            assert!(InstanceLock::acquire_named(&format!("{}-other", name)).is_some(), "another data folder has its own lock");
        }
        drop(first);
        assert!(InstanceLock::acquire_named(&name).is_some(), "the lock is free again");
    }
}
