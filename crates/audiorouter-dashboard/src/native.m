#import <AppKit/AppKit.h>
extern void ARWake(void);
// One FIFO for explicit failures. The producer coalesces repeated polling states.
static __weak NSWindow *ARMainWindow;
static NSMutableArray<void (^)(void)> *ARFailures;
static BOOL ARPresenting;
static void ARNextFailure(void) {
    if (ARPresenting || !ARFailures.count) return;
    ARPresenting = YES;
    void (^next)(void) = ARFailures.firstObject;
    [ARFailures removeObjectAtIndex:0];
    dispatch_async(dispatch_get_main_queue(), next);
}
static void ARShowFailure(NSWindow *parent, NSString *message) {
    if (!parent.visible) parent = ARMainWindow;
    if (!parent) { ARPresenting = NO; ARNextFailure(); return; }
    // A validation error belongs to the editor, even when its parent is key.
    // AppKit queues other sheets behind an in-progress confirmation.
    if ([parent.attachedSheet.identifier isEqual:@"ar.edit"]) parent=parent.attachedSheet;
    if (!parent.visible || parent.miniaturized || !NSApp.active) {
        __weak NSWindow *weak = parent;
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, NSEC_PER_SEC/3),dispatch_get_main_queue(),^{
            ARShowFailure(weak, message);
        });
        return;
    }
    NSAlert *a = [NSAlert new];
    a.messageText = message;
    [a addButtonWithTitle:@"OK"];
    [a beginSheetModalForWindow:parent completionHandler:^(NSModalResponse response) {
        ARPresenting = NO;
        ARNextFailure();
    }];
}
void ARPresentFailure(NSWindow *parent, NSString *message) {
    if (!message.length) return;
    if (!ARFailures) ARFailures = [NSMutableArray array];
    __weak NSWindow *weak = parent;
    [ARFailures addObject:^{ ARShowFailure(weak, message); }];
    ARNextFailure();
}
void ARReportFailure(void *view, const char *message) {
    NSWindow *parent = ((__bridge NSView *)view).window ?: NSApp.keyWindow ?: ARMainWindow;
    ARPresentFailure(parent, [NSString stringWithUTF8String:message]);
}

// GPUI positions windows relative to the top-left corner of the target screen.
uint32_t AROpeningScreen(float *rect) {
    NSPoint mouse = NSEvent.mouseLocation;
    NSScreen *screen = NSScreen.mainScreen;
    for (NSScreen *candidate in NSScreen.screens) {
        if (NSPointInRect(mouse, candidate.frame)) {
            screen = candidate;
            break;
        }
    }
    if (!screen) return 0;
    NSRect safe = NSInsetRect(screen.visibleFrame, 12, 12);
    NSRect content = [NSWindow contentRectForFrameRect:safe styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskResizable];
    rect[0] = NSMinX(safe) - NSMinX(screen.frame);
    rect[1] = NSMaxY(screen.frame) - NSMaxY(safe);
    rect[2] = NSWidth(content);
    rect[3] = NSHeight(content);
    return [screen.deviceDescription[@"NSScreenNumber"] unsignedIntValue];
}
// The GPUI view owns its Metal layer. Keep the glass underneath as a
// sibling so the patchbay's controls, wires and text are never filtered.
void AREmit(NSDictionary *event);
@interface ARBackdrop : NSView
@end
@implementation ARBackdrop
- (void)updateVisibility:(NSNotification *)notification {
    NSWindow *window = notification.object ?: self.window;
    BOOL visible = (window.occlusionState & NSWindowOcclusionStateVisible) != 0;
    AREmit(@{@"dashboardVisible": @(visible)});
}
- (void)observeVisibility:(NSWindow *)window {
    if (!window) return;
    [NSNotificationCenter.defaultCenter addObserver:self selector:@selector(updateVisibility:)
        name:NSWindowDidChangeOcclusionStateNotification object:window];
    [self updateVisibility:nil];
}
- (void)updateTransparency:(NSNotification *)notification {
    BOOL reduced = NSWorkspace.sharedWorkspace.accessibilityDisplayShouldReduceTransparency;
    self.subviews.firstObject.hidden = reduced;
    self.layer.backgroundColor = reduced ? [NSColor colorWithSRGBRed:0.047 green:0.067 blue:0.094 alpha:1].CGColor : nil;
}
- (void)dealloc {
    [NSNotificationCenter.defaultCenter removeObserver:self];
    [NSWorkspace.sharedWorkspace.notificationCenter removeObserver:self];
}
@end

void ARInstallBackdrop(void *view) {
    ARMainWindow = ((__bridge NSView *)view).window;
    NSView *metal = (__bridge NSView *)view;
    NSView *parent = metal.superview;
    if (!parent) return;
    ARBackdrop *back = [[ARBackdrop alloc] initWithFrame:metal.frame];
    back.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    back.wantsLayer = YES;
    back.appearance = [NSAppearance appearanceNamed:NSAppearanceNameDarkAqua];
    NSView *effect = nil;
#if __MAC_OS_X_VERSION_MAX_ALLOWED >= 260000
    if (@available(macOS 26.0, *)) {
        // Avoid a strong class reference when Clang targets a newer OS than Rust.
        // Messaging a missing class yields nil and selects the fallback below.
        Class glassClass = NSClassFromString(@"NSGlassEffectView");
        NSGlassEffectView *glass = [[glassClass alloc] initWithFrame:back.bounds];
        glass.style = NSGlassEffectViewStyleRegular;
        glass.cornerRadius = 0;
        effect = glass;
    }
#endif
    if (!effect) {
        NSVisualEffectView *blur = [[NSVisualEffectView alloc] initWithFrame:back.bounds];
        blur.blendingMode = NSVisualEffectBlendingModeBehindWindow;
        blur.material = NSVisualEffectMaterialSidebar;
        blur.state = NSVisualEffectStateActive;
        effect = blur;
    }
    effect.autoresizingMask = back.autoresizingMask;
    [back addSubview:effect];
    [parent addSubview:back positioned:NSWindowBelow relativeTo:metal];
    [NSWorkspace.sharedWorkspace.notificationCenter addObserver:back selector:@selector(updateTransparency:)
        name:NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification object:nil];
    [back updateTransparency:nil];
    [back observeVisibility:metal.window];
}

