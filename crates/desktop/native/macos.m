#import <AppKit/AppKit.h>
@interface TemplateDelegate : NSObject <NSApplicationDelegate>
@end
@implementation TemplateDelegate
- (BOOL)applicationShouldTerminateAfterLastWindowClosed:(NSApplication *)sender {
    (void)sender;
    return YES;
}
@end

int native_app_native_run(void) {
    @autoreleasepool {
        NSApplication *app = [NSApplication sharedApplication];
        [app setActivationPolicy:NSApplicationActivationPolicyRegular];
        __attribute__((objc_precise_lifetime)) TemplateDelegate *delegate = [TemplateDelegate new];
        app.delegate = delegate;
        __attribute__((objc_precise_lifetime)) NSWindow *window = [[NSWindow alloc]
            initWithContentRect:NSMakeRect(0, 0, 600, 360)
            styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskClosable |
                      NSWindowStyleMaskMiniaturizable | NSWindowStyleMaskResizable
            backing:NSBackingStoreBuffered defer:NO];
        window.releasedWhenClosed = NO;
        window.title = @"Native Template";
        [window center];
        NSTextField *heading = [NSTextField labelWithString:@"Native Template"];
        heading.font = [NSFont boldSystemFontOfSize:22];
        NSTextField *status = [NSTextField labelWithString:
            @"Native development build — existing features are not connected yet."];
        NSStackView *content = [NSStackView stackViewWithViews:@[heading, status]];
        content.orientation = NSUserInterfaceLayoutOrientationVertical;
        content.alignment = NSLayoutAttributeLeading;
        content.spacing = 12;
        content.translatesAutoresizingMaskIntoConstraints = NO;
        [window.contentView addSubview:content];
        [NSLayoutConstraint activateConstraints:@[
            [content.topAnchor constraintEqualToAnchor:window.contentView.topAnchor constant:20],
            [content.leadingAnchor constraintEqualToAnchor:window.contentView.leadingAnchor constant:20],
            [content.trailingAnchor constraintEqualToAnchor:window.contentView.trailingAnchor constant:-20]
        ]];
        window.minSize = NSMakeSize(540, 240);
        [app finishLaunching];
        [window makeKeyAndOrderFront:nil];
        [app activateIgnoringOtherApps:YES];
        [app run];
        return 0;
    }
}
