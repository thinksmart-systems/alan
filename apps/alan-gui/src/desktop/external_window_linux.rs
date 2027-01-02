//! Linux GTK 4.14 `NativeComponent` (`"alan/external-window"`) hosting live Texture-in-Tile
//! external Wayland surfaces inside `Board` (`ADR-0076`).
//!
//! Imports zero-copy GPU `DMA-BUF` file descriptors via `gdk::DmabufTextureBuilder` (or `wl_shm`
//! fallback via `gdk::MemoryTexture`) onto a `gtk4::Picture`, enforces Privacy Shield redaction,
//! releases frame backpressure (`ReleaseFrame`), and forwards pointer, keyboard, scroll, focus,
//! and IME `TextCommit` events back to `alan-comp`.

#![cfg(target_os = "linux")]

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::fd::{AsRawFd, OwnedFd};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use alan_ap::surface_bridge::{
    DmaBufPlane, MAX_ROUTED_TEXT_BYTES, RoutedInputEvent, SurfaceBufferKind,
    SurfaceFrameDescriptor, SurfacePixelFormat, SurfaceTransform, WindowRect,
};
use gtk::{gdk, glib, prelude::*};
use nsh_platform_linux::{Components, FocusDirection, NativeComponent, gtk4 as gtk};

use super::external_window::{IncomingSurfaceFrame, NATIVE_COMPONENT_NAME, hub};

/// Hard cap on a single SHM frame read (16_384 * 16_384 * 4 = 1 GiB theoretical max; cap at 256 MiB).
const MAX_SHM_READ_BYTES: usize = 256 * 1024 * 1024;

/// Register AlanOS Linux native components (`"alan/external-window"`) with `nsh-platform-linux`.
pub(crate) fn register_components(components: &Components) {
    components.register(
        NATIVE_COMPONENT_NAME,
        Rc::new(|_cx| Box::new(ExternalWindowNativeComponent::new())),
    );
}

struct SharedWindowId(Mutex<Option<String>>);

impl SharedWindowId {
    fn new() -> Self {
        Self(Mutex::new(None))
    }

    fn get(&self) -> Option<String> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn set(&self, next: Option<String>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = next;
    }
}

struct ExternalWindowNativeComponent {
    root: gtk::Overlay,
    picture: gtk::Picture,
    privacy_banner: gtk::Label,
    window_id: Arc<SharedWindowId>,
    wake_hook_id: u64,
}

impl ExternalWindowNativeComponent {
    fn new() -> Self {
        let picture = gtk::Picture::new();
        picture.set_can_shrink(true);
        picture.set_content_fit(gtk::ContentFit::Fill);
        picture.set_focusable(true);
        picture.set_hexpand(true);
        picture.set_vexpand(true);

        let privacy_banner = gtk::Label::new(Some("Privacy Shield active"));
        privacy_banner.set_halign(gtk::Align::Center);
        privacy_banner.set_valign(gtk::Align::Center);
        privacy_banner.set_can_target(false);
        privacy_banner.set_visible(false);

        let root = gtk::Overlay::new();
        root.set_hexpand(true);
        root.set_vexpand(true);
        root.set_child(Some(&picture));
        root.add_overlay(&privacy_banner);

        let window_id = Arc::new(SharedWindowId::new());
        let started = Instant::now();

        attach_input_controllers(&picture, Arc::clone(&window_id), started);

        // Register a thread-safe wake hook so every incoming `FrameReady` paints immediately on
        // the GTK main loop without polling.
        let weak_pic: glib::SendWeakRef<gtk::Picture> = picture.downgrade().into();
        let weak_banner: glib::SendWeakRef<gtk::Label> = privacy_banner.downgrade().into();
        let wid_for_hook = Arc::clone(&window_id);
        let wake_hook_id = hub().register_frame_wake(Arc::new(move |incoming_wid: &str| {
            let matches = wid_for_hook
                .get()
                .is_some_and(|current| current == incoming_wid);
            if !matches {
                return;
            }
            let target_wid = incoming_wid.to_string();
            let pic_ref = weak_pic.clone();
            let banner_ref = weak_banner.clone();
            let wid_in_main = Arc::clone(&wid_for_hook);
            glib::MainContext::default().invoke(move || {
                // Re-verify `window_id` on the GTK main thread in case `set_prop("windowId", ...)`
                // rebound this widget while the invoke callback was queued.
                if wid_in_main.get().as_deref() != Some(target_wid.as_str()) {
                    return;
                }
                if let (Some(pic), Some(banner)) = (pic_ref.upgrade(), banner_ref.upgrade())
                    && let Some(frame) = hub().take_pending_frame(&target_wid)
                {
                    apply_frame(&pic, &banner, frame);
                }
            });
        }));

        Self {
            root,
            picture,
            privacy_banner,
            window_id,
            wake_hook_id,
        }
    }

