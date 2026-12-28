// From the repository root:
// xcrun clang -fobjc-arc -fblocks -framework AppKit -Iprotocol/include crates/audiorouter-dashboard/tests/patch_editor.m -o /tmp/patch_test
// /tmp/patch_test [existing directory for patch.png and patch.json]. No IPC.
#import "../src/patch_editor.h"
#include <assert.h>

static NSDictionary *edge(NSString *name, NSArray *from, NSArray *to) {
    return @{@"id":name, @"from":from, @"to":to};
}

static NSDictionary *definition(NSString *name, NSArray *nodes, NSArray *edges) {
    return @{@"schema":@1, @"id":name, @"rate":@48000, @"revision":@1,
             @"inputs":@[@{@"id":@"mic", @"channels":@1}],
             @"outputs":@[@{@"id":@"send", @"channels":@1}],
             @"nodes":nodes, @"edges":edges, @"controls":@[]};
}

static NSButton *button(NSView *view, NSString *identifier) {
    if ([view isKindOfClass:NSButton.class] && [view.identifier isEqual:identifier])
        return (NSButton *)view;
    for (NSView *child in view.subviews) {
        NSButton *match = button(child, identifier);
        if (match) return match;
    }
    return nil;
}

static void click(ARPatchEditor *editor, NSString *identifier) {
    NSButton *control = button(editor.window.contentView, identifier);
    NSCAssert(control.enabled && !control.hiddenOrHasHiddenAncestor, @"Unavailable %@", identifier);
    [control performClick:nil];
    [editor.window.contentView layoutSubtreeIfNeeded];
}

static NSEvent *mouse(NSView *canvas, NSEventType type, NSPoint p, NSInteger clicks) {
    return [NSEvent mouseEventWithType:type location:[canvas convertPoint:p toView:nil]
                         modifierFlags:0 timestamp:NSProcessInfo.processInfo.systemUptime
                          windowNumber:canvas.window.windowNumber context:nil eventNumber:1
                            clickCount:clicks pressure:1];
}

