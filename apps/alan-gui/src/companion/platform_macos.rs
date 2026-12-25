//! Isolated macOS AppKit / CoreGraphics / Carbon / ApplicationServices bridge for
//! Primary-Mac Owner Companion mode (ADR-0073 §3, Task 3.1 & 3.2).
//!
//! Strictly compiled under `#[cfg(target_os = "macos")]`. All `unsafe` Objective-C / C FFI
//! is confined here so domain state, settings views, and Linux builds remain 100% safe Rust.

#![allow(
    unsafe_code,
    reason = "isolated macOS TCC, Carbon secure-input, CoreGraphics HID idle, NSWorkspace lock/sleep, and click-through AppKit overlay FFI"
)]

use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use nsh_platform_macos::objc2::rc::Retained;
use nsh_platform_macos::objc2::runtime::AnyObject;
use nsh_platform_macos::objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel,
};
use nsh_platform_macos::objc2_app_kit::{
    NSApplicationActivationPolicy, NSBackingStoreType, NSBezierPath, NSColor, NSFont,
    NSFontAttributeName, NSForegroundColorAttributeName, NSPasteboard, NSPasteboardTypeString,
    NSScreen, NSStatusWindowLevel, NSView, NSWindow, NSWindowCollectionBehavior, NSWindowStyleMask,
    NSWorkspace, NSWorkspaceScreensDidSleepNotification,
    NSWorkspaceSessionDidResignActiveNotification, NSWorkspaceWillSleepNotification,
};
use nsh_platform_macos::objc2_foundation::{
    NSDictionary, NSDistributedNotificationCenter, NSNotification, NSObject, NSPoint, NSRect,
    NSSize, NSString, NSURL, ns_string,
};

use super::super::CompanionTccStatus;
use super::{
    OverlayAckCallback, OverlayRenderSpec, PlatformAppSummary, ScreenFrame, SelectionPayload,
    SystemRevocationEvent, TccPaneKind, cg_point_to_overlay_view_point,
    select_overlay_screen_index,
};

/// `kCGEventSourceStateHIDSystemState`: counts ONLY authentic hardware HID keyboard/mouse events,
/// excluding synthetic `CGEvent` actuation injected by desktop automation.
const CG_EVENT_SOURCE_HID_SYSTEM_STATE: i32 = 1;
/// `kCGAnyInputEventType`: `~0u32`.
const CG_ANY_INPUT_EVENT_TYPE: u32 = u32::MAX;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGEventSourceSecondsSinceLastEventType(state_id: i32, event_type: u32) -> f64;
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn IsSecureEventInputEnabled() -> u8;
}

