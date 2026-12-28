#pragma once
#import <AppKit/AppKit.h>

// A port is addressed by [node, port]. Direction stays separate because
// CLAP and nested graphs may use the same ID on both sides.
@interface ARPatchCanvas : NSView
@property(copy) NSDictionary *graph;
@property(strong) NSMutableDictionary *positions;
@property(copy) void (^action)(NSDictionary *);
- (void)refresh;
@end

static const CGFloat ARCardWidth = 150, ARCardHeight = 78;

@implementation ARPatchCanvas {
    __weak NSMutableDictionary *_lastLayout;
    NSMutableArray<NSString *> *_order;
    NSMutableDictionary *_details, *_inputs, *_outputs;
    NSString *_selectedNode, *_selectedEdge, *_moving;
    NSArray *_pending;
    BOOL _source, _dragging, _panning;
    NSPoint _offset, _cursor;
    NSSize _extent;
}

- (BOOL)isFlipped { return YES; }
- (BOOL)acceptsFirstResponder { return YES; }

- (NSRect)card:(NSString *)key {
    NSPoint p = [_positions[key] pointValue];
    return NSMakeRect(p.x, p.y, ARCardWidth, ARCardHeight);
}

- (NSPoint)anchor:(NSString *)key output:(BOOL)out {
    NSRect r = [self card:key];
    return NSMakePoint(out ? NSMaxX(r) : NSMinX(r), NSMinY(r)+52);
}

- (void)setFrameSize:(NSSize)size {
    size.width = MAX(size.width, _extent.width);
    size.height = MAX(size.height, _extent.height);
    [super setFrameSize:size];
}

- (void)fitContent {
    _extent = NSZeroSize;
    for (NSString *key in _order) {
        NSRect r = [self card:key];
        _extent.width = MAX(_extent.width, NSMaxX(r)+32);
        _extent.height = MAX(_extent.height, NSMaxY(r)+48);
    }
    [self setFrameSize:self.superview.bounds.size];
}

- (void)refresh {
    _pending = nil;
    _moving = _selectedNode = _selectedEdge = nil;
    NSArray *previous = _lastLayout == _positions ? _order : nil;
    _order = [NSMutableArray arrayWithObject:@"$in"];
    _inputs = [NSMutableDictionary dictionary];
    _outputs = [NSMutableDictionary dictionary];
    _details = [NSMutableDictionary dictionary];
    _outputs[@"$in"] = [_graph[@"inputs"] firstObject][@"id"];
    _inputs[@"$out"] = [_graph[@"outputs"] firstObject][@"id"];
    _details[@"$in"] = @"入力";
    _details[@"$out"] = @"出力";
    for (NSDictionary *node in _graph[@"nodes"]) {
        NSString *key = node[@"id"];
        [_order addObject:key];
        NSDictionary *nested = node[@"composite"];
        if ([nested isKindOfClass:NSDictionary.class]) {
            _inputs[key] = [nested[@"inputs"] firstObject][@"id"];
            _outputs[key] = [nested[@"outputs"] firstObject][@"id"];
            _details[key] = [@"複合  ›  " stringByAppendingString:nested[@"id"]];
        } else if ([node[@"plugin"] isKindOfClass:NSString.class]) {
            _inputs[key] = _outputs[key] = @"0";
            _details[key] = @"Koe";
        } else {
            _inputs[key] = @"in";
            _outputs[key] = @"out";
            _details[key] = [node[@"builtin"] isEqual:@"mix"] ? @"ミックス" :
                [NSString stringWithFormat:@"ゲイン  %+.1f dB", [node[@"gain_db"] doubleValue]];
        }
    }
    // Macro defaults override the static gain in the compiled graph.
    for (NSDictionary *control in _graph[@"controls"]) {
        if (![control[@"unit"] isEqual:@"dB"]) continue;
        for (NSDictionary *target in control[@"targets"]) {
            double db = [control[@"default"] doubleValue]*[target[@"scale"] doubleValue] + [target[@"offset"] doubleValue];
            _details[target[@"node"]] = [NSString stringWithFormat:@"ゲイン  %+.1f dB",db];
        }
    }
    [_order addObject:@"$out"];
    if (!_positions) _positions = [NSMutableDictionary dictionary];

    // Seed new cards by signal depth. Incomplete drafts can have missing
    // links or cycles, so stop as soon as no more levels can be resolved.
    NSMutableDictionary *levels = [@{@"$in":@0} mutableCopy];
    NSInteger last = 0;
    while (YES) {
        NSUInteger count = levels.count;
        for (NSString *key in _order) {
            if (levels[key] || [key isEqual:@"$out"]) continue;
            NSInteger level = 1;
            for (NSDictionary *edge in _graph[@"edges"]) {
                if (![edge[@"to"][0] isEqual:key]) continue;
                NSNumber *parent = levels[edge[@"from"][0]];
                if (!parent) { level = 0; break; }
                level = MAX(level, parent.integerValue+1);
            }
            if (level) {
                levels[key] = @(level);
                last = MAX(last, level);
            }
        }
        if (levels.count == count) break;
    }
    levels[@"$out"] = @(last+1);
    for (NSString *key in _order) {
        if (_positions[key]) continue;
        CGFloat x = 30 + 198 * [(levels[key] ?: @1) integerValue], y = 52;
        for (NSString *other in _order) {
            if (!_positions[other]) continue;
            NSRect r = [self card:other];
            if (fabs(x-NSMinX(r)) < ARCardWidth+24)
                y = MAX(y, NSMaxY(r)+34);
        }
        _positions[key] = [NSValue valueWithPoint:NSMakePoint(x,y)];
    }
    [self fitContent];
    if (previous && _order.count == previous.count+1) {
        for (NSString *key in _order)
            if (![previous containsObject:key])
                [self scrollRectToVisible:NSInsetRect([self card:key],-18,-18)];
    } else if (!previous) {
        [self scrollPoint:NSZeroPoint];
    }
    _lastLayout = _positions;
    self.needsDisplay = YES;
}

