//! Ferrite Console's desktop shell (Tauri 2; iOS and Android later on the same base). The UI is the web build's,
//! and the protocol runs in it (the core as wasm), so the shell only moves bytes for the webviews that have no Web
//! Serial or Web Bluetooth (WKWebView on macOS, WebKitGTK on Linux).
//!
//! The commands src/lib/transport/native.ts calls:
//! - `serial_ports()`: the ports for the picker. `ble_scan_start()`, `ble_devices()`, `ble_scan_stop()`: the radios.
//! - `transport_open(kind, id, events)`: opens a port by name or a radio by device ID; bytes and the close reason
//!   come back on the `events` channel (an ArrayBuffer per read, a string when the link drops).
//! - `transport_write(bytes)`, `transport_set_baud(rate)` (the cable), `transport_close()`.
//! - `save_file` (raw body, the `x-name` header): the native save dialog, the file written and read back; the path,
//!   or null when cancelled (the Install page's backup, BACKUP-2; the .ferrite codeplug's Save as… and Back up radio).

mod ble;
mod debug;
mod locate;
mod serial;

use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::State;
use tokio::sync::Mutex;

/// What a transport sends the webview.
#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    Data(Vec<u8>),
    Closed(String),
}

fn sink(ch: Channel<InvokeResponseBody>) -> impl Fn(Event) + Send + Sync + 'static {
    move |e| {
        let _ = match e {
            Event::Data(b) => {
                if debug::on() {
                    debug::line(&format!("received {} B", b.len()));
                }
                ch.send(InvokeResponseBody::Raw(b))
            }
            Event::Closed(why) => {
                debug::line(&format!("closed: {why}"));
                ch.send(InvokeResponseBody::Json(serde_json::to_string(&why).unwrap_or_default()))
            }
        };
    }
}

enum Open {
    Serial(serial::SerialLink),
    Ble(ble::BleLink),
}

#[derive(Default)]
struct App {
    open: Mutex<Option<Open>>,
    central: ble::Radios,
}

impl App {
    async fn shut(&self) {
        match self.open.lock().await.take() {
            Some(Open::Serial(s)) => {
                let _ = tauri::async_runtime::spawn_blocking(move || s.close()).await;
            }
            Some(Open::Ble(b)) => b.close().await,
            None => {}
        }
    }
}

#[derive(serde::Serialize)]
struct Opened {
    label: String,
    baud: Option<u32>,
}

/// Whether this desktop can play Console's videos (H.264 MP4 from ferritefw.dev). Linux's WebKitGTK plays media
/// through the system's GStreamer: without its audio sink, MP4 demuxer or an H.264 decoder the web view can hang
/// setting a `<video>` up, and no error reaches the page (Linux reports, Nov 23, 2026: the update wizard's video
/// froze Console mid-update, and the radio went back to normal mode). So the page creates no `<video>` without
/// them. Other systems play it natively.
#[tauri::command]
fn media_ok() -> bool {
    #[cfg(target_os = "linux")]
    {
        let ok = gstreamer_has_video();
        debug::line(&format!("media_ok {ok}"));
        ok
    }
    #[cfg(not(target_os = "linux"))]
    {
        true
    }
}

