// The reusable AppKit work windows do not own a second IPC client.
// Selection changes are submitted with the identity of the displayed snapshot.
#import <AppKit/AppKit.h>
#import "native_management.h"
extern void ARPresentFailure(NSWindow *parent, NSString *message);
extern void AREmit(NSDictionary *event);

@interface ARToolsView : NSView
@end
@implementation ARToolsView
- (BOOL)isFlipped { return YES; }
@end

// Inner lists handle their own gestures. The outer form should move only
// when its document actually extends past the visible area.
@interface ARFormScrollView : NSScrollView
@end
@implementation ARFormScrollView
- (BOOL)hasOverflow {
    NSSize document=self.documentView.frame.size, clip=self.contentSize;
    return document.width>clip.width || document.height>clip.height;
}
- (void)scrollWheel:(NSEvent *)event {
    if (self.hasOverflow) [super scrollWheel:event];
}
@end

// Keep oversized panels scrollable even when a provider declares a
// minimum width greater than the manager's available content width.
@interface ARPanelDocument : ARToolsView
@property CGFloat minimumWidth;
@end
@implementation ARPanelDocument
- (void)setFrameSize:(NSSize)size {
    if (_minimumWidth>0) size.width=MAX(_minimumWidth,NSWidth(self.superview.bounds));
    [super setFrameSize:size];
}
@end

// Resize directly on AppKit's layout pass, including live divider drags.
// The signed provider owns its own view hierarchy and receives only frames.
typedef void (*ARPanelFrame)(void *,double,double,double,double);
@interface ARPanelContainer : ARToolsView
@property void *handle;
@property ARPanelFrame resizePanel;
@end
@implementation ARPanelContainer
- (void)setFrameSize:(NSSize)size {
    BOOL changed=!NSEqualSizes(size,self.frame.size);
    [super setFrameSize:size];
    if (changed && _resizePanel) _resizePanel(_handle,0,0,size.width,size.height);
}
@end
void ARManagerBind(void *parent,void *handle,ARPanelFrame frame) {
    ARPanelContainer *view=(__bridge ARPanelContainer *)parent;
    if (view.handle==handle && view.resizePanel==frame) return;
    view.handle=handle;
    view.resizePanel=frame;
    if (frame) frame(handle,0,0,NSWidth(view.bounds),NSHeight(view.bounds));
}

@interface ARToolWindow : NSWindow
@end
@implementation ARToolWindow
- (void)cancelOperation:(id)sender { [self performClose:sender]; }
@end

// Using the stock nested slider tracking loop would prevent GPUI's executor
// from painting the graph until mouse-up. Dispatch pointer samples individually.
@interface ARScale : NSSlider
@property BOOL trackingValue;
@end
@implementation ARScale
- (void)mouseDown:(NSEvent *)event {
    if (!self.enabled) return;
    _trackingValue = YES;
    [self mouseDragged:event];
}
- (void)mouseDragged:(NSEvent *)event {
    if (!_trackingValue) return;
    CGFloat x = [self convertPoint:event.locationInWindow fromView:nil].x;
    CGFloat knob = self.knobThickness;
    CGFloat t = MAX(0,MIN(1,(x-knob/2)/MAX(1,self.bounds.size.width-knob)));
    NSInteger value = lround(self.minValue+t*(self.maxValue-self.minValue));
    if (value != self.integerValue) {
        self.integerValue = value;
        [self sendAction:self.action to:self.target];
    }
}
- (void)mouseUp:(NSEvent *)event {
    if (!_trackingValue) return;
    _trackingValue = NO;
    [self sendAction:self.action to:self.target];
}
@end

static NSTextField *text(NSView *p,NSString *s,CGFloat x,CGFloat y,CGFloat w) {
    NSTextField *field = [NSTextField labelWithString:s];
    field.frame = NSMakeRect(x,y,w,20);
    field.lineBreakMode = NSLineBreakByTruncatingTail;
    field.maximumNumberOfLines = 1;
    [p addSubview:field];
    return field;
}
static NSTextField *note(NSView *p,NSString *s,CGFloat x,CGFloat y,CGFloat w) {
    NSTextField *field=text(p,s,x,y,w);
    field.font=[NSFont systemFontOfSize:12];
    field.textColor=NSColor.secondaryLabelColor;
    return field;
}
static void heading(NSView *p,NSString *s,CGFloat y) {
    text(p,s,24,y,p.bounds.size.width-48).font=[NSFont boldSystemFontOfSize:13];
}
static void separator(NSView *p,CGFloat y) {
    NSBox *rule=[[NSBox alloc]initWithFrame:NSMakeRect(24,y,p.bounds.size.width-48,1)];
    rule.boxType=NSBoxSeparator;
    [p addSubview:rule];
}
static NSString *str(id v) { return [v isKindOfClass:NSString.class]?v:@""; }

@interface ARTools : NSObject <NSWindowDelegate,NSTableViewDataSource,NSTableViewDelegate,NSTextFieldDelegate>
@property NSWindow *window;
@property NSDictionary *state;
@property NSString *key;
@property NSTextField *zoomLabel,*status;
@property NSPopUpButton *rate,*buffer;
@property NSButton *lock,*reset,*align,*center;
@property ARScale *scale;
@property NSSegmentedControl *tabs;
@property NSView *general, *shared;
@property NSPopUpButton *sharedRate;
@property NSButton *review, *publish;
@property NSTextView *diff;
@property NSScrollView *list,*reader;
@property NSTableView *table;
@property NSTextView *details;
@property NSArray *rows;
@property BOOL closing;

@end