static CGPathRef ARWire(NSPoint a, NSPoint b) {
    CGFloat bend = MIN(205, MAX(28, fabs(a.x-b.x)*0.45));
    CGMutablePathRef path = CGPathCreateMutable();
    CGPathMoveToPoint(path, NULL, a.x, a.y);
    CGPathAddCurveToPoint(path, NULL, a.x+bend,a.y, b.x-bend,b.y, b.x,b.y);
    return path;
}

- (CGPathRef)wire:(NSDictionary *)edge {
    return ARWire([self anchor:edge[@"from"][0] output:YES],
                  [self anchor:edge[@"to"][0] output:NO]);
}

static void ARStrokeWire(CGPathRef path, NSColor *color, CGFloat width) {
    CGContextRef ctx = NSGraphicsContext.currentContext.CGContext;
    CGContextSaveGState(ctx);
    [color setStroke];
    CGContextSetLineWidth(ctx, width);
    CGContextAddPath(ctx,path);
    CGContextStrokePath(ctx);
    CGContextRestoreGState(ctx);
    CGPathRelease(path);
}

static void ARCardText(NSString *text, NSRect rect, BOOL title, NSTextAlignment align) {
    NSMutableParagraphStyle *style = [NSMutableParagraphStyle new];
    style.alignment = align;
    style.lineBreakMode = NSLineBreakByTruncatingTail;
    [text drawInRect:rect withAttributes:@{
        NSFontAttributeName:[NSFont systemFontOfSize:title ? 13 : 11
                                             weight:title ? NSFontWeightSemibold : NSFontWeightRegular],
        NSForegroundColorAttributeName:title ? NSColor.labelColor : NSColor.secondaryLabelColor,
        NSParagraphStyleAttributeName:style
    }];
}