static NSMutableArray *events;
void AREmit(NSDictionary *event) {
    if (!events)
        events = [NSMutableArray array];
    if ([event[@"op"] isEqual:@"gain"] && [events.lastObject[@"op"] isEqual:@"gain"] &&
        [event[@"target"] isEqual:events.lastObject[@"target"]])
        [events removeLastObject];
    [events addObject:event];
    ARWake();
}
// The token is an opaque generation number, never a pointer to a Rust object.
void ARDeviceEmit(void *token, const char *json) {
    if (!token || !json || !NSThread.isMainThread) return;
    size_t len = strnlen(json, 1048577);
    if (len > 1048576) return;
    id e = [NSJSONSerialization JSONObjectWithData:[NSData dataWithBytes:json length:len] options:0 error:nil];
    if ([e isKindOfClass:NSDictionary.class])
        AREmit(@{@"deviceToken":@((uintptr_t)token), @"event":e});
}
@interface ARPatchTarget : NSObject
@property(nonatomic, weak) NSWindow *owner;
@property(nonatomic) NSPoint point;
@property(nonatomic, strong) NSDictionary *model;
@property(nonatomic, strong) NSDictionary *choice;
@end
@implementation ARPatchTarget
- (void)choose:(NSMenuItem *)sender {
    self.choice = sender.representedObject;
}
- (void)showMenu {
    NSWindow *owner = self.owner;
    if (!owner.isKeyWindow || !owner.isVisible || owner.isMiniaturized || owner.attachedSheet) {
        AREmit(@{@"context":@YES});
        return;
    }
    NSMenu *menu = [NSMenu new];
    menu.autoenablesItems = NO;
    for (NSDictionary *row in self.model[@"items"]) {
        if ([row isEqual:NSNull.null]) {
            [menu addItem:NSMenuItem.separatorItem];
            continue;
        }
        NSMenuItem *item = [[NSMenuItem alloc] initWithTitle:row[@"title"]
            action:@selector(choose:) keyEquivalent:@""];
        if ([row[@"reason"] isKindOfClass:NSString.class])
            item.toolTip = row[@"reason"];
        item.enabled = [row[@"enabled"] boolValue] && [row[@"op"] isKindOfClass:NSString.class];
        item.state = [row[@"checked"] boolValue] ? NSControlStateValueOn : NSControlStateValueOff;
        if (item.enabled) {
            item.target = self;
            item.representedObject = @{@"context":@YES, @"op":row[@"op"], @"target":self.model[@"target"]};
        }
        [menu addItem:item];
    }
    [menu popUpMenuPositioningItem:nil atLocation:self.point inView:nil];
    AREmit(self.choice ?: @{@"context":@YES});
}
@end

void ARContextMenu(void *view, const char *data) {
    ARPatchTarget *handler = [ARPatchTarget new];
    handler.owner = [(__bridge NSView *)view window];
    handler.point = NSEvent.mouseLocation;
    NSData *bytes = [NSData dataWithBytes:data length:strlen(data)];
    handler.model = [NSJSONSerialization JSONObjectWithData:bytes options:0 error:NULL];
    // GPUI delivers display-link ticks and foreground tasks via the main
    // dispatch queue. Start AppKit tracking from a run-loop timer instead,
    // so the nested tracking loop can continue servicing that queue.
    [handler performSelector:@selector(showMenu) withObject:nil afterDelay:0];
}

// The content view owns the button while the router is off. Its target is
// non-retaining, and neither the window nor a detached button is kept alive.
@interface ARResumeButton : NSButton
@property(nonatomic, strong) NSNumber *revision;
@end
static __weak ARResumeButton *resumeButton;
@implementation ARResumeButton
- (BOOL)performKeyEquivalent:(NSEvent *)event {
    if (event.isARepeat || (event.modifierFlags & (NSEventModifierFlagCommand |
            NSEventModifierFlagShift | NSEventModifierFlagOption | NSEventModifierFlagControl)))
        return NO;
    return [super performKeyEquivalent:event];
}
- (void)keyDown:(NSEvent *)event {
    if (event.keyCode == 36 || event.keyCode == 76 || event.keyCode == 49) {
        if (!event.isARepeat && !(event.modifierFlags & (NSEventModifierFlagCommand |
              NSEventModifierFlagShift | NSEventModifierFlagOption | NSEventModifierFlagControl)))
            [self performClick:nil];
        return;
    }
    [super keyDown:event];
}
- (void)resume:(id)sender {
    if (!self.enabled || !self.window || self.window.attachedSheet || !self.revision) return;
    self.enabled = NO;
    AREmit(@{@"op":@"router.resume", @"revision":self.revision});
    // Allow a retry if the service rejected the request with no revision change.
    __weak ARResumeButton *button = self;
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, NSEC_PER_SEC), dispatch_get_main_queue(), ^{
        button.enabled = YES;
    });
}
@end

