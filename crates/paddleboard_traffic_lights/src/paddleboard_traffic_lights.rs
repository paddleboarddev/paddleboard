use gpui::{Pixels, Window};

/// The x coordinate, in window points, where the rightmost standard window
/// button (zoom) ends. Measured from AppKit rather than assumed, because the
/// buttons' size and spacing depend on both the running macOS version and the
/// SDK the app was linked against. `None` when there is nothing to measure.
#[cfg(target_os = "macos")]
pub fn trailing_edge(window: &Window) -> Option<Pixels> {
    use objc2_app_kit::{NSView, NSWindowButton};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let RawWindowHandle::AppKit(handle) = HasWindowHandle::window_handle(window).ok()?.as_raw()
    else {
        return None;
    };
    // SAFETY: GPUI's macOS window handle wraps the window's content NSView,
    // which lives as long as the window, and `window` is borrowed for this call.
    let view = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
    let zoom = view
        .window()?
        .standardWindowButton(NSWindowButton::ZoomButton)?;
    // Converting to window coordinates makes this independent of how AppKit
    // nests the buttons inside the titlebar container.
    let frame = zoom.convertRect_toView(zoom.bounds(), None);
    Some(Pixels::from(frame.origin.x + frame.size.width))
}

#[cfg(not(target_os = "macos"))]
pub fn trailing_edge(_window: &Window) -> Option<Pixels> {
    None
}
