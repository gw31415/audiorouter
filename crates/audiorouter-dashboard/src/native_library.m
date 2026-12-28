// One nonmodal editor. Keep text and undo state local across dashboard polls.
// Serialize commands; ignore replies that belong to another edit session.
#import <AppKit/AppKit.h>
#import "patch_canvas.h"

// The compact view is a read-only projection. All edits go through the
// separate draft, including when opened by clicking this preview.
@interface ARPatchPreview : ARPatchCanvas
@property (copy) void (^openPatch)(void);
@end
@implementation ARPatchPreview
- (void)mouseDown:(NSEvent *)event { if (_openPatch) _openPatch(); }
- (void)mouseDragged:(NSEvent *)event {}
- (void)mouseUp:(NSEvent *)event {}
- (void)rightMouseDown:(NSEvent *)event {}
- (NSMenu *)menuForEvent:(NSEvent *)event {return nil;}
- (BOOL)acceptsFirstResponder {return NO;}
@end
extern void AREmit(NSDictionary *event);

@interface ARLibrary : NSObject <NSWindowDelegate,NSTextViewDelegate,NSTextFieldDelegate>
@property NSWindow *window;
@property NSArray<NSView *> *advanced,*routing;
@property NSArray *templates;
@property NSButton *create,*retry,*reload;
@property NSTextField *heading,*publicationHint,*empty;
@property NSDictionary *pendingGraph,*catalog;
@property BOOL wasPublished,quick,editAfterRead,creating;
@property ARPatchPreview *diagram;
@property NSScrollView *drawing;
@property NSButton *openPatch,*toggle;
@property NSTextField *hint;
@property BOOL patchActive;
@property NSPopUpButton *parameter,*virtuals,*paths,*routes,*position,*kind;
@property NSTextField *number,*name,*gain,*instance,*scope,*message;
@property NSButton *edit,*publish,*disconnect,*restore,*save,*apply,*remove,*erase;
@property NSTextView *source,*preview;
@property NSScrollView *parameters;
@property NSDictionary *snapshot,*doc;
@property NSMutableDictionary<NSString *,NSTextField *> *fields;
@property NSString *token,*original,*path;
@property BOOL busy;
@end

