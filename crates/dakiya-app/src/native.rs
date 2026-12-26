//! Parts of the interface that macOS draws itself, so that they look and
//! behave as they do everywhere else on this version of the system.

use gpui::Window;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSAutoresizingMaskOptions, NSColor, NSImage, NSSplitViewController, NSSplitViewItem, NSToolbar, NSToolbarDelegate,
    NSToolbarDisplayMode, NSToolbarItem, NSToolbarItemIdentifier, NSView, NSViewController, NSWindow, NSWindowOrderingMode,
    NSWindowToolbarStyle, NSWorkspace,
};
use objc2_foundation::{NSArray, NSBundle, NSData, NSDistributedNotificationCenter, NSString, NSUserDefaults, ns_string};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// gpui's own view in `window`, which it draws everything into.
pub fn view(window: &Window) -> Option<Retained<NSView>> {
    let RawWindowHandle::AppKit(handle) = HasWindowHandle::window_handle(window).ok()?.as_raw() else { return None };
    // SAFETY: a valid view for as long as the window exists, on the main thread.
    unsafe { Retained::retain(handle.ns_view.as_ptr().cast()) }
}

pub fn ns_window(window: &Window) -> Option<Retained<NSWindow>> {
    view(window)?.window()
}

/// The system's own sidebar, below everything we draw. It is Liquid Glass since
/// macOS 26 and a translucent material before, and the system adapts it to
/// Reduce Transparency, Increase Contrast and whether the window is active.
///
/// Our part is to leave its area unpainted: a background of ours on top would
/// hide the material.
pub struct Sidebar {
    item: Retained<NSSplitViewItem>,
    _controller: Retained<NSSplitViewController>,
}

impl Sidebar {
    /// The window has to be transparent as far as gpui is concerned.
    pub fn new(window: &Window, width: f64) -> Option<Self> {
        let mtm = MainThreadMarker::new()?;
        let ours = view(window)?;
        let ns_window = ours.window()?;
        // SAFETY: only reading the view hierarchy, on the main thread.
        let parent = unsafe { ours.superview() }?;

        let empty = || {
            let c = NSViewController::new(mtm);
            c.setView(&NSView::new(mtm));
            c
        };
        let controller = NSSplitViewController::new(mtm);
        let item = NSSplitViewItem::sidebarWithViewController(&empty());
        item.setMinimumThickness(width);
        item.setMaximumThickness(width);
        controller.addSplitViewItem(&item);
        controller.addSplitViewItem(&NSSplitViewItem::splitViewItemWithViewController(&empty()));
        let split = controller.view();
        split.setFrame(parent.bounds());
        split.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
        parent.addSubview_positioned_relativeTo(&split, NSWindowOrderingMode::Below, Some(&ours));

        // The window itself is an ordinary one again.
        ns_window.setOpaque(true);
        ns_window.setBackgroundColor(Some(&NSColor::windowBackgroundColor()));
        Some(Self { item, _controller: controller })
    }

    pub fn show(&self, shown: bool) {
        if self.item.isCollapsed() == shown {
            self.item.setCollapsed(!shown);
        }
    }
}

/// Whether people asked the system for less animation.
pub fn reduce_motion() -> bool {
    NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

/// The number on the Dock icon.
pub fn dock_badge(count: u32) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let label = (count > 0).then(|| NSString::from_str(&count.to_string()));
    NSApplication::sharedApplication(mtm).dockTile().setBadgeLabel(label.as_deref());
}

/// Replace the app's icon with a picture, or go back to its own.
///
/// This only lasts until the app quits. The name is left for the plug-in that
/// the Dock then asks; see `dock-tile`.
pub fn set_app_icon(name: Option<&str>, image: Option<&[u8]>) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let image = image.and_then(|bytes| NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(bytes)));
    // SAFETY: called on the main thread, with an image or nothing.
    unsafe { NSApplication::sharedApplication(mtm).setApplicationIconImage(image.as_deref()) };

    let Some(id) = NSBundle::mainBundle().bundleIdentifier() else { return };
    let (defaults, key) = (NSUserDefaults::standardUserDefaults(), ns_string!("icon"));
    if defaults.stringForKey(key).map(|n| n.to_string()).as_deref() == name {
        return;
    }
    match name {
        // SAFETY: strings are allowed in the defaults.
        Some(name) => unsafe { defaults.setObject_forKey(Some(&NSString::from_str(name)), key) },
        None => defaults.removeObjectForKey(key),
    }
    let changed = NSString::from_str(&format!("{id}.icon"));
    // SAFETY: there is no object that could be of the wrong type.
    unsafe { NSDistributedNotificationCenter::defaultCenter().postNotificationName_object(&changed, None) };
}

/// One pane of a settings window.
#[derive(Clone, Copy)]
pub struct Tab {
    pub label: &'static str,
    /// Name of an SF Symbol.
    pub symbol: &'static str,
}

