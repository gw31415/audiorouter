#import <AppKit/AppKit.h>
#import "patch_canvas.h"

@interface ARPatchEditor : NSObject <NSWindowDelegate>
@property (readonly) NSWindow *window;
@property (copy) NSDictionary *initialPositions;
- (NSDictionary *)savedPositions;
@property (readonly) ARPatchCanvas *canvas;
- (void)openGraph:(NSDictionary *)graph library:(NSDictionary<NSString *,NSDictionary *> *)library
           submit:(void (^)(NSDictionary *graph))submit;
- (void)finish:(NSString *)error;
@end

@implementation ARPatchEditor {
    NSDictionary *_original, *_library;
    NSMutableDictionary *_root, *_layouts;
    NSMutableArray<NSString *> *_path;
    NSUndoManager *_history;
    NSMutableDictionary<NSString *, NSButton *> *_buttons;
    NSTextField *_breadcrumb, *_status;
    void (^_submit)(NSDictionary *);
    BOOL _pending;
}

- (instancetype)init {
    if (!(self = [super init])) return nil;
    _window = [[NSWindow alloc] initWithContentRect:NSMakeRect(0,0,940,590)
        styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskClosable | NSWindowStyleMaskResizable |
                  NSWindowStyleMaskMiniaturizable backing:NSBackingStoreBuffered defer:NO];
    _window.delegate = self;
    _window.releasedWhenClosed = NO;

    _window.title = @"内部パッチベイ";
    [_window center];
    _buttons = [NSMutableDictionary dictionary];
    NSArray *ids = @[@"back",@"gain",@"koe",@"mix",@"nested",@"undo",@"redo",@"cancel",@"submit"];
    NSArray *titles = @[@"‹ 戻る",@"+ Gain",@"+ Koe",@"+ Mix",@"+ 複合ノード",@"取り消す",@"やり直す",@"キャンセル",@"下書きに反映"];
    CGFloat x = 12;
    for (NSUInteger i=0; i<ids.count; ++i) {
        NSButton *b = [NSButton buttonWithTitle:titles[i] target:self action:@selector(click:)];
        _buttons[ids[i]] = b;
        b.identifier = ids[i];
        if (i < 7) {
            CGFloat width = i==4 ? 136 : 98;
            b.frame = NSMakeRect(x,546,width,32);
            b.autoresizingMask = NSViewMinYMargin;
            x += width + ((i==0 || i==4) ? 16 : 2);
        } else {
            b.frame = NSMakeRect(i==7 ? 676 : 796,10,i==7 ? 118 : 132,32);
            b.autoresizingMask = NSViewMinXMargin;
        }
        [_window.contentView addSubview:b];
    }
    _breadcrumb = [NSTextField labelWithString:@""];
    _breadcrumb.frame = NSMakeRect(18,516,904,22);
    _breadcrumb.autoresizingMask = NSViewWidthSizable | NSViewMinYMargin;
    _breadcrumb.lineBreakMode = NSLineBreakByTruncatingHead;
    _status = [NSTextField labelWithString:@""];
    _status.frame = NSMakeRect(18,14,648,22);
    _status.autoresizingMask = NSViewWidthSizable;
    _status.lineBreakMode = NSLineBreakByTruncatingTail;
    NSButton *arrange = [NSButton buttonWithTitle:@"整列" target:self action:@selector(click:)];
    arrange.frame = NSMakeRect(850,546,78,32);
    arrange.autoresizingMask = NSViewMinYMargin | NSViewMinXMargin;
    arrange.identifier = @"arrange";
    _buttons[@"arrange"] = arrange;
    [_window.contentView addSubview:arrange];
    _window.contentMinSize = NSMakeSize(900,400);
    _buttons[@"submit"].bezelColor = NSColor.controlAccentColor;
    [_window.contentView addSubview:_breadcrumb];
    [_window.contentView addSubview:_status];
    NSScrollView *scroll = [[NSScrollView alloc] initWithFrame:NSMakeRect(0,52,940,454)];
    scroll.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    scroll.hasHorizontalScroller = scroll.hasVerticalScroller = scroll.autohidesScrollers = YES;
    _canvas = [[ARPatchCanvas alloc] initWithFrame:(NSRect){NSZeroPoint,scroll.contentSize}];
    scroll.allowsMagnification = YES;
    scroll.minMagnification = 0.35;
    scroll.maxMagnification = 2.0;
    _canvas.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    __weak ARPatchEditor *editor = self;
    _canvas.action = ^(NSDictionary *event) { [editor handle:event]; };
    scroll.documentView = _canvas;
    [_window.contentView addSubview:scroll];
    return self;
}