    fn drain_pending_frame(&self) {
        let Some(wid) = self.window_id.get() else {
            return;
        };
        if let Some(frame) = hub().take_pending_frame(&wid) {
            apply_frame(&self.picture, &self.privacy_banner, frame);
        }
    }
}

impl Drop for ExternalWindowNativeComponent {
    fn drop(&mut self) {
        if let Some(wid) = self.window_id.get() {
            let _ = hub().send_tile_hidden(&wid);
        }
        hub().unregister_frame_wake(self.wake_hook_id);
    }
}

impl NativeComponent for ExternalWindowNativeComponent {
    fn widget(&self) -> gtk::Widget {
        self.root.clone().upcast()
    }

    fn set_prop(&mut self, name: &str, value: Option<&serde_json::Value>) {
        match name {
            "windowId" => {
                let prev = self.window_id.get();
                let next = value.and_then(|v| v.as_str()).map(ToOwned::to_owned);
                let changed = prev != next;
                self.window_id.set(next);
                if changed {
                    if let Some(old_wid) = prev {
                        let _ = hub().send_tile_hidden(&old_wid);
                    }
                    self.picture.set_paintable(None::<&gdk::Paintable>);
                    self.privacy_banner.set_visible(false);
                }
                self.drain_pending_frame();
            }
            "frameSeq" => {
                self.drain_pending_frame();
            }
            _ => {}
        }
    }

    fn focus(&mut self, _direction: FocusDirection) -> bool {
        let grabbed = self.picture.grab_focus();
        if let Some(wid) = self.window_id.get() {
            let _ = hub().send_input(RoutedInputEvent::KeyboardFocus {
                window_id: Some(wid),
            });
        }
        grabbed
    }

    fn blur(&mut self) {
        let _ = hub().send_input(RoutedInputEvent::KeyboardFocus { window_id: None });
    }
}

fn elapsed_ms(started: Instant) -> u32 {
    let millis = started.elapsed().as_millis();
    u32::try_from(millis % u128::from(u32::MAX)).unwrap_or(0)
}

fn map_gtk_button_to_evdev(button: u32) -> u32 {
    match button {
        1 => 0x110, // BTN_LEFT
        2 => 0x112, // BTN_MIDDLE
        3 => 0x111, // BTN_RIGHT
        other => 0x110u32.saturating_add(other.saturating_sub(1)),
    }
}