@implementation ARLibrary
- (NSTextField *)label:(NSString *)title x:(CGFloat)x y:(CGFloat)y width:(CGFloat)w {
    NSTextField *f=[NSTextField labelWithString:title];
    f.frame=NSMakeRect(x,y,w,20);
    f.lineBreakMode=NSLineBreakByTruncatingMiddle;
    [_window.contentView addSubview:f];
    return f;
}
- (NSTextField *)field:(NSString *)label x:(CGFloat)x y:(CGFloat)y width:(CGFloat)w {
    NSTextField *f=[NSTextField textFieldWithString:@""];
    f.frame=NSMakeRect(x,y,w,24);
    f.placeholderString=label;
    f.accessibilityLabel=label;
    [_window.contentView addSubview:f];
    return f;
}
- (NSButton *)button:(NSString *)name op:(NSString *)op x:(CGFloat)x y:(CGFloat)y width:(CGFloat)w {
    NSButton *b=[NSButton buttonWithTitle:name target:self action:@selector(click:)];
    b.identifier=op;
    b.frame=NSMakeRect(x+4,y,w-8,32);
    [_window.contentView addSubview:b];
    return b;
}
- (NSPopUpButton *)popup:(NSString *)name x:(CGFloat)x y:(CGFloat)y width:(CGFloat)w {
    NSPopUpButton *p=[[NSPopUpButton alloc]initWithFrame:NSMakeRect(x,y,w,28) pullsDown:NO];
    p.identifier=name;
    p.accessibilityLabel=name;
    p.target=self;
    p.action=@selector(click:);
    [_window.contentView addSubview:p];
    return p;
}
- (NSScrollView *)scroll:(NSRect)frame {
    NSScrollView *s=[[NSScrollView alloc]initWithFrame:frame];
    s.borderType=NSBezelBorder;
    s.hasVerticalScroller=YES;
    [_window.contentView addSubview:s];
    return s;
}
- (NSTextView *)text:(NSString *)label frame:(NSRect)frame editable:(BOOL)edit {
    NSScrollView *s=[self scroll:frame];
    NSTextView *v=[[NSTextView alloc]initWithFrame:(NSRect){NSZeroPoint,s.contentSize}];
    v.richText=NO;
    v.editable=edit;
    v.allowsUndo=edit;
    v.automaticQuoteSubstitutionEnabled=NO;
    v.automaticDashSubstitutionEnabled=NO;
    v.automaticTextReplacementEnabled=NO;
    v.automaticSpellingCorrectionEnabled=NO;
    v.font=edit?[NSFont monospacedSystemFontOfSize:12 weight:NSFontWeightRegular]:[NSFont systemFontOfSize:12];
    v.textContainerInset=NSMakeSize(5,6);
    v.verticallyResizable=YES;
    v.autoresizingMask=NSViewWidthSizable;
    v.textContainer.widthTracksTextView=YES;
    v.accessibilityLabel=label;
    s.documentView=v;
    return v;
}
- (instancetype)init {
    if (!(self=[super init])) return nil;
    _window=[[NSWindow alloc]initWithContentRect:NSMakeRect(0,0,850,598)
        styleMask:NSWindowStyleMaskTitled|NSWindowStyleMaskClosable|NSWindowStyleMaskMiniaturizable
        backing:NSBackingStoreBuffered defer:NO];
    _window.releasedWhenClosed=NO;
    _window.delegate=self;
    _window.title=@"複合デバイスのライブラリ";
    [_window center];
    [self label:@"複合 FX" x:20 y:555 width:75].font=[NSFont boldSystemFontOfSize:14];
    _paths=[self popup:@"ライブラリ" x:94 y:551 width:284];
    [self button:@"更新" op:@"refresh" x:382 y:549 width:75];
    _reload=[self button:@"設定を再読込…" op:@"reload" x:680 y:549 width:158];
    _reload.toolTip=@"保存した変更を含め、設定全体の差分を確認します。";
    _toggle=[self button:@"詳細設定…" op:@"toggle" x:466 y:549 width:131];
    _kind=[self popup:@"テンプレート" x:17 y:507 width:212];
    [_kind addItemsWithTitles:@[@"ゲイン",@"ゲイン → Koe",@"原音 ＋ Koe"]];
    _create=[self button:@"＋ 新規作成して編集" op:@"new" x:233 y:505 width:228];
    _openPatch=[self button:@"内部配線を編集…" op:@"patchOpen" x:14 y:56 width:245];
    _openPatch.bezelColor=NSColor.controlAccentColor;
    _heading=[self label:@"" x:20 y:466 width:434];
    _heading.font=[NSFont boldSystemFontOfSize:14];
    _retry=[self button:@"下書きを保存" op:@"save" x:260 y:56 width:200];
    NSRect area=NSMakeRect(20,96,434,356);
    _source=[self text:@"定義 TOML" frame:area editable:YES];
    _source.enclosingScrollView.hidden=YES;
    _drawing=[self scroll:area];
    _drawing.hasHorizontalScroller=YES;
    _drawing.allowsMagnification=YES;
    _drawing.minMagnification=0.35;
    _drawing.maxMagnification=2;
    _diagram=[[ARPatchPreview alloc]initWithFrame:(NSRect){NSZeroPoint,_drawing.contentSize}];
    _drawing.documentView=_diagram;
    __weak ARLibrary *owner=self;
    _diagram.openPatch=^{
        if (owner.source.string.length) [owner.openPatch performClick:nil];
        else [owner.create performClick:nil];
    };
    _hint=[self label:@"定義を選択するか、新規作成して配線を始めます。" x:26 y:260 width:420];
    _hint.alignment=NSTextAlignmentCenter;
    _hint.textColor=NSColor.secondaryLabelColor;
    _source.delegate=self;
    NSUInteger start=_window.contentView.subviews.count;
    _name=[self field:@"新規・複製先 ID（任意）" x:20 y:471 width:178];
    _gain=[self field:@"Gain" x:205 y:471 width:55];
    _gain.stringValue=@"0";
    [self label:@"dB" x:266 y:471 width:30];
    [self button:@"複製" op:@"copy" x:290 y:467 width:80];
    _erase=[self button:@"削除…" op:@"delete" x:370 y:467 width:90];
    _erase.contentTintColor=NSColor.systemRedColor;
    [self button:@"＋ Gain" op:@"addGain" x:14 y:430 width:123];
    [self button:@"＋ Koe" op:@"addKoe" x:137 y:430 width:120];
    [self button:@"末尾の処理を削除" op:@"pop" x:262 y:430 width:198];
    _parameter=[self popup:@"定義の値" x:20 y:393 width:224];
    _number=[self field:@"値" x:249 y:395 width:69];
    _edit=[self button:@"定義に反映" op:@"edit" x:324 y:391 width:136];
    _edit.toolTip=@"ゲインまたはパラメーターの既定値を変更し、TOML を再生成します。コメントは保持されません。";
    [self button:@"定義を検証" op:@"validate" x:14 y:53 width:128];
    [self button:@"次の改訂" op:@"revise" x:142 y:53 width:129];
    _save=[self button:@"新しい版を保存" op:@"save" x:271 y:53 width:189];
    [self label:@"個体 ID" x:474 y:407 width:65];
    _instance=[self field:@"同じ入力で同じ ID を使うと共有" x:540 y:406 width:290];
    _instance.delegate=self;
    _preview=[self text:@"検証結果" frame:NSMakeRect(474,438,356,92) editable:NO];
    _source.enclosingScrollView.frame=NSMakeRect(20,96,434,289);
    _advanced=[_window.contentView.subviews subarrayWithRange:NSMakeRange(start,_window.contentView.subviews.count-start)];
    start=_window.contentView.subviews.count;
    [self label:@"接続先" x:474 y:373 width:70].font=[NSFont boldSystemFontOfSize:13];
    _routes=[self popup:@"接続先" x:530 y:369 width:304];
    _position=[self popup:@"処理位置" x:470 y:334 width:364];
    [_position addItemsWithTitles:@[@"入力 FX  ·  選択した線のゲイン・割り当て前",@"出力 FX  ·  全入力の合流後、リミッター前"]];
    _scope=[self label:@"" x:474 y:310 width:356];
    _scope.font=[NSFont systemFontOfSize:12];
    [self label:@"パラメーター" x:474 y:278 width:150].font=[NSFont boldSystemFontOfSize:13];
    _restore=[self button:@"適用中をリセット…" op:@"restore" x:570 y:272 width:145];
    [self button:@"既定値に戻す" op:@"reset" x:715 y:272 width:121];
    _parameters=[self scroll:NSMakeRect(474,172,356,96)];
    _remove=[self button:@"FX を外す…" op:@"remove" x:468 y:134 width:145];
    _apply=[self button:@"選んだ FX を挿入…" op:@"apply" x:613 y:134 width:223];
    _apply.bezelColor=NSColor.controlAccentColor;
    _publicationHint=[self label:@"" x:474 y:98 width:356];
    _publicationHint.font=[NSFont systemFontOfSize:12];
    _publish=[self button:@"公開…" op:@"publish" x:673 y:55 width:67];
    _disconnect=[self button:@"送信解除…" op:@"disconnect" x:740 y:55 width:98];
    _virtuals=[self popup:@"VirtualMix 公開先" x:470 y:56 width:200];
    _routing=[_window.contentView.subviews subarrayWithRange:NSMakeRange(start,_window.contentView.subviews.count-start)];
    _empty=[self label:@"テンプレートを選んで「新規作成して編集」を押すと、パッチベイで処理を追加・接続できます。" x:474 y:230 width:350];
    _empty.stringValue=@"1　左のテンプレートから配線を選びます。\n\n2　「新規作成して編集」でパッチベイに入り、端子をつなぎます。\n\n3　保存したら、適用する接続先を選びます。";
    _empty.frame=NSMakeRect(480,238,340,180);
    _empty.maximumNumberOfLines=9;
    _empty.lineBreakMode=NSLineBreakByWordWrapping;
    _empty.textColor=NSColor.secondaryLabelColor;
    _message=[self label:@"" x:20 y:18 width:810];
    [self clear];
    return self;
}
- (void)status:(NSString *)text error:(BOOL)error {
    _message.textColor=error?NSColor.systemRedColor:NSColor.secondaryLabelColor;
    _message.stringValue=text;
    _message.toolTip=text;
}
- (void)updatePathTitles:(BOOL)advanced {
    NSMutableSet *seen=[NSMutableSet set];
    for (NSMenuItem *item in _paths.itemArray) {
        NSString *path=item.representedObject;
        if (!path) continue;
        NSString *stem=path.lastPathComponent.stringByDeletingPathExtension;
        NSRange dash=[stem rangeOfString:@"-" options:NSBackwardsSearch];
        if (dash.location!=NSNotFound) {
            NSString *name=[stem substringToIndex:dash.location];
            item.hidden=!advanced && [seen containsObject:name] && ![path isEqual:_path];
            item.title=advanced?stem:([seen containsObject:name]?[name stringByAppendingString:@"（以前の版）"]:name);
            [seen addObject:name];
            item.toolTip=stem;
        }
    }
    [_paths synchronizeTitleAndSelectedItem];
}
- (void)showSummary:(BOOL)advanced {
    _preview.string=_doc[@"invalid"]?:(![_doc[@"source"] isEqual:_source.string]?@"「定義を検証」で配線と遅延を確認してください。":
        (advanced?_doc[@"summary"]:(_doc[@"description"]?:_doc[@"summary"])))?:@"";
    [_preview scrollRangeToVisible:NSMakeRange(0,0)];
}
- (void)showSource:(BOOL)source {
    _source.enclosingScrollView.hidden=!source;
    _toggle.title=source?@"配線図に戻る":@"詳細設定…";
    for (NSView *view in _advanced) view.hidden=!source;
    _drawing.hidden=source;
    _heading.hidden=source;
    [self showSummary:source];
    [self updatePathTitles:source];
    NSInteger index=_kind.indexOfSelectedItem;
    BOOL demo=!_source.string.length && index>=0 && index<_templates.count;
    NSDictionary *g=demo?_templates[index]:_doc[@"graph"];
    BOOL ready=demo || (g && [_doc[@"source"] isEqual:_source.string]);
    _hint.hidden=source || ready;
    _hint.stringValue=_source.string.length?@"詳細設定で定義を検証すると配線図を更新できます。":@"ここに内部配線が表示されます";
    _diagram.hidden=!ready;
    [self updateButtons];
    if (!ready || source) return;
    _drawing.magnification=1;
    _diagram.positions=[NSMutableDictionary dictionary];
    _diagram.graph=g;
    [_diagram refresh];
    _drawing.magnification=MAX(0.40,MIN(1.,_drawing.contentSize.width / MAX(1.,_diagram.frame.size.width)));
    [_diagram scrollPoint:NSZeroPoint];
}
- (NSArray *)knownPaths {
    NSMutableArray *paths=[NSMutableArray array];
    for (NSMenuItem *item in _paths.itemArray) if (item.representedObject) [paths addObject:item.representedObject];
    return paths;
}
- (NSString *)newID {
    if (_name.stringValue.length) return _name.stringValue;
    NSArray *paths=self.knownPaths;
    for (NSUInteger i=1;;i++) {
        NSString *key=[NSString stringWithFormat:@"fx%lu",(unsigned long)i];
        NSString *prefix=[NSString stringWithFormat:@"composites/%@-",key];
        BOOL used=[_doc[@"id"] isEqual:key];
        for (NSString *path in paths) if ([path hasPrefix:prefix]) { used=YES;break; }
        if (!used) return key;
    }
}
- (void)beginPatch:(NSDictionary *)reply {
    _catalog=reply[@"catalog"];
    _wasPublished=[self.knownPaths containsObject:_doc[@"path"]?:@""] || _doc[@"hash"]!=nil;
    _patchActive=YES;
    [_window orderOut:nil];
    AREmit(@{@"library":@YES,@"op":@"beginInternal",@"graph":reply[@"graph"],@"catalog":_catalog,
        @"skipped":reply[@"skipped"]?:@0});
}
- (BOOL)dirty {return _pendingGraph || ![_source.string isEqual:_original?:@""];}
- (BOOL)windowShouldClose:(NSWindow *)sender {
    if (_busy || _patchActive) return NO;
    if (!self.dirty) return YES;
    [self confirm:@"保存していない変更を破棄しますか？" detail:@"ライブラリ上の定義に変更はありません。" action:@"破棄" then:^{
        self.original=self.source.string;
        [self.window close];
        [self clear];
    }];
    return NO;
}
- (void)confirm:(NSString *)title detail:(NSString *)detail action:(NSString *)action then:(void(^)(void))done {
    NSAlert *a=[NSAlert new];
    a.messageText=title;
    a.informativeText=detail;
    [a addButtonWithTitle:action];
    [a addButtonWithTitle:@"キャンセル"];
    [a beginSheetModalForWindow:_window completionHandler:^(NSModalResponse result){
        if (result==NSAlertFirstButtonReturn) done();
    }];
}
- (NSDictionary *)route {
    NSInteger i=_routes.indexOfSelectedItem;
    return i>=0 && i<[(NSArray *)_snapshot[@"routes"] count]?_snapshot[@"routes"][i]:nil;
}
- (NSString *)side {return _position.indexOfSelectedItem==1?@"output":@"input";}
- (NSDictionary *)current {return self.route[self.side];}
- (NSArray *)affected:(BOOL)remove {
    NSMutableArray *targets=[NSMutableArray array];
    for (NSDictionary *r in _snapshot[@"routes"]) {
        BOOL shared=[self.side isEqual:@"output"]?[r[@"to"] isEqual:self.route[@"to"]]:
            (!remove && [r[@"from"] isEqual:self.route[@"from"]] && [r[@"input"][@"id"] isEqual:_instance.stringValue]);
        if (r==self.route || shared) [targets addObject:r[@"title"]];
    }
    return targets;
}
- (void)updateButtons {
    BOOL existing=[self.current[@"id"] isKindOfClass:NSString.class];
    BOOL clean=_doc && [_source.string isEqual:_doc[@"source"]] && !_doc[@"invalid"];
    BOOL advanced=!_source.enclosingScrollView.hidden;
    BOOL empty=!_source.string.length;
    BOOL actionable=existing || [self.route[@"input"][@"id"] isKindOfClass:NSString.class] || [self.route[@"output"][@"id"] isKindOfClass:NSString.class];
    _empty.hidden=advanced || !empty || actionable;
    for (NSView *view in _routing) view.hidden=!_empty.hidden;
    _preview.enclosingScrollView.hidden=!advanced && empty;
    _preview.enclosingScrollView.frame=advanced?NSMakeRect(474,438,356,92):NSMakeRect(474,408,356,122);
    _heading.stringValue=empty?@"配線のプレビュー":(_doc[@"id"]?:@"編集中");
    _paths.hidden=empty && _paths.numberOfItems<2;
    _create.bezelColor=empty?NSColor.controlAccentColor:nil;
    _create.enabled=!_busy;
    _reload.hidden=!advanced;
    _openPatch.hidden=advanced || empty;
    _retry.hidden=advanced || empty || (_doc[@"hash"] && clean);
    _retry.enabled=!_busy && !_pendingGraph;
    _toggle.enabled=!_busy && !_pendingGraph;
    _apply.title=existing?@"選んだ FX に交換…":@"選んだ FX を挿入…";
    _publicationHint.stringValue=_virtuals.numberOfItems<2?@"公開するには VirtualMix を登録してください。":
        (![self.route[@"input"][@"id"] isKindOfClass:NSString.class]?@"入力 FX を挿入すると VirtualMix に公開できます。":
        ([self.route[@"output"][@"id"] isKindOfClass:NSString.class]?@"公開するには出力 FX を外してください。":@"適用中の入力 FX を他のアプリに公開"));
    for (NSView *view in _advanced) {
        if ([view isKindOfClass:NSButton.class] && view.identifier)
            ((NSButton *)view).enabled=!_busy && !empty;
    }
    _edit.enabled=!_busy && clean && _parameter.selectedItem.representedObject;
    _save.enabled=!_busy && _source.string.length>0 && (!_doc[@"hash"] || !clean);
    _apply.enabled=!_busy && !_pendingGraph && self.route && clean && _doc[@"hash"] && _instance.stringValue.length;
    _remove.enabled=!_busy && existing;
    _restore.enabled=!_busy && existing;
    _erase.enabled=!_busy && _doc[@"hash"] && !self.dirty;
    NSString *info=existing?(advanced?[NSString stringWithFormat:@"%@ · %@ r%@",self.current[@"id"],self.current[@"definition"],self.current[@"revision"]]:self.current[@"definition"]):@"未設定";
    _scope.stringValue=self.route?[NSString stringWithFormat:@"現在 %@　／ 適用先 %lu 本",info,(unsigned long)[self affected:NO].count]:@"配線を作成すると FX を適用できます";
    _scope.toolTip=[[self affected:NO] componentsJoinedByString:@"\n"];
    _publish.enabled=!_busy && _virtuals.selectedItem.representedObject && [self.route[@"input"][@"id"] isKindOfClass:NSString.class] && ![self.route[@"output"][@"id"] isKindOfClass:NSString.class];
    _publish.toolTip=@"入力 FX を適用済みで出力 FX のない接続から、登録済みの VirtualMix に送信します。";
    _disconnect.enabled=!_busy && _virtuals.selectedItem.representedObject;
    for (NSControl *c in @[_paths,_routes,_position,_virtuals]) c.enabled=!_busy;
    _source.editable=!_busy;
    _openPatch.enabled=!_busy && _source.string.length>0;
}
- (void)controlTextDidChange:(NSNotification *)n {[self updateButtons];}
- (void)textDidChange:(NSNotification *)n {
    _preview.string=@"「定義を検証」で配線と遅延を確認してください。";
    [self updateButtons];
}
- (void)controls:(BOOL)defaults {
    NSArray *controls=_doc[@"controls"];
    _fields=[NSMutableDictionary dictionary];
    NSSize size=_parameters.contentSize;
    CGFloat h=MAX(size.height,controls.count*28+8);
    NSView *view=[[NSView alloc]initWithFrame:NSMakeRect(0,0,size.width,h)];
    CGFloat y=h-30;
    BOOL same=[self.current[@"definition"] isEqual:_doc[@"id"]] && [self.current[@"revision"] isEqual:_doc[@"revision"]];
    NSDictionary *values=same && [self.current[@"values"] isKindOfClass:NSDictionary.class]?self.current[@"values"]:nil;
    for (NSDictionary *c in controls) {
        NSString *key=c[@"id"];
        NSString *s=[NSString stringWithFormat:@"%@   %@ ～ %@ %@",key,c[@"min"],c[@"max"],[c[@"unit"] isEqual:@"semitone"]?@"半音":c[@"unit"]];
        NSTextField *l=[NSTextField labelWithString:s];
        l.frame=NSMakeRect(9,y,235,20);
        l.lineBreakMode=NSLineBreakByTruncatingMiddle;
        l.toolTip=s;
        [view addSubview:l];
        NSNumber *number=defaults?c[@"default"]:values[key]?:c[@"default"];
        NSTextField *f=[NSTextField textFieldWithString:number.stringValue];
        f.accessibilityLabel=key;
        f.frame=NSMakeRect(247,y,75,24);
        [view addSubview:f];
        _fields[key]=f;
        y-=28;
    }
    if (!controls.count) {
        NSTextField *l=[NSTextField labelWithString:@"この定義に公開パラメーターはありません"];
        l.frame=NSMakeRect(10,y,320,20);
        [view addSubview:l];
    }
    _parameters.documentView=view;
    [view scrollPoint:NSMakePoint(0,h-size.height)];
    [self updateButtons];
}
- (void)choose {
    _instance.stringValue=[self.current[@"id"] isKindOfClass:NSString.class]?self.current[@"id"]:
        [NSString stringWithFormat:@"%@_%ld",self.side,(long)_routes.indexOfSelectedItem+1];
    [self controls:NO];
}
- (void)clear {
    _doc=nil;
    _pendingGraph=nil;
    _creating=NO;
    _source.string=@"";
    _original=@"";
    _preview.string=@"";
    _path=nil;
    [self selectPath];
    [self showSource:NO];
    [_parameter removeAllItems];
    _number.stringValue=@"";
    [_source.undoManager removeAllActions];
    [self controls:NO];
}
- (void)request:(NSString *)op extra:(NSDictionary *)extra {
    if (_busy) return;
    _token=NSUUID.UUID.UUIDString;
    _busy=YES;
    [self updateButtons];
    NSMutableDictionary *e=[@{@"library":@YES,@"op":op,@"token":_token} mutableCopy];
    [e addEntriesFromDictionary:extra];
    AREmit(e);
}
- (NSNumber *)number:(NSString *)s {
    NSScanner *scanner=[NSScanner scannerWithString:s];
    double value;
    if (![scanner scanDouble:&value] || !scanner.isAtEnd || !isfinite(value)) return nil;
    return @(value);
}
- (void)submit:(BOOL)remove {
    if (!self.route) return;
    NSMutableDictionary *args=[@{@"position":self.side,@"from":self.route[@"from"],@"to":self.route[@"to"],
        @"revision":_snapshot[@"revision"],@"selection":_snapshot[@"selection"],@"inventory":_snapshot[@"inventory"],
        @"index":@(_routes.indexOfSelectedItem)} mutableCopy];
    if (!remove) {
        NSMutableDictionary *values=[NSMutableDictionary dictionary];
        for (NSDictionary *c in _doc[@"controls"]) {
            NSString *key=c[@"id"];
            NSNumber *n=[self number:_fields[key].stringValue];
            if (!n || n.doubleValue<[c[@"min"] doubleValue] || n.doubleValue>[c[@"max"] doubleValue]) {
                [self status:[NSString stringWithFormat:@"%@ の範囲を確認してください。",key] error:YES];
                return;
            }
            values[key]=n;
        }
        args[@"values"]=values;
        args[@"instance"]=_instance.stringValue;
        args[@"source"]=_source.string;
    }
    NSArray *targets=[self affected:remove];
    NSString *summary=remove?@"処理を外すと加工前の音声が流れる場合があります。":_doc[@"summary"];
    NSString *warning=(!remove && [self.side isEqual:@"input"] && targets.count>1)?@"同じ個体 ID の全接続で処理と値を共有します。別の処理にするには ID を変更してください。":@"";
    NSString *detail=[NSString stringWithFormat:@"%@\n%@\n%@\n%@\n切り替え中に短い無音が生じることがあります。",_position.titleOfSelectedItem,[targets componentsJoinedByString:@"\n"],summary,warning];
    [self confirm:remove?@"FX を解除しますか？":@"FX を適用しますか？" detail:detail action:remove?@"解除":@"適用" then:^{
        [self request:remove?@"remove":@"apply" extra:args];
    }];
}
- (void)publish:(BOOL)disconnect {
    NSDictionary *v=_virtuals.selectedItem.representedObject;
    if (!v) return;
    NSMutableDictionary *args=[@{@"id":v[@"id"],@"uid":v[@"uid"],@"revision":_snapshot[@"revision"],
        @"selection":_snapshot[@"selection"],@"inventory":_snapshot[@"inventory"]} mutableCopy];
    NSString *scope=@"この登録先への AudioRouter の送信をすべて解除します。機器は残り、プリセットの再適用で送信が再開する場合があります。";
    if (!disconnect) {
        args[@"index"]=@(_routes.indexOfSelectedItem);
        args[@"from"]=self.route[@"from"];
        args[@"to"]=self.route[@"to"];
        scope=[NSString stringWithFormat:@"%@ の入力 FX「%@」の処理結果を共有します。\n他の送信元と合流する場合があります。Router 停止時は送信が止まり、機器は残ります。",self.route[@"title"],self.route[@"input"][@"id"]];
    }
    NSString *detail=[NSString stringWithFormat:@"%@（%@）  %@\nUID  %@\n\n%@",v[@"name"],v[@"id"],[v[@"input_only"] boolValue]?@"入力専用":@"通常のミックス",v[@"uid"],scope];
    [self confirm:disconnect?@"すべての送信を解除しますか？":@"入力 FX を他のアプリに公開しますか？" detail:detail action:disconnect?@"送信解除":@"公開" then:^{
        [self request:disconnect?@"disconnect":@"publish" extra:args];
    }];
}
- (void)click:(NSControl *)sender {
    if (_busy || _patchActive) return;
    NSString *op=sender.identifier;
    if (!_source.string.length && [@[@"validate",@"revise",@"copy",@"edit",@"addGain",@"addKoe",@"pop",@"save",@"patchOpen"] containsObject:op]) return;
    if (sender==_openPatch && _pendingGraph) {
        [self beginPatch:@{@"graph":_pendingGraph,@"catalog":_catalog}];
        return;
    }
    if (sender==_toggle) { [self showSource:_source.enclosingScrollView.hidden];return; }
    if (sender==_routes || sender==_position) {[self choose];return;}
    if (sender==_restore) {
        NSString *key=self.current[@"id"];
        NSDictionary *args=@{@"id":key,@"revision":_snapshot[@"revision"],@"selection":_snapshot[@"selection"],@"inventory":_snapshot[@"inventory"]};
        NSString *detail=[NSString stringWithFormat:@"現在の接続の個体「%@」を選択時の設定に戻します。共有しているすべての接続に反映されます。",key];
        [self confirm:@"適用中の値をリセットしますか？" detail:detail action:@"リセット" then:^{
            [self request:@"restore" extra:args];
        }];
        return;
    }
    if (sender==_parameter) {
        _number.stringValue=[_parameter.selectedItem.representedObject[@"number"] stringValue]?:@"";
        return;
    }
    if ([op isEqual:@"pop"]) {
        [self confirm:@"末尾の処理を削除しますか？" detail:@"編集中の定義から末尾の Gain または Koe と対応する操作子を取り除きます。" action:@"削除" then:^{
            [self request:@"pop" extra:@{@"source":self.source.string}];
        }];
        return;
    }
    if (sender==_edit) {
        NSMutableDictionary *edit=[_parameter.selectedItem.representedObject mutableCopy];
        edit[@"number"]=[self number:_number.stringValue]?:NSNull.null;
        edit[@"source"]=_source.string;
        [self request:@"edit" extra:edit];
        return;
    }
    if (sender==_kind) {
        if (!_source.string.length) [self showSource:!_source.enclosingScrollView.hidden];
        return;
    }
    if (sender==_virtuals) {[self updateButtons];return;}
    if (sender==_publish || sender==_disconnect) {[self publish:sender==_disconnect];return;}
    if ([op isEqual:@"reset"]) {[self controls:YES];return;}
    if ([op isEqual:@"refresh"] || [op isEqual:@"reload"]) {
        if ([op isEqual:@"reload"]) [_window orderBack:nil];
        AREmit(@{@"library":@YES,@"op":op});
        return;
    }
    if ([op isEqual:@"remove"] || [op isEqual:@"apply"]) {[self submit:sender==_remove];return;}
    if (sender==_erase) {
        [self confirm:@"この版を削除しますか？" detail:_doc[@"path"] action:@"削除" then:^{
            [self request:@"delete" extra:@{@"path":self.doc[@"path"],@"hash":self.doc[@"hash"]}];
        }];
        return;
    }
    if (sender==_paths || [op isEqual:@"new"]) {
        NSString *path=_paths.selectedItem.representedObject;
        if (sender==_paths && !path) {[self selectPath];return;}
        [_paths selectItemAtIndex:_path?[_paths indexOfItemWithRepresentedObject:_path]:0];
        void (^replace)(void)=^{
            if (sender==self.paths) [self request:@"read" extra:@{@"path":path}];
            else [self request:@"new" extra:@{@"id":self.newID,@"gain":[self number:self.gain.stringValue]?:NSNull.null,
                @"kind":@[@"gain",@"koe",@"mix"][self.kind.indexOfSelectedItem]}];
        };
        if (self.dirty) [self confirm:@"未保存の定義を破棄しますか？" detail:@"編集中の内容が置き換わります。" action:@"破棄" then:replace];
        else replace();
        return;
    }
    [self request:op extra:@{@"source":_source.string,@"id":self.newID}];
}
- (void)selectPath {
    NSInteger index=_path?[_paths indexOfItemWithRepresentedObject:_path]:-1;
    [_paths selectItemAtIndex:MAX(0,index)];
}
- (void)reply:(NSDictionary *)r {
    NSString *op=r[@"op"];
    if ([op isEqual:@"open"]) {
        if (_patchActive) return;
        [_window makeKeyAndOrderFront:nil];
        if (_busy || _window.attachedSheet) return;
        if ([r[@"quick"] boolValue] && self.dirty) {
            [self status:@"未保存の下書きがあります。続けて編集するか、保存してから開いてください。" error:NO];
            return;
        }
        _quick=[r[@"quick"] boolValue];
        NSDictionary *old=self.route;
        NSInteger i=[r[@"index"] isKindOfClass:NSNumber.class]?[r[@"index"] integerValue]:-1;
        _snapshot=r;
        [_virtuals removeAllItems];
        [_virtuals addItemWithTitle:@"VirtualMix 公開先…"];
        if ([r[@"virtuals"] isKindOfClass:NSArray.class]) {
            for (NSDictionary *v in r[@"virtuals"]) {
                if (![v[@"uid"] isKindOfClass:NSString.class] || ![v[@"id"] isKindOfClass:NSString.class]) continue;
                [_virtuals addItemWithTitle:[NSString stringWithFormat:@"%@ · %@",v[@"name"],v[@"id"]]];
                _virtuals.lastItem.representedObject=v;
            }
        }
        [_routes removeAllItems];
        NSInteger j=0;
        for (NSDictionary *route in r[@"routes"]) {
            if (i<0 && [old[@"from"] isEqual:route[@"from"]] && [old[@"to"] isEqual:route[@"to"]]) i=j;
            [_routes addItemWithTitle:[NSString stringWithFormat:@"%ld   %@",(long)++j,route[@"title"]]];
        }
        if (i>=0 && i<j) [_routes selectItemAtIndex:i];
        if (_quick) {
            if (![r[@"index"] isKindOfClass:NSNumber.class]) [_routes selectItemAtIndex:-1];
            else if (i<0 || i>=j) { _quick=NO;[self status:@"接続先を選び直してください。" error:YES];return; }
            [_position selectItemAtIndex:![self.route[@"input"][@"id"] isKindOfClass:NSString.class] && [self.route[@"output"][@"id"] isKindOfClass:NSString.class]?1:0];
        }
        [self choose];
        [self request:@"list" extra:@{}];
        return;
    }
    if ([op isEqual:@"finishInternal"]) {
        if (!_patchActive) return;
        _patchActive=NO;
        [_window makeKeyAndOrderFront:nil];
        _pendingGraph=[r[@"graph"] isKindOfClass:NSDictionary.class]?r[@"graph"]:nil;
        if (_pendingGraph) {
            [self request:@"patchSubmit" extra:@{@"source":_source.string,@"graph":_pendingGraph,@"paths":self.knownPaths,
                @"published":@(_wasPublished),@"draft":@(!_doc[@"hash"] || ![_source.string isEqual:_original])}];
        } else if (_creating) {
            [self clear];
            [self status:@"新規作成をキャンセルしました。" error:NO];
        } else [self updateButtons];
        _creating=NO;
        return;
    }
    if (![_token isEqual:r[@"token"]]) return;
    _token=nil;
    _busy=NO;
    [self updateButtons];
    if (r[@"error"]) {
        _quick=NO;
        _creating=NO;
        _editAfterRead=NO;
        if ([op isEqual:@"patchSubmit"]) {
            [self status:[NSString stringWithFormat:@"%@ 「内部配線を編集」で修正できます。",r[@"error"]] error:YES];
            return;
        }
        [self status:r[@"error"] error:YES];
        _preview.string=r[@"error"];
        return;
    }
    if ([op isEqual:@"patchSubmit"]) {
        _pendingGraph=nil;
        if ([r[@"unchanged"] boolValue]) { [self showSource:NO];return; }
    }
    if ([op isEqual:@"patchOpen"]) { [self beginPatch:r];return; }
    if ([op isEqual:@"list"]) {
        _templates=r[@"templates"];
        if (!_source.string.length) [self showSource:!_source.enclosingScrollView.hidden];
        [_paths removeAllItems];
        [_paths addItemWithTitle:@"定義を選択…"];
        NSArray *items=[r[@"paths"] sortedArrayUsingSelector:@selector(localizedStandardCompare:)];
        for (NSString *p in items.reverseObjectEnumerator) {
            NSString *stem=p.lastPathComponent.stringByDeletingPathExtension;
            [_paths addItemWithTitle:stem];
            _paths.lastItem.representedObject=p;
        }
        [self selectPath];
        [self updatePathTitles:!_source.enclosingScrollView.hidden];
        [self updateButtons];
        BOOL quick=_quick;
        _quick=NO;
        if ((quick || !_doc) && !self.dirty && [self.current[@"definition"] isKindOfClass:NSString.class]) {
            NSString *current=[NSString stringWithFormat:@"composites/%@-%@.toml",self.current[@"definition"],self.current[@"revision"]];
            if ([r[@"paths"] containsObject:current]) {
                _editAfterRead=quick;
                [self request:@"read" extra:@{@"path":current}];
                return;
            }
        }
        if (quick) {
            if ([self.current[@"id"] isKindOfClass:NSString.class]) {
                [self status:@"適用中の FX がライブラリに見つかりません。" error:YES];
                return;
            }
            _name.stringValue=@"";
            [self request:@"new" extra:@{@"id":self.newID,@"kind":@"gain",@"gain":@0}];
        } else if (!_doc && !self.dirty && items.count) {
            [self request:@"read" extra:@{@"path":items.lastObject}];
        } else if (!_doc && !self.dirty) [self status:@"新規作成で内部パッチベイを開きます。" error:NO];
        return;
    }
    if ([@[@"apply",@"remove",@"publish",@"disconnect",@"restore"] containsObject:op]) {
        [self status:@"接続を変更しました。" error:NO];
        AREmit(@{@"library":@YES,@"op":@"refresh"});
        return;
    }
    if ([op isEqual:@"delete"]) [self clear];
    else {
        _pendingGraph=nil;
        BOOL changed=![_source.string isEqual:r[@"source"]];
        if (changed) {
            _source.string=r[@"source"];
            [_source.undoManager removeAllActions];
            [_source scrollRangeToVisible:NSMakeRange(0,0)];
        }
        if (![op isEqual:@"validate"] || ![_doc[@"source"] isEqual:r[@"source"]]) {
            _doc=r;
            [_parameter removeAllItems];
            for (NSString *group in @[@"gains",@"controls"]) {
                BOOL gain=[group isEqual:@"gains"];
                for (NSDictionary *item in r[group]) {
                    [_parameter addItemWithTitle:[NSString stringWithFormat:@"%@ · %@",item[@"id"],gain?@"Gain (dB)":@"既定値"]];
                    _parameter.lastItem.representedObject=@{@"gainNode":@(gain),@"key":item[@"id"],@"number":item[gain?@"value":@"default"]};
                }
            }
            [self click:_parameter];
            _path=r[@"hash"]?r[@"path"]:nil;
            _original=_path?r[@"source"]:@"";
            [self selectPath];
            [self controls:NO];
        }
        [self showSource:r[@"invalid"]!=nil || (![_source enclosingScrollView].hidden && ![op isEqual:@"patchSubmit"] && ![op isEqual:@"new"] && ![op isEqual:@"read"])];

        [self status:r[@"invalid"]?:(_path?@"接続先と処理位置を選んで FX を適用できます。":@"検証済み。保存すると接続先を選べます。") error:r[@"invalid"]!=nil];
    }
    if ([op isEqual:@"new"] || ([op isEqual:@"read"] && _editAfterRead)) {
        _editAfterRead=NO;
        _name.stringValue=@"";
        _creating=[op isEqual:@"new"];
        if (!r[@"invalid"]) [self request:@"patchOpen" extra:@{@"source":_source.string}];
        return;
    }
    if ([op isEqual:@"patchSubmit"]) {
        [self request:@"save" extra:@{@"source":_source.string}];
        return;
    }
    if ([op isEqual:@"save"] || [op isEqual:@"delete"]) {
        if ([r[@"savedRevision"] isKindOfClass:NSNumber.class]) {
            NSMutableDictionary *snapshot=[_snapshot mutableCopy];
            snapshot[@"revision"]=r[@"savedRevision"];
            _snapshot=snapshot;
        }
        [self status:[op isEqual:@"save"]?@"保存しました。接続先を選び、FX を挿入できます。":@"ライブラリから削除しました。" error:NO];
        [self request:@"list" extra:@{}];
    }
    [self updateButtons];
}
@end

void ARLibraryReply(const char *data) {
    static ARLibrary *editor;
    if (!editor) editor=[ARLibrary new];
    NSDictionary *reply=[NSJSONSerialization JSONObjectWithData:[NSData dataWithBytes:data length:strlen(data)] options:0 error:NULL];
    [editor reply:reply];
}
