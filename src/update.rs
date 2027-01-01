//! Self-update from the latest GitHub release, on a background thread.
//!
//! A build knows its version and the commit it was built from (SLIPTIME_COMMIT, set by
//! build.rs from CI's GITHUB_SHA). The latest release counts as an update when its version
//! is higher, or the same version was rebuilt from another commit (a release republished
//! under the same tag). The asset for this build is downloaded, checked against the
//! release's SHA256SUMS.txt, put in place of the running program, and started.
//!
//! Automatic mode checks in the background (the app decides when), downloads and verifies
//! a found update quietly and keeps it staged; the app swaps it in only while nothing is
//! running and nobody is using the window.

use crate::menu::Upd;
use std::sync::Mutex;

const API: &str = "https://api.github.com/repos/FORHARK369/sliptime";
const AGENT: &str = "SlipTime-updater";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const COMMIT: &str = env!("SLIPTIME_COMMIT");

#[derive(Clone)]
struct Release {
    page: String,
    asset_url: String,
    size: u64,
    sums_url: String,
}

static STATE: Mutex<(Upd, Option<Release>)> = Mutex::new((Upd::Idle, None));
/// verified download waiting for a quiet moment
static STAGED: Mutex<Option<Vec<u8>>> = Mutex::new(None);
/// outcome of the last background check, not yet picked up: reached the server or not
static AUTO_DONE: Mutex<Option<bool>> = Mutex::new(None);
/// the window is hidden: the new instance starts in the tray too
static HIDDEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_hidden(on: bool) {
    HIDDEN.store(on, std::sync::atomic::Ordering::Relaxed);
}

fn relaunch_args() -> Vec<&'static str> {
    let mut a = vec!["--updated"];
    if HIDDEN.load(std::sync::atomic::Ordering::Relaxed) {
        a.push("--tray");
    }
    a
}

/// A verified update is staged.
pub fn staged() -> bool {
    STAGED.lock().is_ok_and(|g| g.is_some())
}

/// Background check finished since last asked: Some(reached the server).
pub fn take_auto_done() -> Option<bool> {
    AUTO_DONE.lock().ok()?.take()
}

/// Quiet check; an update found is downloaded and verified (when it can be put in place)
/// and staged. Nothing happens while a manual check or install is under way.
pub fn auto_check(wake: Hook) {
    if !matches!(state(), Upd::Idle | Upd::UpToDate | Upd::Error) || staged() {
        return;
    }
    std::thread::spawn(move || {
        let ok = match check() {
            Ok(Some(rel)) => {
                if let Ok(mut g) = STATE.lock() {
                    *g = (Upd::Available, Some(rel.clone()));
                }
                if replaceable() {
                    if let Ok(data) = fetch(&rel, None) {
                        if let Ok(mut st) = STAGED.lock() {
                            *st = Some(data);
                        }
                    }
                }
                true
            }
            Ok(None) => true,
            Err(_) => false,
        };
        if let Ok(mut d) = AUTO_DONE.lock() {
            *d = Some(ok);
        }
        wake();
    });
}

/// Put the staged update in place and start it. True when the new instance is on its way
/// (the caller then quits).
pub fn apply_staged() -> bool {
    let Some(data) = STAGED.lock().ok().and_then(|mut g| g.take()) else { return false };
    let ok = swap(&data, &relaunch_args()).is_ok();
    if ok {
        set(Upd::Restarting);
    }
    ok
}

type Hook = Box<dyn Fn() + Send>;

/// Current state for the menu's icon.
pub fn state() -> Upd {
    STATE.lock().map(|g| g.0).unwrap_or(Upd::Error)
}

fn set(s: Upd) {
    if let Ok(mut g) = STATE.lock() {
        g.0 = s;
    }
}

/// The asset this build updates from.
fn asset_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "SlipTime-macOS.zip"
    } else if cfg!(feature = "gpu") {
        "SlipTime-GPU.exe"
    } else {
        "SlipTime.exe"
    }
}

/// The update button: check, or install what a check found. `wake` repaints the menu,
/// `quit` ends this process once the new one is on its way.
pub fn click(wake: Hook, quit: Hook) {
    let st = state();
    match st {
        Upd::Idle | Upd::UpToDate | Upd::Error => {
            set(Upd::Checking);
            std::thread::spawn(move || {
                let r = check();
                if let Ok(mut g) = STATE.lock() {
                    *g = match r {
                        Ok(Some(rel)) => (Upd::Available, Some(rel)),
                        Ok(None) => (Upd::UpToDate, None),
                        Err(_) => (Upd::Error, None),
                    };
                }
                wake();
            });
        }
        Upd::Available => {
            let Some(rel) = STATE.lock().ok().and_then(|g| g.1.clone()) else { return };
            set(Upd::Downloading(0.0));
            std::thread::spawn(move || {
                let staged = STAGED.lock().ok().and_then(|mut g| g.take());
                let r = match staged {
                    Some(data) => swap(&data, &relaunch_args()).map_err(|_| Fallback::Failed),
                    None => install(&rel, &wake),
                };
                match r {
                    Ok(()) => {
                        set(Upd::Restarting);
                        wake();
                        quit();
                    }
                    Err(Fallback::Page) => {
                        open_page(&rel.page);
                        set(Upd::Available);
                    }
                    Err(Fallback::Failed) => set(Upd::Error),
                }
                wake();
            });
        }
        _ => {}
    }
}

