#import <AppKit/AppKit.h>
#import <objc/runtime.h>

// NSPopUpButtonCell can change its represented object with the selection.
// Keep the binding on the control itself for the lifetime of this form row.
static char ARBindingKey;

extern void AREmit(NSDictionary *);
@interface ARSlider : NSSlider
@end

// ARSlider keeps the GPUI executor running throughout mouse tracking.
@interface ARParameterSlider : ARSlider
@property BOOL tracking;
@property CGFloat startY;
@property double startValue;
@property NSDictionary *field;
@property NSDictionary *context;
@property NSButton *readout;
@end
@implementation ARParameterSlider
- (void)mouseDown:(NSEvent *)event {
    if (!self.enabled) return;
    if (event.clickCount == 2 && [_field[@"default"] isKindOfClass:NSNumber.class]) {
        AREmit(@{@"preset":@YES,@"op":@"reset",@"id":_field[@"id"],@"target":_context[@"target"]});
        return;
    }
    _tracking = YES;
    if (self.sliderType == NSSliderTypeCircular) {
        _startY = event.locationInWindow.y;
        _startValue = self.doubleValue;
    } else {
        [super mouseDown:event];
    }
}
- (void)mouseDragged:(NSEvent *)event {
    if (!_tracking || !self.enabled) return;
    if (self.sliderType != NSSliderTypeCircular) {
        [super mouseDragged:event];
        return;
    }
    self.doubleValue = _startValue + (event.locationInWindow.y-_startY) *
        (self.maxValue-self.minValue)/200.;
    [self sendAction:self.action to:self.target];
}
- (void)viewWillMoveToWindow:(NSWindow *)window {
    if (!window && _tracking) {
        _tracking = NO;
        AREmit(@{@"preset":@YES,@"op":@"end"});
    }
    [super viewWillMoveToWindow:window];
}
- (void)mouseUp:(NSEvent *)event {
    if (!_tracking) return;
    _tracking = NO;
    AREmit(@{@"preset":@YES,@"op":@"end"});
}
@end
@interface ARParameterList : NSView
@end
@implementation ARParameterList
- (BOOL)isFlipped { return YES; }
@end
@interface ARPreset : NSObject<NSWindowDelegate>
@property NSPanel *panel;
@property NSScrollView *scroll;
@property NSDictionary *state;
@property NSArray *schema;
@property NSMutableDictionary<NSString *,ARParameterSlider *> *sliders;
@property NSTextField *message;
@end