#[cfg(target_os = "linux")]
fn gstreamer_has_video() -> bool {
    use std::path::PathBuf;
    let mut dirs: Vec<PathBuf> = Vec::new();
    for var in ["GST_PLUGIN_SYSTEM_PATH_1_0", "GST_PLUGIN_PATH_1_0", "GST_PLUGIN_SYSTEM_PATH", "GST_PLUGIN_PATH"] {
        if let Some(v) = std::env::var_os(var) {
            dirs.extend(std::env::split_paths(&v));
        }
    }
    for d in [
        "/usr/lib/x86_64-linux-gnu/gstreamer-1.0",
        "/usr/lib/aarch64-linux-gnu/gstreamer-1.0",
        "/usr/lib64/gstreamer-1.0",
        "/usr/lib/gstreamer-1.0",
        "/usr/local/lib/gstreamer-1.0",
        "/usr/local/lib64/gstreamer-1.0",
    ] {
        dirs.push(PathBuf::from(d));
    }
    let has = |name: &str| dirs.iter().any(|d| d.join(name).is_file());
    // autoaudiosink (gst-plugins-good), the MP4 demuxer (good), and any H.264 decoder
    has("libgstautodetect.so")
        && has("libgstisomp4.so")
        && ["libgstlibav.so", "libgstopenh264.so", "libgstva.so", "libgstvaapi.so", "libgstnvcodec.so", "libgstfluh264dec.so"].iter().any(|n| has(n))
}

#[tauri::command]
async fn serial_ports() -> Result<Vec<serial::PortRow>, String> {
    let r = tauri::async_runtime::spawn_blocking(serial::list).await.map_err(|e| e.to_string()).and_then(|r| r);
    debug::result("serial_ports", &r);
    r
}

#[tauri::command]
async fn ble_scan_start(app: State<'_, App>) -> Result<(), String> {
    let r = app.central.scan_start().await;
    debug::result("ble_scan_start", &r);
    r
}

#[tauri::command]
async fn ble_devices(app: State<'_, App>) -> Result<Vec<ble::BleRow>, String> {
    let r = app.central.devices().await;
    debug::result("ble_devices", &r);
    r
}

#[tauri::command]
async fn ble_scan_stop(app: State<'_, App>) -> Result<(), String> {
    let r = app.central.scan_stop().await;
    debug::result("ble_scan_stop", &r);
    r
}

#[tauri::command]
async fn transport_open(
    app: State<'_, App>,
    kind: String,
    id: String,
    events: Channel<InvokeResponseBody>,
) -> Result<Opened, String> {
    debug::line(&format!("transport_open {kind} {id}"));
    let r = open_transport(&app, kind, id, events).await;
    debug::result("transport_open", &r.as_ref().map(|o| (&o.label, o.baud)).map_err(|e| e.clone()));
    r
}

async fn open_transport(
    app: &State<'_, App>,
    kind: String,
    id: String,
    events: Channel<InvokeResponseBody>,
) -> Result<Opened, String> {
    app.shut().await;
    let (open, opened) = match kind.as_str() {
        "cable" => {
            let base = ferrite_console_core::timing::CABLE_BAUD;
            let s = tauri::async_runtime::spawn_blocking(move || serial::SerialLink::open(&id, base, sink(events)))
                .await
                .map_err(|e| e.to_string())??;
            let opened = Opened { label: s.label.clone(), baud: Some(s.baud()) };
            (Open::Serial(s), opened)
        }
        "bluetooth" => {
            let b = app.central.open(&id, sink(events)).await?;
            let opened = Opened { label: b.label.clone(), baud: None };
            (Open::Ble(b), opened)
        }
        other => return Err(format!("No native transport for {other}.")),
    };
    *app.open.lock().await = Some(open);
    Ok(opened)
}

#[tauri::command]
async fn transport_write(app: State<'_, App>, bytes: Vec<u8>) -> Result<(), String> {
    let r = match app.open.lock().await.as_ref() {
        Some(Open::Serial(s)) => s.write(&bytes),
        Some(Open::Ble(b)) => b.write(&bytes).await,
        None => Err("Not connected.".into()),
    };
    if debug::on() {
        debug::result(&format!("transport_write {} B", bytes.len()), &r);
    }
    r
}

#[tauri::command]
async fn transport_set_baud(app: State<'_, App>, rate: u32) -> Result<(), String> {
    let r = match app.open.lock().await.as_ref() {
        Some(Open::Serial(s)) => s.set_baud(rate),
        _ => Err("Only the cable has a rate.".into()),
    };
    debug::result(&format!("transport_set_baud {rate}"), &r);
    r
}