unsafe extern "C" {
    #[link_name = "_dispatch_main_q"]
    static DISPATCH_MAIN_Q: c_void;

    fn dispatch_async_f(
        queue: *const c_void,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
}

extern "C" fn run_boxed_closure(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    // SAFETY: `ctx` was created with `Box::into_raw(Box::new(f))` in `run_on_main_thread`.
    let closure = unsafe { Box::from_raw(ctx.cast::<Box<dyn FnOnce(MainThreadMarker) + Send>>()) };
    if let Some(mtm) = MainThreadMarker::new() {
        closure(mtm);
    }
}

fn run_on_main_thread(f: impl FnOnce(MainThreadMarker) + Send + 'static) {
    if let Some(mtm) = MainThreadMarker::new() {
        f(mtm);
        return;
    }
    let boxed: Box<Box<dyn FnOnce(MainThreadMarker) + Send>> = Box::new(Box::new(f));
    let raw = Box::into_raw(boxed).cast::<c_void>();
    // SAFETY: `_dispatch_main_q` is the global macOS GCD main queue and `run_boxed_closure`
    // reclaims `raw` exactly once when executed on the main queue.
    unsafe {
        dispatch_async_f(&raw const DISPATCH_MAIN_Q, raw, run_boxed_closure);
    }
}

/// Non-prompting read-only TCC pre-flight check (Screen Recording + Accessibility).
pub(super) fn probe_tcc_status() -> CompanionTccStatus {
    // SAFETY: Read-only CoreGraphics C query with no pointer arguments.
    let screen_recording = unsafe { CGPreflightScreenCaptureAccess() };
    // SAFETY: Read-only ApplicationServices C query with no pointer arguments.
    let accessibility = unsafe { AXIsProcessTrusted() };
    CompanionTccStatus::macos(screen_recording, accessibility)
}

/// Open macOS System Settings directly to the Screen Recording or Accessibility Privacy pane.
pub(super) fn open_tcc_settings(kind: TccPaneKind) {
    let url_str = match kind {
        TccPaneKind::ScreenRecording => {
            "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
        }
        TccPaneKind::Accessibility => {
            "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
        }
    };
    run_on_main_thread(move |_mtm| {
        let ns = NSString::from_str(url_str);
        if let Some(url) = NSURL::URLWithString(&ns) {
            let workspace = NSWorkspace::sharedWorkspace();
            let _ = workspace.openURL(&url);
        }
    });
}

/// Check macOS Carbon `IsSecureEventInputEnabled()` synchronously.
pub(super) fn is_secure_input_active() -> bool {
    // SAFETY: `IsSecureEventInputEnabled` is a lock-free Carbon query returning Boolean (`u8`).
    unsafe { IsSecureEventInputEnabled() != 0 }
}

/// Seconds since the last real hardware HID input event on macOS.
pub(super) fn hardware_hid_idle_secs() -> Option<f64> {
    // SAFETY: CoreGraphics C query with constant enum values; returns seconds as `CFTimeInterval`.
    let secs = unsafe {
        CGEventSourceSecondsSinceLastEventType(
            CG_EVENT_SOURCE_HID_SYSTEM_STATE,
            CG_ANY_INPUT_EVENT_TYPE,
        )
    };
    (secs.is_finite() && secs >= 0.0).then_some(secs)
}

/// Enumerate regular visible running macOS applications for the Tier 2 allowlist picker.
pub(super) fn list_running_apps() -> Vec<PlatformAppSummary> {
    let workspace = NSWorkspace::sharedWorkspace();
    let apps = workspace.runningApplications();
    let mut out = Vec::new();
    for app in apps.iter() {
        if app.activationPolicy() != NSApplicationActivationPolicy::Regular {
            continue;
        }
        let bundle_id = app.bundleIdentifier().map(|s| s.to_string());
        let display_name = app
            .localizedName()
            .map(|s| s.to_string())
            .or_else(|| bundle_id.clone())
            .unwrap_or_else(|| "Unknown".to_string());
        let id = bundle_id.clone().unwrap_or_else(|| {
            display_name
                .to_ascii_lowercase()
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                        c
                    } else {
                        '-'
                    }
                })
                .collect()
        });
        if id.eq_ignore_ascii_case(crate::APP_ID) {
            continue;
        }
        // SAFETY: `NSRunningApplication.processIdentifier` returns `pid_t` (`i32`).
        let raw_pid: i32 = unsafe { msg_send![&*app, processIdentifier] };
        let pid = u32::try_from(raw_pid).ok();
        out.push(PlatformAppSummary {
            id,
            bundle_id,
            display_name,
            pid,
        });
    }
    out
}

/// Read general pasteboard text and frontmost application label (caller guarantees no secure input).
/// Checks `NSPasteboard::changeCount()` first so unchanged 1s ticks skip pasteboard IPC entirely.
pub(super) fn read_selection_snapshot(
    last_change_count: &mut Option<isize>,
) -> Option<SelectionPayload> {
    if is_secure_input_active() {
        return None;
    }
    let pasteboard = NSPasteboard::generalPasteboard();
    let current_count = pasteboard.changeCount();
    if !super::should_read_pasteboard(last_change_count, current_count) {
        return None;
    }
    // SAFETY: `NSPasteboardTypeString` is a static AppKit pasteboard type constant.
    let clipboard_text = unsafe { pasteboard.stringForType(NSPasteboardTypeString) }
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty());
    let workspace = NSWorkspace::sharedWorkspace();
    let source_app = workspace
        .frontmostApplication()
        .and_then(|app| app.localizedName().map(|s| s.to_string()));
    Some(SelectionPayload {
        clipboard_text,
        active_selection: None,
        source_app,
        source_window_title: None,
    })
}