static NSMutableDictionary *ARPatchCopy(NSDictionary *graph) {
    NSData *data = [NSJSONSerialization dataWithJSONObject:graph options:0 error:nil];
    return [NSJSONSerialization JSONObjectWithData:data options:NSJSONReadingMutableContainers error:nil];
}

static NSMutableDictionary *ARPatchFind(NSArray *items, NSString *key) {
    for (NSMutableDictionary *item in items) if ([item[@"id"] isEqual:key]) return item;
    return nil;
}

// Layout is device-local view state. Never add it to the audio definition.
- (NSDictionary *)savedPositions {
    NSMutableDictionary *result = [NSMutableDictionary dictionary];
    for (NSString *path in _layouts) {
        NSMutableDictionary *points = [NSMutableDictionary dictionary];
        for (NSString *node in _layouts[path])
            points[node] = NSStringFromPoint([_layouts[path][node] pointValue]);
        result[path] = points;
    }
    return result;
}
- (NSMutableDictionary *)current {
    NSMutableDictionary *g = _root;
    for (NSString *key in _path) g = ARPatchFind(g[@"nodes"], key)[@"composite"];
    return g;
}

- (void)openGraph:(NSDictionary *)graph library:(NSDictionary<NSString *,NSDictionary *> *)library
           submit:(void (^)(NSDictionary *))submit {
    if (!_window.visible && !_window.miniaturized) {
        _original = ARPatchCopy(graph);
        _root = ARPatchCopy(graph);
        _library = library;
        _submit = [submit copy];
        _history = [NSUndoManager new];
        for (NSString *name in @[NSUndoManagerDidUndoChangeNotification, NSUndoManagerDidRedoChangeNotification])
            [NSNotificationCenter.defaultCenter addObserver:self selector:@selector(historyChanged:)
                                                      name:name object:_history];
        _history.levelsOfUndo = 64;
        _history.groupsByEvent = NO;
        _layouts = [NSMutableDictionary dictionary];
        for (NSString *path in _initialPositions) {
            NSMutableDictionary *points = [NSMutableDictionary dictionary];
            for (NSString *node in _initialPositions[path]) {
                NSPoint p = NSPointFromString(_initialPositions[path][node]);
                if (p.x>=0 && p.x<100000 && p.y>=0 && p.y<100000)
                    points[node] = [NSValue valueWithPoint:p];
            }
            _layouts[path] = points;
        }
        _initialPositions = nil;
        _path = [NSMutableArray array];
        [self refresh];
    }
    [_window makeKeyAndOrderFront:nil];
}

- (void)message:(NSString *)text {
    _status.stringValue = text ?: @"出力から入力へドラッグで接続。ノードをダブルクリックで編集。";
    _status.toolTip = _status.stringValue;
    _status.textColor = text ? NSColor.systemRedColor : NSColor.secondaryLabelColor;
}

- (void)refresh {
    NSDictionary *graph = self.current;
    NSString *key = [_path componentsJoinedByString:@"/"];
    if (!_layouts[key]) _layouts[key] = [NSMutableDictionary dictionary];
    _canvas.positions = _layouts[key];
    _canvas.graph = graph;
    [_canvas refresh];
    _breadcrumb.stringValue = [[@[_root[@"id"]] arrayByAddingObjectsFromArray:_path] componentsJoinedByString:@"   ›   "];
    _window.documentEdited = ![_root isEqual:_original];
    for (NSButton *b in _buttons.allValues) b.enabled = !_pending;
    _buttons[@"undo"].enabled = !_pending && _history.canUndo;
    _buttons[@"redo"].enabled = !_pending && _history.canRedo;
    _buttons[@"back"].enabled = !_pending && _path.count;
    _buttons[@"nested"].enabled = !_pending && _library.count && _path.count < 7;
    [self message:nil];
}

