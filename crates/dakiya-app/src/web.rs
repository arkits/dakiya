//! The web view that shows HTML mail as its sender designed it.
//!
//! It lies on top of our own drawing, so it has to be hidden whenever something
//! else belongs in its place. It is kept as powerless as possible: no scripts,
//! no navigation, nothing stored, and [`dakiya_core::html`] decides what may
//! load. Links open in the browser.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::{native, rt};
use block2::DynBlock;
use dakiya_core::Mail;
use dakiya_core::html::{WebPage, safe_link};
use gpui::{App, Bounds, Hsla, Pixels, Window};
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSColor, NSEvent, NSMenu, NSView,
};
use objc2_foundation::{NSData, NSError, NSPoint, NSRect, NSSize, NSString, NSURLResponse, ns_string};
use objc2_web_kit::{
    WKCookiePolicy, WKNavigation, WKNavigationAction, WKNavigationActionPolicy, WKNavigationDelegate, WKNavigationType, WKURLSchemeHandler,
    WKURLSchemeTask, WKWebView, WKWebViewConfiguration, WKWebsiteDataStore,
};

type Image = Option<(String, Vec<u8>)>;

define_class!(
    // SAFETY: WKWebView may be subclassed, and nothing implements Drop.
    #[unsafe(super(WKWebView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Box<dyn Fn()>]
    struct PageView;

    impl PageView {
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            (self.ivars())();
            // SAFETY: the same call, passed on.
            unsafe { msg_send![super(self), mouseDown: event] }
        }

        /// Our shortcuts keep working after a click in the message. Only the
        /// keys that scroll by a page stay here.
        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let key = event.charactersIgnoringModifiers().map(|s| s.to_string()).unwrap_or_default();
            // Page up, page down.
            if matches!(key.as_str(), " " | "\u{f72c}" | "\u{f72d}") {
                // SAFETY: the same call, passed on.
                return unsafe { msg_send![super(self), keyDown: event] };
            }
            self.give_back_keyboard();
            // SAFETY: only reading the view hierarchy, on the main thread.
            if let Some(parent) = unsafe { self.superview() } {
                parent.keyDown(event);
            }
        }

        /// "Reload" would leave an empty page.
        #[unsafe(method(willOpenMenu:withEvent:))]
        fn will_open_menu(&self, menu: &NSMenu, _event: &NSEvent) {
            for item in menu.itemArray() {
                // SAFETY: a plain getter.
                let id: Option<Retained<NSString>> = unsafe { msg_send![&item, identifier] };
                let id = id.map(|s| s.to_string()).unwrap_or_default();
                if ["Reload", "GoBack", "GoForward", "InNewWindow", "Download"].iter().any(|w| id.contains(w)) {
                    menu.removeItem(&item);
                }
            }
        }
    }
);

impl PageView {
    fn give_back_keyboard(&self) {
        // SAFETY: only reading the view hierarchy, on the main thread.
        if let (Some(window), Some(parent)) = (self.window(), unsafe { self.superview() }) {
            window.makeFirstResponder(Some(&parent));
        }
    }
}

define_class!(
    /// Keeps the view on the message it was given.
    // SAFETY: NSObject has no subclassing requirements, and nothing implements Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = RefCell<Retained<NSString>>]
    struct Guard;

    unsafe impl NSObjectProtocol for Guard {}

    unsafe impl WKNavigationDelegate for Guard {
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn decide(&self, _view: &WKWebView, action: &WKNavigationAction, decide: &DynBlock<dyn Fn(WKNavigationActionPolicy)>) {
            // SAFETY: plain getters.
            let (kind, url) = unsafe { (action.navigationType(), action.request().URL()) };
            let url = url.and_then(|u| u.absoluteString()).map(|s| s.to_string()).unwrap_or_default();
            if kind == WKNavigationType::LinkActivated
                && let Some(url) = safe_link(&url)
            {
                std::process::Command::new("open").arg(url).spawn().ok();
            }
            let ours = kind == WKNavigationType::Other && url == "about:blank";
            decide.call((if ours { WKNavigationActionPolicy::Allow } else { WKNavigationActionPolicy::Cancel },));
        }

        #[unsafe(method(webView:didCommitNavigation:))]
        fn committed(&self, view: &WKWebView, _navigation: Option<&WKNavigation>) {
            view.setAlphaValue(1.);
        }

        #[unsafe(method(webViewWebContentProcessDidTerminate:))]
        fn crashed(&self, view: &WKWebView) {
            tracing::warn!("the web view's process ended; loading the message again");
            // SAFETY: called on the main thread.
            unsafe { view.loadHTMLString_baseURL(&self.ivars().borrow(), None) };
        }
    }
);