// ---------------------------------------------------------------------------
// macOS Screen Lock & Sleep Notification Observer
// ---------------------------------------------------------------------------

struct LockObserverIvars {
    callback: Arc<dyn Fn(SystemRevocationEvent) + Send + Sync>,
    active: Arc<AtomicBool>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[ivars = LockObserverIvars]
    #[name = "AlanCompanionLockObserver"]
    struct AlanCompanionLockObserver;

    impl AlanCompanionLockObserver {
        #[unsafe(method(onScreenLocked:))]
        fn on_screen_locked(&self, _note: &NSNotification) {
            if self.ivars().active.load(Ordering::Acquire) {
                (self.ivars().callback)(SystemRevocationEvent::ScreenLocked);
            }
        }

        #[unsafe(method(onWillSleep:))]
        fn on_will_sleep(&self, _note: &NSNotification) {
            if self.ivars().active.load(Ordering::Acquire) {
                (self.ivars().callback)(SystemRevocationEvent::SystemWillSleep);
            }
        }

        #[unsafe(method(onScreensDidSleep:))]
        fn on_screens_did_sleep(&self, _note: &NSNotification) {
            if self.ivars().active.load(Ordering::Acquire) {
                (self.ivars().callback)(SystemRevocationEvent::DisplayAsleep);
            }
        }

        #[unsafe(method(onSessionResigned:))]
        fn on_session_resigned(&self, _note: &NSNotification) {
            if self.ivars().active.load(Ordering::Acquire) {
                (self.ivars().callback)(SystemRevocationEvent::SessionResigned);
            }
        }
    }
);

impl AlanCompanionLockObserver {
    fn new(
        callback: Arc<dyn Fn(SystemRevocationEvent) + Send + Sync>,
        active: Arc<AtomicBool>,
    ) -> Retained<Self> {
        let this = Self::alloc().set_ivars(LockObserverIvars { callback, active });
        // SAFETY: `NSObject::init` initializes the allocated subclass instance.
        unsafe { msg_send![super(this), init] }
    }
}

/// Owned observer registered with `NSWorkspace` & `NSDistributedNotificationCenter`.
pub(super) struct MacOsLockMonitor {
    observer: Retained<AlanCompanionLockObserver>,
    active: Arc<AtomicBool>,
}

// SAFETY: `AlanCompanionLockObserver` only holds `Send + Sync` ivars and Foundation
// `NSNotificationCenter::removeObserver:` is thread-safe.
unsafe impl Send for MacOsLockMonitor {}
// SAFETY: `MacOsLockMonitor` exposes no interior-mutable non-Sync methods after creation.
unsafe impl Sync for MacOsLockMonitor {}

impl MacOsLockMonitor {
    pub(super) fn install(
        callback: Arc<dyn Fn(SystemRevocationEvent) + Send + Sync>,
    ) -> Option<Self> {
        let active = Arc::new(AtomicBool::new(true));
        let observer = AlanCompanionLockObserver::new(callback, Arc::clone(&active));

        let workspace = NSWorkspace::sharedWorkspace();
        let ws_center = workspace.notificationCenter();
        let dist_center = NSDistributedNotificationCenter::defaultCenter();

        // SAFETY: Observer responds to each registered selector and is removed in `Drop`.
        unsafe {
            ws_center.addObserver_selector_name_object(
                &observer,
                sel!(onWillSleep:),
                Some(NSWorkspaceWillSleepNotification),
                None,
            );
            ws_center.addObserver_selector_name_object(
                &observer,
                sel!(onScreensDidSleep:),
                Some(NSWorkspaceScreensDidSleepNotification),
                None,
            );
            ws_center.addObserver_selector_name_object(
                &observer,
                sel!(onSessionResigned:),
                Some(NSWorkspaceSessionDidResignActiveNotification),
                None,
            );
            dist_center.addObserver_selector_name_object(
                &observer,
                sel!(onScreenLocked:),
                Some(ns_string!("com.apple.screenIsLocked")),
                None,
            );
        }

        Some(Self { observer, active })
    }
}