fn parse_version(v: &str) -> (u32, u32, u32) {
    let mut it = v.trim_start_matches('v').split(['.', '-']).map(|p| p.parse::<u32>().unwrap_or(0));
    (it.next().unwrap_or(0), it.next().unwrap_or(0), it.next().unwrap_or(0))
}

/// The latest release when it is newer than this build.
fn check() -> Result<Option<Release>, ()> {
    let body = http::get(&format!("{API}/releases/latest"), "application/vnd.github+json", &mut |_, _| {})?;
    let j: serde_json::Value = serde_json::from_slice(&body).map_err(|_| ())?;
    let tag = j["tag_name"].as_str().ok_or(())?;
    let assets = j["assets"].as_array().ok_or(())?;
    let find = |name: &str| assets.iter().find(|a| a["name"].as_str() == Some(name));
    let asset = find(asset_name()).ok_or(())?;
    let sums = find("SHA256SUMS.txt").ok_or(())?;
    let (latest, mine) = (parse_version(tag), parse_version(VERSION));
    let newer = if latest != mine {
        latest > mine
    } else if COMMIT == "dev" {
        false
    } else {
        let sha = http::get(&format!("{API}/commits/{tag}"), "application/vnd.github.sha", &mut |_, _| {})?;
        let sha = String::from_utf8_lossy(&sha).trim().to_string();
        sha.len() >= 7 && !sha.eq_ignore_ascii_case(COMMIT)
    };
    if !newer {
        return Ok(None);
    }
    let s = |v: &serde_json::Value| v.as_str().map(str::to_string).ok_or(());
    Ok(Some(Release {
        page: s(&j["html_url"])?,
        asset_url: s(&asset["browser_download_url"])?,
        size: asset["size"].as_u64().unwrap_or(0),
        sums_url: s(&sums["browser_download_url"])?,
    }))
}

enum Fallback {
    /// can not replace the program in place: the release page is opened instead
    Page,
    Failed,
}

/// Download, verify and swap in the new program, then start it.
fn install(rel: &Release, wake: &Hook) -> Result<(), Fallback> {
    if !replaceable() {
        return Err(Fallback::Page);
    }
    let data = fetch(rel, Some(wake))?;
    swap(&data, &relaunch_args()).map_err(|_| Fallback::Failed)
}

/// The release's asset for this build, checked against its SHA256SUMS.txt. With `wake`,
/// progress shows on the button.
fn fetch(rel: &Release, wake: Option<&Hook>) -> Result<Vec<u8>, Fallback> {
    let sums = http::get(&rel.sums_url, "application/octet-stream", &mut |_, _| {}).map_err(|_| Fallback::Failed)?;
    let sums = String::from_utf8_lossy(&sums);
    let want = sums
        .lines()
        .filter_map(|l| l.split_once(char::is_whitespace))
        .find(|(_, name)| name.trim().trim_start_matches('*') == asset_name())
        .map(|(h, _)| h.trim().to_ascii_lowercase())
        .ok_or(Fallback::Failed)?;
    let mut last = 0.0f32;
    let mut progress = |got: u64, total: u64| {
        let Some(wake) = wake else { return };
        let total = if total > 0 { total } else { rel.size };
        let f = if total > 0 { (got as f32 / total as f32).min(1.0) } else { 0.0 };
        if f - last >= 0.01 || f >= 1.0 {
            last = f;
            set(Upd::Downloading(f));
            wake();
        }
    };
    let data = http::get(&rel.asset_url, "application/octet-stream", &mut progress).map_err(|_| Fallback::Failed)?;
    if hex(&sha256(&data)) != want {
        return Err(Fallback::Failed);
    }
    Ok(data)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Second start after an update: wait for the old process to go, then tidy up after it.
pub fn after_update() {
    if std::env::args().any(|a| a == "--updated") {
        crate::platform::wait_previous_exit(std::time::Duration::from_secs(10));
    }
    #[cfg(windows)]
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::fs::remove_file(old_path(&exe));
    }
}

#[cfg(windows)]
fn old_path(exe: &std::path::Path) -> std::path::PathBuf {
    let mut o = exe.as_os_str().to_owned();
    o.push(".old");
    o.into()
}

