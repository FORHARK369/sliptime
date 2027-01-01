//! macOS glue. The window handle passed around is winit's NSView. Frames are presented as a
//! CGImage on a layer of our own above an NSVisualEffectView (the vibrancy backdrop); the
//! view's own layer clips both to rounded corners. Screen coordinates follow winit's: top-left
//! origin at the main display, points scaled by the backing scale factor.

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, Sel};
use objc2::{define_class, msg_send, sel, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication, NSAutoresizingMaskOptions, NSColor,
    NSColorSpace, NSEvent, NSResponder, NSScreen, NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState,
    NSVisualEffectView, NSWindow, NSWindowCollectionBehavior, NSWindowOrderingMode,
};
use objc2_core_foundation::{CFData, CFRetained};
use objc2_core_graphics::{
    kCGColorSpaceSRGB, CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGDisplayPixelsHigh, CGImage, CGMainDisplayID,
};
use objc2_foundation::{NSLocale, NSObject, NSPoint, NSRect, NSSize};
use objc2_quartz_core::{CAAutoresizingMask, CALayer, CATransaction};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, Ordering};

/// Corner radius of framed windows (the mini clock draws its own).
const RADIUS: f64 = 10.0;

define_class!(
    /// The vibrancy backdrop. Never the target of a click: the mouse goes to winit's view.
    #[unsafe(super(NSVisualEffectView, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "SlipTimeBackdrop"]
    struct Backdrop;

    impl Backdrop {
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _p: NSPoint) -> *mut NSView {
            std::ptr::null_mut()
        }
    }
);

struct Frame {
    content: Retained<CALayer>,
    backdrop: Option<Retained<Backdrop>>,
    bare: bool,
    size: (usize, usize),
}

thread_local! {
    static FRAMES: RefCell<HashMap<isize, Frame>> = RefCell::new(HashMap::new());
    static SRGB: Option<CFRetained<CGColorSpace>> = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }));
}

static MAIN: AtomicIsize = AtomicIsize::new(0);
static INSET: AtomicI32 = AtomicI32::new(0);
static WIDE_BAND: AtomicBool = AtomicBool::new(false);

fn mtm() -> Option<MainThreadMarker> {
    MainThreadMarker::new()
}

fn view<'a>(h: isize) -> Option<&'a NSView> {
    // the views are winit's and live as long as their windows
    unsafe { (h as *const NSView).as_ref() }
}

fn window(h: isize) -> Option<Retained<NSWindow>> {
    view(h)?.window()
}

fn main_height() -> f64 {
    CGDisplayPixelsHigh(CGMainDisplayID()) as f64
}

/// A rect in points (Cocoa, bottom-left origin) to physical top-left coordinates.
fn to_px(r: NSRect, s: f64) -> (i32, i32, i32, i32) {
    let top = main_height() - (r.origin.y + r.size.height);
    let l = (r.origin.x * s).round() as i32;
    let t = (top * s).round() as i32;
    (l, t, l + (r.size.width * s).round() as i32, t + (r.size.height * s).round() as i32)
}

pub fn hwnd_of(w: &impl HasWindowHandle) -> isize {
    match w.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::AppKit(h)) => h.ns_view.as_ptr() as isize,
        _ => 0,
    }
}

/// Our layers on a fresh window: the content layer (frames land here) above an empty slot
/// for the backdrop, clipped by the view's own layer.
pub fn install_frame(h: isize, bare: bool) {
    let Some(v) = view(h) else { return };
    v.setWantsLayer(true);
    let Some(root) = v.layer() else { return };
    // a closed window's view address can come back for a new one: only a frame whose layer
    // still hangs off this view counts
    let live = FRAMES.with(|f| {
        f.borrow().get(&h).is_some_and(|fr| fr.content.superlayer().is_some_and(|s| Retained::as_ptr(&s) == Retained::as_ptr(&root)))
    });
    if live {
        return;
    }
    let content = CALayer::new();
    content.setFrame(root.bounds());
    content.setAutoresizingMask(CAAutoresizingMask::LayerWidthSizable | CAAutoresizingMask::LayerHeightSizable);
    content.setZPosition(10.0);
    root.addSublayer(&content);
    root.setMasksToBounds(true);
    FRAMES.with(|f| f.borrow_mut().insert(h, Frame { content, backdrop: None, bare: !bare, size: (0, 0) }));
    set_frame(h, bare);
}