impl Drop for MacOsLockMonitor {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
        let workspace = NSWorkspace::sharedWorkspace();
        let ws_center = workspace.notificationCenter();
        let dist_center = NSDistributedNotificationCenter::defaultCenter();
        // SAFETY: Removing a previously registered observer is idempotent and thread-safe.
        unsafe {
            ws_center.removeObserver(&self.observer);
            dist_center.removeObserver(&self.observer);
        }
    }
}

// ---------------------------------------------------------------------------
// Click-Through Translucent Presence Overlay Window (ignoresMouseEvents = true)
// ---------------------------------------------------------------------------

struct OverlayViewState {
    spec: OverlayRenderSpec,
    primary_screen_height: f64,
    target_screen: ScreenFrame,
}

struct OverlayViewIvars {
    state: RefCell<OverlayViewState>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = OverlayViewIvars]
    #[name = "AlanCompanionOverlayView"]
    struct AlanCompanionOverlayView;

    impl AlanCompanionOverlayView {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let (spec, primary_screen_height, target_screen) = {
                let st = self.ivars().state.borrow();
                (st.spec.clone(), st.primary_screen_height, st.target_screen)
            };
            if !spec.visible || spec.suspended_for_secure_input {
                return;
            }
            let bounds = self.bounds();
            let is_acting = spec.active_action.is_some();

            // 1. Translucent perimeter frame around the screen edges.
            let border_color = if is_acting {
                NSColor::colorWithSRGBRed_green_blue_alpha(0.08, 0.42, 1.0, 0.88)
            } else {
                NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.184, 0.655, 0.72)
            };
            let inset = 3.0;
            let frame_rect = NSRect::new(
                NSPoint::new(bounds.origin.x + inset, bounds.origin.y + inset),
                NSSize::new(
                    (bounds.size.width - inset * 2.0).max(1.0),
                    (bounds.size.height - inset * 2.0).max(1.0),
                ),
            );
            let border_path =
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(frame_rect, 10.0, 10.0);
            border_path.setLineWidth(if is_acting { 5.0 } else { 3.5 });
            border_color.setStroke();
            border_path.stroke();

            // 2. Top-center translucent pill displaying active app/action + Takeover shortcut.
            let banner_text = match (&spec.active_app_id, &spec.active_action) {
                (Some(app), Some(action)) => format!(
                    "Alan Companion · {} · {} · {} · Stop: {}",
                    spec.tier_label, app, action, spec.takeover_hint
                ),
                (Some(app), None) => format!(
                    "Alan Companion · {} · {} · Stop: {}",
                    spec.tier_label, app, spec.takeover_hint
                ),
                _ => format!(
                    "Alan Companion · {} Active · Stop: {}",
                    spec.tier_label, spec.takeover_hint
                ),
            };
            let pill_w = ((banner_text.len() as f64) * 7.2 + 28.0).clamp(240.0, 620.0);
            let pill_h = 28.0;
            let pill_x = bounds.origin.x + ((bounds.size.width - pill_w) / 2.0).max(12.0);
            let pill_y = bounds.origin.y + (bounds.size.height - pill_h - 34.0).max(12.0);
            let pill_rect = NSRect::new(NSPoint::new(pill_x, pill_y), NSSize::new(pill_w, pill_h));
            let pill_bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.184, 0.655, 0.90);
            pill_bg.setFill();
            let pill_path =
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(pill_rect, 14.0, 14.0);
            pill_path.fill();

            let label = NSString::from_str(&banner_text);
            let font = NSFont::systemFontOfSize(12.0);
            let white = NSColor::whiteColor();
            // SAFETY: Static AppKit attribute keys match `NSFont` and `NSColor` values, and
            // `NSString` implements AppKit's `drawInRect:withAttributes:` category method.
            unsafe {
                let keys = [NSFontAttributeName, NSForegroundColorAttributeName];
                let objs: [&AnyObject; 2] = [&*font, &*white];
                let attrs = NSDictionary::from_slices(&keys, &objs);
                let text_rect = NSRect::new(
                    NSPoint::new(pill_x + 14.0, pill_y + 6.0),
                    NSSize::new((pill_w - 28.0).max(1.0), 18.0),
                );
                let _: () = msg_send![&*label, drawInRect: text_rect, withAttributes: &*attrs];
            }

            // 3. Optional live cursor/action target ring (CG global top-left -> target screen view).
            if let Some(cg_pt) = spec.cursor_target {
                let (appkit_x, appkit_y) =
                    cg_point_to_overlay_view_point(cg_pt, primary_screen_height, target_screen);
                let radius = 16.0;
                let ring_rect = NSRect::new(
                    NSPoint::new(appkit_x - radius, appkit_y - radius),
                    NSSize::new(radius * 2.0, radius * 2.0),
                );
                let ring_fill =
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.08, 0.42, 1.0, 0.18);
                ring_fill.setFill();
                let ring = NSBezierPath::bezierPathWithOvalInRect(ring_rect);
                ring.fill();
                border_color.setStroke();
                ring.setLineWidth(2.5);
                ring.stroke();
            }
        }
    }
);