@implementation ARTools
- (void)showFailure:(NSString *)reason {
    ARPresentFailure(_window,reason);
}
- (void)emit:(NSString *)op value:(id)value {
    if (!_state) return;
    AREmit(@{@"forms":@YES, @"window":_key, @"serial":_state[@"serial"],
        @"op":op, @"value":value?:[NSNull null], @"rev":_state[@"rev"],
        @"layout":_state[@"layout"]?:@0, @"inventory":_state[@"inventory"], @"done":(_scale.trackingValue ? @NO : @YES)});
}
- (void)windowDidResignKey:(NSNotification *)notification {
    if ([_key isEqual:@"device_settings"] && !_closing) [self emit:@"blur" value:nil];
}
- (void)windowWillClose:(NSNotification *)notification {
    _closing=YES;
    [self emit:@"close" value:nil];
}
- (NSButton *)button:(NSString *)op label:(NSString *)title parent:(NSView *)p frame:(NSRect)r {
    NSButton *b=[NSButton buttonWithTitle:title target:self action:@selector(fire:)];
    b.identifier=op;
    b.frame=r;
    [p addSubview:b];
    return b;
}
- (NSPopUpButton *)menu:(NSString *)op label:(NSString *)title parent:(NSView *)p y:(CGFloat)y {
    text(p,title,36,y+4,206);
    NSPopUpButton *button=[[NSPopUpButton alloc]initWithFrame:NSMakeRect(242,y,p.bounds.size.width-266,26) pullsDown:NO];
    button.identifier=op;
    button.accessibilityLabel=title;
    button.target=self;
    button.action=@selector(fire:);
    button.autoenablesItems=NO;
    [p addSubview:button];
    return button;
}
- (void)populate:(NSPopUpButton *)p items:(NSArray *)items selected:(NSInteger)selected {
    [p removeAllItems];
    BOOL any=NO;
    for (NSDictionary *item in items) {
        NSMenuItem *entry=[[NSMenuItem alloc] initWithTitle:item[@"label"] action:nil keyEquivalent:@""];
        entry.representedObject=item;
        entry.enabled=![item[@"disabled"] boolValue];
        any|=entry.enabled;
        [p.menu addItem:entry];
    }
    if (!items.count) [p addItemWithTitle:@"使用できる機器がありません"];
    [p selectItemAtIndex:MAX(0,MIN(selected,p.numberOfItems-1))];
    p.enabled=any;
    p.toolTip=p.titleOfSelectedItem;
}
- (void)engineMenu:(NSPopUpButton *)button values:(NSArray *)values current:(id)n {
    BOOL frames=button==_buffer;
    if (![n isKindOfClass:NSNumber.class]) n=frames?@15:@0;
    if (![values containsObject:n]) values=[values arrayByAddingObject:n];
    NSMutableArray *items=[NSMutableArray array];
    for (NSNumber *v in values) {
        NSString *title=(v.integerValue==0 || (frames && v.integerValue==15))?@"自動":
            [NSString stringWithFormat:@"%@ %@",v,frames?@"フレーム":@"Hz"];
        [items addObject:@{@"label":title,@"id":v}];
    }
    [items addObject:@{@"label":@"その他…",@"id":@"custom"}];
    [self populate:button items:items selected:[values indexOfObject:n]];
}
- (void)buildSettings:(NSView *)content {
    [self makeTabs:@[@"一般",@"仮想ミックス"] parent:content];
    NSRect page=NSMakeRect(0,54,content.bounds.size.width,353);
    _general=[[ARToolsView alloc]initWithFrame:page];
    _shared=[[ARToolsView alloc]initWithFrame:page];
    [content addSubview:_general];
    [content addSubview:_shared];
    NSString *title=@"全ミックスのサンプルレート";
    text(_shared,title,24,17,251).font=[NSFont boldSystemFontOfSize:13];
    _sharedRate=[[NSPopUpButton alloc]initWithFrame:NSMakeRect(279,12,149,28) pullsDown:NO];
    _sharedRate.accessibilityLabel=title;
    _sharedRate.identifier=@"rate";
    _sharedRate.target=self;
    _sharedRate.action=@selector(fire:);
    [_sharedRate addItemsWithTitles:@[@"44100 Hz",@"48000 Hz"]];
    [_shared addSubview:_sharedRate];
    separator(_shared,57);
    heading(_shared,@"virtual.toml の変更",79);
    _review=[self button:@"review" label:@"差分を確認" parent:_shared frame:NSMakeRect(306,71,123,32)];
    NSScrollView *scroll=[[NSScrollView alloc]initWithFrame:NSMakeRect(24,114,402,181)];
    scroll.borderType=NSBezelBorder;
    scroll.hasVerticalScroller=YES;
    scroll.autohidesScrollers=YES;
    _diff=[[NSTextView alloc]initWithFrame:NSMakeRect(0,0,scroll.contentSize.width,scroll.contentSize.height)];
    _diff.editable=NO;
    _diff.selectable=YES;
    _diff.textContainerInset=NSMakeSize(8,8);
    _diff.textContainer.widthTracksTextView=YES;
    _diff.autoresizingMask=NSViewWidthSizable;
    _diff.verticallyResizable=YES;
    _diff.font=[NSFont systemFontOfSize:13];
    scroll.documentView=_diff;
    [_shared addSubview:scroll];
    _publish=[self button:@"publish" label:@"変更を適用…" parent:_shared frame:NSMakeRect(289,309,140,32)];
    NSView *p=_general;
    heading(p,@"オーディオ",17);
    NSView *links=[[ARToolsView alloc]initWithFrame:NSMakeRect(0,296,450,57)];
    [p addSubview:links];
    [self button:@"roles" label:@"機器の役割…" parent:links frame:NSMakeRect(19,13,114,30)];
    [self button:@"folder" label:@"設定フォルダを開く" parent:links frame:NSMakeRect(283,13,148,30)];
    separator(links,0);
    _rate=[self menu:@"sample_rate" label:@"ルーティングのサンプルレート" parent:p y:50];
    _buffer=[self menu:@"buffer_size" label:@"バッファサイズ" parent:p y:85];
    separator(p,127);
    heading(p,@"配線図",146);
    _lock=[NSButton checkboxWithTitle:@"機器の位置を固定" target:self action:@selector(fire:)];
    _lock.identifier=@"lock";
    _lock.frame=NSMakeRect(34,177,192,22);
    [p addSubview:_lock];
    _align=[self button:@"align" label:@"機器を整列" parent:p frame:NSMakeRect(29,213,192,30)];
    _center=[self button:@"center" label:@"表示を中央に戻す" parent:p frame:NSMakeRect(234,213,193,30)];
    text(p,@"拡大率",36,263,68);
    _scale=[[ARScale alloc]initWithFrame:NSMakeRect(100,258,159,26)];
    _scale.minValue=70;
    _scale.maxValue=160;
    _scale.accessibilityLabel=@"配線図の拡大率";
    _scale.identifier=@"zoom";
    _scale.target=self;
    _scale.action=@selector(fire:);
    [p addSubview:_scale];
    _zoomLabel=text(p,@"",263,263,49);
    _zoomLabel.alignment=NSTextAlignmentRight;
    _reset=[self button:@"zoom" label:@"等倍に戻す" parent:p frame:NSMakeRect(317,256,110,30)];
}
- (void)makeTabs:(NSArray *)titles parent:(NSView *)p {
    _tabs=[NSSegmentedControl segmentedControlWithLabels:titles trackingMode:NSSegmentSwitchTrackingSelectOne target:self action:@selector(selectPage:)];
    _tabs.selectedSegment=0;
    [_tabs sizeToFit];
    _tabs.frameOrigin=NSMakePoint(floor((p.bounds.size.width-_tabs.frame.size.width)/2),17);
    _tabs.autoresizingMask=NSViewMinXMargin|NSViewMaxXMargin;
    [p addSubview:_tabs];
}
- (void)makeList:(NSView *)p frame:(NSRect)frame diagnostics:(BOOL)dx {
    _list=[[NSScrollView alloc]initWithFrame:frame];
    _list.borderType=NSBezelBorder;
    _list.hasVerticalScroller=YES;
    _list.autohidesScrollers=YES;
    _list.autoresizingMask=NSViewWidthSizable|NSViewHeightSizable;
    _table=[[NSTableView alloc]initWithFrame:NSMakeRect(0,0,frame.size.width,frame.size.height)];
    _table.allowsColumnReordering=NO;
    _table.allowsColumnResizing=dx;
    _table.usesAlternatingRowBackgroundColors=YES;
    _table.target=self;
    _table.doubleAction=@selector(openRow:);
    _table.dataSource=self;
    _table.delegate=self;
    _table.columnAutoresizingStyle=NSTableViewFirstColumnOnlyAutoresizingStyle;
    for (NSString *key in @[@"label",@"detail"]) {
        NSTableColumn *col=[[NSTableColumn alloc]initWithIdentifier:key];
        BOOL detail=[key isEqual:@"detail"];
        col.title=detail?(dx?@"状態":@"出力設定"):(dx?@"接続":@"仮想デバイス");
        col.width=detail?(dx?221:120):frame.size.width-(dx?232:131);
        col.minWidth=detail?96:140;
        [_table addTableColumn:col];
    }
    _list.documentView=_table;
    [p addSubview:_list];

}
- (NSInteger)numberOfRowsInTableView:(NSTableView *)tableView { return _rows.count; }
- (NSView *)tableView:(NSTableView *)table viewForTableColumn:(NSTableColumn *)col row:(NSInteger)n {
    if (n<0 || n>=_rows.count) return nil;
    NSDictionary *row=_rows[n];
    BOOL detail=[col.identifier isEqual:@"detail"];
    NSString *s=row[col.identifier] ?: (detail?[NSString stringWithFormat:@"%@ ch%@",row[@"channels"],[row[@"limiter"] boolValue]?@" · LIM":@""]:row[@"name"]);
    NSTableCellView *cell=[table makeViewWithIdentifier:col.identifier owner:self];
    if (!cell) {
        cell=[[NSTableCellView alloc] initWithFrame:NSMakeRect(0,0,col.width,table.rowHeight)];
        cell.identifier=col.identifier;
        NSTextField *field=[NSTextField labelWithString:@""];
        field.translatesAutoresizingMaskIntoConstraints=NO;
        field.lineBreakMode=NSLineBreakByTruncatingMiddle;
        field.maximumNumberOfLines=1;
        field.usesSingleLineMode=YES;
        [cell addSubview:field];
        cell.textField=field;
        [NSLayoutConstraint activateConstraints:@[
            [field.leadingAnchor constraintEqualToAnchor:cell.leadingAnchor constant:2],
            [field.trailingAnchor constraintEqualToAnchor:cell.trailingAnchor constant:-2],
            [field.centerYAnchor constraintEqualToAnchor:cell.centerYAnchor]
        ]];
    }
    cell.textField.stringValue=str(s);
    cell.textField.accessibilityLabel=col.title;
    cell.toolTip=str(s);
    return cell;
}
- (void)openRow:(id)sender {
    NSInteger n=_table.selectedRow;
    if (n>=0 && n<_rows.count) [self emit:@"route" value:@(n)];
}
- (void)buildDiagnostics:(NSView *)p {
    [self makeTabs:@[@"接続",@"下書き",@"ログ"] parent:p];
    NSRect area=NSMakeRect(20,61,p.bounds.size.width-40,p.bounds.size.height-106);
    [self makeList:p frame:area diagnostics:YES];
    _reader=[[NSScrollView alloc]initWithFrame:area];
    _reader.hasVerticalScroller=YES;
    _reader.borderType=NSBezelBorder;
    _reader.autoresizingMask=NSViewWidthSizable|NSViewHeightSizable;
    _details=[[NSTextView alloc]initWithFrame:NSMakeRect(0,0,area.size.width,area.size.height)];
    _details.editable=NO;
    _details.selectable=YES;
    _details.verticallyResizable=YES;
    _details.horizontallyResizable=NO;
    _details.autoresizingMask=NSViewWidthSizable;
    _details.textContainer.widthTracksTextView=YES;
    _details.textContainerInset=NSMakeSize(10,10);
    _details.font=[NSFont systemFontOfSize:13];
    _reader.documentView=_details;
    [p addSubview:_reader];
    _status=note(p,@"",21,NSMaxY(area)+10,area.size.width);
    _status.autoresizingMask=NSViewWidthSizable|NSViewMinYMargin;
}
- (void)validateSharedSettings {
    BOOL ready=[_state[@"connected"] boolValue] && ![_state[@"blocked"] boolValue];
    BOOL writable=ready && !str(_state[@"virtualError"]).length;
    _review.enabled=ready;
    NSDictionary *review=[_state[@"review"] isKindOfClass:NSDictionary.class]?_state[@"review"]:nil;
    BOOL fresh=[review[@"rev"] isEqual:_state[@"rev"]];
    _publish.enabled=ready && fresh && [review[@"enabled"] boolValue] && ![_state[@"draft"] boolValue];
    NSString *diff=fresh?str(review[@"text"]):review?@"設定が変更されました。もう一度差分を確認してください。":@"差分は未確認です。";
    if (![_diff.string isEqual:diff]) _diff.string=diff;
    NSNumber *rate=[_state[@"rate"] isKindOfClass:NSNumber.class]?_state[@"rate"]:nil;
    [_sharedRate selectItemAtIndex:rate.integerValue==48000?1:rate.integerValue==44100?0:-1];
    _sharedRate.enabled=writable && _sharedRate.indexOfSelectedItem>=0 && ![_state[@"draft"] boolValue];
    _sharedRate.toolTip=!writable?@"サンプルレートを取得できません。":nil;
}
- (void)selectPage:(id)sender {
    if (_general) {
        _general.hidden=_tabs.selectedSegment!=0;
        _shared.hidden=!_general.hidden;
        [self validateSharedSettings];
        if (sender) [_window makeFirstResponder:_general.hidden?_sharedRate:_rate];
    }
    if (_reader) {
        _list.hidden=_tabs.selectedSegment!=0;
        _reader.hidden=!_list.hidden;
        NSRect readingArea=_list.frame;
        readingArea.size.height+=24;
        _reader.frame=readingArea;
        _status.hidden=_list.hidden;
        NSString *body=_tabs.selectedSegment==1?_state[@"draft"]:_state[@"logs"];
        if (!body.length) body=@"ログはありません。";
        if (![_details.string isEqual:body]) _details.string=body;
    }
}
- (void)fire:(NSControl *)sender {
    NSString *op=sender.identifier;
    if ([op isEqual:@"rate"]) {
        if (_sharedRate.enabled && _sharedRate.indexOfSelectedItem>=0)
            [self emit:op value:_sharedRate.indexOfSelectedItem==0?@44100:@48000];
        [self validateSharedSettings];
        return;
    }
    if ([op isEqual:@"publish"]) {
        if (_publish.enabled) [self emit:op value:_state[@"review"][@"hash"]];
        return;
    }
    if ([op isEqual:@"zoom"]) {
        NSInteger zoom=sender==_reset?100:_scale.integerValue;
        _zoomLabel.stringValue=[NSString stringWithFormat:@"%ld%%",(long)zoom];
        _reset.enabled=zoom!=100;
        [self emit:op value:@(zoom)]; return;
    }
    if ([sender isKindOfClass:NSPopUpButton.class]) {
        NSPopUpButton *popup=(id)sender;
        NSDictionary *item=popup.selectedItem.representedObject;
        if (popup==_rate || popup==_buffer) [self emit:op value:item[@"id"]];
        else [self emit:op value:item];
        // The confirmed value remains visible until the server accepts the edit.
        [self updateControls:YES]; return;
    }
    [self emit:op value:([(NSButton *)sender state]==NSControlStateValueOn ? @YES : @NO)];
}
- (void)updateControls:(BOOL)force {
    NSDictionary *s=_state;
    if (_rate) {
        NSDictionary *e=[s[@"engine"] isKindOfClass:NSDictionary.class]?s[@"engine"]:@{};
        if (force) {
            [self engineMenu:_rate values:@[@44100,@48000,@88200,@96000,@176400,@192000] current:e[@"sample_rate"]];
            [self engineMenu:_buffer values:@[@15,@32,@64,@128,@256,@512,@1024,@2048] current:e[@"buffer_size"]];
        }
        _lock.state=[s[@"locked"] boolValue];
        _align.enabled=[s[@"align"] boolValue];
        _center.enabled=[s[@"center"] boolValue];
        if (!_scale.trackingValue) {
            _scale.integerValue=[s[@"zoom"] integerValue];
            _zoomLabel.stringValue=[NSString stringWithFormat:@"%@%%",s[@"zoom"]];
            _reset.enabled=_scale.integerValue!=100;
        }
    }
    if (_table) {
        NSArray *data=s[@"routes"];
        if (![_rows isEqual:data]) {
            id old=_table.selectedRow>=0 && _table.selectedRow<_rows.count ? _rows[_table.selectedRow][@"id"]:nil;
            _rows=data;
            [_table deselectAll:nil];
            [_table reloadData];
            if (old) for (NSUInteger n=0;n<_rows.count;n++) if ([_rows[n][@"id"] isEqual:old])
                [_table selectRowIndexes:[NSIndexSet indexSetWithIndex:n] byExtendingSelection:NO];
        }
        if (_reader) _status.stringValue=str(s[@"status"]).length?s[@"status"]:(_rows.count?@"":@"接続はありません。");
        _status.toolTip=_status.stringValue;
    }
    [self selectPage:nil];
}
- (void)show:(NSDictionary *)next main:(NSWindow *)main {
    BOOL request=![_state[@"serial"] isEqual:next[@"serial"]];
    if (_closing && !request) return;
    if (!_window) {
        BOOL dx=[_key isEqual:@"diagnostics"];
        NSRect frame=NSMakeRect(0,0,dx?640:450,dx?272:407);
        NSWindowStyleMask mask=NSWindowStyleMaskTitled|NSWindowStyleMaskClosable|NSWindowStyleMaskMiniaturizable;
        if (dx) mask|=NSWindowStyleMaskResizable;
        _window=[[ARToolWindow alloc]initWithContentRect:frame styleMask:mask backing:NSBackingStoreBuffered defer:NO];
        _window.identifier=[@"ar." stringByAppendingString:_key];
        _window.title=dx?@"診断とログ":@"設定";
        _window.releasedWhenClosed=NO;
        _window.delegate=self;
        if (dx) _window.contentMinSize=NSMakeSize(452,240);
        NSView *content=[[ARToolsView alloc]initWithFrame:frame];
        _window.contentView=content;
        if (dx) [self buildDiagnostics:content];
        else [self buildSettings:content];
        NSRect bounds=main.screen.visibleFrame;
        CGFloat x=NSMidX(main.frame)-frame.size.width/2;
        CGFloat y=NSMidY(main.frame)+frame.size.height/2;
        [_window setFrameTopLeftPoint:NSMakePoint(MAX(NSMinX(bounds),MIN(x,NSMaxX(bounds)-frame.size.width)),MIN(NSMaxY(bounds),y))];
    }
    NSDictionary *previous=_state;
    BOOL force=request;
    for (NSString *field in @[@"engine",@"virtual",@"virtualError",@"choices",@"connected"]) {
        if (next[field] && ![next[field] isEqual:_state[field]]) {force=YES; break;}
    }
    _state=next;
    if (request) {
        _closing=NO;
        NSString *page=next[@"page"];
        if (_general && ![page isEqual:@"settings"]) _tabs.selectedSegment=0;
        if (_reader) _tabs.selectedSegment=[page isEqual:@"changes"]?1:[page isEqual:@"log"]?2:0;
    }
    [self updateControls:force];
    if (request) {
        if (_window.miniaturized) [_window deminiaturize:nil];
        [_window makeKeyAndOrderFront:nil];
    }
    NSString *reason=str(next[@"virtualError"]);
    if (_general && [_state[@"connected"] boolValue] && reason.length && (request || ![reason isEqual:previous[@"virtualError"]])) {
        [self showFailure:reason];
    }
}
@end