/// LINK-15.1: Bluetooth's speed unlock (FF31; only that shape is ever written: `ble::is_unlock`).
#[tauri::command]
async fn transport_unlock(app: State<'_, App>, token: Vec<u8>) -> Result<(), String> {
    match app.open.lock().await.as_ref() {
        Some(Open::Ble(b)) => b.unlock(&token).await,
        _ => Err("Only Bluetooth has a speed unlock.".into()),
    }
}

#[tauri::command]
async fn transport_close(app: State<'_, App>) -> Result<(), String> {
    debug::line("transport_close");
    app.shut().await;
    Ok(())
}

/// A "download" in the desktop app (the webview drops `<a download>` links: CHIRP export did nothing, Nov 16, 2026):
/// the bytes to the user's Downloads folder under `x-name`, as a browser saves one (" (1)", " (2)" ... when the name
/// is taken), with no dialog, read back. The path.
#[tauri::command]
async fn save_download(app: tauri::AppHandle, request: tauri::ipc::Request<'_>) -> Result<String, String> {
    let name = request.headers().get("x-name").and_then(|v| v.to_str().ok()).unwrap_or("ferrite.bin");
    let name = std::path::Path::new(name).file_name().and_then(|n| n.to_str()).unwrap_or("ferrite.bin").to_string();
    let r = save_download_to(&app, request.body(), &name);
    debug::result(&format!("save_download {name}"), &r);
    r
}

/// The file's bytes: raw (the IPC's custom protocol), or the JSON array the postMessage fallback sends (Linux, when
/// WebKitGTK refuses the custom protocol: a backup before a write failed "(undefined)" on Linux Mint, Nov 24, 2026).
fn body_bytes(body: &tauri::ipc::InvokeBody) -> Result<std::borrow::Cow<'_, [u8]>, String> {
    use std::borrow::Cow;
    match body {
        tauri::ipc::InvokeBody::Raw(b) => Ok(Cow::Borrowed(b.as_slice())),
        tauri::ipc::InvokeBody::Json(v) => json_bytes(v).map(Cow::Owned).ok_or_else(|| "No file bytes (the message held no byte array).".to_string()),
    }
}

/// A byte array as JSON: `[1, 2, 3]`, or a typed array's `{"0": 1, "1": 2}`.
fn json_bytes(v: &serde_json::Value) -> Option<Vec<u8>> {
    let byte = |x: &serde_json::Value| x.as_u64().filter(|&n| n <= 255).map(|n| n as u8);
    match v {
        serde_json::Value::Array(a) => a.iter().map(byte).collect(),
        serde_json::Value::Object(m) => (0..m.len()).map(|i| m.get(&i.to_string()).and_then(byte)).collect(),
        _ => None,
    }
}

/// The Downloads folder: the system's (XDG on Linux), else `~/Downloads`.
fn downloads(app: &tauri::AppHandle) -> Result<std::path::PathBuf, String> {
    use tauri::Manager;
    app.path().download_dir().or_else(|e| app.path().home_dir().map(|h| h.join("Downloads")).map_err(|_| format!("No Downloads folder: {e}.{}", root_note(as_root()))))
}

/// A file that didn't make it, in words the owner can act on: the path, the system's reason, and what to do when it's
/// a permission or Console runs as root (a Linux user ran it with sudo for the cable, and a write stopped at "the
/// backup read failed" with no reason, Nov 24, 2026).
fn file_error(what: &str, path: &std::path::Path, e: &std::io::Error) -> String {
    file_error_as(what, path, e, as_root())
}