/// The window is going away: let go of its layers.
pub fn forget_frame(h: isize) {
    FRAMES.with(|f| f.borrow_mut().remove(&h));
}

pub fn install_hit_test(h: isize, _on_menu: impl Fn(i32, i32) + Send + 'static) {
    MAIN.store(h, Ordering::Relaxed);
    install_frame(h, false);
}

/// Bare (the mini clock): square, no system shadow; it draws its own corners and shadow.
pub fn set_frame(h: isize, bare: bool) {
    let changed = FRAMES.with(|f| {
        let mut f = f.borrow_mut();
        let Some(fr) = f.get_mut(&h) else { return false };
        let c = fr.bare != bare;
        fr.bare = bare;
        c
    });
    if !changed {
        return;
    }
    if let (Some(v), Some(w)) = (view(h), window(h)) {
        if let Some(root) = v.layer() {
            root.setCornerRadius(if bare { 0.0 } else { RADIUS });
        }
        w.setHasShadow(!bare);
        w.invalidateShadow();
    }
}

/// Show a premultiplied BGRA frame.
pub fn present(h: isize, w: usize, hh: usize, buf: &[u32]) {
    if w == 0 || hh == 0 || buf.len() < w * hh {
        return;
    }
    let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, w * hh * 4) };
    let data = CFData::from_bytes(bytes);
    let Some(provider) = CGDataProvider::with_cf_data(Some(&data)) else { return };
    // premultiplied, alpha first, 32-bit little endian = B, G, R, A in memory
    let info = CGBitmapInfo(2 | (2 << 12));
    let img = SRGB.with(|cs| unsafe {
        CGImage::new(w, hh, 8, 32, w * 4, cs.as_deref(), info, Some(&provider), std::ptr::null(), false, CGColorRenderingIntent::RenderingIntentDefault)
    });
    let Some(img) = img else { return };
    let resized = FRAMES.with(|f| {
        let mut f = f.borrow_mut();
        let Some(fr) = f.get_mut(&h) else { return None };
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        let obj = CFRetained::as_ptr(&img).as_ptr() as *const AnyObject;
        unsafe { fr.content.setContents(Some(&*obj)) };
        if let Some(win) = window(h) {
            fr.content.setContentsScale(win.backingScaleFactor());
        }
        CATransaction::commit();
        let r = fr.size != (w, hh) && !fr.bare;
        fr.size = (w, hh);
        Some(r)
    });
    // the system shadow follows the window's shape; recompute it when the size changed
    if resized == Some(true) {
        if let Some(win) = window(h) {
            win.invalidateShadow();
        }
    }
}

/// Returns true when a translucent backdrop is active. kind: 1 = none (mini clock),
/// 2 = the standard look (window-background vibrancy), 3 = glass (HUD vibrancy).
pub fn apply_backdrop(h: isize, dark: bool, kind: i32) -> bool {
    let (Some(v), Some(mtm)) = (view(h), mtm()) else { return false };
    if let Some(w) = v.window() {
        let name = unsafe { if dark { NSAppearanceNameDarkAqua } else { NSAppearanceNameAqua } };
        let ap = NSAppearance::appearanceNamed(name);
        w.setAppearance(ap.as_deref());
    }
    FRAMES.with(|f| {
        let mut f = f.borrow_mut();
        let Some(fr) = f.get_mut(&h) else { return false };
        if kind == 1 {
            if let Some(b) = fr.backdrop.take() {
                b.removeFromSuperview();
            }
            return false;
        }
        let b = fr.backdrop.get_or_insert_with(|| {
            let b: Retained<Backdrop> = unsafe { msg_send![Backdrop::alloc(mtm), initWithFrame: v.bounds()] };
            b.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
            b.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
            b.setState(NSVisualEffectState::Active);
            v.addSubview_positioned_relativeTo(&b, NSWindowOrderingMode::Below, None);
            b
        });
        b.setMaterial(if kind == 3 { NSVisualEffectMaterial::HUDWindow } else { NSVisualEffectMaterial::UnderWindowBackground });
        true
    })
}