- (NSUndoManager *)windowWillReturnUndoManager:(NSWindow *)window { return _pending ? nil : _history; }

// Store the path alongside each snapshot so undo can re-enter a deleted child.
- (void)checkpoint {
    NSMutableDictionary *snapshot = ARPatchCopy(_root);
    NSArray *path = [_path copy];
    BOOL group = !_history.groupingLevel;
    if (group) [_history beginUndoGrouping];
    [_history registerUndoWithTarget:self handler:^(ARPatchEditor *editor) {
        [editor checkpoint];
        editor->_root = snapshot;
        editor->_path = [path mutableCopy];
    }];
    if (group) [_history endUndoGrouping];
}

- (void)historyChanged:(NSNotification *)note {
    [self refresh];
}

- (BOOL)windowShouldClose:(NSWindow *)sender {
    if (_pending) return NO;
    if (!_window.documentEdited) return YES;
    NSAlert *alert = [NSAlert new];
    alert.messageText = @"内部パッチベイの変更を破棄しますか？";
    [alert addButtonWithTitle:@"編集を続ける"];
    [alert addButtonWithTitle:@"破棄"];
    return alert.runModal == NSAlertSecondButtonReturn;
}

- (void)windowWillClose:(NSNotification *)note {
    _submit = nil;
    [NSNotificationCenter.defaultCenter removeObserver:self name:nil object:_history];
    [_history removeAllActions];
    _window.documentEdited = NO;
}

- (void)finish:(NSString *)error {
    if (!_pending) return;
    _pending = NO;
    if (!error) { [_window close]; return; }
    [self refresh];
    [self message:error];
}

- (void)click:(NSButton *)button {
    if (_pending) return;
    NSString *op = button.identifier;
    if ([op isEqual:@"cancel"]) [_window performClose:nil];
    else if ([op isEqual:@"arrange"]) {
        [_canvas.positions removeAllObjects];
        [self refresh];
        [_canvas scrollPoint:NSZeroPoint];
    }
    else if ([op isEqual:@"submit"]) {
        _pending = YES;
        [self refresh];
        _status.stringValue = @"接続を検証中…";
        _submit(ARPatchCopy(_root));
    } else if ([op isEqual:@"undo"]) [_history undo];
    else if ([op isEqual:@"redo"]) [_history redo];
    else if ([op isEqual:@"back"]) {
        if (_path.count) [_path removeLastObject];
        [self refresh];
    } else [self handle:@{@"op":@"add",@"kind":op}];
}

static NSUInteger ARPatchNodeCount(NSDictionary *graph) {
    NSUInteger count = [graph[@"nodes"] count];
    for (NSDictionary *node in graph[@"nodes"]) {
        if ([node[@"composite"] isKindOfClass:NSDictionary.class])
            count += ARPatchNodeCount(node[@"composite"]);
    }
    return count;
}

