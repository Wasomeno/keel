//! Local playback through AVKit, with native transport, volume and scrubbing.
use block2::RcBlock;
use objc2::{
    class, msg_send,
    rc::{Allocated, Retained},
    runtime::AnyObject,
};
use objc2_app_kit::NSView;
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString, NSURL};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::path::Path;

#[link(name = "QuickLookThumbnailing", kind = "framework")]
#[link(name = "AVKit", kind = "framework")]
#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {}

pub(super) fn open(path: &Path, title: &str, window: &gpui::Window) {
    let Some(RawWindowHandle::AppKit(handle)) = HasWindowHandle::window_handle(window)
        .ok()
        .map(|h| h.as_raw())
    else {
        return;
    };
    // SAFETY: GPUI owns the AppKit view for the lifetime of this window.
    let Some(parent) = unsafe { handle.ns_view.cast::<NSView>().as_ref() }.window() else {
        return;
    };
    let Some(url) = NSURL::from_file_path(path) else {
        return;
    };
    // SAFETY: GPUI click handlers run on the AppKit main thread. The alert
    // owns the AVPlayerView until AppKit dismisses the sheet.
    unsafe {
        let alert: Retained<AnyObject> = msg_send![class!(NSAlert), new];
        let _: () = msg_send![&*alert,setMessageText:&*NSString::from_str(title)];
        let _: *mut AnyObject = msg_send![&*alert,addButtonWithTitle:&*NSString::from_str("Done")];
        if !path.is_file() {
            let _: () = msg_send![&*alert,setInformativeText:&*NSString::from_str("The video file is no longer available.")];
            let done = RcBlock::new(|_: isize| {});
            let _: () =
                msg_send![&*alert,beginSheetModalForWindow:&*parent, completionHandler:&*done];
            return;
        }
        let player: Retained<AnyObject> = msg_send![class!(AVPlayer),playerWithURL:&*url];
        let allocated: Allocated<AnyObject> = msg_send![class!(AVPlayerView), alloc];
        let size = parent.frame().size;
        let w = (size.width - 176.)
            .min((size.height - 220.) * 16. / 9.)
            .clamp(240., 960.);
        let view: Retained<AnyObject> = msg_send![allocated,initWithFrame:NSRect::new(NSPoint::default(),NSSize::new(w,w*9./16.))];
        // AVPlayerViewControlsStyleInline provides the scrubber and transport controls.
        let _: () = msg_send![&*view, setControlsStyle: 1_isize];
        let _: () = msg_send![&*view, setPlayer: &*player];
        let _: () = msg_send![&*view,setShowsFullScreenToggleButton:true];
        let _: () = msg_send![&*alert,setAccessoryView:&*view];
        let _: () = msg_send![&*player, play];
        let done = RcBlock::new(move |_: isize| {
            let _: () = msg_send![&*player, pause];
        });
        let _: () = msg_send![&*alert,beginSheetModalForWindow:&*parent, completionHandler:&*done];
    }
}

// Quick Look generates one cached poster without reading the entire movie into RAM.
use gpui::{Asset, ImageCacheError, ImageSource, RenderImage};
use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSImage};
use objc2_foundation::NSDictionary;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

pub(super) fn poster(path: PathBuf) -> ImageSource {
    ImageSource::Custom(Arc::new(move |window, cx| {
        window.use_asset::<Poster>(&path, cx)
    }))
}

struct Poster;
impl Asset for Poster {
    type Source = PathBuf;
    type Output = Result<Arc<RenderImage>, ImageCacheError>;

    fn load(
        path: PathBuf,
        _: &mut gpui::App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let sender = Mutex::new(Some(tx));
        // SAFETY: The request and callback match QLThumbnailGenerator's API.
        // AppKit retains the representation for the duration of the callback.
        unsafe {
            if let Some(url) = NSURL::from_file_path(&path) {
                let alloc: Allocated<AnyObject> =
                    msg_send![class!(QLThumbnailGenerationRequest), alloc];
                let request: Retained<AnyObject> = msg_send![alloc,initWithFileAtURL:&*url,size:NSSize::new(712.,400.),scale:1.0_f64,representationTypes:4_usize];
                let generator: Retained<AnyObject> =
                    msg_send![class!(QLThumbnailGenerator), sharedGenerator];
                let done = RcBlock::new(move |rep: *mut AnyObject, _err: *mut AnyObject| {
                    let bytes = rep.as_ref().and_then(|rep| {
                        let image: Retained<NSImage> = msg_send![rep, NSImage];
                        let tiff = image.TIFFRepresentation()?;
                        let bitmap = NSBitmapImageRep::imageRepWithData(&tiff)?;
                        let png = bitmap.representationUsingType_properties(
                            NSBitmapImageFileType::PNG,
                            &NSDictionary::new(),
                        )?;
                        Some(png.as_bytes_unchecked().to_vec())
                    });
                    if let Some(tx) = sender.lock().unwrap().take() {
                        let _ = tx.send(bytes);
                    }
                });
                let _: () = msg_send![&*generator,generateBestRepresentationForRequest:&*request,completionHandler:&*done];
            }
        }
        async move {
            let bytes = rx
                .await
                .ok()
                .flatten()
                .ok_or_else(|| std::io::Error::other("No video preview"))?;
            let mut rgba = image::load_from_memory(&bytes)?.into_rgba8();
            for pixel in rgba.chunks_exact_mut(4) {
                pixel.swap(0, 2);
            }
            Ok(Arc::new(RenderImage::new(vec![image::Frame::new(rgba)])))
        }
    }
}
