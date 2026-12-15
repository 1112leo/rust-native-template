#import "macos_ui.h"

extern int native_update_start(void);
extern int native_update_poll(void);
extern int native_startup_update(void);
extern int native_update_cancel(void);
extern int native_window_ready(void);

@interface TemplateDelegate : NSObject <NSApplicationDelegate, NSWindowDelegate>
@property(nonatomic,strong) NSTextField *status;
@property(nonatomic,strong) NSButton *button;
@property(nonatomic,strong) NSTimer *timer;
#ifdef NATIVE_UI_PREVIEW
@property(nonatomic,assign) BOOL preview;
#endif
@property(nonatomic,assign) BOOL closing;
@end

static BOOL isPreview(TemplateDelegate *delegate) {
#ifdef NATIVE_UI_PREVIEW
    return delegate.preview;
#else
    (void)delegate; return NO;
#endif
}

@implementation TemplateDelegate
- (BOOL)applicationShouldTerminateAfterLastWindowClosed:(NSApplication *)sender {
    (void)sender; return YES;
}
- (BOOL)prepareToClose {
    if(self.closing || isPreview(self)) return YES;
    if(native_update_cancel()!=0) {
        self.status.stringValue=@"Cannot stop worker; retry closing."; return NO;
    }
    [self.timer invalidate]; self.timer=nil; self.closing=YES;
    return YES;
}
- (BOOL)windowShouldClose:(NSWindow *)sender { (void)sender; return [self prepareToClose]; }
- (NSApplicationTerminateReply)applicationShouldTerminate:(NSApplication *)sender {
    (void)sender; return [self prepareToClose]?NSTerminateNow:NSTerminateCancel;
}
- (void)showResult:(int)code {
    if (code == 10) {
        self.button.enabled = NO;
        self.status.stringValue = @"Checking or installing update...";
        if (!self.timer) self.timer=[NSTimer scheduledTimerWithTimeInterval:0.15 target:self selector:@selector(poll:) userInfo:nil repeats:YES];
        return;
    }
    [self.timer invalidate]; self.timer=nil;
    self.button.enabled=YES;
    if(code==12) { [NSApp terminate:nil]; return; }
    self.status.stringValue=code==0?@"No newer release.":code==4?@"Update configuration is missing.":
        code==21?@"Update cleanup requires attention.":code==5?@"Update timed out.":@"Update failed; review local diagnostics.";
}
- (void)start:(id)sender {
    (void)sender;
    if(isPreview(self)) { self.status.stringValue=@"Preview only — no update started."; return; }
    [self showResult:native_update_start()];
}
- (void)poll:(NSTimer *)sender {
    (void)sender; if(isPreview(self)) return;
    int code=native_update_poll(); if(code!=10) [self showResult:code];
}
@end

static int run_native(BOOL preview,int theme) {
#ifndef NATIVE_UI_PREVIEW
    (void)preview; (void)theme;
    const BOOL previewEnabled=NO;
#else
    const BOOL previewEnabled=preview;
#endif
    @autoreleasepool {
        NSApplication *app=[NSApplication sharedApplication];
        [app setActivationPolicy:NSApplicationActivationPolicyRegular];
#ifdef NATIVE_UI_PREVIEW
        if(previewEnabled && theme>=0) app.appearance=[NSAppearance appearanceNamed:theme?NSAppearanceNameDarkAqua:NSAppearanceNameAqua];
#endif
        __attribute__((objc_precise_lifetime)) TemplateDelegate *delegate=[TemplateDelegate new];
#ifdef NATIVE_UI_PREVIEW
        delegate.preview=previewEnabled;
#endif
        app.delegate=delegate;
        __attribute__((objc_precise_lifetime)) NSWindow *window=[[NSWindow alloc]
            initWithContentRect:NSMakeRect(0,0,560,300)
            styleMask:NSWindowStyleMaskTitled|NSWindowStyleMaskClosable|NSWindowStyleMaskMiniaturizable|NSWindowStyleMaskResizable
            backing:NSBackingStoreBuffered defer:NO];
        window.releasedWhenClosed=NO; window.delegate=delegate;
        window.title=previewEnabled?@"Native Template — UI Preview":@"Native Template";
        window.backgroundColor=pageColor();
        window.minSize=NSMakeSize(320,180);
        NSTextField *heading=label(@"Native Template",22,NSFontWeightSemibold);
        delegate.status=statusLabel();
        delegate.status.stringValue=previewEnabled?@"UI preview — no services are active.":@"Ready";
        delegate.button=[NSButton buttonWithTitle:@"Check for updates" target:delegate action:@selector(start:)];
        delegate.button.controlSize=NSControlSizeLarge;
        [delegate.button.heightAnchor constraintGreaterThanOrEqualToConstant:32].active=YES;
        emphasizeButton(delegate.button);
        NSStackView *inside=section(@[detail(@"Application updates"),delegate.status,delegate.button],12);
        fitWidth(delegate.status,inside);
        NSView *panel=card(inside);
        NSStackView *content=section(@[heading,panel],12);
        fitWidth(panel,content);
        NSScrollView *scroll=scrollContent(content);
        scroll.translatesAutoresizingMaskIntoConstraints=NO;
        [window.contentView addSubview:scroll];
        [NSLayoutConstraint activateConstraints:@[
            [scroll.topAnchor constraintEqualToAnchor:window.contentView.topAnchor],
            [scroll.leadingAnchor constraintEqualToAnchor:window.contentView.leadingAnchor],
            [scroll.trailingAnchor constraintEqualToAnchor:window.contentView.trailingAnchor],
            [scroll.bottomAnchor constraintEqualToAnchor:window.contentView.bottomAnchor]
        ]];
        NSMenu *menu=[NSMenu new]; NSMenuItem *item=[NSMenuItem new]; [menu addItem:item];
        item.submenu=[[NSMenu alloc] initWithTitle:@"Native Template"];
        [item.submenu addItemWithTitle:@"Quit Native Template" action:@selector(terminate:) keyEquivalent:@"q"];
        app.mainMenu=menu;
        [window center]; [app finishLaunching]; [window makeKeyAndOrderFront:nil];
        [app activateIgnoringOtherApps:YES];
        if(!previewEnabled) {
            if(native_window_ready()!=0) return 2;
            int startup=native_startup_update();
            if(startup>=0) [delegate showResult:startup];
        }
        [app run];
        return [delegate prepareToClose]?0:2;
    }
}
int native_app_native_run(void) { return run_native(NO,-1); }
#ifdef NATIVE_UI_PREVIEW
int native_app_native_preview(int theme) { return run_native(YES,theme); }
#endif