static void ARUpdateResume(NSView *metal, id revision) {
    ARResumeButton *button = resumeButton;
    if (![revision isKindOfClass:NSNumber.class]) {
        if (!button) return;
        if (button.window.firstResponder == button) [button.window makeFirstResponder:metal];
        [button removeFromSuperview];
        resumeButton = nil;
        return;
    }
    if (!button) {
        button = [[ARResumeButton alloc] initWithFrame:NSZeroRect];
        [button setButtonType:NSButtonTypeMomentaryPushIn];
        button.bezelStyle = NSBezelStyleRounded;
        button.controlSize = NSControlSizeLarge;
        button.font = [NSFont systemFontOfSize:[NSFont systemFontSizeForControlSize:button.controlSize]];
        button.appearance = [NSAppearance appearanceNamed:NSAppearanceNameDarkAqua];
        button.title = @"オンにする";
        button.keyEquivalent = @"\r";
        button.accessibilityLabel = button.title;
        button.accessibilityHelp = @"AudioRouterはオフです。音声の配線を再開します。";
        button.target = button;
        button.action = @selector(resume:);
        button.wantsLayer = YES;
        [metal.superview addSubview:button positioned:NSWindowAbove relativeTo:metal];
        resumeButton = button;
    }
    button.revision = revision;
}

// GPUI gives the centre in points measured from the top of the Metal view.
void ARPositionResume(void *view, float x, float y) {
    ARResumeButton *button = resumeButton;
    if (!button) return;
    NSView *metal = (__bridge NSView *)view;
    NSPoint center = [metal convertPoint:NSMakePoint(x,metal.isFlipped ? y : NSHeight(metal.bounds)-y)
                                toView:button.superview];
    NSSize size = button.intrinsicContentSize;
    size.width = MAX(size.width, 128);
    NSRect frame = NSMakeRect(round(center.x-size.width/2),round(center.y-size.height/2),size.width,size.height);
    if (!NSEqualRects(button.frame,frame)) button.frame = frame;
}
void ARActivateResume(bool focusOnly) {
    ARResumeButton *button = resumeButton;
    if (!button.enabled || button.window.attachedSheet) return;
    if (focusOnly) [button.window makeFirstResponder:button];
    else [button performClick:nil];
}