- (void)drawRect:(NSRect)dirty {
    [NSColor.windowBackgroundColor setFill];
    NSRectFill(dirty);
    [NSColor.separatorColor setFill];
    for (CGFloat x = floor(NSMinX(dirty)/20)*20; x < NSMaxX(dirty); x+=20)
        for (CGFloat y = floor(NSMinY(dirty)/20)*20; y < NSMaxY(dirty); y+=20)
            NSRectFill(NSMakeRect(x,y,1,1));

    for (NSDictionary *edge in _graph[@"edges"]) {
        BOOL selected = [_selectedEdge isEqual:edge[@"id"]];
        ARStrokeWire([self wire:edge], selected ? NSColor.controlAccentColor :
                     NSColor.systemTealColor, selected ? 5 : 2.5);
    }
    if (_pending && _dragging) {
        NSPoint a = [self anchor:_pending[0] output:_source];
        ARStrokeWire(_source ? ARWire(a,_cursor) : ARWire(_cursor,a), NSColor.controlAccentColor, 3);
    }
    for (NSString *key in _order) {
        NSRect r = [self card:key];
        if (!NSIntersectsRect(NSInsetRect(r,-12,-4),dirty)) continue;
        BOOL selected = [_selectedNode isEqual:key], boundary = [key hasPrefix:@"$"];
        NSBezierPath *box = [NSBezierPath bezierPathWithRoundedRect:r xRadius:12 yRadius:12];
        [NSColor.controlBackgroundColor setFill];
        [box fill];
        [(selected ? NSColor.controlAccentColor : NSColor.separatorColor) setStroke];
        box.lineWidth = selected ? 2 : 1;
        [box stroke];
        CGFloat x = NSMinX(r), y = NSMinY(r);
        ARCardText(boundary ? _details[key] : key, NSMakeRect(x+14,y+10,122,18),YES,NSTextAlignmentLeft);
        if (!boundary)
            ARCardText(_details[key], NSMakeRect(x+14,y+28,122,16),NO,NSTextAlignmentLeft);
        for (int out=0; out<=1; out++) {
            NSString *port = (out ? _outputs : _inputs)[key];
            if (!port) continue;
            NSPoint p = [self anchor:key output:out];
            BOOL active = _pending && ((_source == out && [_pending[0] isEqual:key]) ||
                (_source != out && _dragging && hypot(_cursor.x-p.x,_cursor.y-p.y)<=13));
            CGFloat radius = active ? 8 : 6;
            NSBezierPath *jack = [NSBezierPath bezierPathWithOvalInRect:
                NSMakeRect(p.x-radius,p.y-radius,2*radius,2*radius)];
            [(out ? NSColor.systemTealColor : NSColor.systemBlueColor) setStroke];
            [(active ? NSColor.controlAccentColor : NSColor.controlBackgroundColor) setFill];
            [jack fill];
            jack.lineWidth = 2.5;
            [jack stroke];
            ARCardText(port, NSMakeRect(x+(out && !boundary ? 78 : 14),y+48,boundary ? 122 : 58,17),
                       NO,out ? NSTextAlignmentRight : NSTextAlignmentLeft);
        }
    }
}

- (NSString *)edgeAt:(NSPoint)p {
    for (NSDictionary *edge in [_graph[@"edges"] reverseObjectEnumerator]) {
        CGPathRef curve = [self wire:edge];
        CGPathRef hit = CGPathCreateCopyByStrokingPath(curve,NULL,14,kCGLineCapRound,kCGLineJoinRound,1);
        BOOL found = CGPathContainsPoint(hit,NULL,p,false);
        CGPathRelease(hit);
        CGPathRelease(curve);
        if (found) return edge[@"id"];
    }
    return nil;
}

- (NSString *)nodeAt:(NSPoint)p {
    for (NSString *key in _order.reverseObjectEnumerator)
        if (NSPointInRect(p,[self card:key])) return key;
    return nil;
}

- (NSArray *)portAt:(NSPoint)p output:(BOOL *)source {
    for (NSString *key in _order.reverseObjectEnumerator) {
        for (int out=0; out<=1; out++) {
            NSString *port = (out ? _outputs : _inputs)[key];
            NSPoint q = [self anchor:key output:out];
            if (port && hypot(p.x-q.x,p.y-q.y)<=13) {
                *source = out;
                return @[key,port];
            }
        }
    }
    return nil;
}

- (void)finishCable:(NSArray *)port output:(BOOL)source {
    NSArray *start = _pending;
    _pending = nil;
    _dragging = NO;
    self.needsDisplay = YES;
    if (port && source != _source && ![start[0] isEqual:port[0]] && _action)
        _action(@{@"op":@"connect", @"from":source ? port : start, @"to":source ? start : port});
}

