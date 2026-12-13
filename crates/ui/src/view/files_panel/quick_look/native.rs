use gpui::{Bounds, Pixels, Window, px};
use objc2::{
    class,
    encode::{Encode, Encoding},
    msg_send,
    rc::{Allocated, Retained},
    runtime::{AnyObject, Bool, NSObjectProtocol},
    sel,
};
use objc2_app_kit::NSView;
use objc2_foundation::{NSPoint, NSRect, NSSize, NSURL};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{cell::Cell, path::Path};

#[link(name = "QuickLookUI", kind = "framework")]
unsafe extern "C" {}

pub(super) struct PreviewView {
    container: Retained<NSView>,
    preview: Retained<NSView>,
    opened: std::time::Instant,
    fitted: Cell<Option<(u64, u64, u64, u64)>>,
}

/// Core Graphics affine transform, in the same layout Quick Look's layer expects.
#[repr(C)]
#[derive(Clone, Copy)]
struct AffineTransform {
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    tx: f64,
    ty: f64,
}

// SAFETY: Six `CGFloat` fields in the order Core Graphics declares them.
unsafe impl Encode for AffineTransform {
    const ENCODING: Encoding = Encoding::Struct(
        "CGAffineTransform",
        &[
            f64::ENCODING,
            f64::ENCODING,
            f64::ENCODING,
            f64::ENCODING,
            f64::ENCODING,
            f64::ENCODING,
        ],
    );
}

impl AffineTransform {
    fn scale(scale: f64) -> Self {
        Self {
            a: scale,
            b: 0.,
            c: 0.,
            d: scale,
            tx: 0.,
            ty: 0.,
        }
    }
}

fn content_view(window: &Window) -> Option<&NSView> {
    let RawWindowHandle::AppKit(handle) = HasWindowHandle::window_handle(window).ok()?.as_raw()
    else {
        return None;
    };
    // SAFETY: GPUI supplies its NSView for the lifetime of the borrowed window.
    Some(unsafe { handle.ns_view.cast::<NSView>().as_ref() })
}

fn natural_size(preview: &NSView) -> NSSize {
    // SAFETY: QLPreviewView exposes this size. Other NSViews never get here.
    unsafe {
        if !preview.respondsToSelector(sel!(naturalPreviewSize)) {
            return NSSize::ZERO;
        }
        msg_send![preview, naturalPreviewSize]
    }
}

fn is_text_preview(view: &NSView) -> bool {
    view.subviews().iter().any(|child| {
        child.class().name().to_string_lossy() == "QLTextScrollView" || is_text_preview(&child)
    })
}

fn set_transform(preview: &NSView, scale: f64) {
    // SAFETY: QLPreviewView is layer-backed once it is inside the container;
    // anchor and position put the scaled page at the container's origin.
    unsafe {
        let _: () = msg_send![preview, setWantsLayer: Bool::YES];
        let layer: *mut AnyObject = msg_send![preview, layer];
        if let Some(layer) = layer.as_ref() {
            let _: () = msg_send![layer, setAnchorPoint: NSPoint::ZERO];
            let _: () = msg_send![layer, setPosition: NSPoint::ZERO];
            let _: () = msg_send![layer, setAffineTransform: AffineTransform::scale(scale)];
        }
    }
}

/// Quick Look will not zoom below 1:1, so a panel narrower than the page
/// clips its right edge. Lay the preview out at the page width and scale the
/// whole view down to the panel, which keeps every line readable. The plain
/// text display bundle already wraps to the panel, so it stays at 1:1.
fn fit(preview: &NSView, target: NSSize) -> Option<f64> {
    if is_text_preview(preview) {
        preview.setFrame(NSRect::new(NSPoint::ZERO, target));
        set_transform(preview, 1.);
        return None;
    }
    let natural = natural_size(preview);
    if natural.width <= 0. || target.width <= 0. || target.height <= 0. {
        preview.setFrame(NSRect::new(NSPoint::ZERO, target));
        set_transform(preview, 1.);
        return None;
    }
    let scale = (target.width / natural.width).min(1.);
    let inner = NSSize::new(target.width / scale, target.height / scale);
    preview.setFrame(NSRect::new(NSPoint::ZERO, inner));
    set_transform(preview, scale);
    Some(scale)
}