static void capture(NSView *view, NSString *directory) {
    if (!directory) return;
    [view layoutSubtreeIfNeeded];
    NSBitmapImageRep *rep = [view bitmapImageRepForCachingDisplayInRect:view.bounds];
    [NSGraphicsContext saveGraphicsState];
    [NSGraphicsContext setCurrentContext:[NSGraphicsContext graphicsContextWithBitmapImageRep:rep]];
    [NSColor.windowBackgroundColor setFill];
    NSRectFill(view.bounds);
    [view displayRectIgnoringOpacity:view.bounds inContext:NSGraphicsContext.currentContext];
    [NSGraphicsContext restoreGraphicsState];
    NSData *png = [rep representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
    assert([png writeToFile:[directory stringByAppendingPathComponent:@"patch.png"] atomically:YES]);
}

static NSDictionary *seedGraph(void) {
    NSDictionary *trim = @{@"id":@"trim", @"builtin":@"gain", @"gain_db":@-9,
                           @"parameters":@{}, @"plugin":NSNull.null, @"composite":NSNull.null};
    NSDictionary *child = definition(@"monitor", @[trim], @[
        edge(@"a", @[@"$in", @"mic"], @[@"trim", @"in"]),
        edge(@"b", @[@"trim", @"out"], @[@"$out", @"send"])
    ]);
    NSDictionary *nested = @{@"id":@"dry", @"composite":child, @"parameters":@{},
                             @"builtin":NSNull.null, @"plugin":NSNull.null, @"gain_db":NSNull.null};
    return definition(@"parallel", @[nested], @[
        edge(@"a", @[@"$in", @"mic"], @[@"dry", @"mic"]),
        edge(@"b", @[@"dry", @"send"], @[@"$out", @"send"])
    ]);
}

static void dragWire(ARPatchCanvas *canvas, NSArray *from, NSArray *to) {
    NSPoint a = [canvas anchor:from[0] output:YES];
    NSPoint b = [canvas anchor:to[0] output:NO];
    [canvas mouseDown:mouse(canvas, NSEventTypeLeftMouseDown, a, 1)];
    [canvas mouseDragged:mouse(canvas, NSEventTypeLeftMouseDragged, b, 1)];
    [canvas mouseUp:mouse(canvas, NSEventTypeLeftMouseUp, b, 1)];
}

static void connectPorts(ARPatchCanvas *canvas, NSArray *from, NSArray *to) {
    NSUInteger count = [canvas.graph[@"edges"] count];
    dragWire(canvas, from, to);
    NSArray *edges = canvas.graph[@"edges"];
    assert(edges.count == count + 1);
    for (NSDictionary *wire in edges) {
        if ([wire[@"from"] isEqual:from] && [wire[@"to"] isEqual:to]) return;
    }
    NSCAssert(NO, @"Missing connection %@ → %@", from, to);
}

static void removeWire(ARPatchCanvas *canvas) {
    NSPoint a = [canvas anchor:@"dry" output:YES];
    NSPoint b = [canvas anchor:@"$out" output:NO];
    NSPoint p = NSMakePoint((a.x+b.x)/2, (a.y+b.y)/2);
    assert([[canvas edgeAt:p] isEqual:@"b"]);
    [canvas mouseDown:mouse(canvas, NSEventTypeLeftMouseDown, p, 1)];
    [canvas mouseUp:mouse(canvas, NSEventTypeLeftMouseUp, p, 1)];
    [canvas keyDown:[NSEvent keyEventWithType:NSEventTypeKeyDown location:p modifierFlags:0
                                    timestamp:0 windowNumber:canvas.window.windowNumber context:nil
                                   characters:@"\177" charactersIgnoringModifiers:@"\177"
                                    isARepeat:NO keyCode:51]];
    assert([canvas.graph[@"edges"] count] == 1);
    assert([canvas.graph[@"edges"][0][@"id"] isEqual:@"a"]);
}

static NSString *addNode(ARPatchEditor *editor, NSString *kind) {
    NSArray *before = [editor.canvas.graph[@"nodes"] valueForKey:@"id"];
    click(editor, kind);
    NSArray *nodes = editor.canvas.graph[@"nodes"];
    assert(nodes.count == before.count + 1);
    for (NSDictionary *node in nodes)
        if (![before containsObject:node[@"id"]]) return node[@"id"];
    NSCAssert(NO, @"No new node for %@", kind);
    return nil;
}

static void moveNode(ARPatchCanvas *canvas, NSString *key, CGFloat x, CGFloat y) {
    NSRect r = [canvas card:key];
    NSPoint a = NSMakePoint(NSMidX(r), NSMidY(r));
    NSPoint b = NSMakePoint(x + r.size.width/2, y + r.size.height/2);
    [canvas mouseDown:mouse(canvas, NSEventTypeLeftMouseDown, a, 1)];
    [canvas mouseDragged:mouse(canvas, NSEventTypeLeftMouseDragged, b, 1)];
    [canvas mouseUp:mouse(canvas, NSEventTypeLeftMouseUp, b, 1)];
    assert(NSEqualPoints([canvas card:key].origin, NSMakePoint(x,y)));
}

int main(int argc, char **argv) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyProhibited];
        NSString *directory = argc > 1 ? @(argv[1]) : nil;
        NSDictionary *source = seedGraph();
        NSDictionary *child = source[@"nodes"][0][@"composite"];
        ARPatchEditor *editor = [ARPatchEditor new];
        __block NSDictionary *result;
        [editor openGraph:source library:@{@"monitor-1.toml":child}
                   submit:^(NSDictionary *graph) { result = graph; }];
        [editor.window orderOut:nil];
        [editor.window setContentSize:NSMakeSize(1020, 560)];
        ARPatchCanvas *canvas = editor.canvas;
        NSRect dry = [canvas card:@"dry"];
        NSPoint p = NSMakePoint(NSMidX(dry), NSMidY(dry));
        [canvas mouseDown:mouse(canvas, NSEventTypeLeftMouseDown, p, 2)];
        [canvas mouseUp:mouse(canvas, NSEventTypeLeftMouseUp, p, 2)];
        assert([canvas.graph isEqual:child]);
        addNode(editor, @"gain");
        click(editor, @"back");
        assert([canvas.graph[@"nodes"][0][@"composite"][@"nodes"] count] == 2);
        click(editor, @"undo");
        assert([canvas.graph isEqual:child]);
        click(editor, @"back");
        assert([canvas.graph isEqual:source] && !editor.window.documentEdited);

        removeWire(canvas);
        click(editor, @"undo");
        assert([canvas.graph isEqual:source]);
        click(editor, @"redo");
        assert([canvas.graph[@"edges"] count] == 1);
        NSString *voice = addNode(editor, @"koe");
        NSString *wet = addNode(editor, @"gain");
        NSString *mix = addNode(editor, @"mix");
        moveNode(canvas, @"$out", 830, 150);
        moveNode(canvas, @"$in", 30, 150);
        moveNode(canvas, @"dry", 330, 52);
        moveNode(canvas, mix, 630, 150);
        moveNode(canvas, wet, 430, 248);
        moveNode(canvas, voice, 230, 248);
        connectPorts(canvas, @[voice, @"0"], @[wet, @"in"]);
        connectPorts(canvas, @[wet, @"out"], @[mix, @"in"]);
        connectPorts(canvas, @[@"dry", @"send"], @[mix, @"in"]);
        // The unconnected Koe input is already upstream of the mix.
        NSArray *before = [canvas.graph[@"edges"] copy];
        dragWire(canvas, @[mix, @"out"], @[voice, @"0"]);
        dragWire(canvas, @[wet, @"out"], @[mix, @"in"]);
        dragWire(canvas, @[@"dry", @"send"], @[wet, @"in"]);
        assert([canvas.graph[@"edges"] isEqual:before]);
        click(editor, @"undo");
        assert([canvas.graph[@"edges"] count] == before.count - 1);
        click(editor, @"redo");
        assert([canvas.graph[@"edges"] isEqual:before]);
        connectPorts(canvas, @[@"$in", @"mic"], @[voice, @"0"]);
        connectPorts(canvas, @[mix, @"out"], @[@"$out", @"send"]);
        assert([source isEqual:seedGraph()]);
        assert(editor.window.documentEdited);
        capture(editor.window.contentView, directory);

        click(editor, @"submit");
        assert([result isEqual:canvas.graph] && [result[@"edges"] count] == 6);
        assert(!button(editor.window.contentView, @"undo").enabled);
        [editor finish:@"Validation failure"];
        assert([result isEqual:canvas.graph] && editor.window.documentEdited);
        result = nil;
        click(editor, @"submit");
        assert(result);
        NSDictionary *layout = editor.savedPositions;
        [editor finish:nil];
        editor.initialPositions = layout;
        [editor openGraph:result library:@{} submit:^(NSDictionary *graph) { (void)graph; }];
        assert(NSEqualPoints([canvas card:@"dry"].origin, NSMakePoint(330,52)));
        click(editor, @"arrange");
        assert(!editor.window.documentEdited);
        assert([canvas.graph isEqual:result]);
        click(editor, @"cancel");
        if (directory) {
            NSData *data = [NSJSONSerialization dataWithJSONObject:result options:NSJSONWritingPrettyPrinted error:nil];
            assert([data writeToFile:[directory stringByAppendingPathComponent:@"patch.json"] atomically:YES]);
        }
        NSLog(@"AppKit patch editor fixture OK");
    }
}