struct Tabs {
    tabs: &'static [Tab],
    picked: Box<dyn Fn(usize)>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and nothing implements Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Tabs]
    struct TabsDelegate;

    impl TabsDelegate {
        #[unsafe(method(pick:))]
        fn pick(&self, item: &NSToolbarItem) {
            let name = item.itemIdentifier().to_string();
            if let Some(i) = self.ivars().tabs.iter().position(|t| t.label == name) {
                (self.ivars().picked)(i);
            }
        }
    }

    unsafe impl NSObjectProtocol for TabsDelegate {}

    unsafe impl NSToolbarDelegate for TabsDelegate {
        #[unsafe(method_id(toolbar:itemForItemIdentifier:willBeInsertedIntoToolbar:))]
        fn item(&self, _: &NSToolbar, id: &NSToolbarItemIdentifier, _: bool) -> Option<Retained<NSToolbarItem>> {
            self.make_item(id)
        }

        #[unsafe(method_id(toolbarDefaultItemIdentifiers:))]
        fn default_items(&self, _: &NSToolbar) -> Retained<NSArray<NSToolbarItemIdentifier>> {
            self.names()
        }

        #[unsafe(method_id(toolbarAllowedItemIdentifiers:))]
        fn allowed_items(&self, _: &NSToolbar) -> Retained<NSArray<NSToolbarItemIdentifier>> {
            self.names()
        }

        #[unsafe(method_id(toolbarSelectableItemIdentifiers:))]
        fn selectable_items(&self, _: &NSToolbar) -> Retained<NSArray<NSToolbarItemIdentifier>> {
            self.names()
        }
    }
);

impl TabsDelegate {
    fn make_item(&self, id: &NSToolbarItemIdentifier) -> Option<Retained<NSToolbarItem>> {
        let name = id.to_string();
        let tab = self.ivars().tabs.iter().find(|t| t.label == name)?;
        let item = NSToolbarItem::initWithItemIdentifier(NSToolbarItem::alloc(self.mtm()), id);
        let label = NSString::from_str(tab.label);
        item.setLabel(&label);
        item.setImage(
            NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str(tab.symbol), Some(&label)).as_deref(),
        );
        let target: &AnyObject = self;
        // SAFETY: `pick:` takes the item that was clicked.
        unsafe {
            item.setTarget(Some(target));
            item.setAction(Some(sel!(pick:)));
        }
        Some(item)
    }

    fn names(&self) -> Retained<NSArray<NSToolbarItemIdentifier>> {
        let names: Vec<_> = self.ivars().tabs.iter().map(|t| NSString::from_str(t.label)).collect();
        NSArray::from_retained_slice(&names)
    }
}

/// The toolbar of a settings window, with a button for each pane.
pub struct TabBar {
    toolbar: Retained<NSToolbar>,
    tabs: &'static [Tab],
    // The toolbar doesn't keep it alive.
    _delegate: Retained<TabsDelegate>,
}

impl TabBar {
    /// Changes the size of the window, about which gpui is told at once. So
    /// don't call this while gpui is in the middle of an update.
    pub fn new(tabs: &'static [Tab], window: &NSWindow, picked: impl Fn(usize) + 'static) -> Option<Self> {
        let mtm = MainThreadMarker::new()?;
        let delegate = TabsDelegate::alloc(mtm).set_ivars(Tabs { tabs, picked: Box::new(picked) });
        // SAFETY: NSObject's plain initializer.
        let delegate: Retained<TabsDelegate> = unsafe { msg_send![super(delegate), init] };
        let toolbar = NSToolbar::initWithIdentifier(NSToolbar::alloc(mtm), ns_string!("settings"));
        toolbar.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        toolbar.setAllowsUserCustomization(false);
        toolbar.setDisplayMode(NSToolbarDisplayMode::IconAndLabel);
        window.setToolbarStyle(NSWindowToolbarStyle::Preference);
        window.setToolbar(Some(&toolbar));
        Some(Self { toolbar, tabs, _delegate: delegate })
    }

    pub fn select(&self, tab: usize) {
        self.toolbar.setSelectedItemIdentifier(Some(&NSString::from_str(self.tabs[tab].label)));
    }

    /// Do what a click does, after the current update.
    #[cfg(feature = "drive")]
    pub fn press(&self, tab: usize) {
        let items = self.toolbar.items();
        let item = items.objectAtIndex(tab);
        // SAFETY: what AppKit sends, with the same argument.
        unsafe { msg_send![&*self._delegate, performSelector: sel!(pick:), withObject: &*item, afterDelay: 0.0f64] }
    }
}

/// Put `window` on screen, but behind the windows of all other programs, and
/// log its number. System materials aren't drawn offscreen.
#[cfg(feature = "drive")]
pub fn put_behind(window: &Window) {
    let Some(w) = ns_window(window) else { return };
    // Just above the desktop icons.
    w.setLevel(-2147483602);
    w.setFrameOrigin(objc2_foundation::NSPoint::new(200., 200.));
    w.orderFrontRegardless();
    tracing::info!("window number {}", w.windowNumber());
}

/// Make the whole app dark or light.
#[cfg(feature = "drive")]
pub fn set_appearance(dark: bool) {
    use objc2_app_kit::{NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua};
    let Some(mtm) = MainThreadMarker::new() else { return };
    // SAFETY: constants of AppKit.
    let name = unsafe { if dark { NSAppearanceNameDarkAqua } else { NSAppearanceNameAqua } };
    NSApplication::sharedApplication(mtm).setAppearance(NSAppearance::appearanceNamed(name).as_deref());
}