type Task = Retained<ProtocolObject<dyn WKURLSchemeTask>>;
type Reply = Box<dyn FnOnce(Image)>;

struct Images {
    fetch: Box<dyn Fn(String, Reply)>,
    /// Requests that WebKit still wants answered. Answering others is an error.
    waiting: RefCell<Vec<Task>>,
}

define_class!(
    /// Serves `cid:` images, which are parts of the message itself.
    // SAFETY: NSObject has no subclassing requirements, and nothing implements Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Images]
    struct CidHandler;

    unsafe impl NSObjectProtocol for CidHandler {}

    unsafe impl WKURLSchemeHandler for CidHandler {
        #[unsafe(method(webView:startURLSchemeTask:))]
        fn start(&self, _view: &WKWebView, task: &ProtocolObject<dyn WKURLSchemeTask>) {
            // SAFETY: a plain getter.
            let url = unsafe { task.request() }.URL().and_then(|u| u.absoluteString()).map(|s| s.to_string()).unwrap_or_default();
            let cid = url.get(4..).unwrap_or_default().to_owned();
            let task: Task = objc2::Message::retain(task);
            self.ivars().waiting.borrow_mut().push(task.clone());
            let this = objc2::Message::retain(self);
            (self.ivars().fetch)(cid, Box::new(move |image| this.answer(&task, image)));
        }

        #[unsafe(method(webView:stopURLSchemeTask:))]
        fn stop(&self, _view: &WKWebView, task: &ProtocolObject<dyn WKURLSchemeTask>) {
            self.take(task);
        }
    }
);

impl CidHandler {
    fn take(&self, task: &ProtocolObject<dyn WKURLSchemeTask>) -> bool {
        let mut waiting = self.ivars().waiting.borrow_mut();
        let at = waiting.iter().position(|t| std::ptr::eq(&**t, task));
        at.map(|i| waiting.remove(i)).is_some()
    }

    fn answer(&self, task: &Task, image: Image) {
        if !self.take(task) {
            return;
        }
        // SAFETY: the task was started and neither stopped nor finished.
        unsafe {
            match (image, task.request().URL()) {
                (Some((mime, data)), Some(url)) => {
                    let response = NSURLResponse::initWithURL_MIMEType_expectedContentLength_textEncodingName(
                        objc2::AnyThread::alloc(),
                        &url,
                        Some(&NSString::from_str(&mime)),
                        data.len() as isize,
                        None,
                    );
                    task.didReceiveResponse(&response);
                    task.didReceiveData(&NSData::from_vec(data));
                    task.didFinish();
                }
                _ => task.didFailWithError(&NSError::errorWithDomain_code_userInfo(ns_string!("dakiya"), 1, None)),
            }
        }
    }
}

pub struct WebPane {
    view: Retained<PageView>,
    guard: Retained<Guard>,
    /// The message whose images are asked for.
    message: Rc<Cell<i64>>,
}

impl Drop for WebPane {
    fn drop(&mut self) {
        self.view.removeFromSuperview();
    }
}