fn file_error_as(what: &str, path: &std::path::Path, e: &std::io::Error, root: bool) -> String {
    let (verb, back) = what.split_once(' ').map_or((what, ""), |(v, b)| (v, b));
    let back = if back.is_empty() { String::new() } else { format!(" {back}") };
    let mut out = format!("Couldn't {verb} {}{back}: {e}.", path.display());
    if e.kind() == std::io::ErrorKind::PermissionDenied && !root {
        out.push_str(" Your user may not write in that folder: check its permissions.");
    }
    out.push_str(&root_note(root));
    out
}

/// What to say when Console runs as root (Linux, with sudo): its Downloads is root's, and the cable needs no root.
fn root_note(root: bool) -> String {
    if root {
        " Cementite Console is running as root: run it as your own user instead. For the cable, add yourself to the \
         dialout group (sudo usermod -aG dialout $USER), then log out and back in."
            .into()
    } else {
        String::new()
    }
}

/// Whether Console runs as root (Linux: the effective user ID in /proc/self/status is 0).
fn as_root() -> bool {
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        let uids = status.lines().find_map(|l| l.strip_prefix("Uid:")).unwrap_or("");
        return uids.split_whitespace().nth(1) == Some("0");
    }
    #[allow(unreachable_code)]
    false
}

fn save_download_to(app: &tauri::AppHandle, body: &tauri::ipc::InvokeBody, name: &str) -> Result<String, String> {
    let bytes = body_bytes(body)?;
    let dir = downloads(app)?;
    std::fs::create_dir_all(&dir).map_err(|e| file_error("make", &dir, &e))?;
    let path = free_name(&dir, name);
    std::fs::write(&path, &bytes).map_err(|e| file_error("save", &path, &e))?;
    let back = std::fs::read(&path).map_err(|e| file_error("read back", &path, &e))?;
    if back != *bytes {
        return Err(format!("{} doesn't read back as written.", path.display()));
    }
    Ok(path.display().to_string())
}

/// `name` in `dir`, or "stem (1).ext", "stem (2).ext" ... when it's taken.
fn free_name(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = name.rsplit_once('.').map_or((name, String::new()), |(s, e)| (s, format!(".{e}")));
    (1..).map(|k| dir.join(format!("{stem} ({k}){ext}"))).find(|p| !p.exists()).unwrap()
}

/// An https link opened in the system's browser (the webview opens no links of its own: the update notice's
/// "Console 0.9.4 available" and the user guide did nothing, Nov 17, 2026). https only: no other scheme, no files.
#[tauri::command]
fn open_url(url: String) -> Result<(), String> {
    if !url.starts_with("https://") || url.chars().any(|c| c.is_control() || c == ' ' || c == '"') {
        return Err("only https links".into());
    }
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg(&url).spawn();
    #[cfg(target_os = "windows")]
    let r = std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", &url]).spawn();
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    let r = std::process::Command::new("xdg-open").arg(&url).spawn();
    r.map(|_| ()).map_err(|e| format!("couldn't open the browser: {e}"))
}

#[tauri::command]
async fn save_file(request: tauri::ipc::Request<'_>) -> Result<Option<String>, String> {
    let r = save_file_to(&request).await;
    debug::result("save_file", &r);
    r
}

async fn save_file_to(request: &tauri::ipc::Request<'_>) -> Result<Option<String>, String> {
    let bytes = body_bytes(request.body())?;
    let name = request.headers().get("x-name").and_then(|v| v.to_str().ok()).unwrap_or("backup.bin").to_string();
    let Some(f) = rfd::AsyncFileDialog::new().set_file_name(&name).save_file().await else {
        return Ok(None);
    };
    let path = f.path().to_path_buf();
    std::fs::write(&path, &bytes).map_err(|e| file_error("save", &path, &e))?;
    // Read back: the page only goes on when the file on disk is the backup.
    let back = std::fs::read(&path).map_err(|e| file_error("read back", &path, &e))?;
    if back != *bytes {
        return Err(format!("{} doesn't read back as written.", path.display()));
    }
    Ok(Some(path.display().to_string()))
}