impl AlanCompanionOverlayView {
    fn new(
        frame: NSRect,
        spec: OverlayRenderSpec,
        primary_screen_height: f64,
        target_screen: ScreenFrame,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(OverlayViewIvars {
            state: RefCell::new(OverlayViewState {
                spec,
                primary_screen_height,
                target_screen,
            }),
        });
        // SAFETY: `initWithFrame:` initializes the `NSView` subclass on the main thread.
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    fn update_state(
        &self,
        spec: OverlayRenderSpec,
        primary_screen_height: f64,
        target_screen: ScreenFrame,
    ) {
        *self.ivars().state.borrow_mut() = OverlayViewState {
            spec,
            primary_screen_height,
            target_screen,
        };
        self.setNeedsDisplay(true);
    }
}

fn ns_rect_to_screen_frame(rect: NSRect) -> ScreenFrame {
    ScreenFrame {
        origin_x: rect.origin.x,
        origin_y: rect.origin.y,
        width: rect.size.width,
        height: rect.size.height,
    }
}

fn resolve_target_screen(
    mtm: MainThreadMarker,
    cursor_target: Option<(i32, i32)>,
) -> Option<(NSRect, f64, ScreenFrame)> {
    let screens = NSScreen::screens(mtm);
    let mut rects = Vec::with_capacity(screens.len());
    let mut frames = Vec::with_capacity(screens.len());
    for screen in screens.iter() {
        let r = screen.frame();
        rects.push(r);
        frames.push(ns_rect_to_screen_frame(r));
    }
    let main_frame = NSScreen::mainScreen(mtm).map(|s| ns_rect_to_screen_frame(s.frame()));
    let main_idx = main_frame.and_then(|mf| frames.iter().position(|f| *f == mf));
    let idx = select_overlay_screen_index(&frames, cursor_target, main_idx)?;
    let primary_height = frames.first()?.height;
    Some((rects[idx], primary_height, frames[idx]))
}

struct MainThreadOverlaySlot {
    window: Option<Retained<NSWindow>>,
    view: Option<Retained<AlanCompanionOverlayView>>,
    last_reported_window_id: Option<u64>,
    on_window_id: Option<Arc<dyn Fn(Option<u64>) + Send + Sync>>,
}

impl MainThreadOverlaySlot {
    fn report_window_id(&mut self, next: Option<u64>) {
        if self.last_reported_window_id == next {
            return;
        }
        self.last_reported_window_id = next;
        if let Some(cb) = self.on_window_id.as_ref() {
            cb(next);
        }
    }
}

// SAFETY: `MainThreadOverlaySlot` is mutated and dropped ONLY inside `run_on_main_thread`.
unsafe impl Send for MainThreadOverlaySlot {}

/// Native macOS click-through (`ignoresMouseEvents = true`) floating presence overlay.
pub(super) struct MacOsPresenceOverlay {
    slot: Arc<Mutex<MainThreadOverlaySlot>>,
}

impl MacOsPresenceOverlay {
    pub(super) fn new() -> Self {
        Self {
            slot: Arc::new(Mutex::new(MainThreadOverlaySlot {
                window: None,
                view: None,
                last_reported_window_id: None,
                on_window_id: None,
            })),
        }
    }

    pub(super) fn set_window_id_listener(
        &mut self,
        listener: Arc<dyn Fn(Option<u64>) + Send + Sync>,
    ) {
        let slot = Arc::clone(&self.slot);
        run_on_main_thread(move |_mtm| {
            if let Ok(mut guard) = slot.lock() {
                guard.on_window_id = Some(listener);
            }
        });
    }