- (void)mouseDown:(NSEvent *)event {
    [self.window makeFirstResponder:self];
    NSPoint p = [self convertPoint:event.locationInWindow fromView:nil];
    _panning = NO;
    _moving = _selectedEdge = _selectedNode = nil;
    self.needsDisplay = YES;
    BOOL source = NO;
    NSArray *port = [self portAt:p output:&source];
    if (port) {
        if (_pending && source != _source) {
            [self finishCable:port output:source];
        } else {
            _pending = [_pending isEqual:port] ? nil : port;
            _source = source;
            _dragging = NO;
            _cursor = p;
        }
        return;
    }
    _pending = nil;
    _selectedNode = [self nodeAt:p];
    if (!_selectedNode) {
        _selectedEdge = [self edgeAt:p];
        _panning = !_selectedEdge;
        _offset = p;
    } else if (event.clickCount == 2 && ![_selectedNode hasPrefix:@"$"]) {
        if (_action) _action(@{@"op":@"edit",@"id":_selectedNode});
    } else {
        _moving = _selectedNode;
        [_order removeObject:_moving];
        [_order addObject:_moving];
        NSRect r = [self card:_moving];
        _offset = NSMakePoint(p.x-NSMinX(r),p.y-NSMinY(r));
    }
}

- (void)mouseDragged:(NSEvent *)event {
    if (_panning) {
        NSPoint p = [self convertPoint:event.locationInWindow fromView:nil];
        NSPoint origin = self.visibleRect.origin;
        [self scrollPoint:NSMakePoint(origin.x+_offset.x-p.x,origin.y+_offset.y-p.y)];
        return;
    }
    if (!_moving && !_pending) return;
    [self autoscroll:event];
    NSPoint p = [self convertPoint:event.locationInWindow fromView:nil];
    if (_moving) {
        NSPoint origin = NSMakePoint(MAX(20,p.x-_offset.x),MAX(16,p.y-_offset.y));
        _positions[_moving] = [NSValue valueWithPoint:origin];
        [self fitContent];
    } else {
        if (hypot(p.x-_cursor.x,p.y-_cursor.y)<3 && !_dragging) return;
        _dragging = YES;
        _cursor = p;
        BOOL source = NO;
        NSArray *port = [self portAt:p output:&source];
        if (port && source != _source) _cursor = [self anchor:port[0] output:source];
    }
    self.needsDisplay = YES;
}

- (void)mouseUp:(NSEvent *)event {
    _moving = nil;
    _panning = NO;
    if (!_pending || !_dragging) return;
    BOOL source = NO;
    NSArray *port = [self portAt:[self convertPoint:event.locationInWindow fromView:nil] output:&source];
    [self finishCable:port output:source];
}

- (void)keyDown:(NSEvent *)event {
    if (event.keyCode == 53) {
        _moving = _selectedNode = _selectedEdge = nil;
        _pending = nil;
        self.needsDisplay = YES;
    } else if ((event.keyCode == 51 || event.keyCode == 117) && _action) {
        if (_selectedEdge) _action(@{@"op":@"disconnect",@"id":_selectedEdge});
        else if (_selectedNode && ![_selectedNode hasPrefix:@"$"])
            _action(@{@"op":@"delete",@"id":_selectedNode});
    } else [super keyDown:event];
}

- (void)performPatchItem:(NSMenuItem *)item {
    if (_action) _action(item.representedObject);
}

- (NSMenu *)menuForEvent:(NSEvent *)event {
    NSPoint p = [self convertPoint:event.locationInWindow fromView:nil];
    NSString *key = [self nodeAt:p];
    NSString *edge = key ? nil : [self edgeAt:p];
    NSMenu *menu = [NSMenu new];
    void (^add)(NSString *, NSDictionary *) = ^(NSString *title, NSDictionary *payload) {
        NSMenuItem *item = [menu addItemWithTitle:title action:@selector(performPatchItem:) keyEquivalent:@""];
        item.target = self;
        item.representedObject = payload;
    };
    if (key) {
        if ([key hasPrefix:@"$"]) return nil;
        add(@"開く・編集",@{@"op":@"edit",@"id":key});
        add(@"ノードを削除",@{@"op":@"delete",@"id":key});
    } else if (edge) {
        add(@"接続を解除",@{@"op":@"disconnect",@"id":edge});
    } else {
        add(@"ゲインを追加",@{@"op":@"add",@"kind":@"gain"});
        add(@"Koe を追加",@{@"op":@"add",@"kind":@"koe"});
        add(@"ミックスを追加",@{@"op":@"add",@"kind":@"mix"});
        add(@"複合ノードを追加",@{@"op":@"add",@"kind":@"nested"});
    }
    return menu;
}
@end
