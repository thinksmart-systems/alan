//! Local-only AppKit preview of a selected rectangle in the board. This redraws
//! the mounted view. It cannot attest to GPU compositing or past screen contents.

use nsh_core::{ROOT_ID, element::ElementRef, prelude::run_on_main_thread};
use nsh_platform_macos::{
    native_view,
    objc2::{MainThreadMarker, runtime::AnyObject},
    objc2_app_kit::{
        NSBitmapImageFileType, NSBitmapImageRepPropertyKey, NSView, NSWindowSharingType,
    },
    objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize},
};

/// Call on the preview gesture, before spawning. The caller must still check
/// selection freshness after awaiting, since a mounted board can change in place.
pub(super) fn crop(
    owner: ElementRef,
    board: [f32; 2],
    edges: [f32; 4],
) -> impl Future<Output = Option<Vec<u8>>> {
    let requested = owner
        .node()
        .filter(|node| *node != ROOT_ID && !nsh_ui_sdk::is_agent_action_in_progress());
    async move {
        let node = requested?;
        if owner.node() != Some(node) {
            return None;
        }
        let bytes = run_on_main_thread(move || {
            let view = native_view(MainThreadMarker::new()?, node)?;
            let window = view.window()?;
            let content = window.contentView()?;
            if !window.isVisible()
                || window.isMiniaturized()
                || window.inLiveResize()
                || window.sharingType() == NSWindowSharingType::None
                || window.attachedSheet().is_some()
                || window
                    .childWindows()
                    .is_some_and(|children| children.iter().any(|child| child.isVisible()))
                || std::ptr::eq(&*view, &*content)
                || !view.isDescendantOf(&content)
                || view.isHiddenOrHasHiddenAncestor()
                || !view.isFlipped()
                || view.isRotatedOrScaledFromBase()
            {
                return None;
            }
            let selected = region(board, edges, view.bounds(), view.visibleRect())?;
            draw(&view, selected)
        })
        .await
        .ok()??;
        (owner.node() == Some(node)).then_some(bytes)
    }
}

fn contains(outer: NSRect, inner: NSRect) -> bool {
    outer.min().x <= inner.min().x
        && outer.min().y <= inner.min().y
        && inner.max().x <= outer.max().x
        && inner.max().y <= outer.max().y
}

fn region(board: [f32; 2], edges: [f32; 4], bounds: NSRect, visible: NSRect) -> Option<NSRect> {
    let [w, h] = board.map(f64::from);
    let [l, t, r, b] = edges.map(f64::from);
    let area = NSRect::new(NSPoint::new(l, t), NSSize::new(r - l, b - t));
    (edges.into_iter().all(f32::is_finite)
        && board.into_iter().all(f32::is_finite)
        && l < r
        && t < b
        && bounds == NSRect::new(NSPoint::ZERO, NSSize::new(w, h))
        && area != bounds
        && contains(bounds, area)
        && contains(visible, area))
    .then_some(area)
}

// Keep only complete backing pixels. AppKit's outward rounding could pick
// up the first pixel of adjacent content the user did not include.
fn inward(rect: NSRect) -> Option<NSRect> {
    let x = rect.min().x.ceil();
    let y = rect.min().y.ceil();
    let w = rect.max().x.floor() - x;
    let h = rect.max().y.floor() - y;
    (w >= 1. && h >= 1. && w <= 2048. && h <= 2048. && w * h <= 1_048_576.)
        .then(|| NSRect::new(NSPoint::new(x, y), NSSize::new(w, h)))
}

fn draw(view: &NSView, selected: NSRect) -> Option<Vec<u8>> {
    let pixels = inward(view.convertRectToBacking(selected))?;
    let rect = view.convertRectFromBacking(pixels);
    if !contains(selected, rect) || rect.is_empty() {
        return None;
    }
    let image = view.bitmapImageRepForCachingDisplayInRect(rect)?;
    if image.pixelsWide() != pixels.size.width as isize
        || image.pixelsHigh() != pixels.size.height as isize
    {
        return None;
    }
    view.cacheDisplayInRect_toBitmapImageRep(rect, &image);
    let properties = NSDictionary::<NSBitmapImageRepPropertyKey, AnyObject>::new();
    // SAFETY: An empty image properties dictionary contains no values that
    // could have the wrong Objective-C type for the PNG encoder.
    let data = unsafe {
        image.representationUsingType_properties(NSBitmapImageFileType::PNG, &properties)
    }?;
    (data.length() <= 1_048_576).then(|| data.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> NSRect {
        NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
    }

    #[test]
    fn synthetic_press_cannot_schedule_a_native_preview_after_guard_exit() {
        use nsh_core::prelude::*;
        use std::task::{Context, Poll, Waker};

        let (mut harness, owner) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let owner = element_ref();
            (view().child(view().element_ref(&owner)), owner)
        });
        harness.with_agent(move |_| {
            assert!(owner.node().is_some_and(|node| node != ROOT_ID));
            let request = nsh_ui_sdk::with_agent_action_guard(|| {
                crop(owner, [180., 160.], [8., 5., 50., 50.])
            });
            let mut context = Context::from_waker(Waker::noop());
            assert_eq!(
                std::pin::pin!(request).poll(&mut context),
                Poll::Ready(None)
            );
        });
    }

    #[test]
    fn stale_clipped_or_unbounded_selection_gets_no_preview() {
        let board = [400., 240.];
        let bounds = rect(0., 0., 400., 240.);
        let visible = rect(2., 3., 397., 235.);
        let local = [2., 3., 399., 238.];
        assert_eq!(region(board, local, bounds, visible), Some(visible));
        assert!(region([399., 240.], local, bounds, visible).is_none());
        for edges in [
            [1., 3., 399., 238.],
            [2., 3., 399., 239.],
            [2., 3., 2., 200.],
            [30., 60., 4., 200.],
            [f32::NAN, 3., 4., 5.],
        ] {
            assert!(region(board, edges, bounds, visible).is_none());
        }
        assert!(region(board, [0., 0., 400., 240.], bounds, bounds).is_none());
    }

    #[test]
    fn local_crop_never_rounds_into_the_adjacent_region() {
        assert_eq!(
            inward(rect(2.1, 4.2, 40.5, 17.6)),
            Some(rect(3., 5., 39., 16.))
        );
        assert!(inward(rect(1.1, 3., 1., 4.)).is_none());
        assert!(inward(rect(0., 0., 1025., 1024.)).is_none());
        assert!(inward(rect(0., 0., 2049., 1.)).is_none());
    }
}
