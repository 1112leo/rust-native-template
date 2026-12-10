#import <AppKit/AppKit.h>

extern int native_update_start(void);
extern int native_update_poll(void);
extern int native_startup_update(void);
extern int native_update_cancel(void);
extern int native_window_ready(void);

@interface TemplateDelegate : NSObject <NSApplicationDelegate>
@property(nonatomic,strong) NSTextField *status;
@property(nonatomic,strong) NSButton *button;
@property(nonatomic,strong) NSTimer *timer;
@end

@implementation TemplateDelegate
- (BOOL)applicationShouldTerminateAfterLastWindowClosed:(NSApplication *)sender {
    (void)sender; return YES;
}
- (NSApplicationTerminateReply)applicationShouldTerminate:(NSApplication *)sender {
    (void)sender;
    if (native_update_cancel() != 0) {
        self.status.stringValue = @"Cannot stop worker; retry closing.";
        return NSTerminateCancel;
    }
    [self.timer invalidate];
    self.timer = nil;
    return NSTerminateNow;
}
- (void)showResult:(int)code {
    if (code == 10) {
        self.button.enabled = NO;
        self.status.stringValue = @"Checking or installing update...";
        if (!self.timer) {
            self.timer = [NSTimer scheduledTimerWithTimeInterval:0.15 target:self selector:@selector(poll:) userInfo:nil repeats:YES];
        }
        return;
    }
    [self.timer invalidate]; self.timer = nil;
    self.button.enabled = YES;
    if (code == 12) { [NSApp terminate:nil]; return; }
    self.status.stringValue = code == 0 ? @"No newer release."
        : code == 4 ? @"Update configuration is missing."
        : code == 21 ? @"Update cleanup requires attention."
        : code == 5 ? @"Update timed out." : @"Update failed; review local diagnostics.";
}
- (void)start:(id)sender { (void)sender; [self showResult:native_update_start()]; }
- (void)poll:(NSTimer *)sender {
    (void)sender; int code = native_update_poll();
    if (code != 10) [self showResult:code];
}
@end

int native_app_native_run(void) {
    @autoreleasepool {
        NSApplication *app = [NSApplication sharedApplication];
        [app setActivationPolicy:NSApplicationActivationPolicyRegular];
        __attribute__((objc_precise_lifetime)) TemplateDelegate *delegate = [TemplateDelegate new];
        app.delegate = delegate;
        __attribute__((objc_precise_lifetime)) NSWindow *window = [[NSWindow alloc]
            initWithContentRect:NSMakeRect(0, 0, 560, 300)
            styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskClosable |
                      NSWindowStyleMaskMiniaturizable | NSWindowStyleMaskResizable
            backing:NSBackingStoreBuffered defer:NO];
        window.releasedWhenClosed = NO;
        window.title = @"Native Template";
        [window center];
        NSTextField *heading = [NSTextField labelWithString:@"Native Template"];
        heading.font = [NSFont boldSystemFontOfSize:22];
        delegate.status = [NSTextField labelWithString:@"Ready"];
        delegate.button = [NSButton buttonWithTitle:@"Check for updates" target:delegate action:@selector(start:)];
        NSStackView *content = [NSStackView stackViewWithViews:@[heading, delegate.status, delegate.button]];
        content.orientation = NSUserInterfaceLayoutOrientationVertical;
        content.alignment = NSLayoutAttributeLeading;
        content.spacing = 12;
        content.translatesAutoresizingMaskIntoConstraints = NO;
        [window.contentView addSubview:content];
        [NSLayoutConstraint activateConstraints:@[
            [content.topAnchor constraintEqualToAnchor:window.contentView.topAnchor constant:20],
            [content.leadingAnchor constraintEqualToAnchor:window.contentView.leadingAnchor constant:20],
            [content.trailingAnchor constraintLessThanOrEqualToAnchor:window.contentView.trailingAnchor constant:-20]
        ]];
        window.minSize = NSMakeSize(480, 240);
        [app finishLaunching];
        [window makeKeyAndOrderFront:nil];
        [app activateIgnoringOtherApps:YES];
        if (native_window_ready() != 0) return 2;
        int startup = native_startup_update();
        if (startup >= 0) [delegate showResult:startup];
        [app run];
        return 0;
    }
}