#[cfg(windows)]
fn replaceable() -> bool {
    std::env::current_exe().is_ok()
}

/// The running exe can be renamed (not deleted) on Windows: move it aside, write the new
/// one in its place, start it. Any failure puts the old one back.
#[cfg(windows)]
fn swap(data: &[u8], args: &[&str]) -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    let old = old_path(&exe);
    let _ = std::fs::remove_file(&old);
    std::fs::rename(&exe, &old)?;
    let put = std::fs::write(&exe, data).and_then(|_| std::process::Command::new(&exe).args(args).spawn().map(|_| ()));
    if let Err(e) = put {
        let _ = std::fs::remove_file(&exe);
        let _ = std::fs::rename(&old, &exe);
        return Err(e);
    }
    Ok(())
}

#[cfg(windows)]
fn open_page(url: &str) {
    let _ = std::process::Command::new("explorer").arg(url).spawn();
}

/// The .app bundle this program runs from, when there is one we may replace.
#[cfg(target_os = "macos")]
fn bundle() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let app = exe.ancestors().nth(3)?.to_path_buf();
    if app.extension().and_then(|e| e.to_str()) != Some("app") {
        return None;
    }
    // the folder holding the bundle must take a new entry (swap by rename)
    let probe = app.parent()?.join(".sliptime-update-probe");
    std::fs::write(&probe, b"").ok()?;
    let _ = std::fs::remove_file(&probe);
    Some(app)
}

#[cfg(target_os = "macos")]
fn replaceable() -> bool {
    bundle().is_some()
}

/// Unpack the zip next to the bundle, swap the two bundles by rename, start the new one.
#[cfg(target_os = "macos")]
fn swap(data: &[u8], args: &[&str]) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    use std::process::Command;
    let app = bundle().ok_or_else(|| Error::from(ErrorKind::PermissionDenied))?;
    let dir = app.parent().ok_or_else(|| Error::from(ErrorKind::NotFound))?;
    let tmp = dir.join(".SlipTime-update");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp)?;
    let zip = tmp.join("SlipTime-macOS.zip");
    std::fs::write(&zip, data)?;
    let ok = Command::new("/usr/bin/ditto").arg("-x").arg("-k").arg(&zip).arg(&tmp).status()?.success();
    let new = tmp.join("SlipTime.app");
    if !ok || !new.join("Contents/MacOS/SlipTime").exists() {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(Error::from(ErrorKind::InvalidData));
    }
    let old = tmp.join("SlipTime-old.app");
    std::fs::rename(&app, &old)?;
    if let Err(e) = std::fs::rename(&new, &app) {
        let _ = std::fs::rename(&old, &app);
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(e);
    }
    let _ = std::fs::remove_dir_all(&tmp);
    Command::new("/usr/bin/open").arg("-n").arg(&app).arg("--args").args(args).spawn()?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn open_page(url: &str) {
    let _ = std::process::Command::new("/usr/bin/open").arg(url).spawn();
}

// ------------------------------------------------------------ HTTP

