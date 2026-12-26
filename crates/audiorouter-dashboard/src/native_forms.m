// The three reusable AppKit work windows do not own a second IPC client.
// Selection changes are submitted with the identity of the displayed snapshot.
#import <AppKit/AppKit.h>
extern void AREmit(NSDictionary *event);

@interface ARToolsView : NSView
@end
@implementation ARToolsView
- (BOOL)isFlipped { return YES; }
@end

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
@property NSTextField *message,*zoomLabel,*status;
@property NSPopUpButton *rate,*buffer;
@property NSButton *lock,*reset,*align,*create,*edit;
@property ARScale *scale;
@property NSSegmentedControl *tabs;
@property NSView *virtuals, *existing, *creation;
@property NSPopUpButton *device, *channels;
@property NSTextField *manual, *draft;
@property NSButton *add;
@property NSString *creating;
@property NSScrollView *list,*reader;
@property NSTableView *table;
@property NSTextView *details;
@property NSArray *rows;
@property BOOL closing;
- (void)validateDeviceForm;
@end

@implementation ARTools
- (void)emit:(NSString *)op value:(id)value {
    if (!_state) return;
    AREmit(@{@"forms":@YES, @"window":_key, @"serial":_state[@"serial"],
        @"op":op, @"value":value?:[NSNull null], @"rev":_state[@"rev"],
        @"inventory":_state[@"inventory"], @"done":(_scale.trackingValue ? @NO : @YES)});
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
    text(p,title,36,y+4,138);
    NSPopUpButton *button=[[NSPopUpButton alloc]initWithFrame:NSMakeRect(174,y,p.bounds.size.width-198,26) pullsDown:NO];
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
    if (frames) [items addObject:@{@"label":@"その他…",@"id":@"custom"}];
    [self populate:button items:items selected:[values indexOfObject:n]];
}
- (void)buildSettings:(NSView *)p {
    heading(p,@"オーディオ",22);
    _rate=[self menu:@"sample_rate" label:@"サンプルレート" parent:p y:50];
    _buffer=[self menu:@"buffer_size" label:@"バッファサイズ" parent:p y:85];
    note(p,@"変更時に音が一時的に途切れる場合があります。",36,118,398);
    separator(p,150);
    heading(p,@"配線図",169);
    _lock=[NSButton checkboxWithTitle:@"機器の位置を固定" target:self action:@selector(fire:)];
    _lock.identifier=@"lock";
    _lock.frame=NSMakeRect(34,200,192,22);
    [p addSubview:_lock];
    _align=[self button:@"align" label:@"配置をリセット" parent:p frame:NSMakeRect(289,196,138,30)];
    text(p,@"拡大率",36,246,68);
    _scale=[[ARScale alloc]initWithFrame:NSMakeRect(100,241,159,26)];
    _scale.minValue=70;
    _scale.maxValue=160;
    _scale.accessibilityLabel=@"配線図の拡大率";
    _scale.identifier=@"zoom";
    _scale.target=self;
    _scale.action=@selector(fire:);
    [p addSubview:_scale];
    _zoomLabel=text(p,@"",263,246,49);
    _zoomLabel.alignment=NSTextAlignmentRight;
    _reset=[self button:@"zoom" label:@"等倍" parent:p frame:NSMakeRect(330,239,97,30)];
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
        col.title=detail?(dx?@"状態":@"チャンネル数"):(dx?@"接続":@"仮想デバイス");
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
    NSString *s=row[col.identifier] ?: (detail?[NSString stringWithFormat:@"%@ ch",row[@"channels"]]:row[@"name"]);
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
- (void)tableViewSelectionDidChange:(NSNotification *)note { [self validateDeviceForm]; }
- (void)openRow:(id)sender {
    NSInteger n=_table.selectedRow;
    if (n<0||n>=_rows.count) return;
    if ([_key isEqual:@"diagnostics"]) [self emit:@"route" value:@(n)];
    else [self emit:@"edit" value:_rows[n][@"id"]];
}
- (void)buildVirtuals:(NSView *)p {
    [self makeTabs:@[@"既存のデバイス",@"仮想デバイスを作成"] parent:p];
    NSRect body=NSMakeRect(0,58,p.bounds.size.width,126);
    _existing=[[ARToolsView alloc]initWithFrame:body];
    _creation=[[ARToolsView alloc]initWithFrame:body];
    [p addSubview:_existing];
    [p addSubview:_creation];
    _device=[self menu:@"choose" label:@"デバイス" parent:_existing y:1];
    _manual=[[NSTextField alloc]initWithFrame:NSMakeRect(36,38,440,24)];
    _manual.placeholderString=@"未接続のデバイス名を入力";
    _manual.accessibilityLabel=@"未接続のデバイス名";
    _manual.delegate=self;
    [_existing addSubview:_manual];
    _add=[self button:@"pin" label:@"追加" parent:_existing frame:NSMakeRect(373,82,106,32)];
    note(_existing,@"追加後、端子をドラッグして接続できます。",36,89,329);
    text(_creation,@"デバイス名",36,4,120);
    _draft=[[NSTextField alloc]initWithFrame:NSMakeRect(175,1,299,24)];
    _draft.placeholderString=@"例：配信用ミックス";
    _draft.accessibilityLabel=@"デバイス名";
    _draft.delegate=self;
    [_creation addSubview:_draft];
    _channels=[self menu:@"channels" label:@"チャンネル数" parent:_creation y:37];
    _channels.action=NULL;
    for (int n=1;n<=16;n++) [_channels addItemWithTitle:[NSString stringWithFormat:@"%d ch",n]];
    [_channels selectItemAtIndex:1];
    _create=[self button:@"create" label:@"作成して追加" parent:_creation frame:NSMakeRect(343,82,136,32)];
    note(_creation,@"macOS に仮想デバイスを作成します。",36,89,295);
    separator(p,184);
    _virtuals=[[ARToolsView alloc]initWithFrame:NSMakeRect(0,193,p.bounds.size.width,188)];
    [p addSubview:_virtuals];
    heading(_virtuals,@"作成済みの仮想デバイス",9);
    _edit=[self button:@"edit" label:@"編集…" parent:_virtuals frame:NSMakeRect(389,1,92,30)];
    _edit.enabled=NO;
    [self makeList:_virtuals frame:NSMakeRect(24,39,452,112) diagnostics:NO];
    _status=note(_virtuals,@"",24,157,452);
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
- (NSString *)validDeviceName:(NSTextField *)field {
    NSString *name=[field.stringValue stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
    if (!name.length || [name lengthOfBytesUsingEncoding:NSUTF8StringEncoding]>(field==_draft?127:512) ||
        [name rangeOfCharacterFromSet:NSCharacterSet.controlCharacterSet].location!=NSNotFound) return nil;
    return name;
}
- (void)validateDeviceForm {
    if (!_virtuals) return;
    BOOL ready=[_state[@"connected"] boolValue] && ![_state[@"blocked"] boolValue] && !_creating;
    BOOL writable=ready && !str(_state[@"virtualError"]).length;
    _edit.enabled=writable && _table.selectedRow>=0;
    _device.enabled=_manual.enabled=_draft.enabled=_channels.enabled=ready;
    _add.enabled=ready && !_existing.hidden && (_device.indexOfSelectedItem>0 || [self validDeviceName:_manual]);
    NSString *name=[self validDeviceName:_draft];
    BOOL duplicate=NO;
    for (NSDictionary *d in _rows) if ([d[@"name"] isEqual:name]) duplicate=YES;
    _create.enabled=writable && !_creation.hidden && name && !duplicate;
    NSString *error=duplicate && !_creation.hidden?@"同じ名前の仮想デバイスがあります。":str(_state[@"message"]);
    _message.stringValue=error;
    _message.toolTip=error;
    _status.hidden=error.length>0;
    CGFloat height=error.length || _status.stringValue.length ? 112 : 132;
    [_list setFrameSize:NSMakeSize(NSWidth(_list.frame),height)];
}
- (void)controlTextDidChange:(NSNotification *)note {
    [self validateDeviceForm];
}
- (void)selectPage:(id)sender {
    if (_virtuals) {
        _existing.hidden=_tabs.selectedSegment!=0;
        _creation.hidden=!_existing.hidden;
        _manual.hidden=_device.indexOfSelectedItem>0;
        _add.keyEquivalent=_existing.hidden?@"":@"\r";
        _create.keyEquivalent=_creation.hidden?@"":@"\r";
        [self validateDeviceForm];
        if (sender) [_window makeFirstResponder:_existing.hidden?_draft:_device];
    }
    if (_reader) {
        _list.hidden=_tabs.selectedSegment!=0;
        _reader.hidden=!_list.hidden;
        NSRect readingArea=_list.frame;
        if (!_message.stringValue.length) readingArea.size.height+=24;
        _reader.frame=readingArea;
        _status.hidden=_list.hidden || _message.stringValue.length;
        NSString *body=_tabs.selectedSegment==1?_state[@"draft"]:_state[@"logs"];
        if (!body.length) body=@"ログはありません。";
        if (![_details.string isEqual:body]) _details.string=body;
    }
}
- (void)fire:(NSControl *)sender {
    NSString *op=sender.identifier;
    if ([op isEqual:@"choose"]) {
        [self selectPage:nil];
        if (!_manual.hidden) [_window makeFirstResponder:_manual];
        return;
    }
    if ([op isEqual:@"pin"] || [op isEqual:@"create"]) {
        BOOL create=[op isEqual:@"create"];
        NSDictionary *item=_device.selectedItem.representedObject;
        if (!create && item[@"id"]) {
            [self emit:op value:item];
            [_window close];
            return;
        }
        NSTextField *field=create?_draft:_manual;
        NSString *name=[self validDeviceName:field];
        if (!name || !sender.enabled) return;
        if (create) {
            _creating=name;
            [self validateDeviceForm];
        }
        [self emit:op value:@{@"name":name,@"channels":@(_channels.indexOfSelectedItem+1)}];
        if (!create) [_window close];
        return;
    }
    if ([op isEqual:@"edit"]) { [self openRow:nil]; return; }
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
        _align.enabled=![s[@"aligned"] boolValue];
        if (!_scale.trackingValue) {
            _scale.integerValue=[s[@"zoom"] integerValue];
            _zoomLabel.stringValue=[NSString stringWithFormat:@"%@%%",s[@"zoom"]];
            _reset.enabled=_scale.integerValue!=100;
        }
    }
    if (_virtuals && force) {
        id old=[_device.selectedItem.representedObject objectForKey:@"id"];
        NSArray *items=[@[@{@"label":@"一覧から選択、または名前を入力"}] arrayByAddingObjectsFromArray:s[@"choices"]];
        NSInteger selected=0;
        for (NSUInteger i=1;i<items.count;i++) if ([items[i][@"id"] isEqual:old]) selected=i;
        [self populate:_device items:items selected:selected];
        _create.enabled=!str(s[@"virtualError"]).length && [s[@"connected"] boolValue];
        _status.stringValue=str(s[@"virtualError"]).length?s[@"virtualError"]:([s[@"virtual"] count]?@"":@"作成済みの仮想デバイスはありません。");
    }
    if (_table) {
        NSArray *data=_virtuals?s[@"virtual"]:s[@"routes"];
        if (![_rows isEqual:data]) {
            id old=_table.selectedRow>=0 && _table.selectedRow<_rows.count ? _rows[_table.selectedRow][@"id"]:nil;
            _rows=data;
            [_table deselectAll:nil];
            [_table reloadData];
            if (old) for (NSUInteger n=0;n<_rows.count;n++) if ([_rows[n][@"id"] isEqual:old])
                [_table selectRowIndexes:[NSIndexSet indexSetWithIndex:n] byExtendingSelection:NO];
        }
        if (_reader) _status.stringValue=str(s[@"status"]).length?s[@"status"]:(_rows.count?@"ダブルクリックで接続の詳細を表示します。":@"接続はありません。");
        _status.toolTip=_status.stringValue;
    }
    _message.stringValue=str(s[@"message"]);
    _message.toolTip=_message.stringValue;
    [self selectPage:nil];
}
- (void)show:(NSDictionary *)next main:(NSWindow *)main {
    BOOL request=![_state[@"serial"] isEqual:next[@"serial"]];
    if (_closing && !request) return;
    if (!_window) {
        BOOL dx=[_key isEqual:@"diagnostics"], virtuals=[_key isEqual:@"virtuals"];
        NSRect frame=NSMakeRect(0,0,dx?640:virtuals?500:450,dx?272:virtuals?378:306);
        NSWindowStyleMask mask=NSWindowStyleMaskTitled|NSWindowStyleMaskClosable|NSWindowStyleMaskMiniaturizable;
        if (dx) mask|=NSWindowStyleMaskResizable;
        _window=[[ARToolWindow alloc]initWithContentRect:frame styleMask:mask backing:NSBackingStoreBuffered defer:NO];
        _window.identifier=[@"ar." stringByAppendingString:_key];
        _window.title=dx?@"診断とログ":virtuals?@"デバイスを追加":@"設定";
        _window.releasedWhenClosed=NO;
        _window.delegate=self;
        if (dx) _window.contentMinSize=NSMakeSize(452,240);
        NSView *content=[[ARToolsView alloc]initWithFrame:frame];
        _window.contentView=content;
        if (dx) [self buildDiagnostics:content];
        else if (virtuals) [self buildVirtuals:content];
        else [self buildSettings:content];
        _message=note(content,@"",24,frame.size.height-28,frame.size.width-48);
        _message.autoresizingMask=NSViewWidthSizable|NSViewMinYMargin;
        _message.textColor=NSColor.systemRedColor;
        NSRect bounds=main.screen.visibleFrame;
        CGFloat x=NSMidX(main.frame)-frame.size.width/2;
        CGFloat y=NSMidY(main.frame)+frame.size.height/2;
        [_window setFrameTopLeftPoint:NSMakePoint(MAX(NSMinX(bounds),MIN(x,NSMaxX(bounds)-frame.size.width)),MIN(NSMaxY(bounds),y))];
    }
    BOOL force=request;
    for (NSString *field in @[@"engine",@"virtual",@"virtualError",@"choices",@"connected"]) {
        if (next[field] && ![next[field] isEqual:_state[field]]) {force=YES; break;}
    }
    _state=next;
    if (request) {
        _closing=NO;
        if (_virtuals) {
            _tabs.selectedSegment=0;
            _creating=nil;
            _manual.stringValue=@"";
            _draft.stringValue=@"";
            [_channels selectItemAtIndex:1];
            [_device selectItemAtIndex:-1];
        }
        NSString *page=next[@"page"];
        if (_reader) _tabs.selectedSegment=[page isEqual:@"changes"]?1:[page isEqual:@"log"]?2:0;
    }
    [self updateControls:force];
    if (_creating && [_creating isEqual:next[@"created"]]) {
        _creating=nil;
        _draft.stringValue=@"";
        [_window close];
        return;
    }
    if (_creating && str(next[@"message"]).length) {
        _creating=nil;
        [self validateDeviceForm];
    }
    if (request) {
        if (_window.miniaturized) [_window deminiaturize:nil];
        [_window makeKeyAndOrderFront:nil];
    }
}
@end

void ARFormsSync(NSDictionary *forms,NSWindow *main) {
    if (![forms isKindOfClass:NSDictionary.class] || !main) return;
    static NSMutableDictionary<NSString *,ARTools *> *windows;
    if (!windows) windows=[NSMutableDictionary dictionary];
    for (NSString *key in forms) {
        ARTools *tool=windows[key];
        if (!tool) { tool=[ARTools new]; tool.key=key; windows[key]=tool; }
        [tool show:forms[key] main:main];
    }
}
