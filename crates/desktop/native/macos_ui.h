#ifndef NATIVE_MACOS_UI_H
#define NATIVE_MACOS_UI_H
#import <AppKit/AppKit.h>
/* Shared AppKit palette, wrapping labels, stacks and rounded cards. */
static NSTextField *label(NSString *text, CGFloat size, NSFontWeight weight) {
    NSTextField *view=[NSTextField labelWithString:text];
    view.font=[NSFont systemFontOfSize:size weight:weight];
    return view;
}
static BOOL darkAppearance(NSAppearance *appearance) {
    return [[appearance bestMatchFromAppearancesWithNames:@[
        NSAppearanceNameAqua,NSAppearanceNameDarkAqua]] isEqual:NSAppearanceNameDarkAqua];
}

static NSColor *pageColor(void) {
    return [NSColor colorWithName:@"NativeTemplatePage" dynamicProvider:^NSColor *(NSAppearance *appearance) {
        if (darkAppearance(appearance)) return NSColor.blackColor;
        return NSColor.whiteColor;
    }];
}

static NSColor *detailColor(void) {
    return [NSColor colorWithName:@"NativeTemplateSecondary" dynamicProvider:^NSColor *(NSAppearance *appearance) {
        if (NSWorkspace.sharedWorkspace.accessibilityDisplayShouldIncreaseContrast) return NSColor.labelColor;
        return [NSColor colorWithWhite:darkAppearance(appearance) ? 0.75 : 0.34 alpha:1];
    }];
}

static NSTextField *detail(NSString *text) {
    NSTextField *view=[NSTextField wrappingLabelWithString:text];
    view.textColor=detailColor();
    view.font=[NSFont systemFontOfSize:14];
    return view;
}

@interface NativeTemplateStatusLabel : NSTextField
@end
@implementation NativeTemplateStatusLabel
- (void)setStringValue:(NSString *)text {
    [super setStringValue:text];
    self.hidden=text.length==0;
}
@end

static NSTextField *statusLabel(void) {
    NSTextField *view=[NativeTemplateStatusLabel wrappingLabelWithString:@""];
    view.textColor=detailColor();
    view.font=[NSFont systemFontOfSize:14];
    view.hidden=YES;
    return view;
}
static NSStackView *section(NSArray<NSView *> *views, CGFloat spacing) {
    NSStackView *stack=[NSStackView stackViewWithViews:views];
    stack.orientation=NSUserInterfaceLayoutOrientationVertical;
    stack.alignment=NSLayoutAttributeLeading;
    stack.detachesHiddenViews=YES;
    stack.spacing=spacing;
    return stack;
}
static void fitWidth(NSView *child, NSView *parent) {
    [child.widthAnchor constraintEqualToAnchor:parent.widthAnchor].active=YES;
}
@interface NativeTemplateScrollDocument : NSView
@end
@implementation NativeTemplateScrollDocument
- (BOOL)isFlipped { return YES; }
@end

@interface NativeTemplateCard : NSView
@end
@implementation NativeTemplateCard
- (void)viewDidChangeEffectiveAppearance {
    [super viewDidChangeEffectiveAppearance];
    self.needsDisplay=YES;
}
- (void)drawRect:(NSRect)dirtyRect {
    [super drawRect:dirtyRect];
    BOOL dark=darkAppearance(self.effectiveAppearance);
    [[NSColor colorWithWhite:dark ? 0.11 : 0.953 alpha:1] setFill];
    [[NSBezierPath bezierPathWithRoundedRect:self.bounds xRadius:10 yRadius:10] fill];
}
@end

static NSView *card(NSStackView *content) {
    NSView *view=[NativeTemplateCard new];
    content.translatesAutoresizingMaskIntoConstraints=NO;
    [view addSubview:content];
    [NSLayoutConstraint activateConstraints:@[
        [content.leadingAnchor constraintEqualToAnchor:view.leadingAnchor constant:18],
        [content.trailingAnchor constraintEqualToAnchor:view.trailingAnchor constant:-18],
        [content.topAnchor constraintEqualToAnchor:view.topAnchor constant:16],
        [content.bottomAnchor constraintEqualToAnchor:view.bottomAnchor constant:-16],
    ]];
    return view;
}
static NSColor *monochromeAccent(void) {
    return [NSColor colorWithName:@"NativeTemplateMono" dynamicProvider:^NSColor *(NSAppearance *appearance) {
        BOOL dark=darkAppearance(appearance);
        return [NSColor colorWithWhite:dark ? 0.90 : 0.17 alpha:1];
    }];
}
static void emphasizeButton(NSButton *control) {
    control.bezelColor=monochromeAccent();
    NSColor *ink=[NSColor colorWithName:@"NativeTemplateAccentInk" dynamicProvider:^NSColor *(NSAppearance *appearance) {
        return darkAppearance(appearance) ? NSColor.blackColor : NSColor.whiteColor;
    }];
    control.attributedTitle=[[NSAttributedString alloc] initWithString:control.title
        attributes:@{NSForegroundColorAttributeName:ink, NSFontAttributeName:control.font ?: [NSFont systemFontOfSize:13]}];
}

static NSScrollView *scrollContent(NSView *content) {
    NSScrollView *scroll=[NSScrollView new];
    scroll.drawsBackground=YES;
    scroll.backgroundColor=pageColor();
    scroll.hasVerticalScroller=YES;
    scroll.autohidesScrollers=YES;
    NativeTemplateScrollDocument *surface=[NativeTemplateScrollDocument new];
    surface.translatesAutoresizingMaskIntoConstraints=NO;
    scroll.documentView=surface;
    content.translatesAutoresizingMaskIntoConstraints=NO;
    [surface addSubview:content];
    [NSLayoutConstraint activateConstraints:@[
        [surface.widthAnchor constraintEqualToAnchor:scroll.contentView.widthAnchor],
        [content.topAnchor constraintEqualToAnchor:surface.topAnchor constant:20],
        [content.leadingAnchor constraintEqualToAnchor:surface.leadingAnchor constant:20],
        [content.trailingAnchor constraintEqualToAnchor:surface.trailingAnchor constant:-20],
        [content.bottomAnchor constraintEqualToAnchor:surface.bottomAnchor constant:-20]
    ]];
    return scroll;
}
#endif