    pub(super) fn sync_with_ack(
        &mut self,
        spec: &OverlayRenderSpec,
        on_ack: Option<OverlayAckCallback>,
    ) {
        let slot = Arc::clone(&self.slot);
        let spec = spec.clone();
        run_on_main_thread(move |mtm| {
            let Ok(mut guard) = slot.lock() else {
                if let Some(cb) = on_ack {
                    cb(false, None);
                }
                return;
            };
            if !spec.visible || spec.suspended_for_secure_input {
                if let Some(window) = guard.window.as_ref() {
                    window.orderOut(None);
                }
                guard.report_window_id(None);
                if let Some(cb) = on_ack {
                    cb(false, None);
                }
                return;
            }
            let Some((frame, primary_screen_height, target_screen)) =
                resolve_target_screen(mtm, spec.cursor_target)
            else {
                if let Some(cb) = on_ack {
                    cb(false, None);
                }
                return;
            };
            if guard.window.is_none() {
                // SAFETY: Creating a borderless, non-activating, click-through `NSWindow`
                // on the main thread with `setReleasedWhenClosed(false)` so `Retained` owns it.
                let window = unsafe {
                    NSWindow::initWithContentRect_styleMask_backing_defer(
                        mtm.alloc(),
                        frame,
                        NSWindowStyleMask::Borderless,
                        NSBackingStoreType::Buffered,
                        false,
                    )
                };
                window.setTitle(&NSString::from_str(super::COMPANION_OVERLAY_WINDOW_TITLE));
                window.setOpaque(false);
                window.setBackgroundColor(Some(&NSColor::clearColor()));
                window.setHasShadow(false);
                // Non-bypassable click-through invariant (ADR-0073 §3).
                window.setIgnoresMouseEvents(true);
                window.setLevel(NSStatusWindowLevel + 1);
                window.setHidesOnDeactivate(false);
                window.setCollectionBehavior(
                    NSWindowCollectionBehavior::CanJoinAllSpaces
                        | NSWindowCollectionBehavior::Stationary
                        | NSWindowCollectionBehavior::IgnoresCycle
                        | NSWindowCollectionBehavior::FullScreenAuxiliary,
                );
                // SAFETY: Prevents AppKit double-free when Rust `Retained<NSWindow>` drops.
                unsafe { window.setReleasedWhenClosed(false) };

                let view_frame = NSRect::new(NSPoint::new(0.0, 0.0), frame.size);
                let overlay_view = AlanCompanionOverlayView::new(
                    view_frame,
                    spec.clone(),
                    primary_screen_height,
                    target_screen,
                    mtm,
                );
                window.setContentView(Some(&overlay_view));
                guard.window = Some(window);
                guard.view = Some(overlay_view);
            }
            let mut active_wid = None;
            let mut displayed = false;
            if let Some(window) = guard.window.as_ref() {
                window.setFrame_display(frame, false);
                window.setIgnoresMouseEvents(true);
                if let Some(view) = guard.view.as_ref() {
                    view.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), frame.size));
                    view.update_state(spec, primary_screen_height, target_screen);
                }
                window.orderFrontRegardless();
                active_wid = u64::try_from(window.windowNumber())
                    .ok()
                    .filter(|&id| id > 0);
                displayed = active_wid.is_some() && window.isVisible();
            }
            let confirmed_wid = if displayed { active_wid } else { None };
            guard.report_window_id(confirmed_wid);
            if let Some(cb) = on_ack {
                cb(displayed, confirmed_wid);
            }
        });
    }

    pub(super) fn hide_and_close(&mut self) {
        let slot = Arc::clone(&self.slot);
        run_on_main_thread(move |_mtm| {
            if let Ok(mut guard) = slot.lock() {
                if let Some(window) = guard.window.take() {
                    window.orderOut(None);
                    window.close();
                }
                guard.view = None;
                guard.report_window_id(None);
            }
        });
    }
}

impl Drop for MacOsPresenceOverlay {
    fn drop(&mut self) {
        self.hide_and_close();
    }
}