- (void)addKind:(NSString *)kind {
    NSMutableDictionary *node = [NSMutableDictionary dictionary];
    if ([kind isEqual:@"nested"]) {
        if (!_library.count || _path.count >= 7) {
            [self message:@"追加できる定義がないか、入れ子の上限に達しました。"];
            return;
        }
        NSAlert *alert = [NSAlert new];
        alert.messageText = @"複合ノードを追加";
        alert.informativeText = @"定義のコピーを埋め込みます。元のファイルには影響しません。";
        NSPopUpButton *picker = [[NSPopUpButton alloc] initWithFrame:NSMakeRect(0,0,320,28) pullsDown:NO];
        [picker addItemsWithTitles:[_library.allKeys sortedArrayUsingSelector:@selector(compare:)]];
        alert.accessoryView = picker;
        [alert addButtonWithTitle:@"追加"];
        [alert addButtonWithTitle:@"キャンセル"];
        if (alert.runModal != NSAlertFirstButtonReturn) return;
        node[@"composite"] = ARPatchCopy(_library[picker.titleOfSelectedItem]);
    } else if ([kind isEqual:@"koe"]) {
        node[@"plugin"] = @"dev.amas.koe.clap";
        node[@"parameters"] = [NSMutableDictionary dictionary];
    } else if ([kind isEqual:@"gain"] || [kind isEqual:@"mix"]) {
        node[@"builtin"] = kind;
        if ([kind isEqual:@"gain"]) node[@"gain_db"] = @0;
    } else return;
    if (ARPatchNodeCount(_root)+1+ARPatchNodeCount(node[@"composite"]) > 256) {
        [self message:@"入れ子を含めて 256 ノードまで追加できます。"];
        return;
    }
    NSMutableArray *nodes = self.current[@"nodes"];
    NSInteger n = 0;
    do { node[@"id"] = [kind stringByAppendingString:@(++n).stringValue]; }
    while (ARPatchFind(nodes,node[@"id"]));
    [self checkpoint];
    [nodes addObject:node];
    [self refresh];
}

- (void)editNode:(NSMutableDictionary *)node {
    if ([node[@"composite"] isKindOfClass:NSDictionary.class]) {
        [_path addObject:node[@"id"]];
        [self refresh];
        return;
    }
    BOOL gain = [node[@"builtin"] isEqual:@"gain"];
    if (!gain && ![node[@"plugin"] isKindOfClass:NSString.class]) {
        [self message:@"Mix は接続された入力を合算します。"];
        return;
    }
    NSMutableArray *rows = [NSMutableArray array];
    NSMutableSet *seen = [NSMutableSet set];
    for (NSInteger i=1; i<=(gain ? 1 : 2); ++i) {
        NSMutableDictionary *control = nil;
        for (NSMutableDictionary *c in self.current[@"controls"]) {
            for (NSDictionary *t in c[@"targets"])
                if ([t[@"node"] isEqual:node[@"id"]] && [t[@"param"] integerValue]==i) control = c;
        }
        if (control && [seen containsObject:control[@"id"]]) continue;
        if (control) [seen addObject:control[@"id"]];
        NSString *key = control ? @"default" : gain ? @"gain_db" : @(i).stringValue;
        NSString *label = control ? [NSString stringWithFormat:@"%@ の既定値（%lu 箇所）",control[@"id"],
                                                    (unsigned long)[control[@"targets"] count]] :
                          gain ? @"ゲイン" : i==1 ? @"ピッチ" : @"フォルマント";
        NSNumber *min = control ? control[@"min"] : gain ? @(-120) : @(-12);
        NSNumber *max = control ? control[@"max"] : gain ? @24 : @12;
        NSString *unit = control ? control[@"unit"] : gain ? @"dB" : @"semitone";
        NSDictionary *source = control ?: (gain ? node : node[@"parameters"]);
        NSTextField *field = [NSTextField textFieldWithString:[source[key] stringValue] ?: @"0"];
        field.accessibilityLabel = label;
        [rows addObject:@{@"label":[NSString stringWithFormat:@"%@  %@〜%@ %@",label,min,max,unit],
                          @"min":min,@"max":max,@"field":field,@"key":key,@"control":control ?: NSNull.null}];
    }
    NSAlert *alert = [NSAlert new];
    alert.messageText = [NSString stringWithFormat:@"%@ を編集",node[@"id"]];
    NSView *form = [[NSView alloc] initWithFrame:NSMakeRect(0,0,420,38*rows.count)];
    CGFloat y = NSHeight(form.bounds);
    for (NSDictionary *row in rows) {
        y -= 38;
        NSTextField *label = [NSTextField labelWithString:row[@"label"]];
        label.frame = NSMakeRect(0,y+4,306,22);
        label.toolTip = row[@"label"];
        label.lineBreakMode = NSLineBreakByTruncatingMiddle;
        NSTextField *field = row[@"field"];
        field.frame = NSMakeRect(312,y+4,106,24);
        [form addSubview:label];
        [form addSubview:field];
    }
    alert.accessoryView = form;
    [alert addButtonWithTitle:@"変更"];
    [alert addButtonWithTitle:@"キャンセル"];
    alert.window.initialFirstResponder = rows.firstObject[@"field"];
    while (alert.runModal == NSAlertFirstButtonReturn) {
        NSMutableArray *values = [NSMutableArray array];
        for (NSDictionary *row in rows) {
            NSScanner *scanner = [NSScanner scannerWithString:[row[@"field"] stringValue]];
            double v;
            if (![scanner scanDouble:&v] || !scanner.isAtEnd || !isfinite(v) ||
                v < [row[@"min"] doubleValue] || v > [row[@"max"] doubleValue]) break;
            [values addObject:@(v)];
        }
        if (values.count != rows.count) {
            alert.informativeText = @"表示された範囲内の数値を入力してください。";
            continue;
        }
        [self checkpoint];
        NSUInteger i = 0;
        for (NSDictionary *row in rows) {
            NSMutableDictionary *target = row[@"control"];
            if ((id)target == NSNull.null) {
                if (!gain && !node[@"parameters"]) node[@"parameters"] = [NSMutableDictionary dictionary];
                target = gain ? node : node[@"parameters"];
            }
            target[row[@"key"]] = values[i++];
        }
        [self refresh];
        return;
    }
}