impl PreviewView {
    pub(super) fn new(path: &Path, window: &Window) -> Result<Self, String> {
        let parent = content_view(window).ok_or("The native preview window is unavailable.")?;
        let url = NSURL::from_file_path(path).ok_or("Invalid file path.")?;
        // SAFETY: NSView and QLPreviewView inherit NSView, NSURL conforms to
        // QLPreviewItem, and the selectors match the QuickLookUI headers. This
        // runs on the UI thread.
        let (container, preview) = unsafe {
            let allocated: Allocated<NSView> = msg_send![class!(NSView), alloc];
            let container: Option<Retained<NSView>> =
                msg_send![allocated, initWithFrame: NSRect::default()];
            let container = container.ok_or("Quick Look could not open a preview.")?;
            let _: () = msg_send![&*container, setWantsLayer: Bool::YES];
            let _: () = msg_send![&*container, setClipsToBounds: Bool::YES];
            let layer: *mut AnyObject = msg_send![&*container, layer];
            if let Some(layer) = layer.as_ref() {
                let _: () = msg_send![layer, setMasksToBounds: Bool::YES];
            }

            let allocated: Allocated<NSView> = msg_send![class!(QLPreviewView), alloc];
            let preview: Option<Retained<NSView>> =
                msg_send![allocated, initWithFrame: NSRect::default()];
            let preview = preview.ok_or("Quick Look could not open a preview.")?;
            let _: () = msg_send![&*preview, setShouldCloseWithWindow: Bool::NO];
            let _: () = msg_send![&*preview, setAutostarts: Bool::NO];
            let _: () = msg_send![&*preview, setPreviewItem: &*url];
            container.addSubview(&preview);
            (container, preview)
        };
        parent.addSubview(&container);
        Ok(Self {
            container,
            preview,
            opened: std::time::Instant::now(),
            fitted: Cell::new(None),
        })
    }

    // Quick Look needs a frame to start layout. Keep the sheet visible
    // until content arrives. Some providers never report a natural size.
    pub(super) fn loading(&self) -> bool {
        // The initial frame can report a placeholder size before layout.
        let elapsed = self.opened.elapsed().as_millis();
        elapsed < 1400
            && (elapsed < 150 || natural_size(&self.preview).width <= 0.)
            && !is_text_preview(&self.preview)
    }

    pub(super) fn debug_state(&self) -> serde_json::Value {
        let frame = self.preview.frame();
        let container = self.container.frame();
        let natural = natural_size(&self.preview);
        serde_json::json!({
            "container": [container.origin.x, container.origin.y, container.size.width, container.size.height],
            "frame": [frame.origin.x, frame.origin.y, frame.size.width, frame.size.height],
            "hidden": self.container.isHidden(),
            "text": is_text_preview(&self.preview),
            "natural": [natural.width, natural.height],
            "fitted": self.fitted.get().is_some(),
        })
    }

    pub(super) fn hide(&self) {
        if !self.container.isHidden() {
            if let Some(window) = self.preview.window()
                && let Some(responder) = window.firstResponder()
                && let Ok(focused) = responder.downcast::<NSView>()
                && focused.isDescendantOf(&self.preview)
                // SAFETY: The preview is attached to GPUI's NSView on this thread.
                && let Some(parent) = unsafe { self.container.superview() }
            {
                window.makeFirstResponder(Some(&parent));
            }
            self.container.setHidden(true);
        }
    }

    pub(super) fn place(&self, bounds: Bounds<Pixels>, window: &Window, loading: bool) {
        let Some(parent) = content_view(window) else {
            self.hide();
            return;
        };
        let bounds = bounds.intersect(&window.content_mask().bounds);
        if bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
            self.hide();
            return;
        }
        self.container.setAlphaValue(if loading { 0. } else { 1. });
        let parent_bounds = parent.bounds();
        let y = if parent.isFlipped() {
            f64::from(bounds.top())
        } else {
            parent_bounds.size.height - f64::from(bounds.bottom())
        };
        let frame = NSRect::new(
            NSPoint::new(
                parent_bounds.origin.x + f64::from(bounds.left()),
                parent_bounds.origin.y + y,
            ),
            NSSize::new(f64::from(bounds.size.width), f64::from(bounds.size.height)),
        );
        if self.container.frame() != frame {
            self.container.setFrame(frame);
            self.fitted.set(None);
        }
        if self.container.isHidden() {
            self.container.setHidden(false);
        }
        // The page size arrives asynchronously with the display bundle.
        let natural = natural_size(&self.preview);
        let mark = (
            frame.size.width.to_bits(),
            frame.size.height.to_bits(),
            natural.width.to_bits(),
            is_text_preview(&self.preview) as u64,
        );
        if self.fitted.get() == Some(mark) {
            return;
        }
        self.fitted.set(Some(mark));
        fit(&self.preview, frame.size);
        self.preview.setHidden(false);
    }
}

impl Drop for PreviewView {
    fn drop(&mut self) {
        self.hide();
        self.container.removeFromSuperview();
        // SAFETY: This NSView was created as a QLPreviewView on the UI thread.
        // Automatic closing was disabled, so its owner closes it exactly once.
        let _: () = unsafe { msg_send![&*self.preview, close] };
    }
}