fn attach_input_controllers(
    picture: &gtk::Picture,
    window_id: Arc<SharedWindowId>,
    started: Instant,
) {
    // Pointer motion -> RoutedInputEvent::PointerMotion.
    let motion = gtk::EventControllerMotion::new();
    let wid_motion = Arc::clone(&window_id);
    motion.connect_motion(move |_, x, y| {
        if let Some(wid) = wid_motion.get() {
            let _ = hub().send_input(RoutedInputEvent::PointerMotion {
                window_id: wid,
                x,
                y,
                time_ms: elapsed_ms(started),
            });
        }
    });
    picture.add_controller(motion);

    // Pointer buttons (all buttons) -> RoutedInputEvent::PointerButton + keyboard focus grab.
    let click = gtk::GestureClick::new();
    click.set_button(0);
    let wid_press = Arc::clone(&window_id);
    let pic_press = picture.downgrade();
    click.connect_pressed(move |gesture, _, _, _| {
        if let Some(pic) = pic_press.upgrade() {
            pic.grab_focus();
        }
        if let Some(wid) = wid_press.get() {
            let _ = hub().send_input(RoutedInputEvent::KeyboardFocus {
                window_id: Some(wid.clone()),
            });
            let _ = hub().send_input(RoutedInputEvent::PointerButton {
                window_id: wid,
                button: map_gtk_button_to_evdev(gesture.current_button()),
                pressed: true,
                time_ms: elapsed_ms(started),
            });
        }
    });
    let wid_release = Arc::clone(&window_id);
    click.connect_released(move |gesture, _, _, _| {
        if let Some(wid) = wid_release.get() {
            let _ = hub().send_input(RoutedInputEvent::PointerButton {
                window_id: wid,
                button: map_gtk_button_to_evdev(gesture.current_button()),
                pressed: false,
                time_ms: elapsed_ms(started),
            });
        }
    });
    picture.add_controller(click);

    // Pointer scroll -> RoutedInputEvent::PointerAxis.
    let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
    let wid_scroll = Arc::clone(&window_id);
    scroll.connect_scroll(move |_, dx, dy| {
        if let Some(wid) = wid_scroll.get() {
            let _ = hub().send_input(RoutedInputEvent::PointerAxis {
                window_id: wid,
                dx,
                dy,
                time_ms: elapsed_ms(started),
            });
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    picture.add_controller(scroll);

    // Keyboard + IME -> RoutedInputEvent::Key & TextCommit.
    let key = gtk::EventControllerKey::new();
    let im = gtk::IMMulticontext::new();
    let wid_im = Arc::clone(&window_id);
    im.connect_commit(move |_, text| {
        if text.is_empty() || text.len() > MAX_ROUTED_TEXT_BYTES || text.as_bytes().contains(&0) {
            return;
        }
        if let Some(wid) = wid_im.get() {
            let _ = hub().send_input(RoutedInputEvent::TextCommit {
                window_id: wid,
                text: text.to_string(),
            });
        }
    });
    key.set_im_context(Some(&im));

    let wid_key_down = Arc::clone(&window_id);
    key.connect_key_pressed(move |_, _, keycode, _| {
        if let Some(wid) = wid_key_down.get() {
            if let Some(evdev_keycode) = keycode.checked_sub(8) {
                let _ = hub().send_input(RoutedInputEvent::Key {
                    window_id: wid,
                    keycode: evdev_keycode,
                    pressed: true,
                    time_ms: elapsed_ms(started),
                });
            }
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    let wid_key_up = Arc::clone(&window_id);
    key.connect_key_released(move |_, _, keycode, _| {
        if let Some(evdev_keycode) = keycode.checked_sub(8)
            && let Some(wid) = wid_key_up.get()
        {
            let _ = hub().send_input(RoutedInputEvent::Key {
                window_id: wid,
                keycode: evdev_keycode,
                pressed: false,
                time_ms: elapsed_ms(started),
            });
        }
    });
    picture.add_controller(key);
}

fn apply_frame(picture: &gtk::Picture, privacy_banner: &gtk::Label, frame: IncomingSurfaceFrame) {
    let desc = frame.descriptor;
    let window_id = desc.window_id.clone();
    let seq = desc.seq;

    if desc.privacy_redacted {
        picture.set_paintable(None::<&gdk::Paintable>);
        privacy_banner.set_visible(true);
        let _ = hub().send_release_frame(window_id, seq);
        return;
    }

    match &desc.buffer {
        SurfaceBufferKind::DmaBuf {
            fourcc,
            modifier,
            planes,
        } => {
            let display = picture.display();
            match build_dmabuf_texture(
                &display,
                &desc,
                *fourcc,
                *modifier,
                planes,
                frame.fds,
                window_id.clone(),
                seq,
            ) {
                Ok(texture) => {
                    privacy_banner.set_visible(false);
                    let paintable = paintable_for_texture(
                        texture,
                        desc.width,
                        desc.height,
                        desc.content_rect,
                        desc.transform,
                    );
                    picture.set_paintable(Some(&paintable));
                    // `ReleaseFrame` is intentionally deferred to `build_with_release_func` so
                    // `alan-comp` holds the compositor's client buffer reference alive until GTK
                    // finishes sampling the imported DMA-BUF texture.
                }
                Err(err) => {
                    tracing::warn!(
                        window_id = %window_id,
                        seq,
                        %err,
                        "DMA-BUF texture import failed for external window"
                    );
                    let _ = hub().send_release_frame(window_id, seq);
                }
            }
        }
        SurfaceBufferKind::Shm {
            stride,
            offset,
            size,
        } => {
            match build_shm_texture(&desc, *stride, *offset, *size, frame.fds) {
                Ok(texture) => {
                    privacy_banner.set_visible(false);
                    let paintable = paintable_for_texture(
                        texture.upcast::<gdk::Texture>(),
                        desc.width,
                        desc.height,
                        desc.content_rect,
                        desc.transform,
                    );
                    picture.set_paintable(Some(&paintable));
                }
                Err(err) => {
                    tracing::warn!(
                        window_id = %window_id,
                        seq,
                        %err,
                        "SHM texture import failed for external window"
                    );
                }
            }
            let _ = hub().send_release_frame(window_id, seq);
        }
    }
}

fn paintable_for_texture(
    texture: gdk::Texture,
    raw_width: u32,
    raw_height: u32,
    content_rect: Option<WindowRect>,
    transform: SurfaceTransform,
) -> gdk::Paintable {
    if content_rect.is_none() && transform.is_normal() {
        return texture.upcast();
    }
    let (post_w, post_h) = transform.transformed_size(raw_width, raw_height);
    let crop = content_rect.unwrap_or(WindowRect {
        x: 0,
        y: 0,
        width: post_w,
        height: post_h,
    });
    CroppedTexturePaintable::new(texture, crop, transform).upcast()
}

mod cropped_paintable {
    use std::cell::OnceCell;

    use alan_ap::surface_bridge::{SurfaceTransform, WindowRect};
    use nsh_platform_linux::gtk4 as gtk;

    use gtk::gdk::subclass::prelude::*;
    use gtk::{gdk, glib, graphene, prelude::*};

    #[derive(Default)]
    pub(super) struct CroppedTexturePaintableImp {
        pub(super) texture: OnceCell<gdk::Texture>,
        pub(super) crop: OnceCell<WindowRect>,
        pub(super) transform: OnceCell<SurfaceTransform>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for CroppedTexturePaintableImp {
        const NAME: &'static str = "AlanCroppedTexturePaintable";
        type Type = super::CroppedTexturePaintable;
        type ParentType = glib::Object;
        type Interfaces = (gdk::Paintable,);
    }

    impl ObjectImpl for CroppedTexturePaintableImp {}

    impl PaintableImpl for CroppedTexturePaintableImp {
        fn current_image(&self) -> gdk::Paintable {
            self.obj().clone().upcast()
        }

        fn flags(&self) -> gdk::PaintableFlags {
            gdk::PaintableFlags::STATIC_CONTENTS | gdk::PaintableFlags::STATIC_SIZE
        }

        fn intrinsic_width(&self) -> i32 {
            self.crop
                .get()
                .and_then(|r| i32::try_from(r.width).ok())
                .unwrap_or(0)
        }

        fn intrinsic_height(&self) -> i32 {
            self.crop
                .get()
                .and_then(|r| i32::try_from(r.height).ok())
                .unwrap_or(0)
        }

        fn intrinsic_aspect_ratio(&self) -> f64 {
            match self.crop.get() {
                Some(r) if r.height > 0 => f64::from(r.width) / f64::from(r.height),
                _ => 0.0,
            }
        }

        fn snapshot(&self, snapshot: &gdk::Snapshot, width: f64, height: f64) {
            let (Some(texture), Some(crop)) = (self.texture.get(), self.crop.get()) else {
                return;
            };
            let Some(gtk_snapshot) = snapshot.downcast_ref::<gtk::Snapshot>() else {
                return;
            };
            if crop.width == 0 || crop.height == 0 || width <= 0.0 || height <= 0.0 {
                return;
            }
            let transform = self.transform.get().copied().unwrap_or_default();
            let scale_x = width / f64::from(crop.width);
            let scale_y = height / f64::from(crop.height);
            let raw_w = f64::from(texture.width());
            let raw_h = f64::from(texture.height());
            let (post_w, post_h) = if transform.swaps_axes() {
                (raw_h, raw_w)
            } else {
                (raw_w, raw_h)
            };
            let offset_x = -(f64::from(crop.x) * scale_x) as f32;
            let offset_y = -(f64::from(crop.y) * scale_y) as f32;

            gtk_snapshot.push_clip(&graphene::Rect::new(0.0, 0.0, width as f32, height as f32));
            gtk_snapshot.save();
            gtk_snapshot.translate(&graphene::Point::new(offset_x, offset_y));
            gtk_snapshot.scale(scale_x as f32, scale_y as f32);
            if !transform.is_normal() {
                gtk_snapshot.translate(&graphene::Point::new(
                    (post_w * 0.5) as f32,
                    (post_h * 0.5) as f32,
                ));
                if transform.is_flipped() {
                    gtk_snapshot.scale(-1.0, 1.0);
                }
                let angle = transform.clockwise_degrees();
                if angle != 0.0 {
                    gtk_snapshot.rotate(angle);
                }
                gtk_snapshot.translate(&graphene::Point::new(
                    -(raw_w * 0.5) as f32,
                    -(raw_h * 0.5) as f32,
                ));
            }
            texture.snapshot(snapshot, raw_w, raw_h);
            gtk_snapshot.restore();
            gtk_snapshot.pop();
        }
    }
}

glib::wrapper! {
    struct CroppedTexturePaintable(ObjectSubclass<cropped_paintable::CroppedTexturePaintableImp>)
        @implements gdk::Paintable;
}

impl CroppedTexturePaintable {
    fn new(texture: gdk::Texture, crop: WindowRect, transform: SurfaceTransform) -> Self {
        let obj: Self = glib::Object::new();
        let imp = glib::subclass::types::ObjectSubclassIsExt::imp(&obj);
        let _ = imp.texture.set(texture);
        let _ = imp.crop.set(crop);
        let _ = imp.transform.set(transform);
        obj
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "maps directly onto gdk::DmabufTextureBuilder fields plus release callback identity"
)]
fn build_dmabuf_texture(
    display: &gdk::Display,
    desc: &SurfaceFrameDescriptor,
    fourcc: u32,
    modifier: u64,
    planes: &[DmaBufPlane],
    fds: Vec<OwnedFd>,
    release_window_id: String,
    release_seq: u64,
) -> anyhow::Result<gdk::Texture> {
    anyhow::ensure!(
        !planes.is_empty() && planes.len() == fds.len(),
        "DMA-BUF plane count {} does not match fd count {}",
        planes.len(),
        fds.len()
    );
    let n_planes =
        u32::try_from(planes.len()).map_err(|_| anyhow::anyhow!("DMA-BUF plane count overflow"))?;
    let premultiplied = matches!(
        desc.format,
        SurfacePixelFormat::Argb8888 | SurfacePixelFormat::Abgr8888
    );

    let mut builder = gdk::DmabufTextureBuilder::new()
        .set_display(display)
        .set_width(desc.width)
        .set_height(desc.height)
        .set_fourcc(fourcc)
        .set_modifier(modifier)
        .set_n_planes(n_planes)
        .set_premultiplied(premultiplied);

    for (idx, (plane, fd)) in planes.iter().zip(fds.iter()).enumerate() {
        let plane_idx =
            u32::try_from(idx).map_err(|_| anyhow::anyhow!("DMA-BUF plane index overflow"))?;
        // SAFETY: `fds` is moved into `build_with_release_func` below, keeping every fd alive
        // for the full lifetime of the built `gdk::Texture`.
        builder = unsafe { builder.set_fd(plane_idx, fd.as_raw_fd()) }
            .set_offset(plane_idx, plane.offset)
            .set_stride(plane_idx, plane.stride);
    }

    // SAFETY: All plane fds, offsets, strides, fourcc, and modifier were validated above, and
    // the release closure retains `fds` until GTK finalizes the texture and then sends
    // `ReleaseFrame` back to `alan-comp`.
    let texture = unsafe {
        builder.build_with_release_func(move || {
            drop(fds);
            let _ = hub().send_release_frame(release_window_id, release_seq);
        })
    }
    .map_err(|err| anyhow::anyhow!("gdk_dmabuf_texture_builder_build failed: {err}"))?;
    Ok(texture)
}

fn memory_format_for(format: SurfacePixelFormat) -> gdk::MemoryFormat {
    match format {
        SurfacePixelFormat::Argb8888 => gdk::MemoryFormat::B8g8r8a8Premultiplied,
        SurfacePixelFormat::Xrgb8888 => gdk::MemoryFormat::B8g8r8x8,
        SurfacePixelFormat::Abgr8888 => gdk::MemoryFormat::R8g8b8a8Premultiplied,
        SurfacePixelFormat::Xbgr8888 => gdk::MemoryFormat::R8g8b8x8,
    }
}

fn build_shm_texture(
    desc: &SurfaceFrameDescriptor,
    stride: u32,
    offset: u32,
    size: u32,
    fds: Vec<OwnedFd>,
) -> anyhow::Result<gdk::MemoryTexture> {
    let Some(fd) = fds.into_iter().next() else {
        anyhow::bail!("missing SHM fd for frame seq {}", desc.seq);
    };
    let width = i32::try_from(desc.width).map_err(|_| anyhow::anyhow!("width exceeds i32"))?;
    let height = i32::try_from(desc.height).map_err(|_| anyhow::anyhow!("height exceeds i32"))?;
    let stride_usize = usize::try_from(stride).map_err(|_| anyhow::anyhow!("stride overflow"))?;
    let frame_bytes = u64::from(stride)
        .checked_mul(u64::from(desc.height))
        .ok_or_else(|| anyhow::anyhow!("SHM frame byte size overflow"))?;
    let end = u64::from(offset)
        .checked_add(frame_bytes)
        .ok_or_else(|| anyhow::anyhow!("SHM offset+len overflow"))?;
    anyhow::ensure!(
        end <= u64::from(size),
        "SHM frame range {offset}..{end} exceeds backing size {size}"
    );
    let len = usize::try_from(frame_bytes).map_err(|_| anyhow::anyhow!("frame too large"))?;
    anyhow::ensure!(
        len <= MAX_SHM_READ_BYTES,
        "SHM frame {len} bytes exceeds cap {MAX_SHM_READ_BYTES}"
    );

    let mut file = File::from(fd);
    file.seek(SeekFrom::Start(u64::from(offset)))?;
    let mut pixels = vec![0u8; len];
    file.read_exact(&mut pixels)?;

    let bytes = glib::Bytes::from_owned(pixels);
    Ok(gdk::MemoryTexture::new(
        width,
        height,
        memory_format_for(desc.format),
        &bytes,
        stride_usize,
    ))
}