/// Click-through (`passthrough`) and whole-window alpha.
pub fn set_layer(h: isize, passthrough: bool, alpha: u8) {
    let Some(w) = window(h) else { return };
    if w.ignoresMouseEvents() != passthrough {
        w.setIgnoresMouseEvents(passthrough);
    }
    let a = alpha as f64 / 255.0;
    if (w.alphaValue() - a).abs() > 0.002 {
        w.setAlphaValue(a);
    }
}

/// The mini clock floats like a widget: it follows you across Spaces and over full-screen
/// apps, stays put through Show Desktop and Mission Control, skips window cycling, and stays
/// on screen when the app is hidden (Hide Others) or loses focus.
pub fn set_spaces(h: isize, all: bool) {
    let Some(w) = window(h) else { return };
    let bits = NSWindowCollectionBehavior::CanJoinAllSpaces
        | NSWindowCollectionBehavior::FullScreenAuxiliary
        | NSWindowCollectionBehavior::Stationary
        | NSWindowCollectionBehavior::IgnoresCycle;
    let cur = w.collectionBehavior();
    let want = if all { cur | bits } else { cur & !bits };
    if want != cur {
        w.setCollectionBehavior(want);
    }
    if w.canHide() == all {
        w.setCanHide(!all);
    }
    if all && w.hidesOnDeactivate() {
        w.setHidesOnDeactivate(false);
    }
}

pub fn set_pinned(_on: bool) {}

pub fn lifted() -> bool {
    false
}

pub fn is_topmost(h: isize) -> bool {
    window(h).is_some_and(|w| w.level() > 0)
}

pub fn set_wide_band(on: bool) {
    WIDE_BAND.store(on, Ordering::Relaxed);
}

pub fn set_hit_inset(px: i32) {
    INSET.store(px.max(0), Ordering::Relaxed);
}

pub fn window_rect(h: isize) -> (i32, i32, i32, i32) {
    match window(h) {
        Some(w) => to_px(w.frame(), w.backingScaleFactor()),
        None => (0, 0, 0, 0),
    }
}

pub fn edge_hit(h: isize, x: i32, y: i32) -> u32 {
    let (mut l, mut t, mut r, mut b) = window_rect(h);
    if h == MAIN.load(Ordering::Relaxed) {
        let i = INSET.load(Ordering::Relaxed);
        if r - l > 4 * i && b - t > 4 * i {
            (l, t, r, b) = (l + i, t + i, r - i, b - i);
        }
    }
    let s = window(h).map_or(1.0, |w| w.backingScaleFactor()) as f32;
    super::edge_code((l, t, r, b), x, y, s, WIDE_BAND.load(Ordering::Relaxed))
}

fn screens() -> Vec<(super::Monitor, NSRect, f64)> {
    let Some(mtm) = mtm() else { return Vec::new() };
    NSScreen::screens(mtm)
        .iter()
        .map(|sc| {
            let s = sc.backingScaleFactor();
            let m = super::Monitor { rect: to_px(sc.frame(), s), work: to_px(sc.visibleFrame(), s), scale: s };
            (m, sc.frame(), s)
        })
        .collect()
}

pub fn monitor_at(x: i32, y: i32) -> super::Monitor {
    let all = screens();
    let dist = |m: &super::Monitor| {
        let (l, t, r, b) = m.rect;
        let dx = (l - x).max(x - r + 1).max(0) as i64;
        let dy = (t - y).max(y - b + 1).max(0) as i64;
        dx * dx + dy * dy
    };
    all.iter()
        .map(|a| a.0)
        .min_by_key(dist)
        .unwrap_or(super::Monitor { rect: (0, 0, 1440, 900), work: (0, 25, 1440, 900), scale: 1.0 })
}

pub fn work_area_at(x: i32, y: i32) -> (i32, i32, i32, i32) {
    monitor_at(x, y).work
}

pub fn cursor_pos() -> (i32, i32) {
    let p = NSEvent::mouseLocation();
    let s = screens()
        .iter()
        .find(|(_, f, _)| p.x >= f.origin.x && p.x <= f.origin.x + f.size.width && p.y >= f.origin.y && p.y <= f.origin.y + f.size.height)
        .map_or(1.0, |a| a.2);
    ((p.x * s).round() as i32, ((main_height() - p.y) * s).round() as i32)
}