impl WebPane {
    /// `clicked` runs when the message is clicked, which gpui doesn't notice.
    pub fn new(mail: Mail, window: &Window, cx: &App, clicked: impl Fn() + 'static) -> Option<Self> {
        let mtm = MainThreadMarker::new()?;
        let parent = native::view(window)?;

        let message = Rc::new(Cell::new(0));
        let (cx, current) = (cx.to_async(), message.clone());
        let fetch = move |cid: String, reply: Reply| {
            let (mail, id) = (mail.clone(), current.get());
            cx.spawn(async move |_| {
                let image = rt::io(async move { mail.inline_image(id, &cid).await }).await;
                reply(image.inspect_err(|e| tracing::debug!("embedded image: {e:#}")).ok());
            })
            .detach();
        };
        let images = CidHandler::alloc(mtm).set_ivars(Images { fetch: Box::new(fetch), waiting: RefCell::default() });
        // SAFETY: NSObject's plain initializer.
        let images: Retained<CidHandler> = unsafe { msg_send![super(images), init] };
        let guard = Guard::alloc(mtm).set_ivars(RefCell::new(NSString::new()));
        // SAFETY: as above.
        let guard: Retained<Guard> = unsafe { msg_send![super(guard), init] };

        // SAFETY: documented setters, all on the main thread. `cid` is not a
        // scheme WebKit handles itself, which is what the handler requires.
        let view = unsafe {
            let config = WKWebViewConfiguration::new(mtm);
            config.defaultWebpagePreferences().setAllowsContentJavaScript(false);
            let store = WKWebsiteDataStore::nonPersistentDataStore(mtm);
            // Otherwise the pictures of one message could be linked to those of the next.
            let cookies = store.httpCookieStore();
            if cookies.respondsToSelector(sel!(setCookiePolicy:completionHandler:)) {
                cookies.setCookiePolicy_completionHandler(WKCookiePolicy::Disallow, None);
            }
            config.setWebsiteDataStore(&store);
            config.setURLSchemeHandler_forURLScheme(Some(ProtocolObject::from_ref(&*images)), ns_string!("cid"));
            let view = PageView::alloc(mtm).set_ivars(Box::new(clicked) as Box<dyn Fn()>);
            let view: Retained<PageView> = msg_send![super(view), initWithFrame: NSRect::ZERO, configuration: &*config];
            view.setNavigationDelegate(Some(ProtocolObject::from_ref(&*guard)));
            view.setAllowsLinkPreview(false);
            view.setAllowsMagnification(true);
            view
        };
        view.setHidden(true);
        parent.addSubview(&view);
        Some(Self { view, guard, message })
    }

    /// `text_size` is in percent.
    pub fn load(&self, message: i64, page: &WebPage, background: Hsla, text_size: u16) {
        self.message.set(message);
        // SAFETY: constants of AppKit.
        let name = unsafe { if page.dark { NSAppearanceNameDarkAqua } else { NSAppearanceNameAqua } };
        let html = NSString::from_str(&page.document);
        *self.guard.ivars().borrow_mut() = html.clone();
        let c = background.to_rgb();
        let color = if page.dark {
            NSColor::colorWithSRGBRed_green_blue_alpha(c.r.into(), c.g.into(), c.b.into(), 1.)
        } else {
            NSColor::whiteColor()
        };
        self.view.setAppearance(NSAppearance::appearanceNamed(name).as_deref());
        // Not the previous message under the new one's header.
        self.view.setAlphaValue(0.);
        // SAFETY: documented calls, on the main thread.
        unsafe {
            self.view.setUnderPageBackgroundColor(Some(&color));
            self.view.setMagnification(1.);
            self.view.setPageZoom(f64::from(text_size) / 100.);
            self.view.loadHTMLString_baseURL(&html, None);
        }
    }

