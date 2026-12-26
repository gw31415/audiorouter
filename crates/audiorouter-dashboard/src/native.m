#import <AppKit/AppKit.h>
extern void ARWake(void);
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
@interface ARBackdrop : NSView
@end
@implementation ARBackdrop
- (void)updateTransparency:(NSNotification *)notification {
    BOOL reduced = NSWorkspace.sharedWorkspace.accessibilityDisplayShouldReduceTransparency;
    self.subviews.firstObject.hidden = reduced;
    self.layer.backgroundColor = reduced ? [NSColor colorWithSRGBRed:0.047 green:0.067 blue:0.094 alpha:1].CGColor : nil;
}
- (void)dealloc {
    [NSWorkspace.sharedWorkspace.notificationCenter removeObserver:self];
}
@end

void ARInstallBackdrop(void *view) {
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
        if ([s[@"stale"] boolValue])
            height = 128;
    }
    CGFloat frameHeight = MIN(height, 455);
    [_panel setContentSize:NSMakeSize(374, frameHeight)];
    NSView *v = [[NSView alloc] initWithFrame:NSMakeRect(0, 0, 374, height)];
    if (height > frameHeight) {
        NSScrollView *scroll = [[NSScrollView alloc] initWithFrame:NSMakeRect(0, 0, 374, frameHeight)];
        scroll.hasVerticalScroller = YES;
        scroll.drawsBackground = NO;
        scroll.documentView = v;
        _panel.contentView = scroll;
        [v scrollPoint:NSMakePoint(0, height - frameHeight)];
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
        if (!count)
            put(button(@"配線図から取り除く", @{@"op":@"unpin"}), 9, 12, 352, 32);
        for (int i = 0; i < count; i++) {
            NSDictionary *r = s[@"rows"][i];
            NSButton *b = button([r[@"title"] stringByAppendingString:@"    ›"],
                                 @{@"op" : @"focus", @"index" : r[@"id"]});
            b.toolTip = r[@"title"];
            put(b, 9, 9 + i * 35, 352, 32);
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
        if ([s[@"stale"] boolValue]) {
            put([NSTextField labelWithString:@"接続が変更されました。選び直してください。"], 17, 44, 342,
                26);
        } else {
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
    if (!_panel.visible)
        ARPlace(_panel, main);
}
@end

@interface ARRoute : NSObject <NSWindowDelegate, NSTextFieldDelegate>
@property NSPanel *panel;
@property NSTextField *name, *status, *value, *muteLabel;
@property NSButton *channels, *permission, *removeRoute;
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
    AREmit(@{@"op" : op, @"target" : _state[@"target"], @"value" : @(n)});
}
- (void)update:(NSDictionary *)s main:(NSWindow *)main {
    if (!s[@"target"]) {
        [_panel orderOut:nil];
        return;
    }
    if (!_panel) {
        _panel = [[NSPanel alloc] initWithContentRect:NSMakeRect(0, 0, 364, 226)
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
        put(_name, 16, 190, 332, 21);
        _status = [NSTextField labelWithString:@""];
        _status.textColor = NSColor.secondaryLabelColor;
        _status.font = [NSFont systemFontOfSize:12];
        put(_status, 16, 170, 332, 18);
        put([NSTextField labelWithString:@"ゲイン"], 16, 134, 55, 20);
        _slider = [ARSlider new];
        _slider.target = self;
        _slider.action = @selector(fire:);
        _slider.continuous = YES;
        _slider.identifier = @"gain";
        put(_slider, 70, 134, 182, 22);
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
        put(_value, 260, 133, 60, 24);
        put([NSTextField labelWithString:@"dB"], 324, 134, 26, 20);
        _muteLabel = [NSTextField labelWithString:@"ミュート"];
        put(_muteLabel, 16, 98, 70, 20);
        put([NSTextField labelWithString:@"出力リミッター"], 176, 98, 121, 20);
        _mute = [NSSwitch new];
        _limiter = [NSSwitch new];
        for (NSSwitch *sw in @[ _mute, _limiter ]) {
            sw.target = self;
            sw.action = @selector(fire:);
            sw.identifier = sw == _mute ? @"mute" : @"limiter";
            put(sw, sw == _mute ? 87 : 306, 98, 40, 23);
        }
        _channels = button(@"", @"channels");
        put(_channels, 10, 52, 344, 32);
        _permission = button(@"この接続を許可…", @"grant");
        put(_permission, 10, 10, 170, 32);
        _removeRoute = button(@"接続を削除…", @"remove");
        _removeRoute.contentTintColor = NSColor.systemRedColor;
        put(_removeRoute, 221, 10, 133, 32);
        [_slider setAccessibilityLabel:@"ゲイン"];
        [_value setAccessibilityLabel:@"ゲイン dB"];
        [_mute setAccessibilityLabel:@"ミュート"];
        [_limiter setAccessibilityLabel:@"出力リミッター"];
    }
    if (![_state[@"target"] isEqual:s[@"target"]])
        [_panel endEditingFor:nil];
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
    _limiter.state = [s[@"limiter"] boolValue];
    _slider.enabled = _value.enabled = [s[@"gainEnabled"] boolValue];
    _mute.enabled = [s[@"muteEnabled"] boolValue];
    _limiter.enabled = [s[@"limiterEnabled"] boolValue];
    _channels.title = s[@"channels"];
    _permission.hidden = ![s[@"approvalRequired"] boolValue];
    _removeRoute.frame = _permission.hidden ? NSMakeRect(10, 10, 344, 32) : NSMakeRect(221, 10, 133, 32);
    if (!_panel.visible)
        ARPlace(_panel, main);
}
@end
@interface AREditSheet : NSObject <NSTextFieldDelegate>
@property NSPanel *panel;
@property NSButton *confirm;
@property BOOL requiresName;
@property CGFloat baseHeight;
@property NSTextField *input, *error;
@property NSPopUpButton *count;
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
        @"text" : _input.stringValue,
        @"channels" : @(_count.indexOfSelectedItem + 1)
    });
}
- (void)cancel:(id)sender {
    AREmit(@{@"sheet" : @YES, @"token" : _state[@"token"], @"op" : @"cancel"});
}
- (void)remove:(id)sender {
    NSAlert *alert = [NSAlert new];
    alert.messageText = _state[@"remove"];
    alert.alertStyle = NSAlertStyleWarning;
    [alert addButtonWithTitle:@"キャンセル"];
    [alert addButtonWithTitle:@"削除"].hasDestructiveAction = YES;
    NSString *token = _state[@"token"];
    [alert beginSheetModalForWindow:_panel
                  completionHandler:^(NSModalResponse result) {
                    if (result == NSAlertSecondButtonReturn)
                        AREmit(@{@"sheet" : @YES, @"token" : token, @"op" : @"delete"});
                  }];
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
    if (_panel) {
        _error.stringValue = s[@"error"];
        _error.toolTip = _error.stringValue;
        CGFloat lines = MAX(18, ceil([_error.cell cellSizeForBounds:NSMakeRect(0, 0, 370, 500)].height));
        CGFloat height = _baseHeight + lines - 18;
        if (_panel.contentView.frame.size.height != height)
            [_panel setContentSize:NSMakeSize(410, height)];
        _error.frame = NSMakeRect(20, 45, 370, lines);
        return;
    }
    _state = s;
    BOOL device = [s[@"virtual"] boolValue], numeric = [s[@"hint"] length] > 0;
    _requiresName = device || ([s[@"label"] isEqual:@"プリセット名"] &&
                               [@[@"保存", @"複製"] containsObject:s[@"verb"]]);
    CGFloat height = device ? 182 : (numeric ? 164 : 144);
    _baseHeight = height;
    _panel = [[NSPanel alloc] initWithContentRect:NSMakeRect(0, 0, 410, height)
                                        styleMask:NSWindowStyleMaskTitled
                                          backing:NSBackingStoreBuffered
                                            defer:NO];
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
    put(label, 20, height - 71, device ? 110 : 157, 20);
    _input = [NSTextField textFieldWithString:s[@"value"]];
    _input.accessibilityLabel = s[@"label"];
    _input.delegate = self;
    _input.target = self;
    _input.action = @selector(submit:);
    _input.cell.sendsActionOnEndEditing = NO;
    put(_input, device ? 144 : 177, height - 74, device ? 246 : 213, 24);
    if (numeric) {
        NSTextField *hint = [NSTextField labelWithString:s[@"hint"]];
        hint.font = [NSFont systemFontOfSize:11];
        hint.textColor = NSColor.secondaryLabelColor;
        put(hint, 20, height - 94, 370, 16);
    }
    if (device) {
        put([NSTextField labelWithString:@"チャンネル数"], 20, height - 105, 120, 20);
        _count = [[NSPopUpButton alloc] initWithFrame:NSZeroRect pullsDown:NO];
        for (int i = 1; i <= 16; i++)
            [_count addItemWithTitle:[NSString stringWithFormat:@"%d ch", i]];
        [_count selectItemAtIndex:[s[@"channels"] integerValue] - 1];
        _count.accessibilityLabel = @"チャンネル数";
        put(_count, 141, height - 112, 106, 29);
    }
    for (NSView *field in v.subviews)
        field.autoresizingMask = NSViewMinYMargin;
    _error = [NSTextField wrappingLabelWithString:@""];
    _error.font = [NSFont systemFontOfSize:12];
    _error.textColor = NSColor.systemRedColor;
    put(_error, 20, 45, 370, 18);
    if ([s[@"remove"] length]) {
        NSButton *remove = [NSButton buttonWithTitle:@"削除…" target:self action:@selector(remove:)];
        remove.contentTintColor = NSColor.systemRedColor;
        put(remove, 12, 12, 85, 31);
    }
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
void ARSync(void *view, const char *json) {
    NSWindow *main = ((__bridge NSView *)view).window;
    NSDictionary *data = [NSJSONSerialization JSONObjectWithData:[NSData dataWithBytes:json
                                                                                length:strlen(json)]
                                                         options:0
                                                           error:NULL];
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