#[cfg(windows)]
mod http {
    use windows_sys::Win32::Networking::WinHttp::*;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct H(*mut core::ffi::c_void);
    impl Drop for H {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { WinHttpCloseHandle(self.0) };
            }
        }
    }

    /// GET over HTTPS with WinHTTP (system proxy, redirects followed). `progress(got, total)`.
    pub fn get(url: &str, accept: &str, progress: &mut dyn FnMut(u64, u64)) -> Result<Vec<u8>, ()> {
        unsafe {
            let w = wide(url);
            let mut c = URL_COMPONENTS { dwStructSize: std::mem::size_of::<URL_COMPONENTS>() as u32, ..Default::default() };
            c.dwHostNameLength = u32::MAX;
            c.dwUrlPathLength = u32::MAX;
            c.dwExtraInfoLength = u32::MAX;
            if WinHttpCrackUrl(w.as_ptr(), 0, 0, &mut c) == 0 || c.lpszHostName.is_null() {
                return Err(());
            }
            let host: Vec<u16> = std::slice::from_raw_parts(c.lpszHostName, c.dwHostNameLength as usize).iter().copied().chain(std::iter::once(0)).collect();
            let mut path: Vec<u16> = std::slice::from_raw_parts(c.lpszUrlPath, c.dwUrlPathLength as usize).to_vec();
            if !c.lpszExtraInfo.is_null() {
                path.extend_from_slice(std::slice::from_raw_parts(c.lpszExtraInfo, c.dwExtraInfoLength as usize));
            }
            path.push(0);
            let agent = wide(super::AGENT);
            let s = H(WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, std::ptr::null(), std::ptr::null(), 0));
            if s.0.is_null() {
                return Err(());
            }
            WinHttpSetTimeouts(s.0, 10_000, 10_000, 15_000, 30_000);
            let conn = H(WinHttpConnect(s.0, host.as_ptr(), c.nPort, 0));
            if conn.0.is_null() {
                return Err(());
            }
            let verb = wide("GET");
            let req = H(WinHttpOpenRequest(conn.0, verb.as_ptr(), path.as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null(), WINHTTP_FLAG_SECURE));
            if req.0.is_null() {
                return Err(());
            }
            let hdr = wide(&format!("Accept: {accept}\r\n"));
            WinHttpAddRequestHeaders(req.0, hdr.as_ptr(), u32::MAX, WINHTTP_ADDREQ_FLAG_ADD);
            if WinHttpSendRequest(req.0, std::ptr::null(), 0, std::ptr::null(), 0, 0, 0) == 0 || WinHttpReceiveResponse(req.0, std::ptr::null_mut()) == 0 {
                return Err(());
            }
            let num = |q: u32| {
                let (mut v, mut n) = (0u32, 4u32);
                let ok = WinHttpQueryHeaders(req.0, q | WINHTTP_QUERY_FLAG_NUMBER, std::ptr::null(), &mut v as *mut u32 as _, &mut n, std::ptr::null_mut()) != 0;
                ok.then_some(v)
            };
            if num(WINHTTP_QUERY_STATUS_CODE) != Some(200) {
                return Err(());
            }
            let total = num(WINHTTP_QUERY_CONTENT_LENGTH).unwrap_or(0) as u64;
            let mut out = Vec::with_capacity(total.min(64 << 20) as usize);
            loop {
                let mut avail = 0u32;
                if WinHttpQueryDataAvailable(req.0, &mut avail) == 0 {
                    return Err(());
                }
                if avail == 0 {
                    break;
                }
                let at = out.len();
                out.resize(at + avail as usize, 0);
                let mut read = 0u32;
                if WinHttpReadData(req.0, out[at..].as_mut_ptr() as _, avail, &mut read) == 0 {
                    return Err(());
                }
                out.truncate(at + read as usize);
                progress(out.len() as u64, total);
                if out.len() > 256 << 20 {
                    return Err(());
                }
            }
            Ok(out)
        }
    }
}

#[cfg(target_os = "macos")]
mod http {
    /// GET with the system curl into a temp file (polled for progress).
    pub fn get(url: &str, accept: &str, progress: &mut dyn FnMut(u64, u64)) -> Result<Vec<u8>, ()> {
        let tmp = std::env::temp_dir().join(format!("sliptime-dl-{}", std::process::id()));
        let mut child = std::process::Command::new("/usr/bin/curl")
            .args(["-fsSL", "--max-time", "600", "-A", super::AGENT, "-H"])
            .arg(format!("Accept: {accept}"))
            .arg("-o")
            .arg(&tmp)
            .arg(url)
            .spawn()
            .map_err(|_| ())?;
        let ok = loop {
            match child.try_wait() {
                Ok(Some(st)) => break st.success(),
                Ok(None) => {
                    let got = std::fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
                    progress(got, 0);
                    std::thread::sleep(std::time::Duration::from_millis(150));
                }
                Err(_) => break false,
            }
        };
        let data = if ok { std::fs::read(&tmp).map_err(|_| ()) } else { Err(()) };
        let _ = std::fs::remove_file(&tmp);
        if let Ok(d) = &data {
            progress(d.len() as u64, d.len() as u64);
        }
        data
    }
}

// ------------------------------------------------------------ SHA-256 (FIPS 180-4)

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74,
    0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d,
    0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e,
    0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5,
    0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let bits = (data.len() as u64).wrapping_mul(8);
    let mut tail = data[data.len() / 64 * 64..].to_vec();
    tail.push(0x80);
    while tail.len() % 64 != 56 {
        tail.push(0);
    }
    tail.extend_from_slice(&bits.to_be_bytes());
    for block in data[..data.len() / 64 * 64].chunks_exact(64).chain(tail.chunks_exact(64)) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([block[4 * i], block[4 * i + 1], block[4 * i + 2], block[4 * i + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [t1.wrapping_add(t2), v[0], v[1], v[2], v[3].wrapping_add(t1), v[4], v[5], v[6]];
        }
        for i in 0..8 {
            h[i] = h[i].wrapping_add(v[i]);
        }
    }
    let mut out = [0u8; 32];
    for i in 0..8 {
        out[4 * i..4 * i + 4].copy_from_slice(&h[i].to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_known() {
        assert_eq!(hex(&sha256(b"")), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(hex(&sha256(b"abc")), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let m = vec![b'a'; 1_000_000];
        assert_eq!(hex(&sha256(&m)), "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0");
    }

    #[test]
    fn versions() {
        assert!(parse_version("v1.10.0") > parse_version("1.9.3"));
        assert_eq!(parse_version("v1.2.0"), (1, 2, 0));
    }
}
