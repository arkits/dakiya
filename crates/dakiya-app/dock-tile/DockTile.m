// Keeps the chosen icon in the Dock while dakiya isn't running. The Dock loads
// this from the app bundle, because an app can only change its icon while it runs.
// See `native::set_app_icon` for the other side.

#import <AppKit/AppKit.h>

@interface DakiyaDockTile : NSObject <NSDockTilePlugIn>
@end

@implementation DakiyaDockTile {
    NSDockTile *_tile;
    NSBundle *_app;
}

- (void)setDockTile:(NSDockTile *)tile {
    NSDistributedNotificationCenter *center = NSDistributedNotificationCenter.defaultCenter;
    [center removeObserver:self];
    _tile = tile;
    if (!tile) return;
    // Dakiya.app/Contents/PlugIns/DockTile.docktileplugin
    NSURL *plugIn = [NSBundle bundleForClass:self.class].bundleURL;
    _app = [NSBundle bundleWithURL:[plugIn URLByAppendingPathComponent:@"../../.."].standardizedURL];
    [center addObserver:self
               selector:@selector(show)
                   name:[_app.bundleIdentifier stringByAppendingString:@".icon"]
                 object:nil
     suspensionBehavior:NSNotificationSuspensionBehaviorDeliverImmediately];
    [self show];
}

- (void)show {
    CFStringRef domain = (__bridge CFStringRef)_app.bundleIdentifier;
    CFPreferencesAppSynchronize(domain);
    id name = CFBridgingRelease(CFPreferencesCopyAppValue(CFSTR("icon"), domain));
    NSString *path = [name isKindOfClass:NSString.class] ? [_app pathForResource:name ofType:@"png" inDirectory:@"icons"] : nil;
    NSImage *image = path ? [[NSImage alloc] initWithContentsOfFile:path] : nil;
    _tile.contentView = image ? [NSImageView imageViewWithImage:image] : nil;
    [_tile display];
}

@end