// Table selections are identities, never indexes retained across a refresh.
static NSArray *fieldList(id fields) {
    return [fields isKindOfClass:NSArray.class] ? fields : @[];
}
static NSDictionary *findRow(NSArray *rows,NSString *field,id key) {
    for (NSDictionary *row in rows) if ([row[field] isEqual:key]) return row;
    return nil;
}
static NSString *formatInfo(NSDictionary *r) {
    if (![r[@"inputs"] isKindOfClass:NSNumber.class] || ![r[@"outputs"] isKindOfClass:NSNumber.class]) return @"";
    NSInteger hz=[r[@"rate"] isKindOfClass:NSNumber.class]?[r[@"rate"] integerValue]:0;
    return [NSString stringWithFormat:@"入力 %@ ch　出力 %@ ch%@",r[@"inputs"],r[@"outputs"],
        hz>0?[NSString stringWithFormat:@"　%g kHz",hz/1000.0]:@""];
}
static BOOL matchesSearch(NSDictionary *r,NSString *query) {
    if (!query.length) return YES;
    for (NSString *key in @[@"name",@"title",@"source",@"uid",@"status"])
        if ([str(r[key]) localizedStandardContainsString:query]) return YES;
    return NO;
}

@interface ARDeviceWindow : ARToolWindow
@property (weak) NSSearchField *search;
@end
@implementation ARDeviceWindow
- (BOOL)performKeyEquivalent:(NSEvent *)e {
    if (_search && !_search.hidden && (e.modifierFlags & NSEventModifierFlagCommand) && [e.charactersIgnoringModifiers isEqual:@"f"]) {
        [_search selectText:nil];
        return YES;
    }
    return [super performKeyEquivalent:e];
}
@end

@interface ARDeviceForm : ARTools <NSSearchFieldDelegate,NSSplitViewDelegate>
@property BOOL manager, settings, loading, waiting, saving, prepared;
@property NSMutableSet *inspected, *editedText;
@property NSArray *kinds,*items,*kindKey,*fields;
@property NSString *uid,*requestID;
@property NSDictionary *base,*intent,*pendingRename;
@property NSSearchField *search;
@property BOOL existing;
@property NSMutableDictionary *drafts;
@property NSTableView *types,*itemsTable;
@property NSScrollView *scroll;
@property NSView *body,*panelContainer;
@property NSSplitView *split;
@property NSTextField *titleField,*summary,*hint,*nameField;
@property NSButton *primary,*pin,*resetNode;
@property NSButton *addDevice,*remove,*renameButton;
@property NSTitlebarAccessoryViewController *renameAccessory;
@property NSMutableDictionary<NSString *,NSControl *> *inputs;
@end
// Keep manager inventory intact. A registered instance of a repeatable
// kind belongs in the searchable list, leaving its kind for creation.
static NSDictionary *addDeviceState(NSDictionary *state) {
    NSMutableDictionary *result=state.mutableCopy;
    NSArray *connected=@[@"",@"connected"];
    NSMutableArray *rows=[NSMutableArray array],*kinds=[NSMutableArray array];
    NSMutableSet *available=[NSMutableSet set];
    for (__strong NSDictionary *row in state[@"rows"]) {
        if ([row[@"shown"] boolValue]) continue;
        NSDictionary *kind=findRow(state[@"kinds"],@"key",row[@"key"]);
        if (!kind || (kind[@"uid"] && ![kind[@"uid"] isEqual:row[@"uid"]])) continue;
        if (kind[@"create"] && !kind[@"uid"]) {
            NSMutableDictionary *item=row.mutableCopy;
            item[@"key"]=connected;
            row=item;
        }
        [rows addObject:row];
        [available addObject:row[@"key"]];
    }
    for (__strong NSDictionary *kind in state[@"kinds"]) {
        BOOL present=[available containsObject:kind[@"key"]];
        if (!present && !kind[@"offline"] && !(kind[@"create"] && !kind[@"uid"])) continue;
        if ([kind[@"key"] isEqual:connected] || kind[@"uid"]) {
            NSMutableDictionary *item=kind.mutableCopy;
            if ([kind[@"key"] isEqual:connected]) item[@"title"]=@"登録済みの機器";
            [item removeObjectForKey:@"create"];
            kind=item;
        }
        [kinds addObject:kind];
    }
    result[@"inventoryKinds"]=state[@"kinds"];
    result[@"inventoryRows"]=state[@"rows"];
    result[@"rows"]=rows;
    result[@"kinds"]=kinds;
    return result;
}