const char *ARNext(void) {
    if (!events.count)
        return NULL;
    NSData *data = [NSJSONSerialization dataWithJSONObject:events.firstObject options:0 error:NULL];
    [events removeObjectAtIndex:0];
    if (!data)
        return NULL;
    return strdup([[[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding] UTF8String]);
}
// Avoid AppKit's nested tracking loop so the main executor can dispatch
// revision-checked live updates to the audio service during a drag.
@interface ARSlider : NSSlider
@end
@implementation ARSlider
- (void)mouseDown:(NSEvent *)event {
    [self mouseDragged:event];
}
- (void)mouseDragged:(NSEvent *)event {
    if (!self.enabled)
        return;
    NSPoint p = [self convertPoint:event.locationInWindow fromView:nil];
    CGFloat radius = self.knobThickness / 2;
    double fraction = fmax(0, fmin(1, (p.x - radius) / fmax(1, self.bounds.size.width - radius * 2)));
    self.doubleValue = self.minValue + fraction * (self.maxValue - self.minValue);
    [self sendAction:self.action to:self.target];
}
@end
// All coordinates here are AppKit screen points, including title bars.
static NSPoint ARPanelOrigin(NSRect main, NSRect screen, NSSize size, CGFloat top) {
    CGFloat left = NSMinX(screen), right = MAX(left, NSMaxX(screen) - size.width);
    CGFloat high = NSMaxY(screen), low = MIN(high, NSMinY(screen) + size.height);
    top = MIN(high, MAX(low, top));
    CGFloat x = NSMaxX(main) + 8;
    if (x >= left && x <= right) return NSMakePoint(x, top);
    x = NSMinX(main) - size.width - 8;
    if (x >= left && x <= right) return NSMakePoint(x, top);
    x = MIN(right, MAX(left, NSMinX(main)));
    if (NSMinY(main) - 8 >= low) return NSMakePoint(x, MIN(high, NSMinY(main) - 8));
    CGFloat above = NSMaxY(main) + size.height + 8;
    if (above <= high) return NSMakePoint(x, MAX(low, above));

    // For rectangles, overlap in each axis is smallest at one of its extremes.
    // Prefer the lower right on ties, away from the microphone at upper left.
    NSPoint corners[] = {{right, low}, {left, low}, {right, high}, {left, high}};
    NSPoint best = corners[0];
    CGFloat least = CGFLOAT_MAX;
    for (int i = 0; i < 4; ++i) {
        NSPoint pt = corners[i];
        NSRect panel = NSMakeRect(pt.x, pt.y - size.height, size.width, size.height);
        NSRect overlap = NSIntersectionRect(panel, main);
        CGFloat area = NSWidth(overlap) * NSHeight(overlap);
        if (area < least) {
            best = pt;
            least = area;
        }
    }
    return best;
}
void ARInspectorOrigin(void *view, float width, float height, float *origin) {
    NSWindow *main = ((__bridge NSView *)view).window;
    NSScreen *screen = main.screen ?: NSScreen.mainScreen;
    NSRect frame = [NSWindow frameRectForContentRect:NSMakeRect(0, 0, width, height)
        styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskResizable];
    NSPoint pt = ARPanelOrigin(main.frame, screen.visibleFrame, frame.size, NSMaxY(main.frame));
    origin[0] = pt.x - NSMinX(screen.frame);
    origin[1] = NSMaxY(screen.frame) - pt.y;
}
static void ARPlace(NSPanel *panel, NSWindow *main) {
    NSRect screen = (main.screen ?: NSScreen.mainScreen).visibleFrame;
    [panel setFrameTopLeftPoint:ARPanelOrigin(main.frame, screen, panel.frame.size, NSMaxY(screen) - 4)];
    [panel orderFront:nil];
}
@interface ARDetail : NSObject <NSWindowDelegate>
@property NSPanel *panel;
@property NSDictionary *state;
@end
@implementation ARDetail
- (void)emit:(NSDictionary *)action {
    NSMutableDictionary *info = [action mutableCopy];
    info[@"detail"] = @YES;
    info[@"target"] = _state[@"target"];
    AREmit(info);
}
- (void)windowWillClose:(NSNotification *)n {
    [self emit:@{@"op" : @"close"}];
}
- (void)button:(NSButton *)b {
    [self emit:b.cell.representedObject];
}
- (void)map:(NSSegmentedControl *)c {
    if (c.selectedSegment >= 0)
        [self emit:@{@"op" : @"map", @"index" : @(c.selectedSegment)}];
}
- (void)update:(NSDictionary *)s main:(NSWindow *)main {
    if (!s[@"target"]) {
        [_panel orderOut:nil];
        _state = nil;
        return;
    }
    if ([s isEqual:_state] && _panel.visible)
        return;
    BOOL same = _state && [_state[@"target"][0] isEqual:s[@"target"][0]] && [_state[@"target"][1] isEqual:s[@"target"][1]];
    BOOL stale = [s[@"stale"] boolValue];
    BOOL notifyStale = stale && ![_state[@"stale"] boolValue];
    NSScrollView *old = [_panel.contentView isKindOfClass:NSScrollView.class] ? (NSScrollView *)_panel.contentView : nil;
    CGFloat offset = same && old ? NSMaxY(old.documentView.bounds)-NSMaxY(old.documentVisibleRect) : 0;
    NSView *focus = [_panel.firstResponder isKindOfClass:NSView.class] ? (NSView *)_panel.firstResponder : nil;
    id focused = same && [focus isKindOfClass:NSButton.class] ? [(NSButton *)focus cell].representedObject : nil;
    _state = s;
    BOOL device = s[@"rows"] != nil;
    if (!_panel) {
        _panel = [[NSPanel alloc] initWithContentRect:NSMakeRect(0, 0, 374, 160)
                                            styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskClosable
                                              backing:NSBackingStoreBuffered
                                                defer:NO];
        _panel.delegate = self;
        _panel.releasedWhenClosed = NO;
        _panel.floatingPanel = YES;
        _panel.hidesOnDeactivate = YES;
    }
    _panel.title = [s[@"parameter"] boolValue] ? @"チャンネル割り当て" : device ? s[@"title"] : ([s[@"existing"] boolValue] ? @"チャンネル" : @"新しい接続");
    NSInteger count = [s[@"rows"] count], page = [s[@"page"] integerValue], first[2] = {0},
              size[2] = {0}, n[2] = {0};
    CGFloat height = device ? MAX(56, 18 + count * 35) : 143;
    if (!device) {
        for (int k = 0; k < 2; k++) {
            first[k] = [s[@"start"][k] integerValue];
            size[k] = [s[@"sizes"][k] integerValue];
            n[k] = MIN(page, size[k] - first[k]);
            if (size[k] > page)
                height += 30;
        }
        height += n[0] * 27;
        if ([s[@"maps"] count] > 1)
            height += 34;
        // Stale mappings remain visible and disabled until dismissed.
    }
    CGFloat frameHeight = MIN(height, 455);
    NSPoint top=NSMakePoint(NSMinX(_panel.frame),NSMaxY(_panel.frame));
    if (_panel.contentView.frame.size.height != frameHeight) {
        [_panel setContentSize:NSMakeSize(374, frameHeight)];
        if (_panel.visible) {
            NSRect screen = (_panel.screen ?: main.screen ?: NSScreen.mainScreen).visibleFrame;
            top.y = MIN(NSMaxY(screen), MAX(top.y, NSMinY(screen) + NSHeight(_panel.frame)));
            [_panel setFrameTopLeftPoint:top];
        }
    }
    NSView *v = [[NSView alloc] initWithFrame:NSMakeRect(0, 0, 374, height)];
    if (height > frameHeight) {
        NSScrollView *scroll = [[NSScrollView alloc] initWithFrame:NSMakeRect(0, 0, 374, frameHeight)];
        scroll.hasVerticalScroller = YES;
        scroll.drawsBackground = NO;
        scroll.documentView = v;
        _panel.contentView = scroll;
        [v scrollPoint:NSMakePoint(0, MAX(0,height - frameHeight - offset))];
    } else {
        _panel.contentView = v;
    }
    void (^put)(NSView *, CGFloat, CGFloat, CGFloat, CGFloat) =
        ^(NSView *x, CGFloat a, CGFloat b, CGFloat c, CGFloat d) {
          x.frame = NSMakeRect(a, height - b - d, c, d);
          [v addSubview:x];
        };
    NSButton * (^button)(NSString *, NSDictionary *) =
        ^NSButton *(NSString *title, NSDictionary *action) {
          NSButton *b = [NSButton buttonWithTitle:title target:self action:@selector(button:)];
          b.cell.representedObject = action;
          b.cell.lineBreakMode = NSLineBreakByTruncatingMiddle;
          return b;
        };
    if (device) {
        CGFloat y = 9;
        if (!count)
            put([NSTextField labelWithString:@"接続はありません"], 17, y + 7, 336, 20);
        for (NSDictionary *row in s[@"rows"]) {
            NSButton *b = button(row[@"title"], row);
            b.enabled = !row[@"enabled"] || [row[@"enabled"] boolValue];
            b.toolTip = row[@"reason"] ?: row[@"title"];
            put(b, 9, y, 352, 32);
            y += 35;
        }
    } else {
        NSTextField *title = [NSTextField labelWithString:s[@"title"]];
        title.font = [NSFont boldSystemFontOfSize:14];
        title.lineBreakMode = NSLineBreakByTruncatingMiddle;
        put(title, 17, 12, 340, 22);
        BOOL existing = [s[@"existing"] boolValue];
        NSButton *cancel =
            button(existing ? @"接続に戻る" : @"キャンセル", @{@"op" : existing ? @"back" : @"close"});
        cancel.keyEquivalent = @"\e";
        put(cancel, 10, height - 42, 140, 32);
        {
            CGFloat y = 40;
            if ([s[@"maps"] count] > 1) {
                NSSegmentedControl *map =
                    [NSSegmentedControl segmentedControlWithLabels:s[@"maps"]
                                                      trackingMode:NSSegmentSwitchTrackingSelectOne
                                                            target:self
                                                            action:@selector(map:)];
                map.selectedSegment = [s[@"current"] integerValue];
                put(map, 14, y, 346, 26);
                y += 34;
            }
            for (int k = 0; k < 2; k++) {
                if (size[k] <= page)
                    continue;
                NSString *name = [NSString stringWithFormat:@"%@  %ld–%ld / %ld", k ? @"出力" : @"入力",
                                                            first[k] + 1, first[k] + n[k], size[k]];
                put([NSTextField labelWithString:name], 18, y + 4, 180, 20);
                for (int dir = -1; dir <= 1; dir += 2) {
                    NSInteger dest = first[k] + page * dir;
                    NSButton *b = button(dir < 0 ? @"前へ" : @"次へ",
                                         @{@"op" : @"page", @"index" : @(k), @"start" : @(dest)});
                    b.enabled = dest >= 0 && dest < size[k];
                    put(b, dir < 0 ? 220 : 290, y, 70, 28);
                }
                y += 30;
            }
            put([NSTextField labelWithString:@"入力 ↓　　出力 →"], 17, y, 280, 20);
            y += 20;
            for (int col = 0; col < n[1]; col++)
                put([NSTextField labelWithString:@(first[1] + col + 1).stringValue], 84 + col * 46, y,
                    42, 20);
            y += 22;
            for (int i = 0; i < n[0]; i++) {
                NSNumber *a = @(first[0] + i + 1);
                put([NSTextField labelWithString:a.stringValue], 20, y + 2, 45, 19);
                for (int j = 0; j < n[1]; j++) {
                    NSNumber *b = @(first[1] + j + 1);
                    NSButton *check = [NSButton checkboxWithTitle:@""
                                                           target:self
                                                           action:@selector(button:)];
                    check.accessibilityLabel = [NSString stringWithFormat:@"入力 %@ → 出力 %@", a, b];
                    check.cell.representedObject = @{@"op" : @"cell", @"index" : a, @"column" : b};
                    check.state = [s[@"cells"] containsObject:@[ a, b ]];
                    put(check, 81 + j * 46, y, 24, 23);
                }
                y += 27;
            }
            NSButton *apply = button([s[@"parameter"] boolValue] ? @"適用" : existing ? @"変更を確認…" : @"下書きに追加", @{@"op" : @"apply"});
            apply.enabled = [s[@"enabled"] boolValue];
            apply.keyEquivalent = @"\r";
            put(apply, 217, height - 42, 147, 32);
        }
    }
    for (NSView *control in v.subviews) {
        if (stale && [control isKindOfClass:NSControl.class] && !([control isKindOfClass:NSButton.class] && [[(NSButton *)control keyEquivalent] isEqual:@"\e"]))
            [(NSControl *)control setEnabled:NO];
        if (focused && [control isKindOfClass:NSButton.class] &&
            [[(NSButton *)control cell].representedObject isEqual:focused])
            [_panel makeFirstResponder:control];
    }
    if (notifyStale) ARPresentFailure(_panel, @"接続が変更されました。選び直してください。");
    if (!_panel.visible)
        ARPlace(_panel, main);
}
@end

@interface ARRoute : NSObject <NSWindowDelegate, NSTextFieldDelegate>
@property NSPanel *panel;
@property NSTextField *name, *status, *value, *muteLabel, *scope;
@property NSScrollView *processing;
@property NSTextView *processingText;
@property NSButton *channels, *removeRoute;
@property NSSwitch *mute, *limiter;
@property NSSlider *slider;
@property NSDictionary *state;
@end
@implementation ARRoute
- (void)windowWillClose:(NSNotification *)note {
    AREmit(@{@"op" : @"close", @"target" : _state[@"target"]});
}
- (void)fire:(NSControl *)sender {
    NSString *op = sender.identifier;
    double n = [sender isKindOfClass:NSSwitch.class] ? ((NSSwitch *)sender).state : sender.doubleValue;
    if (!isfinite(n))
        return;
    if (sender == _slider || sender == _value) {
        double step = [_state[@"step"] doubleValue], min = _slider.minValue;
        n = fmin(_slider.maxValue, fmax(min, min + round((n - min) / step) * step));
        _slider.doubleValue = n;
        _value.doubleValue = n;
    }
    if (sender==_limiter) _limiter.state=[_state[@"limiter"] boolValue];
    AREmit(@{@"op" : op, @"target" : _state[@"target"], @"value" : @(n),
             @"revision":_state[@"revision"]?:@0});
}
- (void)update:(NSDictionary *)s main:(NSWindow *)main {
    if (!s[@"target"]) {
        [_panel orderOut:nil];
        return;
    }
    if (!_panel) {
        _panel = [[NSPanel alloc] initWithContentRect:NSMakeRect(0, 0, 364, 252)
                                            styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskClosable
                                              backing:NSBackingStoreBuffered
                                                defer:NO];
        _panel.title = @"接続設定";
        _panel.delegate = self;
        _panel.releasedWhenClosed = NO;
        _panel.floatingPanel = YES;
        _panel.hidesOnDeactivate = YES;
        NSView *v = _panel.contentView;
        void (^put)(NSView *, CGFloat, CGFloat, CGFloat, CGFloat) =
            ^(NSView *x, CGFloat a, CGFloat b, CGFloat c, CGFloat d) {
              x.frame = NSMakeRect(a, b, c, d);
              [v addSubview:x];
            };
        NSButton * (^button)(NSString *, NSString *) = ^NSButton *(NSString *title, NSString *key) {
          NSButton *b = [NSButton buttonWithTitle:title target:self action:@selector(fire:)];
          b.identifier = key;
          return b;
        };
        _name = [NSTextField labelWithString:@""];
        _name.font = [NSFont boldSystemFontOfSize:14];
        _name.lineBreakMode = NSLineBreakByTruncatingMiddle;
        put(_name, 16, 216, 332, 21);
        _status = [NSTextField labelWithString:@""];
        _status.textColor = NSColor.secondaryLabelColor;
        _status.font = [NSFont systemFontOfSize:12];
        put(_status, 16, 196, 332, 18);
        put([NSTextField labelWithString:@"ゲイン"], 16, 160, 55, 20);
        _slider = [ARSlider new];
        _slider.target = self;
        _slider.action = @selector(fire:);
        _slider.continuous = YES;
        _slider.identifier = @"gain";
        put(_slider, 70, 160, 182, 22);
        _value = [NSTextField textFieldWithString:@""];
        _value.identifier = @"gain";
        _value.target = self;
        _value.action = @selector(fire:);
        _value.alignment = NSTextAlignmentRight;
        NSNumberFormatter *f = [NSNumberFormatter new];
        f.numberStyle = NSNumberFormatterDecimalStyle;
        f.minimumFractionDigits = 1;
        f.maximumFractionDigits = 2;
        _value.formatter = f;
        put(_value, 260, 159, 60, 24);
        put([NSTextField labelWithString:@"dB"], 324, 160, 26, 20);
        _muteLabel = [NSTextField labelWithString:@"ミュート"];
        put(_muteLabel, 16, 124, 70, 20);
        put([NSTextField labelWithString:@"出力リミッター（LIM）"], 141, 124, 165, 20);
        _mute = [NSSwitch new];
        _limiter = [NSSwitch new];
        for (NSSwitch *sw in @[ _mute, _limiter ]) {
            sw.target = self;
            sw.action = @selector(fire:);
            sw.identifier = sw == _mute ? @"mute" : @"limiter";
            put(sw, sw == _mute ? 87 : 306, 124, 40, 23);
        }
        _scope=[NSTextField labelWithString:@""];
        _scope.font=[NSFont systemFontOfSize:12];
        _scope.textColor=NSColor.secondaryLabelColor;
        _scope.lineBreakMode=NSLineBreakByTruncatingMiddle;
        put(_scope,16,94,332,19);
        _channels = button(@"", @"channels");
        put(_channels, 10, 52, 344, 32);
        _removeRoute = button(@"接続を削除…", @"remove");
        _removeRoute.contentTintColor = NSColor.systemRedColor;
        put(_removeRoute, 10, 10, 344, 32);
        [_slider setAccessibilityLabel:@"ゲイン"];
        [_value setAccessibilityLabel:@"ゲイン dB"];
        [_mute setAccessibilityLabel:@"ミュート"];
        [_limiter setAccessibilityLabel:@"出力リミッター"];
    }
    NSString *fx = s[@"fx"] ?: @"";
    BOOL expanded = fx.length > 0;
    if (expanded && !_processing) {
        _processing = [[NSScrollView alloc] initWithFrame:NSMakeRect(16, 194, 332, 84)];
        _processing.hasVerticalScroller = YES;
        _processing.drawsBackground = NO;
        _processingText = [[NSTextView alloc] initWithFrame:(NSRect){NSZeroPoint, _processing.contentSize}];
        _processingText.editable = NO;
        _processingText.selectable = YES;
        _processingText.drawsBackground = NO;
        _processingText.font = [NSFont systemFontOfSize:12];
        _processingText.textColor = NSColor.labelColor;
        _processingText.verticallyResizable = YES;
        _processingText.autoresizingMask = NSViewWidthSizable;
        _processingText.textContainer.widthTracksTextView = YES;
        _processingText.textContainer.lineFragmentPadding = 0;
        [_processingText setAccessibilityLabel:@"接続の FX とインスタンス"];
        _processing.documentView = _processingText;
        [_panel.contentView addSubview:_processing];
    }
    if (expanded != ([_state[@"fx"] length] > 0)) {
        CGFloat extra = expanded ? 94 : 0;
        [_panel setContentSize:NSMakeSize(364, 252 + extra)];
        [_name setFrameOrigin:NSMakePoint(16, 216 + extra)];
        [_status setFrameOrigin:NSMakePoint(16, 196 + extra)];
    }
    _processing.hidden = !expanded;
    if (expanded && ![_processingText.string isEqualToString:fx]) {
        _processingText.string = fx;
        [_processingText scrollRangeToVisible:NSMakeRange(0, 0)];
    }
    if (![_state[@"target"] isEqual:s[@"target"]] || ![_state[@"revision"] isEqual:s[@"revision"]])
        [_value abortEditing];
    _state = s;
    _name.stringValue = s[@"name"];
    _name.toolTip = _name.stringValue;
    _status.stringValue = s[@"status"];
    _slider.minValue = [s[@"min"] doubleValue];
    _slider.maxValue = [s[@"max"] doubleValue];
    if (![events.lastObject[@"op"] isEqual:@"gain"]) {
        _slider.doubleValue = [s[@"gain"] doubleValue];
        if (!_value.currentEditor)
            _value.doubleValue = _slider.doubleValue;
    }
    BOOL muted = [s[@"mute"] boolValue];
    _mute.state = muted;
    _muteLabel.stringValue = muted ? @"ミュート中" : @"ミュート";
    _muteLabel.font = muted ? [NSFont boldSystemFontOfSize:13] : [NSFont systemFontOfSize:13];
    _muteLabel.textColor = muted ? NSColor.systemRedColor : NSColor.labelColor;
    _status.textColor = muted ? NSColor.labelColor : NSColor.secondaryLabelColor;
    _scope.stringValue=s[@"limiterScope"]?:@"";
    _scope.toolTip=_limiter.toolTip=_scope.stringValue;
    _limiter.state = [s[@"limiter"] boolValue];
    _slider.enabled = _value.enabled = [s[@"gainEnabled"] boolValue];
    _mute.enabled = [s[@"muteEnabled"] boolValue];
    _limiter.enabled = [s[@"limiterEnabled"] boolValue];
    _slider.toolTip = _value.toolTip = s[@"gainReason"];
    _mute.toolTip = _muteLabel.toolTip = s[@"muteReason"];
    _channels.title = s[@"channels"];
    _channels.enabled = [s[@"channelsEnabled"] boolValue];
    _channels.toolTip = s[@"channelsReason"];
    _removeRoute.enabled = [s[@"removeEnabled"] boolValue];
    _removeRoute.title = _removeRoute.enabled ? s[@"removeTitle"] : [s[@"removeTitle"] stringByReplacingOccurrencesOfString:@"接続を削除" withString:@"削除不可"];
    _removeRoute.toolTip = s[@"removeReason"];
    if (!_panel.visible)
        ARPlace(_panel, main);
}
@end
@interface AREditSheet : NSObject <NSTextFieldDelegate>
@property NSPanel *panel;
@property NSButton *confirm;
@property BOOL requiresName;
@property NSTextField *input;
@property NSDictionary *state;
@end
@implementation AREditSheet
- (BOOL)canSubmit {
    if (!_requiresName)
        return YES;
    NSString *text = _input.currentEditor.string ?: _input.stringValue;
    return [text stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet].length > 0;
}
- (void)controlTextDidChange:(NSNotification *)notification {
    _confirm.enabled = [self canSubmit];
}
- (BOOL)control:(NSControl *)control textView:(NSTextView *)editor doCommandBySelector:(SEL)command {
    // Leave marked text and its commit keystroke to the input method.
    return command == @selector(insertNewline:) && !editor.hasMarkedText && ![self canSubmit];
}
- (void)submit:(id)sender {
    if (![self canSubmit] || [(NSTextView *)_input.currentEditor hasMarkedText])
        return;
    AREmit(@{
        @"sheet" : @YES,
        @"token" : _state[@"token"],
        @"op" : @"save",
        @"text" : _input.stringValue
    });
}
- (void)cancel:(id)sender {
    AREmit(@{@"sheet" : @YES, @"token" : _state[@"token"], @"op" : @"cancel"});
}
- (void)update:(NSDictionary *)s main:(NSWindow *)main {
    if (_panel && ![s[@"token"] isEqual:_state[@"token"]]) {
        if (_panel.attachedSheet)
            [_panel endSheet:_panel.attachedSheet];
        [_panel.sheetParent endSheet:_panel];
        _panel = nil;
    }
    if (!s[@"token"])
        return;
    if (_panel) return;
    _state = s;
    BOOL numeric = [s[@"hint"] length] > 0;
    _requiresName = ([s[@"label"] isEqual:@"プリセット名"] &&
                               [@[@"保存", @"複製"] containsObject:s[@"verb"]]);
    CGFloat height = numeric ? 150 : 130;
    _panel = [[NSPanel alloc] initWithContentRect:NSMakeRect(0, 0, 410, height)
                                        styleMask:NSWindowStyleMaskTitled
                                          backing:NSBackingStoreBuffered
                                            defer:NO];
    _panel.identifier=@"ar.edit";
    _panel.releasedWhenClosed = NO;
    NSView *v = _panel.contentView;
    void (^put)(NSView *, CGFloat, CGFloat, CGFloat, CGFloat) =
        ^(NSView *x, CGFloat a, CGFloat b, CGFloat c, CGFloat d) {
          x.frame = NSMakeRect(a, b, c, d);
          [v addSubview:x];
        };
    NSTextField *title = [NSTextField labelWithString:s[@"title"]];
    title.font = [NSFont boldSystemFontOfSize:14];
    title.lineBreakMode = NSLineBreakByTruncatingMiddle;
    put(title, 20, height - 38, 370, 21);
    NSTextField *label = [NSTextField labelWithString:s[@"label"]];
    label.lineBreakMode = NSLineBreakByTruncatingTail;
    put(label, 20, height - 71, 157, 20);
    _input = [NSTextField textFieldWithString:s[@"value"]];
    _input.accessibilityLabel = s[@"label"];
    _input.delegate = self;
    _input.target = self;
    _input.action = @selector(submit:);
    _input.cell.sendsActionOnEndEditing = NO;
    put(_input, 177, height - 74, 213, 24);
    if (numeric) {
        NSTextField *hint = [NSTextField labelWithString:s[@"hint"]];
        hint.font = [NSFont systemFontOfSize:11];
        hint.textColor = NSColor.secondaryLabelColor;
        put(hint, 20, height - 94, 370, 16);
    }
    for (NSView *field in v.subviews)
        field.autoresizingMask = NSViewMinYMargin;
    NSButton *cancel = [NSButton buttonWithTitle:@"キャンセル" target:self action:@selector(cancel:)];
    cancel.keyEquivalent = @"\e";
    _confirm = [NSButton buttonWithTitle:s[@"verb"] target:self action:@selector(submit:)];
    _confirm.enabled = [self canSubmit];
    _confirm.keyEquivalent = @"\r";
    put(cancel, 176, 12, 112, 31);
    put(_confirm, 296, 12, 100, 31);
    NSWindow *parent = [NSApp.keyWindow.identifier hasPrefix:@"ar."] ? NSApp.keyWindow : main;
    [parent beginSheet:_panel completionHandler:nil];
    [_panel makeFirstResponder:_input];
    [_input selectText:nil];
}
@end

#if HAS_FORMS
extern void ARPresetSync(NSDictionary *, NSWindow *);
extern void ARFormsSync(NSDictionary *, NSWindow *);
#endif
// Keep AppKit's responder search out of GPUI's non-reentrant action validator.
// Native field editors get their own commands, the canvas gets queued events.
@interface ARCanvasEdit : NSObject <NSMenuItemValidation>
@property(copy) NSDictionary *state;
@end
@implementation ARCanvasEdit
- (BOOL)validateMenuItem:(NSMenuItem *)item {
    NSWindow *window=NSApp.keyWindow;
    if(!window || window.attachedSheet) return NO;
    NSResponder *r=window.firstResponder;
    NSString *op=item.representedObject;
    if([r isKindOfClass:NSTextView.class]) {
        NSTextView *v=(NSTextView *)r;
        if([op isEqual:@"undo"]) return v.undoManager.canUndo;
        if([op isEqual:@"redo"]) return v.undoManager.canRedo;
        if([op isEqual:@"selectAll"]) return v.selectable && v.string.length>0;
        if([op isEqual:@"paste"]) return v.editable && [NSPasteboard.generalPasteboard availableTypeFromArray:@[NSPasteboardTypeString]]!=nil;
        return v.selectedRange.length && (v.editable || [op isEqual:@"copy"]);
    }
    if([r isKindOfClass:NSTableView.class])
        return [op isEqual:@"selectAll"] && [(NSTableView *)r allowsMultipleSelection];
    return window==ARMainWindow && [self.state[op] boolValue];
}
- (void)edit:(NSMenuItem *)item {
    if(![self validateMenuItem:item]) return;
    NSResponder *r=NSApp.keyWindow.firstResponder;
    NSString *op=item.representedObject;
    if([r isKindOfClass:NSTextView.class] || [r isKindOfClass:NSTableView.class]) {
        if([op isEqual:@"undo"]) [r.undoManager undo];
        else if([op isEqual:@"redo"]) [r.undoManager redo];
        else [NSApp sendAction:NSSelectorFromString([op stringByAppendingString:@":"]) to:r from:item];
        return;
    }
    AREmit(@{@"canvasEdit":op});
}
@end
static void ARSyncEdit(NSDictionary *state) {
    static ARCanvasEdit *target;
    if(!target) target=[ARCanvasEdit new];
    target.state=[state isKindOfClass:NSDictionary.class]?state:nil;
    NSMenu *menu=[NSApp.mainMenu itemWithTitle:@"編集"].submenu;
    if(!menu || menu.itemArray.firstObject.target==target) return;
    NSDictionary *commands=@{@"z":@"undo",@"Z":@"redo",@"x":@"cut",@"c":@"copy",@"v":@"paste",@"a":@"selectAll"};
    for(NSMenuItem *it in menu.itemArray) {
        NSString *op=commands[it.keyEquivalent];
        if(!op) continue;
        it.target=target;
        it.action=@selector(edit:);
        it.representedObject=op;
    }
    menu.autoenablesItems=YES;
}

void ARSync(void *view, const char *json) {
    NSWindow *main = ((__bridge NSView *)view).window;
    NSDictionary *data = [NSJSONSerialization JSONObjectWithData:[NSData dataWithBytes:json
                                                                                length:strlen(json)]
                                                         options:0
                                                           error:NULL];
    ARMainWindow = main;
    ARSyncEdit(data[@"canvasEdit"]);
    ARUpdateResume((__bridge NSView *)view, data[@"resume"]);
    static ARRoute *route;
    if (!route)
        route = [ARRoute new];
    [route update:data[@"route"] main:main];
    static ARDetail *detail;
    if (!detail)
        detail = [ARDetail new];
    [detail update:data[@"detail"] main:main];
    static AREditSheet *sheet;
    if (!sheet)
        sheet = [AREditSheet new];
    NSDictionary *edit = data[@"sheet"];
    dispatch_async(dispatch_get_main_queue(), ^{
      [sheet update:edit main:main];
    });
#if HAS_FORMS
    ARPresetSync(data[@"preset"],main);
    if ([data[@"forms"] isKindOfClass:NSDictionary.class])
        ARFormsSync(data[@"forms"], main);
#endif
}
#import "draft_settings.h"