thread_local! {
    static SIZE_RULES: std::cell::Cell<Option<(bool, i32, i32)>> = const { std::cell::Cell::new(None) };
}

/// AppKit's own resize limits for the mode: the mini clock gets its minimum and a fixed
/// 2:1 body (inside the aspect range); the full window only the small
/// floor, so shrinking it can still cross into the mini clock (the app switches modes).
pub fn set_size_rules(h: isize, mini: bool, pad: f32) {
    let Some(w) = window(h) else { return };
    let min = crate::sizing::MINI_MIN;
    let key = (mini, min.y as i32, (pad * 4.0) as i32);
    if SIZE_RULES.with(|c| c.get()) == Some(key) {
        return;
    }
    SIZE_RULES.with(|c| c.set(Some(key)));
    let p = pad as f64;
    if mini {
        w.setContentMinSize(NSSize::new(min.x as f64 + 2.0 * p, min.y as f64 + 2.0 * p));
        w.setContentAspectRatio(NSSize::new(min.x as f64 + 2.0 * p, min.y as f64 + 2.0 * p));
    } else {
        // resize increments replace (clear) the aspect ratio
        w.setResizeIncrements(NSSize::new(1.0, 1.0));
        w.setContentMinSize(NSSize::new(96.0, 36.0));
    }
}

/// No live resize hook here: the app checks the mode after each resize.
pub fn take_size_flip() -> Option<bool> {
    None
}

pub fn live_sizing() -> bool {
    false
}

/// Seconds since the last keyboard or mouse input in the session.
pub fn idle_secs() -> u64 {
    extern "C" {
        fn CGEventSourceSecondsSinceLastEventType(state: i32, ty: u32) -> f64;
    }
    // combined session state, any input event type
    let s = unsafe { CGEventSourceSecondsSinceLastEventType(0, u32::MAX) };
    if s.is_finite() && s > 0.0 {
        s as u64
    } else {
        0
    }
}

pub fn mouse_down() -> bool {
    NSEvent::pressedMouseButtons() != 0
}

pub fn force_foreground(h: isize) {
    if let Some(mtm) = mtm() {
        #[allow(deprecated)]
        NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
    }
    if let Some(w) = window(h) {
        w.makeKeyAndOrderFront(None);
    }
}

/// Pull the window back onto a screen when (almost) none of it is on one.
pub fn ensure_onscreen(h: isize) {
    let Some(w) = window(h) else { return };
    let (l, t, r, b) = window_rect(h);
    if r <= l || b <= t {
        return;
    }
    let (wl, wt, wr, wb) = work_area_at((l + r) / 2, (t + b) / 2);
    let vis_w = r.min(wr) - l.max(wl);
    let vis_h = b.min(wb) - t.max(wt);
    if vis_w >= 40.min(r - l) && vis_h >= 24.min(b - t) && t >= wt {
        return;
    }
    let s = w.backingScaleFactor();
    let x = l.min(wr - (r - l)).max(wl) as f64 / s;
    let y = t.min(wb - (b - t)).max(wt) as f64 / s;
    w.setFrameTopLeftPoint(NSPoint::new(x, main_height() - y));
}

/// Wire the Dock icon: a click on it while the window is hidden brings it back.
pub fn on_reopen(f: impl Fn() + Send + Sync + 'static) {
    let _ = REOPEN.set(Box::new(f));
    let Some(mtm) = mtm() else { return };
    let app = NSApplication::sharedApplication(mtm);
    let Some(d) = app.delegate() else { return };
    let obj: &AnyObject = d.as_ref();
    let cls = obj.class();
    unsafe extern "C-unwind" fn reopen(_this: *mut AnyObject, _sel: Sel, _app: *mut AnyObject, _visible: Bool) -> Bool {
        if let Some(f) = REOPEN.get() {
            f();
        }
        Bool::YES
    }
    #[cfg(target_arch = "aarch64")]
    let types = c"B@:@B";
    #[cfg(not(target_arch = "aarch64"))]
    let types = c"c@:@c";
    unsafe {
        let imp: objc2::runtime::Imp = std::mem::transmute(reopen as unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject, Bool) -> Bool);
        objc2::ffi::class_addMethod(cls as *const _ as *mut _, sel!(applicationShouldHandleReopen:hasVisibleWindows:), imp, types.as_ptr());
    }
}