@implementation ARDeviceForm
- (void)addLimiter:(NSSwitch *)control y:(CGFloat)y width:(CGFloat)width enabled:(BOOL)on {
    NSTextField *label=[NSTextField labelWithString:@"出力リミッター（LIM）"];
    label.frame=NSMakeRect(4,y+2,width-54,20);
    label.autoresizingMask=NSViewWidthSizable;
    control.frame=NSMakeRect(width-40,y,40,24);
    control.autoresizingMask=NSViewMinXMargin;
    control.accessibilityLabel=label.stringValue;
    control.state=on?NSControlStateValueOn:NSControlStateValueOff;
    [_body addSubview:label]; [_body addSubview:control];
}
- (BOOL)canRename:(NSDictionary *)row {
    return _settings && !_waiting && !self.closing && [self.state[@"connected"] boolValue] &&
        ![self.state[@"blocked"] boolValue] && str(row[@"renameOp"]).length>0;
}
- (BOOL)matchesRename:(NSDictionary *)row {
    NSDictionary *current=self.device;
    if (![self canRename:current]) return NO;
    for (NSString *key in @[@"uid",@"name",@"key",@"revision",@"owner_epoch",@"declarationHash",@"renameOp",@"nameBytes"])
        if (![(row[key]?:NSNull.null) isEqual:(current[key]?:NSNull.null)]) return NO;
    return YES;
}
- (void)finishRename:(NSDictionary *)row name:(NSString *)value {
    if (self.closing) return;
    if (![self matchesRename:row]) {
        [self showFailure:@"デバイスの情報が変わりました。もう一度確認してください。"];
        return;
    }
    NSString *name=[value stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
    if ([name isEqual:row[@"name"]]) return;
    if (!name.length || [name lengthOfBytesUsingEncoding:NSUTF8StringEncoding]>[row[@"nameBytes"] unsignedIntegerValue] ||
        [name rangeOfCharacterFromSet:NSCharacterSet.controlCharacterSet].location!=NSNotFound) {
        [self showFailure:[NSString stringWithFormat:@"名前は空白以外の文字を含め、%@ バイト以内で入力してください。",row[@"nameBytes"]]];
        return;
    }
    NSMutableDictionary *args=[@{@"uid":row[@"uid"],@"provider":row[@"key"][0],@"revision":row[@"revision"],
        @"values":@{@"name":name},@"_kind":row[@"key"][1],@"_previous":row[@"name"]} mutableCopy];
    args[@"owner_epoch"]=row[@"owner_epoch"];
    args[@"_declaration"]=row[@"declarationHash"];
    if (_search.stringValue.length) _pendingRename=@{@"uid":row[@"uid"],@"key":row[@"key"],@"name":name,@"search":_search.stringValue};
    [self submit:row[@"renameOp"] args:args];
}
- (void)renameSelected:(id)sender {
    NSDictionary *row=self.device;
    if (![self canRename:row] || self.window.attachedSheet) return;
    NSAlert *alert=[NSAlert new];
    alert.messageText=@"デバイスの名前を変更";
    if ([row[@"republish"] boolValue]) alert.informativeText=@"仮想デバイスを再公開するため、音声が一時的に途切れることがあります。";
    NSTextField *input=[NSTextField textFieldWithString:row[@"name"]];
    input.frame=NSMakeRect(0,0,288,24);
    input.accessibilityLabel=@"名前";
    alert.accessoryView=input;
    [alert addButtonWithTitle:@"変更"];
    [alert addButtonWithTitle:@"キャンセル"];
    alert.window.initialFirstResponder=input;
    [alert beginSheetModalForWindow:self.window completionHandler:^(NSModalResponse result) {
        if (result==NSAlertFirstButtonReturn) [self finishRename:row name:input.stringValue];
    }];
    [input selectText:nil];
}
- (NSSearchField *)searchIn:(NSView *)p frame:(NSRect)r label:(NSString *)label {
    NSSearchField *f=[[NSSearchField alloc]initWithFrame:r];
    f.delegate=self;
    f.placeholderString=label;
    f.accessibilityLabel=label;
    [p addSubview:f];
    return f;
}
- (NSTableView *)tableIn:(NSView *)p frame:(NSRect)frame label:(NSString *)label {
    NSScrollView *s=[[NSScrollView alloc]initWithFrame:frame];
    s.hasVerticalScroller=YES;
    s.autohidesScrollers=YES;
    s.borderType=NSNoBorder;
    s.autoresizingMask=NSViewHeightSizable;
    NSTableView *t=[[NSTableView alloc]initWithFrame:NSMakeRect(0,0,s.contentSize.width,s.contentSize.height)];
    t.accessibilityLabel=label;
    t.headerView=nil;
    t.rowHeight=46;
    ARManagementTable(t);
    t.dataSource=self;
    t.delegate=self;
    t.columnAutoresizingStyle=NSTableViewFirstColumnOnlyAutoresizingStyle;
    NSTableColumn *c=[[NSTableColumn alloc]initWithIdentifier:label];
    c.minWidth=90;
    c.width=s.contentSize.width;
    [t addTableColumn:c];
    s.documentView=t;
    [p addSubview:s];
    [t sizeToFit];
    return t;
}
- (NSInteger)numberOfRowsInTableView:(NSTableView *)t {return t==_types?_kinds.count:_items.count;}
- (NSView *)tableView:(NSTableView *)t viewForTableColumn:(NSTableColumn *)col row:(NSInteger)i {
    NSArray *data=t==_types?_kinds:_items;
    if (i<0 || i>=data.count) return nil;
    NSDictionary *r=data[i];
    if (t==_types) return ARManagementCell(t,col,str(r[@"title"]),@"");
    NSString *subtitle=@"";
    if ([r[@"duplicate"] boolValue]) {
        BOOL input=[r[@"inputs"] integerValue]>0,output=[r[@"outputs"] integerValue]>0;
        subtitle=input && output?@"入力・出力":input?@"入力":output?@"出力":str(r[@"title"]);
    }
    NSTableCellView *cell=ARManagementCell(t,col,str(r[@"name"]),subtitle);
    cell.toolTip=[NSString stringWithFormat:@"%@\n%@",cell.toolTip,r[@"uid"]];
    return cell;
}
- (CGFloat)splitView:(NSSplitView *)split constrainMinCoordinate:(CGFloat)coord ofSubviewAt:(NSInteger)i { return 190; }
- (CGFloat)splitView:(NSSplitView *)split constrainMaxCoordinate:(CGFloat)coord ofSubviewAt:(NSInteger)i { return NSWidth(split.bounds)-420; }
- (BOOL)splitView:(NSSplitView *)split shouldAdjustSizeOfSubview:(NSView *)v { return v==split.subviews.lastObject; }
- (NSView *)buildSplit:(NSView *)p {
    _split=ARManagementSplit(p,self);
    NSView *sidebar=_split.subviews.firstObject,*detail=_split.subviews.lastObject;
    CGFloat left=NSWidth(sidebar.bounds),h=NSHeight(sidebar.bounds);
    _search=[self searchIn:sidebar frame:NSMakeRect(10,10,left-20,25) label:@"デバイスを検索"];
    _search.autoresizingMask=NSViewWidthSizable;
    _itemsTable=[self tableIn:sidebar frame:NSMakeRect(0,44,left,h-70) label:@"デバイス一覧"];
    _itemsTable.enclosingScrollView.autoresizingMask|=NSViewWidthSizable;
    _itemsTable.enclosingScrollView.drawsBackground=NO;
    _itemsTable.backgroundColor=NSColor.clearColor;
    _itemsTable.target=self;
    _itemsTable.action=@selector(prepareSelection:);
    NSArray<NSButton *> *buttons=ARManagementBar(sidebar,YES,self,@selector(fire:));
    _addDevice=buttons.firstObject;
    _remove=buttons.lastObject;
    _addDevice.toolTip=_addDevice.accessibilityLabel=@"デバイスを追加…";
    _remove.accessibilityLabel=@"デバイスを削除…";
    self.window.initialFirstResponder=_itemsTable;
    _pin=[self button:@"pin" label:@"配線図に追加" parent:detail frame:NSMakeRect(NSWidth(detail.bounds)-164,13,148,32)];
    _pin.autoresizingMask=NSViewMinXMargin;
    return detail;
}
- (void)build:(NSView *)p {
    if (_manager) {
        _settings=YES;
        p=[self buildSplit:p];
    }
    if (!_settings) {
        _split=ARManagementSplit(p,self);
        NSView *sidebar=_split.subviews.firstObject;
        NSRect list=sidebar.bounds;
        _types=[self tableIn:sidebar frame:list label:@"デバイスの種類"];
        _types.enclosingScrollView.drawsBackground=NO;
        _types.enclosingScrollView.autoresizingMask|=NSViewWidthSizable;
        self.window.initialFirstResponder=_types;
        p=_split.subviews.lastObject;
        _drafts=[NSMutableDictionary dictionary];
    }
    CGFloat w=NSWidth(p.bounds),h=NSHeight(p.bounds),x=20;
    CGFloat width=w-x-20;
    _titleField=text(p,@"",x,17,width-(_manager?150:0));
    _titleField.font=[NSFont boldSystemFontOfSize:15];
    if (_settings) {
        NSImage *pencil=[NSImage imageWithSystemSymbolName:@"pencil" accessibilityDescription:@"名前を変更…"];
        _renameButton=[NSButton buttonWithImage:pencil target:self action:@selector(renameSelected:)];
        _renameButton.bordered=NO;
        _renameButton.toolTip=_renameButton.accessibilityLabel=@"名前を変更…";
        if (_manager) [p addSubview:_renameButton];
        else {
            _titleField.hidden=YES;
            _renameAccessory=[NSTitlebarAccessoryViewController new];
            _renameAccessory.layoutAttribute=NSLayoutAttributeRight;
            _renameAccessory.view=[[NSView alloc]initWithFrame:NSMakeRect(0,0,36,28)];
            _renameButton.frame=NSMakeRect(0,0,28,28);
            [_renameAccessory.view addSubview:_renameButton];
            [self.window addTitlebarAccessoryViewController:_renameAccessory];
        }
    }
    _summary=note(p,@"",x,44,width);
    _summary.autoresizingMask=NSViewWidthSizable;
    if (!_settings) _titleField.autoresizingMask=NSViewWidthSizable;
    if (!_settings) {
        _search=[self searchIn:p frame:NSMakeRect(x,88,width,25) label:@"登録済みのデバイスを検索"];
        _search.autoresizingMask=NSViewWidthSizable;
        _itemsTable=[self tableIn:p frame:NSMakeRect(x,176,width,100) label:@"登録済みのデバイス"];
        _itemsTable.enclosingScrollView.autoresizingMask=NSViewWidthSizable;
    }
    _scroll=[[ARFormScrollView alloc]initWithFrame:NSMakeRect(x,72,width,h-156)];
    _scroll.horizontalScrollElasticity=NSScrollElasticityNone;
    _scroll.verticalScrollElasticity=NSScrollElasticityNone;
    _scroll.hasVerticalScroller=YES;
    _scroll.autohidesScrollers=YES;
    _scroll.drawsBackground=NO;
    _scroll.autoresizingMask=NSViewWidthSizable|NSViewHeightSizable;
    _body=[[ARPanelDocument alloc]initWithFrame:NSMakeRect(0,0,width,150)];
    _body.autoresizingMask=NSViewWidthSizable;
    _scroll.documentView=_body;
    [p addSubview:_scroll];
    ((ARDeviceWindow *)self.window).search=_search;
    _primary=[self button:@"primary" label:@"変更を保存" parent:p frame:NSMakeRect(w-170,h-50,155,32)];
    _primary.autoresizingMask=NSViewMinXMargin|NSViewMinYMargin;
    _resetNode=[self button:@"resetNode" label:@"変更を取り消す" parent:p frame:NSMakeRect(w-312,h-50,138,32)];
    _resetNode.autoresizingMask=_primary.autoresizingMask;
    _resetNode.hidden=YES;
    _hint=note(p,@"",20,h-50,w-202);
    _hint.maximumNumberOfLines=2;
    _hint.lineBreakMode=NSLineBreakByWordWrapping;
    _hint.frame=NSMakeRect(20,h-50,w-202,36);
    _hint.autoresizingMask=NSViewWidthSizable|NSViewMinYMargin;

}
- (NSDictionary *)kind { return findRow(self.state[@"kinds"],@"key",_kindKey); }
- (NSDictionary *)device { return findRow(self.state[@"rows"],@"uid",_uid); }
- (void)select:(NSTableView *)table rows:(NSArray *)rows key:(NSString *)key identity:(id)identity {
    if (!table) return;
    [table reloadData];
    NSInteger i=[rows indexOfObject:findRow(rows,key,identity)];
    if (i==NSNotFound) [table deselectAll:nil];
    else [table selectRowIndexes:[NSIndexSet indexSetWithIndex:i] byExtendingSelection:NO];
}
- (void)reload {
    _loading=YES;
    NSMutableArray *types=[NSMutableArray array],*rows=[NSMutableArray array];
    [types addObjectsFromArray:self.state[@"kinds"]?:@[]];
    for (NSDictionary *r in self.state[@"rows"]) if ((_manager || [r[@"key"] isEqual:_kindKey]) && matchesSearch(r,_search.stringValue)) [rows addObject:r];
    _kinds=types;
    _items=rows;
    if (!_settings) {
        NSString *fixed=self.kind[@"uid"];
        if (fixed) {
            NSInteger matches=0;
            for (NSDictionary *row in rows) if ([row[@"uid"] isEqual:fixed]) matches++;
            _uid=matches==1?fixed:nil;
        }
        else if (!_existing || !findRow(rows,@"uid",_uid)) _uid=nil;
    }
    if (_manager && !findRow(rows,@"uid",_uid)) _uid=rows.firstObject[@"uid"];
    [self select:_types rows:types key:@"key" identity:_kindKey];
    [self select:_itemsTable rows:rows key:@"uid" identity:_uid];
    _loading=NO;
}
- (void)rememberDraft {
    if (!_settings && !_existing && _kindKey && _inputs.count)
        _drafts[_kindKey]=@{@"inputs":_inputs,@"edited":_editedText};
}
- (void)prepareSelection:(id)sender {
    NSDictionary *row=self.device;
    if (_settings && [self.state[@"connected"] boolValue] && ![self.state[@"blocked"] boolValue] && [row[@"prepare"] boolValue]) {
        _prepared=YES;
        [self emit:@"prepare" value:@{@"uid":_uid,@"key":row[@"key"],@"declarationHash":row[@"declarationHash"]?:NSNull.null}];
    }
}
- (void)tableViewSelectionDidChange:(NSNotification *)n {
    if (_loading) return;
    NSTableView *table=n.object;
    NSInteger i=table.selectedRow;
    if (table==_types) {
        [self rememberDraft];
        _kindKey=i>=0?_kinds[i][@"key"]:nil;
        _existing=!self.kind[@"create"] && !self.kind[@"offline"];
        _uid=nil;
        [self inspectInventory];
        _search.stringValue=@"";
        [self reload];
    } else {
        if (!_settings && !_existing) return;
        _pendingRename=nil;
        _uid=i>=0?_items[i][@"uid"]:nil;

    }
    [self renderFields];
}
- (void)controlTextDidChange:(NSNotification *)n {
    if (n.object==_search) {
        _pendingRename=nil;
        NSString *selected=_uid;
        [self reload];
        if (selected!=_uid && ![selected isEqual:_uid]) [self renderFields];
        else if (!_manager && !findRow(_kinds,@"key",_kindKey)) {
            _kindKey=nil; _uid=nil;
            [self reload]; [self renderFields];
        } else if (_uid && !findRow(_items,@"uid",_uid)) {
            _uid=nil; [self renderFields];
        }
    } else {
        for (NSString *key in _inputs)
            if (_inputs[key]==n.object) {
                [_editedText addObject:key];
                if (_base[@"node"]) [_inputs[[@"slider." stringByAppendingString:key]] setDoubleValue:[n.object doubleValue]];
            }

    }
    [self validate];
}
- (void)layoutTitle {
    if (!_settings || !_titleField) return;
    if (!_manager) {
        self.window.title=self.device?str(self.device[@"name"]):@"デバイスの設定";
        _renameAccessory.hidden=_renameButton.hidden;
        return;
    }
    CGFloat available=NSWidth(_titleField.superview.bounds)-190-(_renameButton.hidden?0:30);
    CGFloat width=MIN(MAX(0,available),ceil([_titleField.stringValue sizeWithAttributes:@{NSFontAttributeName:_titleField.font}].width)+10);
    _titleField.frame=NSMakeRect(20,17,width,20);
    _renameButton.frame=NSMakeRect(22+width,13,28,28);
}
- (void)splitViewDidResizeSubviews:(NSNotification *)notification {
    // After widening the sidebar, shrinking the window must still leave
    // room for a compact panel plus its two 20-point margins.
    if (_manager && NSWidth(_split.bounds)>=610 && NSWidth(_split.subviews.lastObject.frame)<419)
        [_split setPosition:NSWidth(_split.bounds)-420 ofDividerAtIndex:0];
    [self layoutTitle];
}
- (void)layoutFields {
    CGFloat bottom=NSHeight(self.window.contentView.bounds)-(_panelContainer?14:64);
    CGFloat top=_settings && !_manager?14:(_summary.stringValue.length?70:56);
    if (!_settings) {
        top=50;
        NSRect search=_search.frame;
        search.origin.y=top;
        _search.frame=search;
        NSScrollView *list=_itemsTable.enclosingScrollView;
        NSRect frame=list.frame;
        frame.origin.y=top+34;
        frame.size.height=MAX(0,bottom-frame.origin.y);
        list.frame=frame;
    }
    NSRect r=_scroll.frame;
    r.origin.y=top;
    r.size.height=MAX(0,bottom-top);
    _scroll.frame=r;
}
- (void)windowDidResize:(NSNotification *)notification { [self layoutFields]; }
- (void)fitSettings {
    CGFloat top=_settings && !_manager?14:(_summary.stringValue.length?70:56);
    CGFloat available=NSHeight((self.window.screen?:NSScreen.mainScreen).visibleFrame);
    CGFloat height=top+(_body.subviews.count?NSHeight(_body.frame):0)+(_panelContainer?14:64);
    CGFloat limit=MIN(600,MAX(220,available-72));
    NSPoint origin=NSMakePoint(NSMinX(self.window.frame),NSMaxY(self.window.frame));
    // Compact panels must fit even at the smallest window size. Longer
    // documents may scroll when the user reduces the available height.
    CGFloat minimum=_panelContainer?MIN(height,limit):MIN(height,top+64+96);
    self.window.contentMinSize=NSMakeSize(420,minimum);
    [self.window setContentSize:NSMakeSize(NSWidth(self.window.contentView.bounds),MIN(height,limit))];
    [self.window setFrameTopLeftPoint:origin];
    [self.window setFrame:[self.window constrainFrameRect:self.window.frame toScreen:self.window.screen] display:YES];
    [self layoutFields];
}
- (void)renderRouting:(NSDictionary *)routing {
    CGFloat width=NSWidth(_body.bounds)-8,y=4;
    NSInteger i=0;
    BOOL hasOutput=NO;
    for (NSDictionary *editor in routing[@"editors"]) {
        text(_body,@"配線内の別名",4,y,width).autoresizingMask=NSViewWidthSizable;
        NSTextField *alias=[NSTextField textFieldWithString:editor[@"alias"]];
        alias.frame=NSMakeRect(4,y+24,width,24);
        alias.accessibilityLabel=@"配線内の別名";
        alias.autoresizingMask=NSViewWidthSizable;
        [_body addSubview:alias];
        text(_body,@"参照先",4,y+58,width).autoresizingMask=NSViewWidthSizable;
        NSPopUpButton *choices=[[NSPopUpButton alloc]initWithFrame:NSMakeRect(0,y+78,width+8,28) pullsDown:NO];
        choices.accessibilityLabel=@"参照先";
        choices.cell.lineBreakMode=NSLineBreakByTruncatingMiddle;
        choices.autoresizingMask=NSViewWidthSizable;
        for (NSDictionary *choice in editor[@"choices"]) {
            [choices addItemWithTitle:choice[@"label"]];
            choices.lastItem.toolTip=choice[@"uid"];
        }
        [_body addSubview:choices];
        NSSwitch *limit=[NSSwitch new];
        if ([editor[@"output"] boolValue]) {
            hasOutput=YES;
            [self addLimiter:limit y:y+116 width:width enabled:[editor[@"limiter"] boolValue]];
            y+=42;
        }
        NSButton *review=[self button:@"routing" label:@"変更を確認…" parent:_body frame:NSMakeRect(width-130,y+114,140,32)];
        review.autoresizingMask=NSViewMinXMargin;
        review.cell.representedObject=@[editor,alias,choices,limit];
        for (NSControl *field in @[alias,choices,limit,review]) _inputs[@(i++).stringValue]=field;
        y+=162;
    }
    if (!hasOutput && routing[@"limiter"]) {
        NSDictionary *row=routing[@"limiter"];
        NSSwitch *toggle=[NSSwitch new];
        [self addLimiter:toggle y:y width:width enabled:[row[@"checked"] boolValue]];
        toggle.identifier=@"routing";
        toggle.target=self;
        toggle.action=@selector(fire:);
        toggle.toolTip=row[@"reason"];
        _inputs[@"toggle"]=toggle;
        y+=34;
    }
    [_body setFrameSize:NSMakeSize(_scroll.contentSize.width,y)];
    [self layoutFields];
    [_body scrollPoint:NSZeroPoint];
    [self validate];
}
- (void)nodeSlider:(NSSlider *)sender {
    NSControl *field=_inputs[sender.identifier];
    NSDictionary *spec=findRow(_fields,@"key",sender.identifier);
    double step=[spec[@"step"] doubleValue], lo=sender.minValue;
    if (!(step>0)) step=0.1;
    sender.doubleValue=lo+round((sender.doubleValue-lo)/step)*step;
    field.stringValue=[NSString stringWithFormat:@"%.8g",sender.doubleValue];
    [self validate];
}
- (void)renderFields {
    if (_settings) {
        _kindKey=self.device[@"key"];
        _prepared=NO;
        if (self.state[@"serial"] && (_panelContainer || [self.device[@"panel"] boolValue]))
            [self emit:@"selection" value:_uid];
    }
    NSDictionary *k=self.kind,*d=self.device;
    _base=d;
    _titleField.stringValue=_settings?str(d[@"name"]):str(k[@"title"]);
    _titleField.toolTip=_titleField.stringValue;
    _summary.stringValue=_settings?formatInfo(d?:k):@"";
    [_nameField removeFromSuperview];

    _body.subviews=@[];
    _inputs=[NSMutableDictionary dictionary];
    _editedText=[NSMutableSet set];

    _nameField=nil;
    BOOL creating=!_settings && !_existing && (k[@"create"] || k[@"offline"]);
    if (!_settings) {
        _summary.stringValue=@"";
        BOOL listVisible=_existing && k && !k[@"uid"];
        _search.hidden=_itemsTable.enclosingScrollView.hidden=!listVisible;
        _scroll.hidden=listVisible;
        if (!creating) {
            _fields=@[];
            if (k[@"uid"] && d && ![d[@"name"] isEqual:k[@"title"]])
                _summary.stringValue=str(d[@"name"]);
            [self layoutFields]; [self validate];
            return;
        }
    }
    if (_settings) {
        _panelContainer=nil;
        ((ARPanelDocument *)_body).minimumWidth=0;
        _titleField.stringValue=d?str(d[@"name"]):@"デバイスがありません";
        _summary.stringValue=_manager && d && ![d[@"hasSettings"] boolValue]?formatInfo(d):@"";
        _summary.toolTip=_summary.stringValue;
        _pin.hidden=!d;
        if (d[@"node"]) {
            _fields=d[@"parameters"];
            _body.autoresizingMask=NSViewWidthSizable;
            CGFloat width=_scroll.contentSize.width, y=4;
            BOOL showEditor=!_fields.count || [d[@"device"][@"settings"] containsObject:@"patchbay"];
            [_body setFrameSize:NSMakeSize(width,8+42*(_fields.count+showEditor))];
            if (showEditor) {
                [self button:@"processing" label:d[@"editor"] parent:_body frame:NSMakeRect(0,y,210,32)];
                y+=42;
            }
            for (NSDictionary *f in _fields) {
                NSString *key=f[@"key"];
                NSTextField *label=text(_body,f[@"label"],4,y+4,90);
                label.toolTip=f[@"label"];
                NSSlider *slider=[NSSlider sliderWithValue:[f[@"value"] doubleValue] minValue:[f[@"min"] doubleValue] maxValue:[f[@"max"] doubleValue] target:self action:@selector(nodeSlider:)];
                slider.enabled=![f[@"locked"] boolValue];
                slider.identifier=key;
                slider.frame=NSMakeRect(98,y+2,MAX(24,width-213),24);
                slider.autoresizingMask=NSViewWidthSizable;
                slider.continuous=YES;
                [_body addSubview:slider];
                NSTextField *input=[[NSTextField alloc] initWithFrame:NSMakeRect(width-106,y,60,26)];
                input.stringValue=[f[@"value"] stringValue];
                input.enabled=slider.enabled;
                input.identifier=key;
                input.alignment=NSTextAlignmentRight;
                input.delegate=self;
                input.autoresizingMask=NSViewMinXMargin;
                [_body addSubview:input];
                text(_body,f[@"unit"],width-40,y+4,40).autoresizingMask=NSViewMinXMargin;
                _inputs[key]=input;
                _inputs[[@"slider." stringByAppendingString:key]]=slider;
                y+=42;
            }
            if (!_manager) [self fitSettings]; else [self layoutFields];
            [self validate]; return;
        }
        if ([d[@"hasSettings"] boolValue] && [d[@"panel"] boolValue]) {
            _fields=@[];
            NSArray *size=d[@"managerSize"]?:d[@"panelSize"];
            CGFloat width=[size[0] doubleValue],height=[size[1] doubleValue];
            _scroll.hasHorizontalScroller=YES;
            _panelContainer=[[ARPanelContainer alloc]initWithFrame:NSMakeRect(0,0,width,height)];
            [self layoutFields];
            if (d[@"managerSize"]) ((ARPanelDocument *)_body).minimumWidth=width;
            _body.autoresizingMask=d[@"managerSize"]?NSViewWidthSizable:NSViewNotSizable;
            [_body setFrameSize:NSMakeSize(d[@"managerSize"]?_scroll.contentSize.width:width,height)];
            [_body addSubview:_panelContainer];
            _panelContainer.translatesAutoresizingMaskIntoConstraints=NO;
            [NSLayoutConstraint activateConstraints:@[
                [_panelContainer.leadingAnchor constraintEqualToAnchor:_body.leadingAnchor],
                [_panelContainer.topAnchor constraintEqualToAnchor:_body.topAnchor],
                [_panelContainer.heightAnchor constraintEqualToConstant:height],
                [_panelContainer.widthAnchor constraintEqualToAnchor:_body.widthAnchor]]];
            if (!_manager) [self fitSettings];
            [_body layoutSubtreeIfNeeded];
            [_body scrollPoint:NSZeroPoint];
            [self validate];
            return;
        }
        _scroll.hasHorizontalScroller=NO;
        _body.autoresizingMask=NSViewWidthSizable;
        [_body setFrameSize:NSMakeSize(_scroll.contentSize.width,0)];
        if (d[@"routing"]) {
            _fields=@[];
            [self renderRouting:d[@"routing"]];
            if (!_manager) [self fitSettings];
            return;
        }
        if (!d || (d[@"hasSettings"] && ![d[@"hasSettings"] boolValue])) {
            _fields=@[];
            if (d) {
                note(_body,@"変更できる設定はありません。",4,8,NSWidth(_body.bounds)-8).autoresizingMask=NSViewWidthSizable;
                [_body setFrameSize:NSMakeSize(_scroll.contentSize.width,38)];
            }
            [self layoutFields];
            [self validate];
            return;
        }
    }
    if (!k || (_uid && !d)) { _fields=@[]; if (_settings && !_manager) [self fitSettings]; [self validate]; return; }
    NSArray *decl=creating?fieldList(k[@"createFields"]):_settings && k[@"update"]?fieldList(k[@"settings"]):nil;
    NSMutableArray *fields=[NSMutableArray array];
    NSDictionary *name=findRow(decl,@"key",@"name");
    if (creating && name) [fields addObject:name];
    for (NSDictionary *f in decl) if (![f[@"key"] isEqual:@"name"]) [fields addObject:f];
    _fields=fields;
    CGFloat y=5,width=NSWidth(_body.bounds)-14;
    for (NSDictionary *f in fields) {
        NSString *key=f[@"key"],*type=f[@"type"];
        BOOL isName=[key isEqual:@"name"];
        NSString *title=isName?@"名前":f[@"title"];
        NSDictionary *values=[d[@"values"] isKindOfClass:NSDictionary.class]?d[@"values"]:nil;
        id value=isName?d[@"name"]:values[key];
        // Defaults apply on creation. Omitted settings have no known value.
        if (value==NSNull.null) value=nil;
        if (!value && creating) value=f[@"default"];
        NSControl *input;
        NSView *parent=_body;
        CGFloat left=4;
        BOOL compactInteger=[type isEqual:@"integer"] && [f[@"min"] isKindOfClass:NSNumber.class] &&
            [f[@"max"] isKindOfClass:NSNumber.class] && [f[@"min"] doubleValue]>=-999999 &&
            [f[@"max"] doubleValue]<=999999 && [f[@"max"] doubleValue]>=[f[@"min"] doubleValue] &&
            [f[@"max"] doubleValue]-[f[@"min"] doubleValue]<32;
        BOOL toggle=[type isEqual:@"bool"] && value;
        if (toggle || compactInteger) {
            NSTextField *label=text(parent,title,left,y+3,width-128);
            label.autoresizingMask=NSViewWidthSizable;
            label.toolTip=title;
            if (toggle) {
                NSSwitch *button=[[NSSwitch alloc]initWithFrame:NSMakeRect(left+width-40,y,40,24)];
                button.state=[value boolValue]?NSControlStateValueOn:NSControlStateValueOff;
                input=button;
            } else {
                NSPopUpButton *menu=[[NSPopUpButton alloc]initWithFrame:NSMakeRect(left+width-108,y-2,110,28) pullsDown:NO];
                if (!value) {
                    [menu addItemWithTitle:@"未指定"];
                    menu.lastItem.tag=-1;
                }
                for (NSInteger n=[f[@"min"] integerValue];n<=[f[@"max"] integerValue];n++) {
                    [menu addItemWithTitle:@(n).stringValue];
                    menu.lastItem.representedObject=@(n);
                }
                if (value) [menu selectItemWithTitle:[value description]];
                input=menu;
            }
            input.target=self;
            input.action=@selector(validate);
            y+=40;
        } else if ([type isEqual:@"bool"]) {
            NSButton *b=[NSButton checkboxWithTitle:title target:self action:@selector(validate)];
            b.allowsMixedState=!value;
            b.state=!value?NSControlStateValueMixed:([value boolValue]?NSControlStateValueOn:NSControlStateValueOff);
            b.frame=NSMakeRect(4,y,width,23);
            b.cell.lineBreakMode=NSLineBreakByTruncatingTail;
            input=b; y+=32;
        } else {
            NSTextField *label=text(parent,title,left,y,width);

            label.autoresizingMask=NSViewWidthSizable;
            label.toolTip=title;
            y+=22;
            NSRect r=NSMakeRect(left,y,width,24);
            if ([type isEqual:@"choice"]) {
                NSPopUpButton *b=[[NSPopUpButton alloc]initWithFrame:r pullsDown:NO];
                for (id choice in f[@"choices"]) if (str(choice).length) [b addItemWithTitle:choice];
                if (str(value).length) [b selectItemWithTitle:value];
                else {
                    NSMenuItem *unset=[[NSMenuItem alloc] initWithTitle:@"未指定" action:NULL keyEquivalent:@""];
                    unset.tag=-1;
                    [b.menu insertItem:unset atIndex:0];
                    [b selectItemAtIndex:0];
                }
                b.target=self; b.action=@selector(validate);
                input=b;
            } else {
                NSTextField *field=[[NSTextField alloc]initWithFrame:r];
                field.delegate=self;
                field.stringValue=[value description]?:@"";
                field.editable=!f[@"readonly"];
                if (!field.editable) {
                    field.bezeled=NO;
                    field.drawsBackground=NO;
                    field.textColor=NSColor.secondaryLabelColor;
                }
                if (isName) {
                    _nameField=field;
                    field.placeholderString=creating?(f[@"placeholder"]?:@"新しい名前を入力"):@"一覧から選択";
                } else if ([type isEqual:@"integer"] && f[@"min"] && f[@"max"]) {
                    field.placeholderString=[NSString stringWithFormat:@"%@ 〜 %@",f[@"min"],f[@"max"]];
                }
                input=field;
            }
            y+=38;
        }
        input.accessibilityLabel=title;
        input.autoresizingMask=toggle || compactInteger?NSViewMinXMargin:NSViewWidthSizable;
        input.toolTip=title;
        [parent addSubview:input];

        _inputs[key]=input;
    }
    [_body setFrameSize:NSMakeSize(_scroll.contentSize.width,y+4)];
    if (creating && _kindKey) {
        NSDictionary *draft=_drafts[_kindKey];
        for (NSString *key in draft[@"inputs"]) {
            NSControl *previous=draft[@"inputs"][key],*input=_inputs[key];
            if (!input || previous.class!=input.class) continue;
            if ([input isKindOfClass:NSSwitch.class]) [(NSSwitch *)input setState:[(NSSwitch *)previous state]];
            else if ([input isKindOfClass:NSPopUpButton.class]) [(NSPopUpButton *)input selectItemWithTitle:[(NSPopUpButton *)previous titleOfSelectedItem]];
            else input.objectValue=previous.objectValue;
            if ([draft[@"edited"] containsObject:key]) [_editedText addObject:key];
        }
    }
    if (_settings && !_manager) [self fitSettings]; else [self layoutFields];
    [_body scrollPoint:NSZeroPoint];
    [self validate];
}
- (NSDictionary *)values {
    NSMutableDictionary *out=[NSMutableDictionary dictionary];
    for (NSDictionary *f in _fields) {
        if (f[@"readonly"]) continue;
        NSString *key=f[@"key"];
        NSControl *c=_inputs[key];
        id old=[key isEqual:@"name"]?_base[@"name"]:[_base[@"values"] isKindOfClass:NSDictionary.class]?_base[@"values"][key]:nil;
        BOOL required=[f[@"required"] boolValue];
        BOOL omit=_settings?!old:!required;
        id v;
        if (_base[@"node"]) {
            NSScanner *scanner=[NSScanner scannerWithString:c.stringValue];
            double number;
            if (![scanner scanDouble:&number] || !scanner.isAtEnd || !isfinite(number) ||
                number<[f[@"min"] doubleValue] || number>[f[@"max"] doubleValue]) return nil;
            if ([old floatValue]!=(float)number) out[key]=@((float)number);
            continue;
        }
        if ([c isKindOfClass:NSPopUpButton.class]) {
            NSMenuItem *item=[(NSPopUpButton *)c selectedItem];
            if (!item || item.tag==-1) {
                if (omit) continue;
                return nil;
            }
            v=[f[@"type"] isEqual:@"integer"]?item.representedObject:item.title;
        } else if ([c isKindOfClass:NSSwitch.class]) {
            v=[(NSSwitch *)c state]==NSControlStateValueOn ? @YES : @NO;
        } else if ([c isKindOfClass:NSButton.class]) {
            NSControlStateValue state=[(NSButton *)c state];
            if (state==NSControlStateValueMixed) {
                if (omit) continue;
                return nil;
            }
            v=state==NSControlStateValueOn ? @YES : @NO;
        } else {
            NSString *s=[c.stringValue stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
            if (!s.length && omit && ([f[@"type"] isEqual:@"integer"] || ![_editedText containsObject:key])) continue;
            if ([f[@"type"] isEqual:@"integer"]) {
                NSScanner *scanner=[NSScanner scannerWithString:s];
                long long n;
                if (![scanner scanLongLong:&n] || !scanner.isAtEnd || (f[@"min"] && n<[f[@"min"] longLongValue]) || (f[@"max"] && n>[f[@"max"] longLongValue])) return nil;
                v=@(n);
            } else {
                if ((!s.length && [f[@"required"] boolValue]) || [s lengthOfBytesUsingEncoding:NSUTF8StringEncoding] > [f[@"maxBytes"]?:@4096 unsignedIntegerValue] || [s rangeOfCharacterFromSet:NSCharacterSet.controlCharacterSet].location!=NSNotFound) return nil;
                v=s;
            }
        }
        if (!v) return nil;
        if (_settings && [v isEqual:old]) continue;
        out[key]=v;
    }
    return out;
}
- (void)validate {
    NSDictionary *k=self.kind,*d=self.device;
    BOOL ready=[self.state[@"connected"] boolValue] && ![self.state[@"blocked"] boolValue] && !_waiting;
    NSString *hint=_settings?str(self.state[@"notice"]):@"";
    if (_settings) {
        // A selection can precede the end of the inventory query. Prepare
        // once when editable ownership becomes available, including after search.
        if (ready && !_prepared && [d[@"prepare"] boolValue]) [self prepareSelection:nil];
        _panelContainer.hidden=!ready;
        _renameButton.hidden=!str(d[@"renameOp"]).length;
        _renameButton.enabled=[self canRename:d];
        [self layoutTitle];
        _addDevice.enabled=ready;
        _pin.enabled=ready && d;
        _pin.title=[d[@"shown"] boolValue]?@"配線図で表示":@"配線図に追加";
        NSString *blocked=str(d[@"removeBlocked"]);
        BOOL removable=ready && [d[@"remove"] boolValue] && ![d[@"busy"] boolValue] && !blocked.length;
        _remove.enabled=removable;
        _remove.toolTip=![d[@"remove"] boolValue]?@"削除できないデバイスです。":blocked.length?blocked:
            removable?@"デバイスを削除…":@"使用中または状態の確認中は削除できません。";
    }
    if (_settings) {
        NSDictionary *v=self.values;
        BOOL conflict=_base[@"revision"] && ![_base[@"revision"] isEqual:d[@"revision"]];
        _resetNode.hidden=!d[@"node"] || !_fields.count;
        _resetNode.enabled=!_waiting && (!v || v.count || conflict);
        _primary.hidden=!_fields.count;
        BOOL separate=v[@"name"] && !findRow(fieldList(k[@"settings"]),@"key",@"name");
        _primary.title=@"変更を保存";
        _primary.enabled=!_primary.hidden && ready && d && ![d[@"busy"] boolValue] && !conflict && v.count && !(separate && v.count>1);
        hint=!d?@"このデバイスは見つかりません。":conflict?@"設定が変わりました。開き直して確認してください。":separate && v.count>1?@"名前とその他の設定は別々に保存してください。":[d[@"busy"] boolValue]?@"使用中または状態の確認中は編集できません。":d[@"status"];
    } else {
        BOOL create=k[@"create"] && !_existing;
        BOOL offline=k[@"offline"]!=nil;
        NSDictionary *v=self.values;
        BOOL duplicate=offline && findRow(self.state[@"inventoryRows"],@"name",v[@"name"]);
        _primary.title=offline?@"配線図に仮置き":create?@"作成して追加":@"配線図に追加";
        _primary.enabled=ready && k && (_existing?(d && [d[@"key"] isEqual:_kindKey]):((create || offline) && v && !duplicate));
        if (k[@"node"]) { _primary.title=@"配線図に追加"; hint=v?str(k[@"notice"]):@"名前は127バイト以内で入力してください。"; }
        else if (create && _nameField.stringValue.length && !v) hint=@"入力した名前の長さと各項目の範囲を確認してください。";
        else if (_existing && !d && str(k[@"notice"]).length) hint=k[@"notice"];
        else if (!k) hint=@"デバイスの種類を選択してください。";
        else if (offline) hint=duplicate?@"同名の機器があります。別の名前を入力してください。":@"";
        else if (_uid && !d) hint=@"このデバイスは見つかりません。";
        else if (k[@"uid"] && !d) hint=@"デバイスを確認中…";
        else if (d || create) hint=@"";
        else if (!hint.length && !create && !_items.count) hint=@"一致するデバイスはありません。";
    }
    if (_settings) {
        if (!d) hint=_search.stringValue.length?@"一致するデバイスはありません。":str(self.state[@"notice"]);
        else if (_primary.hidden || [hint isEqual:d[@"status"]]) hint=@"";
        [_hint setFrameSize:NSMakeSize(NSWidth(_hint.superview.bounds)-(_primary.hidden?40:(_resetNode.hidden?202:334)),36)];
    }
    if (![self.state[@"connected"] boolValue]) hint=@"常駐サービスに未接続";
    else if (_waiting) hint=@"処理中…";
    _types.enabled=_itemsTable.enabled=_search.enabled=_manager?ready:!_waiting;
    for (NSControl *input in _inputs.allValues) input.enabled=!_waiting && (!_settings || (ready && d && ![d[@"busy"] boolValue]));
    _hint.stringValue=hint?:@"";
    _hint.toolTip=_hint.stringValue;
}
- (void)submit:(NSString *)op args:(NSDictionary *)args {
    if (_waiting) return;
    _waiting=YES;
    _saving=!args[@"_previous"] && ([op isEqual:@"provider.rename"] || [op isEqual:@"provider.update"] || [op isEqual:@"node.update"]);
    [self validate];
    [self emit:op value:args];
}
- (void)fire:(NSControl *)sender {
    if (_waiting) return;
    NSDictionary *k=self.kind,*d=self.device;
    NSString *op=sender.identifier;
    if (sender==_resetNode) { [self renderFields]; return; }
    if ([op isEqual:@"processing"] && d[@"node"]) {
        [self submit:@"processing" args:@{@"uid":d[@"uid"]}];
        [self.window orderBack:nil]; return;
    }
    if ([op isEqual:@"routing"] && sender.enabled && d[@"routing"]) {
        NSMutableDictionary *args=[@{@"uid":d[@"uid"],@"routing":_base[@"routing"]} mutableCopy];
        NSArray *fields=[sender isKindOfClass:NSButton.class]?sender.cell.representedObject:nil;
        if (fields) {
            args[@"editor"]=fields[0];
            args[@"alias"]=[fields[1] stringValue];
            args[@"choice"]=@([fields[2] indexOfSelectedItem]);
            args[@"limiter"]=[(NSSwitch *)fields[3] state]==NSControlStateValueOn?@YES:@NO;
        } else {
            [(NSSwitch *)sender setState:[d[@"routing"][@"limiter"][@"checked"] boolValue]?NSControlStateValueOn:NSControlStateValueOff];
        }
        [self emit:@"routing" value:args];
        [self.window orderBack:nil];
    } else if (sender==_addDevice && _addDevice.enabled) {
        [self emit:@"add" value:nil];
    } else if (sender==_pin && _pin.enabled && d) {
        [self submit:@"pin" args:@{@"uid":d[@"uid"]}];
        [self.window orderBack:nil];
    } else if (sender==_remove && _remove.enabled && d) {
        NSAlert *alert=[NSAlert new];
        alert.messageText=[NSString stringWithFormat:@"「%@」を削除しますか？",d[@"name"]];
        alert.informativeText=[NSString stringWithFormat:@"%@　%@%@\nこのデバイスと保存した設定を削除します。",d[@"source"],d[@"title"],[d[@"duplicate"] boolValue]?[@"\n" stringByAppendingString:d[@"uid"]]:@""];
        [alert addButtonWithTitle:@"キャンセル"];
        [alert addButtonWithTitle:@"削除"].hasDestructiveAction=YES;
        [alert beginSheetModalForWindow:self.window completionHandler:^(NSModalResponse result){
            if (result!=NSAlertSecondButtonReturn) return;
            if (![d isEqual:self.device] || !self.remove.enabled) {
                [self showFailure:@"情報が変わりました。もう一度確認してください。"];return;
            }
            NSMutableDictionary *args=[@{@"provider":d[@"key"][0],@"uid":d[@"uid"],@"revision":d[@"revision"]} mutableCopy];
            args[@"owner_epoch"]=d[@"owner_epoch"];
            [self submit:@"provider.remove" args:args];
        }];
    } else if (sender==_primary && _primary.enabled) {
        NSDictionary *v=self.values;
        if (_settings) {
            if (d[@"node"]) {
                [self submit:@"node.update" args:@{@"uid":d[@"uid"],@"revision":_base[@"revision"],@"values":v}];
                return;
            }
            BOOL rename=v[@"name"] && !findRow(fieldList(k[@"settings"]),@"key",@"name");
            NSMutableDictionary *args=[@{@"provider":d[@"key"][0],@"uid":d[@"uid"],@"revision":_base[@"revision"],@"values":v} mutableCopy];
            args[@"owner_epoch"]=_base[@"owner_epoch"];
            [self submit:rename?@"provider.rename":@"provider.update" args:args];
        } else if (k[@"node"] && !_existing) {
            [self submit:@"processing" args:@{@"kind":k[@"id"],@"values":v}];
            [self.window orderBack:nil];
        } else if (d || k[@"offline"]) {
            [self submit:@"pin" args:d?@{@"uid":d[@"uid"]}:v];
        } else {
            NSDictionary *intent=@{@"provider":k[@"key"][0],@"kind":k[@"id"],@"values":v};
            if (![_intent isEqual:intent]) {
                _intent=intent;
                _requestID=NSUUID.UUID.UUIDString;
            }
            NSMutableDictionary *args=intent.mutableCopy;
            args[@"request_id"]=_requestID;
            [self submit:@"provider.create" args:args];
        }
    }
}
- (void)show:(NSDictionary *)next main:(NSWindow *)main {
    BOOL request=![self.state[@"serial"] isEqual:next[@"serial"]];
    if (self.closing && !request) return;
    _manager=[self.key isEqual:@"devices"];
    _settings=_manager || [self.key isEqual:@"device_settings"];
    if (!_settings) next=addDeviceState(next);
    if (!self.window) {
        NSRect frame=NSMakeRect(0,0,_manager?728:_settings?470:728,_manager?470:_settings?220:520);
        self.window=[[ARDeviceWindow alloc]initWithContentRect:frame styleMask:NSWindowStyleMaskTitled|NSWindowStyleMaskClosable|NSWindowStyleMaskMiniaturizable|NSWindowStyleMaskResizable backing:NSBackingStoreBuffered defer:NO];
        self.window.releasedWhenClosed=NO;
        self.window.delegate=self;
        self.window.title=_manager?@"デバイスを管理":_settings?@"デバイスの設定":@"デバイスを追加";
        self.window.identifier=[@"ar." stringByAppendingString:self.key];
        self.window.contentMinSize=NSMakeSize(_manager?610:_settings?420:610,_manager?320:_settings?128:320);
        self.window.contentView=[[ARToolsView alloc]initWithFrame:frame];
        [self build:self.window.contentView];
        [self.window center];
    }
    NSDictionary *previous=self.state;
    self.state=next;
    if (request) {
        self.closing=NO;
        _inspected=[NSMutableSet set];
        _waiting=NO; [_drafts removeAllObjects]; _intent=nil; _pendingRename=nil;
        _search.stringValue=@"";
        _uid=_manager?nil:_settings?next[@"target"]:nil;
        _kindKey=_settings?self.device[@"key"]:_manager?nil:[next[@"kinds"] firstObject][@"key"];
        _existing=!self.kind[@"create"] && !self.kind[@"offline"];
        [self reload]; [self renderFields];
        if (_manager || !_settings) [self.window makeFirstResponder:_manager?_itemsTable:_types];
        if (self.window.miniaturized) [self.window deminiaturize:nil];
        [self.window makeKeyAndOrderFront:nil];
    } else {
        if (_settings && next[@"front"] && ![previous[@"front"] isEqual:next[@"front"]]) {
            if (self.window.miniaturized) [self.window deminiaturize:nil];
            [self.window makeKeyAndOrderFront:nil];
        }
        BOOL renameReply=_pendingRename && [next[@"reply"] isKindOfClass:NSDictionary.class];
        if ([next[@"reply"] isKindOfClass:NSDictionary.class]) {
            if (renameReply && str(next[@"reply"][@"error"]).length) _pendingRename=nil;
            BOOL submitted=_waiting;
            _waiting=NO;
            NSString *reason=str(next[@"reply"][@"error"]);
            if (reason.length) [self showFailure:reason];
            else if (submitted && _settings && _saving && !_panelContainer) [self renderFields];
            else if (submitted && !_settings) { [self.window close];return; }
        }
        // Inventory and completion can arrive in either order. Do not
        // replace the live editor while its renamed row is filtered out.
        if (_pendingRename) {
            NSDictionary *d=self.device;
            if (![_pendingRename[@"uid"] isEqual:_uid] || ![_pendingRename[@"key"] isEqual:d[@"key"]] ||
                ![_pendingRename[@"search"] isEqual:_search.stringValue]) _pendingRename=nil;
            else if ([_pendingRename[@"name"] isEqual:d[@"name"]]) {
                if (_waiting) { [self validate]; return; }
                if (!matchesSearch(d,_search.stringValue)) _search.stringValue=@"";
                _pendingRename=nil;
            }
        }
        if (renameReply || ![previous[@"rows"] isEqual:next[@"rows"]] || ![previous[@"kinds"] isEqual:next[@"kinds"]]) {
            if (_settings && !_kindKey) _kindKey=self.device[@"key"];
            BOOL changedKind=!_settings && _kindKey && !self.kind;
            if (changedKind) {
                // Never replace a disappearing pin action with a saved creation draft.
                _kindKey=nil;
                _uid=nil;
                _existing=YES;
                _search.stringValue=@"";
            }
            [self reload];
            if (_settings) {
                NSDictionary *d=self.device;
                if (_base!=d && ![_base isEqual:d]) {
                    BOOL changed=![_base[@"uid"] isEqual:_uid] || ![_base[@"key"] isEqual:d[@"key"]] ||
                        ![_base[@"declarationHash"]?:NSNull.null isEqual:d[@"declarationHash"]?:NSNull.null] ||
                        ![_base[@"owner_epoch"]?:NSNull.null isEqual:d[@"owner_epoch"]?:NSNull.null];
                    NSDictionary *oldRoutes=_base[@"routing"], *routes=d[@"routing"];
                    BOOL routeChange=(oldRoutes || routes) &&
                        (![oldRoutes[@"editors"] isEqual:routes[@"editors"]] ||
                         ![(oldRoutes[@"limit"]?:NSNull.null) isEqual:(routes[@"limit"]?:NSNull.null)]);
                    BOOL pristine=!oldRoutes && !_panelContainer && !_editedText.count && self.values && !self.values.count;
                    if (changed || routeChange || pristine || [d[@"hasSettings"] boolValue]!=[_base[@"hasSettings"] boolValue]) {
                        [self renderFields];
                    } else if (_panelContainer || routes) {
                        _base=d;
                        _titleField.stringValue=str(d[@"name"]);
                        _titleField.toolTip=_titleField.stringValue;
                    }
                }
            }
            // List queries can finish while a new device is being edited.
            // Preserve incomplete values too, not only validated payloads.
            NSDictionary *draft=(!_settings && !changedKind && !_uid)?_inputs:nil;
            NSString *focusedKey=nil;
            NSRange selection=NSMakeRange(0,0);
            for (NSString *key in draft) {
                NSText *editor=[draft[key] currentEditor];
                if (editor) { focusedKey=key; selection=editor.selectedRange; break; }
            }
            // Inventory progress and error notices do not change the form schema.
            NSMutableDictionary *before=[findRow(previous[@"kinds"],@"key",_kindKey) mutableCopy];
            NSMutableDictionary *after=self.kind.mutableCopy;
            [before removeObjectForKey:@"notice"];
            [after removeObjectForKey:@"notice"];
            if (!_settings && (changedKind || (_uid && ![_base isEqual:self.device]) ||
                (before!=after && ![before isEqual:after]) ||
                (!_settings && _existing && !_uid && _base))) {
                NSSet *edited=_editedText;
                [self renderFields];
                for (NSString *key in draft) {
                    NSControl *old=draft[key], *next=_inputs[key];
                    if (!next || old.class!=next.class) continue;
                    if ([edited containsObject:key]) [_editedText addObject:key];
                    if ([old isKindOfClass:NSPopUpButton.class]) {
                        NSMenuItem *item=[(NSPopUpButton *)old selectedItem];
                        if (item.tag==-1) [(NSPopUpButton *)next selectItemWithTag:-1];
                        else if (item) [(NSPopUpButton *)next selectItemWithTitle:item.title];
                    }
                    else if ([old isKindOfClass:NSSwitch.class]) [(NSSwitch *)next setState:[(NSSwitch *)old state]];
                    else next.objectValue=old.objectValue;
                }
                if (focusedKey && _inputs[focusedKey] && [self.window makeFirstResponder:_inputs[focusedKey]]) {
                    NSText *editor=[_inputs[focusedKey] currentEditor];
                    if (NSMaxRange(selection)<=editor.string.length) editor.selectedRange=selection;
                }
            }
        }
    }
    [self validate];
    [self inspectInventory];
}
- (void)inspectInventory {
    if ((_settings && !_manager) || ![self.state[@"connected"] boolValue] || [self.state[@"blocked"] boolValue]) return;
    // Inspect even hidden kinds so saved devices can become available.
    for (NSDictionary *k in (self.state[@"inventoryKinds"]?:self.state[@"kinds"])) {
        if (![k[@"inspect"] boolValue]) continue;
        NSString *provider=k[@"key"][0];
        if ([_inspected containsObject:provider]) continue;
        [_inspected addObject:provider];
        [self emit:@"inspect" value:@{@"provider":provider}];
    }
}
@end

// Borrowed only during a synchronous main-thread render. A fresh container
// is allocated for every binding, even when returning to the same UID.
static __weak ARDeviceForm *managerForm,*settingsForm;
void *ARManagerPanel(const char **uid, int individual) {
    ARDeviceForm *form=individual?settingsForm:managerForm;
    NSView *view=form.panelContainer;
    if (!view || form.closing || !form.window.visible || !form.uid.length ||
        ![form.state[@"connected"] boolValue]) return NULL;
    *uid=form.uid.UTF8String;
    return (__bridge void *)view;
}
void ARFormsSync(NSDictionary *forms,NSWindow *main) {
    if (![forms isKindOfClass:NSDictionary.class] || !main) return;
    static NSMutableDictionary<NSString *,ARTools *> *windows;
    if (!windows) windows=[NSMutableDictionary dictionary];
    static NSArray *reported;
    ARDeviceForm *owner=nil;
    NSMutableSet *delivered=[NSMutableSet set];
    for (NSString *key in forms) {
        NSDictionary *reply=forms[key][@"reply"];
        if ([reply isKindOfClass:NSDictionary.class] && str(reply[@"error"]).length && reply[@"cause"])
            [delivered addObject:reply[@"cause"]];
        ARTools *tool=windows[key];
        if (!tool) { tool=[@[@"devices",@"virtuals",@"device_settings"] containsObject:key]?[ARDeviceForm new]:[ARTools new]; tool.key=key; windows[key]=tool; }
        if ([key isEqual:@"devices"]) managerForm=(ARDeviceForm *)tool;
        if ([key isEqual:@"device_settings"]) settingsForm=(ARDeviceForm *)tool;
        [tool show:forms[key] main:main];
        if ([tool isKindOfClass:ARDeviceForm.class] && !tool.closing &&
            (!owner || tool.window.keyWindow ||
             (!owner.window.keyWindow && [tool.state[@"serial"] unsignedLongLongValue]>[owner.state[@"serial"] unsignedLongLongValue])))
            owner=(ARDeviceForm *)tool;
    }
    // All device windows share one inventory. Report each new outage once.
    if (!owner || ![owner.state[@"connected"] boolValue]) return;
    NSArray *failures=owner.state[@"failures"], *causes=owner.state[@"failureKeys"];
    NSMutableArray *fresh=[NSMutableArray array];
    for (NSUInteger i=0;i<failures.count;i++) {
        id cause=i<causes.count ? causes[i] : failures[i];
        if (![reported containsObject:cause] && ![delivered containsObject:cause]) [fresh addObject:failures[i]];
    }
    reported=causes ?: failures;
    if (fresh.count) [owner showFailure:[fresh componentsJoinedByString:@"\n"]];
}