static NSString *text(id v) { return [v isKindOfClass:NSString.class] ? v : @""; }
static CGFloat rowHeight(NSDictionary *f) {
    if ([f[@"type"] isEqual:@"multiselect"]) return 27 + 25 * [f[@"options"] count] + (text(f[@"note"]).length ? 18 : 0);
    return ([f[@"type"] isEqual:@"boolean"] ? 29 : 57) + (text(f[@"note"]).length ? 18 : 0);
}
static NSString *number(double value, NSDictionary *field) {
    return [NSString stringWithFormat:@"%.10g %@",value,text(field[@"unit"])];
}
@implementation ARPreset
- (void)windowWillClose:(NSNotification *)notification {
    AREmit(@{@"preset":@YES,@"op":@"close"});
}
- (void)fire:(NSControl *)control {
    if (!control.enabled || control.superview != _scroll.documentView) return;
    NSDictionary *action = objc_getAssociatedObject(control, &ARBindingKey);
    if (!action) return;
    NSMutableDictionary *e = [action mutableCopy];
    e[@"preset"] = @YES;
    e[@"target"] = _state[@"target"];
    if ([control isKindOfClass:NSPopUpButton.class]) {
        NSInteger i = [(NSPopUpButton *)control indexOfSelectedItem];
        if (i<0) return;
        NSArray *options = action[@"options"];
        if ((NSUInteger)i >= options.count) return;
        e[@"option"] = options[i][@"id"];
        e[@"index"] = @(i);
        [e removeObjectForKey:@"options"];
    } else if ([control isKindOfClass:ARParameterSlider.class]) {
        ARParameterSlider *s = (ARParameterSlider *)control;
        NSDictionary *f = s.field;
        double n = s.doubleValue;
        double step = [f[@"step"] isKindOfClass:NSNumber.class] ? [f[@"step"] doubleValue] : 0;
        if (step <= 0 && [f[@"type"] isEqual:@"integer"]) step = 1;
        if (step > 0) {
            double base = [f[@"min"] isKindOfClass:NSNumber.class] ? [f[@"min"] doubleValue] : 0;
            double maxStep = floor((s.maxValue-base)/step + 1e-8);
            n = base + fmin(maxStep,round((n-base)/step))*step;
            n = fmax(s.minValue,fmin(n,s.maxValue));
        }
        s.doubleValue = n;
        s.readout.title = number(n,f);
        e[@"value"] = @(n);
        e[@"tracking"] = s.tracking ? @YES : @NO;
    } else if ([action[@"op"] isEqual:@"boolean"] || [action[@"op"] isEqual:@"multi"]) {
        // In Objective-C a boxed comparison produces a JSON integer.
        e[@"value"] = [(NSButton *)control state] == NSControlStateValueOn ? @YES : @NO;
    }
    AREmit(e);
    // A successful edit replaces this row with the acknowledged snapshot.
    // A rejected edit may leave that snapshot unchanged (and thus cached).
    // In that case roll the native control back to its committed value.
    if (action[@"committed"]) {
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 350 * NSEC_PER_MSEC),
                       dispatch_get_main_queue(), ^{
            if (control.superview != self.scroll.documentView) return;
            if ([control isKindOfClass:NSPopUpButton.class])
                [(NSPopUpButton *)control selectItemAtIndex:[action[@"committed"] integerValue]];
            else
                [(NSButton *)control setState:[action[@"committed"] boolValue] ? NSControlStateValueOn : NSControlStateValueOff];
        });
    }
}
- (void)update:(NSDictionary *)state main:(NSWindow *)main {
    if (![state isKindOfClass:NSDictionary.class]) {
        [_panel orderOut:nil];
        _state = nil;
        _schema = nil;
        return;
    }
    if ([_state isEqual:state]) return;
    BOOL opening = !_state;
    _state = state;
    NSArray *fields = state[@"fields"];
    CGFloat contentHeight = fields.count ? 16 : 6;
    for (NSDictionary *f in fields) contentHeight += rowHeight(f);
    NSString *message = fields.count ? text(state[@"message"]) : @"調整できる項目がありません。";
    CGFloat footer = message.length ? 32 : 0;
    CGFloat height = MIN(500,contentHeight + footer);
    if (!_panel) {
        _panel = [[NSPanel alloc] initWithContentRect:NSMakeRect(0,0,398,height)
            styleMask:NSWindowStyleMaskClosable|NSWindowStyleMaskTitled
            backing:NSBackingStoreBuffered defer:NO];
        _panel.identifier = @"ar.preset";
        _panel.title = @"現在のプリセット";
        _panel.releasedWhenClosed = NO;
        _panel.delegate = self;
        _panel.hidesOnDeactivate = YES;
        _scroll = [NSScrollView new];
        _scroll.hasVerticalScroller = YES;
        [_panel.contentView addSubview:_scroll];
        _message = [NSTextField labelWithString:@""];
        _message.lineBreakMode = NSLineBreakByTruncatingTail;
        _message.textColor = NSColor.secondaryLabelColor;
        _message.frame = NSMakeRect(16,6,365,21);
        [_panel.contentView addSubview:_message];
    }
    _message.stringValue = message;
    _message.hidden = !message.length;
    if (_panel.contentView.bounds.size.height != height) {
        NSPoint origin = NSMakePoint(NSMinX(_panel.frame), NSMaxY(_panel.frame));
        [_panel setContentSize:NSMakeSize(398,height)];
        [_panel setFrameTopLeftPoint:origin];
    }
    _scroll.frame = NSMakeRect(0,footer,398,height-footer);
    _message.toolTip = _message.stringValue;
    NSMutableArray *schema = [NSMutableArray arrayWithObject:state[@"target"][0]];
    for (NSDictionary *f in fields) {
        NSMutableDictionary *row = [f mutableCopy];
        if ([f[@"type"] isEqual:@"number"] || [f[@"type"] isEqual:@"integer"]) {
            [row removeObjectsForKeys:@[@"value",@"source"]];
        }
        [schema addObject:row];
    }
    if (![_schema isEqual:schema]) {
        _schema = schema;
        _sliders = [NSMutableDictionary dictionary];

        NSPoint offset = opening ? NSZeroPoint : _scroll.contentView.bounds.origin;
        NSView *doc = [[ARParameterList alloc] initWithFrame:NSMakeRect(0,0,378,contentHeight)];
        _scroll.documentView = doc;
        CGFloat y = 10;
        for (NSDictionary *f in fields) {
            NSString *name = text(f[@"label"]).length ? f[@"label"] : f[@"id"];
            if (text(f[@"group"]).length)
                name = [NSString stringWithFormat:@"%@　%@", f[@"group"], name];
            NSString *kind = f[@"type"];
            id v = f[@"value"];
            BOOL editable = [f[@"editable"] boolValue];
            void (^put)(NSControl *,NSString *,CGFloat,CGFloat) = ^(NSControl *c, NSString *op,CGFloat x,CGFloat width){
                BOOL check = [kind isEqual:@"boolean"];
                c.frame = NSMakeRect(x,check ? y : y+20,width,check ? 23 : 30);
                c.enabled = editable;
                c.target = self;
                c.action = @selector(fire:);
                NSMutableDictionary *binding = [@{@"op":op,@"id":f[@"id"]} mutableCopy];
                if ([op isEqual:@"option"]) {
                    binding[@"options"] = f[@"options"];
                    binding[@"committed"] = @([(NSPopUpButton *)c indexOfSelectedItem]);
                } else if (check) {
                    binding[@"committed"] = v;
                }
                objc_setAssociatedObject(c, &ARBindingKey, binding, OBJC_ASSOCIATION_COPY_NONATOMIC);
                c.accessibilityLabel = name;
                c.toolTip = text(f[@"note"]).length ? f[@"note"] : text(f[@"description"]).length ? f[@"description"] : name;
                [doc addSubview:c];
            };
            NSTextField *title = [NSTextField labelWithString:name];
            title.font = [NSFont systemFontOfSize:13 weight:NSFontWeightMedium];
            title.lineBreakMode = NSLineBreakByTruncatingTail;
            title.frame = NSMakeRect(18,y,350,19);
            title.toolTip = name;
            [doc addSubview:title];
            if ([kind isEqual:@"multiselect"]) {
                CGFloat line = y+21;
                for (NSDictionary *option in f[@"options"]) {
                    NSString *key = option[@"id"], *label = option[@"label"];
                    BOOL selected = [v isKindOfClass:NSArray.class] && [v containsObject:key];
                    BOOL absent = [option[@"unavailable"] boolValue];
                    if ([f[@"applications"] boolValue]) {
                        NSURL *url = [NSWorkspace.sharedWorkspace URLForApplicationWithBundleIdentifier:key];
                        if (absent && url) {
                            NSString *display = [NSFileManager.defaultManager displayNameAtPath:url.path].stringByDeletingPathExtension;
                            label = [display stringByAppendingString:@"（未起動）"];
                        }
                    }
                    NSButton *check = [NSButton checkboxWithTitle:label target:self action:@selector(fire:)];
                    check.frame = NSMakeRect(18,line,346,23);
                    check.enabled = editable && (selected || !absent);
                    check.state = selected ? NSControlStateValueOn : NSControlStateValueOff;
                    check.cell.lineBreakMode = NSLineBreakByTruncatingTail;
                    check.accessibilityLabel = label;
                    check.toolTip = key;
                    objc_setAssociatedObject(check,&ARBindingKey,@{@"id":f[@"id"],@"op":@"multi",@"option":key,@"committed":@(selected)},OBJC_ASSOCIATION_COPY_NONATOMIC);
                    [doc addSubview:check];
                    line += 25;
                }
            } else if ([kind isEqual:@"boolean"]) {
                NSButton *check = [NSButton checkboxWithTitle:name target:nil action:nil];
                check.state = [v boolValue];
                title.hidden = YES;
                put(check,@"boolean",18,348);
            } else if ([kind isEqual:@"number"] || [kind isEqual:@"integer"]) {
                ARParameterSlider *slider = [ARParameterSlider new];
                slider.field = f;
                slider.minValue = [f[@"min"] isKindOfClass:NSNumber.class] ? [f[@"min"] doubleValue] : fmin(-12,[v doubleValue]);
                slider.maxValue = [f[@"max"] isKindOfClass:NSNumber.class] ? [f[@"max"] doubleValue] : fmax(12,[v doubleValue]);
                slider.continuous = YES;
                slider.readout = [NSButton buttonWithTitle:@"" target:nil action:nil];
                BOOL knob = [f[@"widget"] isEqual:@"knob"];
                if (knob) slider.sliderType = NSSliderTypeCircular;
                put(slider,@"slide",18,knob ? 30 : 230);
                put(slider.readout,@"edit",254,112);
                _sliders[f[@"id"]] = slider;
            } else if ([kind isEqual:@"enum"] || [kind isEqual:@"device"]) {
                NSPopUpButton *popup = [[NSPopUpButton alloc] initWithFrame:NSZeroRect pullsDown:NO];
                popup.menu.autoenablesItems = NO;
                NSInteger selected = -1;
                NSArray *options = [f[@"options"] isKindOfClass:NSArray.class] ? f[@"options"] : @[];
                for (id option in options) {
                    NSString *key = option[@"id"];
                    NSString *label = option[@"label"];
                    if ([v isEqual:key]) selected = popup.numberOfItems;
                    [popup addItemWithTitle:label];
                }
                [popup selectItemAtIndex:selected];
                if (selected < 0) {
                    [popup addItemWithTitle:@""];
                    [popup selectItemAtIndex:popup.numberOfItems-1];
                    popup.selectedItem.title = text(f[@"placeholder"]);
                    popup.selectedItem.enabled = NO;
                }
                put(popup,@"option",12,354);
            } else {
                BOOL matrix = [kind isEqual:@"matrix"];
                NSString *summary = matrix ? [NSString stringWithFormat:@"チャンネル割り当て（%lu 件）…",(unsigned long)[v count]] : [v description];
                put([NSButton buttonWithTitle:summary target:nil action:nil],matrix?@"matrix":@"edit",12,354);
            }
            y += rowHeight(f);
            if (text(f[@"note"]).length) {
                NSTextField *note = [NSTextField labelWithString:f[@"note"]];
                note.font = [NSFont systemFontOfSize:11];
                note.textColor = NSColor.secondaryLabelColor;
                note.lineBreakMode = NSLineBreakByTruncatingTail;
                note.toolTip = f[@"note"];
                note.frame = NSMakeRect(18,y-22,350,17);
                [doc addSubview:note];
            }
        }
        [_scroll.contentView scrollToPoint:offset];
        [_scroll reflectScrolledClipView:_scroll.contentView];
    }
    for (NSDictionary *f in fields) {
        ARParameterSlider *slider = _sliders[f[@"id"]];
        if (!slider) continue;
        slider.context = state;
        if (slider.tracking) continue;
        slider.doubleValue = [f[@"value"] doubleValue];
        slider.readout.title = number([f[@"value"] doubleValue],f);
    }
    if (opening) {
        NSRect a=main.frame, screen=(main.screen ?: NSScreen.mainScreen).visibleFrame;
        CGFloat x=NSMaxX(a)+8;
        if (x+398>NSMaxX(screen)) x=MAX(NSMinX(screen),NSMinX(a)-406);
        [_panel setFrameTopLeftPoint:NSMakePoint(x,NSMaxY(screen)-6)];
        [_panel makeKeyAndOrderFront:nil];
    }
}
@end
void ARPresetSync(NSDictionary *state,NSWindow *main) {
    static ARPreset *owner;
    if (!owner) owner = [ARPreset new];
    [owner update:state main:main];
}
