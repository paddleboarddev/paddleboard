use gpui::{Bounds, Pixels, Window};

/// The browser panel's native web view, attached as a child of the window's
/// content view. Dropping it calls `removeFromSuperview`, which fully detaches
/// the WKWebView from the window.
#[cfg(target_os = "macos")]
pub(crate) struct Webview {
    webview: wry::WebView,
}

/// The embedded web view is macOS-only; elsewhere none can exist, and the
/// panel stays empty, as it always has.
#[cfg(not(target_os = "macos"))]
pub(crate) enum Webview {}

#[cfg(target_os = "macos")]
impl Webview {
    /// Attaches a web view to `window` at zero size; `set_bounds` places it
    /// during the next prepaint. Returns `None` (and logs) if wry fails, so an
    /// empty panel always has a reason in the log.
    pub(crate) fn new(window: &Window, url: &str) -> Option<Self> {
        let builder = wry::WebViewBuilder::new()
            .with_url(url)
            .with_bounds(logical_rect(0.0, 0.0, 0.0, 0.0));
        match builder.build_as_child(window) {
            Ok(webview) => Some(Self { webview }),
            Err(error) => {
                log::error!("Failed to attach webview for {url}: {error}");
                None
            }
        }
    }

    pub(crate) fn set_bounds(&self, bounds: Bounds<Pixels>) {
        // wry flips Y itself when the parent view isn't flipped (it converts
        // `frame.height - y - height`), and GPUI's macOS view never overrides
        // `isFlipped`, so GPUI's top-left coordinates go in as they are.
        // Re-verified against wry 0.57 (#220). If GPUI ever makes its view
        // flipped, this starts double-counting and the webview jumps.
        let rect = logical_rect(
            f64::from(bounds.origin.x),
            f64::from(bounds.origin.y),
            f64::from(bounds.size.width),
            f64::from(bounds.size.height),
        );
        if let Err(error) = self.webview.set_bounds(rect) {
            log::error!("Failed to place webview: {error}");
        }
    }

    pub(crate) fn show(&self) {
        if let Err(error) = self.webview.set_visible(true) {
            log::error!("Failed to show webview: {error}");
        }
    }

    pub(crate) fn navigate(&self, url: &str) {
        if let Err(error) = self.webview.load_url(url) {
            log::error!("Failed to navigate webview to {url}: {error}");
        }
    }
}

#[cfg(target_os = "macos")]
fn logical_rect(x: f64, y: f64, width: f64, height: f64) -> wry::Rect {
    wry::Rect {
        position: wry::dpi::Position::Logical(wry::dpi::LogicalPosition::new(x, y)),
        size: wry::dpi::Size::Logical(wry::dpi::LogicalSize::new(width, height)),
    }
}

#[cfg(not(target_os = "macos"))]
impl Webview {
    pub(crate) fn new(_window: &Window, _url: &str) -> Option<Self> {
        None
    }

    pub(crate) fn set_bounds(&self, _bounds: Bounds<Pixels>) {
        match *self {}
    }

    pub(crate) fn show(&self) {
        match *self {}
    }

    pub(crate) fn navigate(&self, _url: &str) {
        match *self {}
    }
}