/// The debug switch (debug.rs): whether it's on, and the log file, for the webview.
#[tauri::command]
fn debug_state() -> Option<String> {
    debug::path()
}

/// A line from the webview into the debug log (its errors, the connect steps); nothing when debug is off.
#[tauri::command]
fn debug_log(line: String) {
    debug::line(&format!("ui: {line}"));
}

/// The core's protocol version, so the shell is known to link the same core the web build runs.
#[tauri::command]
fn core_protocol() -> u8 {
    ferrite_console_core::link::PROTOCOL
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(App::default())
        // UPD-26: Console's own updates (the page checks only once the releases are public: updates.ts)
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        // The window fits the screen it opens on (a 14" MacBook is ~1512 x 945 points): 90 % of its height, up to
        // 1440 wide, centred. The config's size is only the fallback.
        .setup(|app| {
            use tauri::Manager;
            debug::header();
            if let Some(w) = app.get_webview_window("main") {
                if debug::on() {
                    w.open_devtools();
                }
                if let Ok(Some(m)) = w.current_monitor() {
                    let s = m.size().to_logical::<f64>(m.scale_factor());
                    let size = tauri::LogicalSize::new((s.width * 0.9).min(1440.0), (s.height * 0.9).min(1100.0));
                    let _ = w.set_size(size);
                    let _ = w.center();
                }
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            locate::here,
            serial_ports,
            ble_scan_start,
            transport_unlock,
            ble_devices,
            ble_scan_stop,
            transport_open,
            transport_write,
            transport_set_baud,
            transport_close,
            core_protocol,
            debug_state,
            debug_log,
            save_file,
            save_download,
            open_url,
            media_ok
        ])
        .run(tauri::generate_context!())
        .expect("error while running Ferrite Console");
}

#[cfg(test)]
mod tests {
    use super::{file_error_as, json_bytes};
    use std::io::{Error, ErrorKind};
    use std::path::Path;

    /// A save that fails names the path and the system's reason; a permission says what to check; as root, says to
    /// run as one's own user with the dialout group for the cable.
    #[test]
    fn file_errors_say_why_and_what_next() {
        let p = Path::new("/home/a/Downloads/radio-backup.json");
        let e = Error::new(ErrorKind::PermissionDenied, "Permission denied (os error 13)");
        let m = file_error_as("save", p, &e, false);
        assert!(
            m.starts_with("Couldn't save /home/a/Downloads/radio-backup.json: Permission denied (os error 13)."),
            "{m}"
        );
        assert!(m.contains("check its permissions"), "{m}");
        assert!(!m.contains("root"), "{m}");

        let m = file_error_as("read back", p, &Error::new(ErrorKind::NotFound, "gone"), false);
        assert_eq!(m, "Couldn't read /home/a/Downloads/radio-backup.json back: gone.");

        let m = file_error_as("save", Path::new("/root/Downloads/x.json"), &Error::other("disk full"), true);
        assert!(m.starts_with("Couldn't save /root/Downloads/x.json: disk full."), "{m}");
        assert!(m.contains("running as root") && m.contains("usermod -aG dialout $USER"), "{m}");
    }

    /// The postMessage fallback's byte arrays: a plain array or a typed array's object; anything else, or a number past
    /// a byte, is no file.
    #[test]
    fn json_bytes_both_shapes() {
        assert_eq!(json_bytes(&serde_json::json!([1, 2, 255])), Some(vec![1, 2, 255]));
        assert_eq!(json_bytes(&serde_json::json!({"0": 7, "1": 8})), Some(vec![7, 8]));
        assert_eq!(json_bytes(&serde_json::json!([])), Some(vec![]));
        assert_eq!(json_bytes(&serde_json::json!([256])), None);
        assert_eq!(json_bytes(&serde_json::json!({"1": 7})), None, "a gap");
        assert_eq!(json_bytes(&serde_json::json!("abc")), None);
    }
}