- (void)handle:(NSDictionary *)event {
    if (_pending) return;
    NSString *op = event[@"op"], *key = event[@"id"];
    NSMutableDictionary *g = self.current;
    NSMutableArray *edges = g[@"edges"];
    NSMutableDictionary *node = ARPatchFind(g[@"nodes"],key);
    if ([op isEqual:@"add"]) { [self addKind:event[@"kind"]]; return; }
    if ([op isEqual:@"edit"] && node) { [self editNode:node]; return; }
    if ([op isEqual:@"connect"]) {
        NSArray *from = event[@"from"], *to = event[@"to"];
        BOOL mix = [ARPatchFind(g[@"nodes"],to.firstObject)[@"builtin"] isEqual:@"mix"];
        for (NSDictionary *edge in edges) {
            if (![edge[@"to"] isEqual:to]) continue;
            if ([edge[@"from"] isEqual:from]) return;
            if (!mix) { [self message:@"接続済みの入力です。先に切断するか、Mix を追加してください。"]; return; }
        }
        NSMutableSet *downstream = [NSMutableSet setWithObject:to.firstObject];
        NSUInteger count;
        do {
            count = downstream.count;
            for (NSDictionary *edge in edges)
                if ([downstream containsObject:edge[@"from"][0]]) [downstream addObject:edge[@"to"][0]];
        } while (count != downstream.count);
        if ([downstream containsObject:from.firstObject]) {
            [self message:@"循環する接続は作成できません。"];
            return;
        }
        NSString *edgeID;
        NSInteger n = 0;
        do { edgeID = [@"edge" stringByAppendingString:@(++n).stringValue]; } while (ARPatchFind(edges,edgeID));
        [self checkpoint];
        [edges addObject:@{@"id":edgeID,@"from":from,@"to":to}];
    } else if ([op isEqual:@"disconnect"]) {
        NSDictionary *edge = ARPatchFind(edges,key);
        if (!edge) return;
        [self checkpoint];
        [edges removeObject:edge];
    } else if ([op isEqual:@"delete"] && node) {
        [self checkpoint];
        [g[@"nodes"] removeObject:node];
        for (NSDictionary *edge in [edges copy])
            if ([edge[@"from"][0] isEqual:key] || [edge[@"to"][0] isEqual:key]) [edges removeObject:edge];
        for (NSDictionary *control in [g[@"controls"] copy]) {
            NSMutableArray *targets = control[@"targets"];
            for (NSDictionary *target in [targets copy])
                if ([target[@"node"] isEqual:key]) [targets removeObject:target];
            if (!targets.count) [g[@"controls"] removeObject:control];
        }
    } else return;
    [self refresh];
}
@end