    /// Show the view at `bounds` of the window.
    pub fn place(&self, bounds: Bounds<Pixels>) {
        // SAFETY: only reading the view hierarchy, on the main thread.
        let Some(parent) = (unsafe { self.view.superview() }) else { return };
        let (w, h) = (f64::from(bounds.size.width), f64::from(bounds.size.height));
        // AppKit counts from the bottom.
        let y = parent.bounds().size.height - f64::from(bounds.origin.y) - h;
        let frame = NSRect::new(NSPoint::new(bounds.origin.x.into(), y), NSSize::new(w, h));
        if self.view.frame() != frame {
            self.view.setFrame(frame);
        }
        if self.view.isHidden() {
            self.view.setHidden(false);
        }
    }

    pub fn hide(&self) {
        if self.view.isHidden() {
            return;
        }
        // A hidden view would swallow the keyboard.
        let focused = self.view.window().and_then(|w| w.firstResponder());
        let focused = focused.and_then(|r| r.downcast::<NSView>().ok());
        if focused.is_some_and(|v| v.isDescendantOf(&self.view)) {
            self.view.give_back_keyboard();
        }
        self.view.setHidden(true);
    }

    pub fn copy(&self) {
        // SAFETY: standard editing actions, which WKWebView implements.
        unsafe { msg_send![&self.view, copy: None::<&NSObject>] }
    }

    pub fn select_all(&self) {
        // SAFETY: as above.
        unsafe { msg_send![&self.view, selectAll: None::<&NSObject>] }
    }
}

/// The web view in `window`.
#[cfg(feature = "drive")]
fn find(window: &Window) -> Option<Retained<PageView>> {
    native::view(window)?.subviews().iter().find_map(|v| v.downcast::<PageView>().ok())
}

/// Click into the web view, then press a key, once the current update is over.
#[cfg(feature = "drive")]
pub fn press(window: &Window, key: &str) {
    use objc2_app_kit::{NSEventModifierFlags, NSEventType};
    let Some(view) = find(window) else { return tracing::error!("no web view") };
    let key = NSString::from_str(key);
    let run = block2::RcBlock::new(move || {
        let Some(window) = view.window() else { return };
        window.makeFirstResponder(Some(&view));
        (view.ivars())();
        let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::KeyDown, NSPoint::ZERO, NSEventModifierFlags::empty(), 0., window.windowNumber(), None, &key, &key, false, 38,
        );
        if let Some(event) = event {
            window.sendEvent(&event);
        }
        let kept = window.firstResponder().is_some_and(|r| std::ptr::eq(Retained::as_ptr(&r).cast::<PageView>(), Retained::as_ptr(&view)));
        tracing::info!("pressed {key}; the web view kept the keyboard: {kept}");
    });
    // SAFETY: the block runs on the main thread, where it was made.
    unsafe { objc2_foundation::NSRunLoop::mainRunLoop().performBlock(&run) };
}

/// Write what the web view of `window` shows to a PNG file.
#[cfg(feature = "drive")]
pub fn snapshot(window: &Window, path: &str) {
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSImage};
    if let Some(v) = find(window) {
        let f = v.frame();
        tracing::info!("web view: hidden {} at {:?} {:?}", v.isHidden(), f.origin, f.size);
        let path = path.to_owned();
        let done = block2::RcBlock::new(move |image: *mut NSImage, _: *mut NSError| {
            // SAFETY: WebKit passes an image or null.
            let Some(image) = (unsafe { image.as_ref() }) else { return tracing::error!("no snapshot") };
            let rep = image.TIFFRepresentation().and_then(|t| NSBitmapImageRep::imageRepWithData(&t));
            // SAFETY: no properties are passed.
            let png = rep.and_then(|r| unsafe {
                r.representationUsingType_properties(NSBitmapImageFileType::PNG, &objc2_foundation::NSDictionary::new())
            });
            if let Some(png) = png {
                std::fs::write(&path, png.to_vec()).ok();
            }
        });
        // SAFETY: a documented call, on the main thread.
        unsafe { v.takeSnapshotWithConfiguration_completionHandler(None, &done) };
    }
}