#[allow(clippy::type_complexity)]
static REOPEN: std::sync::OnceLock<Box<dyn Fn() + Send + Sync>> = std::sync::OnceLock::new();

pub fn taskbar_reset() {}

pub fn system_zh() -> bool {
    NSLocale::preferredLanguages().firstObject().is_some_and(|l| l.to_string().starts_with("zh"))
}

pub fn accent() -> Option<[u8; 3]> {
    let c = NSColor::controlAccentColor().colorUsingColorSpace(&NSColorSpace::sRGBColorSpace())?;
    let q = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Some([q(c.redComponent()), q(c.greenComponent()), q(c.blueComponent())])
}

pub fn backdrop_luma(_h: isize) -> Option<f32> {
    // reading other apps' pixels needs the screen-recording permission: follow the system
    None
}

pub fn trim_memory() {}

#[allow(dead_code)]
pub fn memory_use() -> (usize, usize, usize) {
    (0, 0, 0)
}

/// Taskbar flashing has no Dock equivalent worth bouncing for; the notification is enough.
pub fn flash(_h: isize) {}

pub fn data_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join("Library/Application Support/SlipTime"))
}

fn socket_path() -> Option<std::path::PathBuf> {
    let d = data_dir()?;
    let _ = std::fs::create_dir_all(&d);
    Some(d.join("instance.sock"))
}

/// Ok(listener fd) when we are the first instance; Err(()) after poking the running one.
pub fn single_instance() -> Result<isize, ()> {
    use std::os::fd::IntoRawFd;
    use std::os::unix::net::{UnixListener, UnixStream};
    let Some(p) = socket_path() else { return Ok(-1) };
    if UnixStream::connect(&p).is_ok() {
        return Err(());
    }
    // nobody answered: a stale socket from a crash
    let _ = std::fs::remove_file(&p);
    match UnixListener::bind(&p) {
        Ok(l) => Ok(l.into_raw_fd() as isize),
        Err(_) => Ok(-1),
    }
}

/// Started by an update: wait (up to `max`) until the instance that started us stops
/// answering on its socket.
pub fn wait_previous_exit(max: std::time::Duration) {
    let Some(p) = socket_path() else { return };
    let until = std::time::Instant::now() + max;
    while std::time::Instant::now() < until && std::os::unix::net::UnixStream::connect(&p).is_ok() {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// The menu bar item is always visible.
pub fn promote_tray() -> bool {
    true
}

/// Blocks until a second launch knocks.
pub fn wait_show(handle: isize) -> bool {
    use std::os::fd::{FromRawFd, IntoRawFd};
    use std::os::unix::net::UnixListener;
    if handle < 0 {
        std::thread::park();
        return false;
    }
    let l = unsafe { UnixListener::from_raw_fd(handle as i32) };
    let ok = l.accept().is_ok();
    let _ = l.into_raw_fd();
    ok
}

const AGENT: &str = "io.github.forhark369.sliptime";

fn agent_path() -> Option<std::path::PathBuf> {
    std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join("Library/LaunchAgents").join(format!("{AGENT}.plist")))
}

fn agent_plist() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    Some(format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{AGENT}</string>
  <key>ProgramArguments</key>
  <array><string>{}</string><string>--tray</string></array>
  <key>RunAtLoad</key><true/>
  <key>ProcessType</key><string>Interactive</string>
</dict>
</plist>
"#,
        esc(&exe.display().to_string())
    ))
}

pub fn autostart_enabled() -> bool {
    agent_path().is_some_and(|p| p.exists())
}

pub fn set_autostart(on: bool) {
    let Some(p) = agent_path() else { return };
    if on {
        if let (Some(d), Some(body)) = (p.parent(), agent_plist()) {
            let _ = std::fs::create_dir_all(d);
            let _ = std::fs::write(&p, body);
        }
    } else {
        let _ = std::fs::remove_file(&p);
    }
}

/// The app moved: point the login item at this copy.
pub fn refresh_autostart() {
    if let (Some(p), Some(body)) = (agent_path(), agent_plist()) {
        if let Ok(cur) = std::fs::read_to_string(&p) {
            if cur != body {
                let _ = std::fs::write(&p, body);
            }
        }
    }
}
