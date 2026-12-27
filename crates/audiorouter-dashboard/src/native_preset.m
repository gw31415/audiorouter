#import <AppKit/AppKit.h>
#import <objc/runtime.h>
#import "native_management.h"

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
    if ([_context[@"manager"] boolValue]) {
        [self sendAction:self.action to:self.target];
        return;
    }
    AREmit(@{@"preset":@YES,@"op":@"end"});
}
@end
@interface ARParameterList : NSView
@end
@implementation ARParameterList
- (BOOL)isFlipped { return YES; }
@end
@interface ARPreset : NSObject<NSWindowDelegate,NSTableViewDataSource,NSTableViewDelegate,NSSplitViewDelegate>
@property NSTableView *table;
@property NSButton *remove;
@property NSTextField *heading;
@property BOOL loading;
@property NSPanel *panel;
@property NSScrollView *scroll;
@property NSDictionary *state;
@property NSArray *schema;
@property NSMutableDictionary<NSString *,ARParameterSlider *> *sliders;
@property NSTextField *empty;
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
- (NSInteger)numberOfRowsInTableView:(NSTableView *)table {
    return [_state[@"rows"] count];
}
- (NSView *)tableView:(NSTableView *)table viewForTableColumn:(NSTableColumn *)column row:(NSInteger)i {
    NSDictionary *row = _state[@"rows"][i];
    NSString *label = row[@"label"];
    return ARManagementCell(table,column,label,@"");
}
- (void)tableViewSelectionDidChange:(NSNotification *)note {
    NSInteger i = _table.selectedRow;
    if (_loading || i < 0 || i >= [_state[@"rows"] count]) return;
    NSArray *key = _state[@"rows"][i][@"key"];
    if ([key isEqual:_state[@"target"][0]]) return;
    _remove.enabled = NO;
    _scroll.hidden = YES;
    AREmit(@{@"preset":@YES,@"target":_state[@"target"],@"op":@"select",@"key":key});
}
- (void)removePreset:(id)sender {
    NSArray *target = _state[@"target"];
    NSAlert *alert = [NSAlert new];
    alert.messageText = [NSString stringWithFormat:@"プリセット「%@」を削除しますか？",_state[@"item"][@"label"]];
    [alert addButtonWithTitle:@"削除"].hasDestructiveAction = YES;
    [alert addButtonWithTitle:@"キャンセル"];
    [alert beginSheetModalForWindow:_panel completionHandler:^(NSModalResponse response) {
        if (response == NSAlertFirstButtonReturn)
            AREmit(@{@"preset":@YES,@"target":target,@"op":@"delete"});
    }];
}
- (void)buildManager {
    [_panel setContentSize:NSMakeSize(728,470)];
    _panel.contentMinSize = NSMakeSize(610,320);
    _panel.contentView = [[ARParameterList alloc] initWithFrame:_panel.contentView.bounds];
    _panel.title = @"プリセットを管理";
    _panel.identifier = @"ar.preset.manager";
    _panel.floatingPanel = NO;
    _panel.hidesOnDeactivate = NO;
    NSSplitView *split = ARManagementSplit(_panel.contentView,self);
    NSView *left = split.subviews[0], *right = split.subviews[1];
    CGFloat w = NSWidth(right.bounds), h = NSHeight(right.bounds);
    NSScrollView *list = [[NSScrollView alloc] initWithFrame:NSMakeRect(0,0,NSWidth(left.bounds),h-26)];
    list.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    list.hasVerticalScroller = YES;
    list.autohidesScrollers = YES;
    list.drawsBackground = NO;
    _table = [[NSTableView alloc] initWithFrame:list.bounds];
    NSTableColumn *column = [[NSTableColumn alloc] initWithIdentifier:@"name"];
    column.width = NSWidth(list.bounds);
    [_table addTableColumn:column];
    ARManagementTable(_table);
    _table.accessibilityLabel = @"プリセット";
    _panel.initialFirstResponder = _table;
    _table.allowsEmptySelection = NO;
    _table.delegate = self;
    _table.dataSource = self;
    list.documentView = _table;
    [left addSubview:list];
    [_table sizeToFit];
    _remove = ARManagementBar(left,NO,self,@selector(removePreset:)).lastObject;
    _remove.accessibilityLabel = @"プリセットを削除";
    _heading = [NSTextField labelWithString:@""];
    _heading.font = [NSFont boldSystemFontOfSize:15];
    _heading.lineBreakMode = NSLineBreakByTruncatingTail;
    _heading.frame = NSMakeRect(20,17,w-40,20);
    _heading.autoresizingMask = NSViewWidthSizable;
    [right addSubview:_heading];
    _scroll.frame = NSMakeRect(2,48,w-10,h-60);
    _scroll.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    _scroll.drawsBackground = NO;
    [right addSubview:_scroll];
    _empty.frame = NSMakeRect(20,52,w-40,35);
    _empty.autoresizingMask = NSViewWidthSizable;
    _empty.lineBreakMode = NSLineBreakByTruncatingTail;
    [right addSubview:_empty];
    [split adjustSubviews];
}
- (CGFloat)splitView:(NSSplitView *)split constrainMinCoordinate:(CGFloat)min ofSubviewAt:(NSInteger)i { return 190; }
- (CGFloat)splitView:(NSSplitView *)split constrainMaxCoordinate:(CGFloat)max ofSubviewAt:(NSInteger)i { return NSWidth(split.bounds)-420; }
- (BOOL)splitView:(NSSplitView *)split shouldAdjustSizeOfSubview:(NSView *)view { return view == split.subviews.lastObject; }
- (BOOL)splitView:(NSSplitView *)split canCollapseSubview:(NSView *)view { return NO; }
- (void)showItem:(NSDictionary *)item {
    _loading = YES;
    [_table reloadData];
    NSInteger index = [_state[@"rows"] indexOfObject:item];
    if (index != NSNotFound) {
        [_table selectRowIndexes:[NSIndexSet indexSetWithIndex:index] byExtendingSelection:NO];
        [_table scrollRowToVisible:index];
    }
    _loading = NO;
    _heading.stringValue = [item[@"key"][0] isEqual:@"preset"]
        ? [item[@"label"] stringByAppendingString:@"（一時変更）"] : item[@"label"];
    _heading.toolTip = [item[@"key"][0] isEqual:@"scene"] ? @"保存値を編集します。一時的な変更は保持されます。" :
        [item[@"key"][0] isEqual:@"preset"] ? @"定義の調整は一時的です。" : @"";
    _empty.stringValue = text(_state[@"message"]);
    _empty.toolTip = _empty.stringValue;
    _remove.enabled = [item[@"remove"] boolValue];
    _remove.toolTip = _remove.enabled ? @"プリセットを削除" : @"使用中のため削除できません";
}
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
    if ([_state[@"manager"] boolValue] && [action[@"op"] isEqual:@"edit"]) {
        for (NSDictionary *field in _state[@"fields"]) {
            if (![field[@"id"] isEqual:e[@"id"]]) continue;
            NSAlert *alert = [NSAlert new];
            alert.messageText = field[@"label"];
            NSTextField *input = [NSTextField textFieldWithString:[field[@"value"] description]];
            input.frame = NSMakeRect(0,0,260,24);
            alert.accessoryView = input;
            [alert addButtonWithTitle:@"OK"];
            [alert addButtonWithTitle:@"キャンセル"];
            alert.window.initialFirstResponder = input;
            [alert beginSheetModalForWindow:_panel completionHandler:^(NSModalResponse response) {
                if (response != NSAlertFirstButtonReturn) return;
                e[@"op"] = @"text";
                e[@"value"] = input.stringValue;
                AREmit(e);
            }];
            return;
        }
    }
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
        if (s.tracking && [_state[@"manager"] boolValue]) return;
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
    BOOL manager = [state[@"manager"] boolValue];
    if (_panel && manager != (_table != nil)) {
        [_panel orderOut:nil];
        _panel.delegate = nil;
        _panel = nil;
        _table = nil;
        _state = nil;
        _schema = nil;
    }
    BOOL opening = !_state;
    if (manager && !opening && state[@"presentation"] &&
        ![state[@"presentation"] isEqual:_state[@"presentation"]]) {
        [_panel makeKeyAndOrderFront:nil];
    }
    _state = state;
    NSArray *fields = state[@"fields"];
    CGFloat contentHeight = fields.count ? 16 : 54;
    for (NSDictionary *f in fields) contentHeight += rowHeight(f);
    CGFloat height = MIN(500,contentHeight);
    if (!_panel) {
        _panel = [[NSPanel alloc] initWithContentRect:NSMakeRect(0,0,398,height)
            styleMask:NSWindowStyleMaskClosable|NSWindowStyleMaskTitled|(manager ? NSWindowStyleMaskResizable | NSWindowStyleMaskMiniaturizable : 0)
            backing:NSBackingStoreBuffered defer:NO];
        _panel.identifier = @"ar.preset";
        _panel.title = @"現在のプリセット";
        _panel.releasedWhenClosed = NO;
        _panel.delegate = self;
        _panel.hidesOnDeactivate = YES;
        _scroll = [NSScrollView new];
        _scroll.hasVerticalScroller = YES;
        _scroll.autohidesScrollers = YES;
        [_panel.contentView addSubview:_scroll];
        _empty = [NSTextField labelWithString:@"調整できる項目がありません。"];
        _empty.textColor = NSColor.secondaryLabelColor;
        _empty.frame = NSMakeRect(18,16,362,21);
        [_panel.contentView addSubview:_empty];
        if (manager) [self buildManager];
    }
    _empty.hidden = fields.count > 0;
    _scroll.hidden = !fields.count;
    if (manager) [self showItem:state[@"item"]];
    else if (_panel.contentView.bounds.size.height != height) {
        NSPoint origin = NSMakePoint(NSMinX(_panel.frame), NSMaxY(_panel.frame));
        [_panel setContentSize:NSMakeSize(398,height)];
        [_panel setFrameTopLeftPoint:origin];
    }
    if (!manager) _scroll.frame = NSMakeRect(0,0,398,height);
    NSMutableArray *schema = [NSMutableArray arrayWithObject:state[@"target"][0]];
    for (NSDictionary *f in fields) {
        NSMutableDictionary *row = [f mutableCopy];
        if ([f[@"type"] isEqual:@"number"] || [f[@"type"] isEqual:@"integer"]) {
            [row removeObjectsForKeys:@[@"value",@"source"]];
        }
        [schema addObject:row];
    }
    if (![_schema isEqual:schema]) {
        BOOL resetScroll = ![_schema.firstObject isEqual:schema.firstObject];
        _schema = schema;
        _sliders = [NSMutableDictionary dictionary];

        NSPoint offset = opening || resetScroll ? NSZeroPoint : _scroll.contentView.bounds.origin;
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
                            label = [display stringByAppendingString:@"（利用不可）"];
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
                check.cell.lineBreakMode = NSLineBreakByTruncatingTail;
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
                put(popup,@"option",manager ? 21 : 12,manager ? 345 : 354);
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

        if (manager) {
            for (NSView *control in doc.subviews) {
                if ([control isKindOfClass:NSSlider.class] && [(NSSlider *)control sliderType] == NSSliderTypeCircular) continue;
                control.autoresizingMask = NSMinX(control.frame) > 200 ? NSViewMinXMargin : NSViewWidthSizable;
            }
            doc.autoresizingMask = NSViewWidthSizable;
            [doc setFrameSize:NSMakeSize(_scroll.contentSize.width,contentHeight)];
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
    if (opening && manager) {
        [_panel center];
        [_panel makeFirstResponder:_table];
        [_panel makeKeyAndOrderFront:nil];
    } else if (opening) {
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
