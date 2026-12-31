// xcrun clang -fobjc-arc -framework AppKit tests/settings_layout.m -o /tmp/test-settings
// /tmp/test-settings [existing directory for PNG evidence]
// Uses only an off-screen window. No dashboard, IPC, HAL or settings file.
#import "../src/native_forms.m"
#include <assert.h>
#import <objc/runtime.h>
@implementation NSWindow (SkipTestPresentation)
- (void)ignoreFront:(id)sender {}
@end
@interface TestContent : ARToolsView
@end
@implementation TestContent
- (void)drawRect:(NSRect)rect {
    [NSColor.windowBackgroundColor setFill];
    NSRectFill(rect);
}
@end
// Exercise the real deletion handler without presenting a sheet on the user's Mac.
static NSString *cancelledMessage;
@implementation NSAlert (CancelDeviceDeletion)
- (void)cancelTestSheet:(NSWindow *)window completionHandler:(void (^)(NSModalResponse))handler {
    assert(window && [self.buttons.firstObject.title isEqual:@"キャンセル"]);
    assert(self.buttons.lastObject.hasDestructiveAction);
    cancelledMessage=self.messageText;
    handler(NSAlertFirstButtonReturn);
}
@end
static NSDictionary *sent;
static unsigned failures;
void ARPresentFailure(NSWindow *parent, NSString *message) {
    assert(parent && message.length);
    failures++;
}
void AREmit(NSDictionary *event) { sent=event; }

static void snapshot(NSView *view,NSString *folder,NSString *name) {
    if (!folder) return;
    [view layoutSubtreeIfNeeded];
    NSBitmapImageRep *image=[view bitmapImageRepForCachingDisplayInRect:view.bounds];
    [view cacheDisplayInRect:view.bounds toBitmapImageRep:image];
    NSData *png=[image representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
    assert([png writeToFile:[folder stringByAppendingPathComponent:name] atomically:YES]);
}

static void optionalFields(BOOL settings) {
    ARDeviceForm *f=[ARDeviceForm new];
    f.settings=settings;
    f.key=settings?@"device_settings":@"virtuals";
    f.kindKey=@[@"helper",@"line"];
    f.uid=settings?@"U":nil;
    f.window=[[ARDeviceWindow alloc]initWithContentRect:NSMakeRect(0,0,730,620)
        styleMask:NSWindowStyleMaskTitled backing:NSBackingStoreBuffered defer:NO];
    f.window.contentView=[[TestContent alloc]initWithFrame:NSMakeRect(0,0,730,620)];
    [f build:f.window.contentView];
    NSArray *schema=@[
        @{@"key":@"name",@"title":@"Name",@"type":@"text",@"required":@YES},
        @{@"key":@"port",@"title":@"Port",@"type":@"integer",@"min":@0,@"max":@100},
        @{@"key":@"enabled",@"title":@"Enabled",@"type":@"bool"},
        @{@"key":@"choice",@"title":@"Choice",@"type":@"choice",@"choices":@[@"A",@"B"]},
        @{@"key":@"label",@"title":@"Label",@"type":@"text"}];
    NSMutableDictionary *kind=[@{@"title":@"Line",@"key":f.kindKey,@"id":@"line",@"create":@"add",
        @"update":@"set",@"settings":schema,@"createFields":schema} mutableCopy];
    NSMutableDictionary *row=[@{@"uid":@"U",@"key":f.kindKey,@"revision":@3,@"name":@"Old"} mutableCopy];
    f.state=@{@"kinds":@[kind],@"rows":settings?@[row]:@[],@"connected":@YES,@"serial":@1,@"inventory":@2,@"rev":@3};
    kind[@"createFields"]=kind[@"settings"]=NSNull.null;
    kind[@"rename"]=@"rename";
    [f renderFields];
    assert(f.values && f.values.count==0);
    [kind removeObjectForKey:@"createFields"];
    [kind removeObjectForKey:@"settings"];
    [f renderFields];
    assert(f.values && f.values.count==0);
    kind[@"createFields"]=kind[@"settings"]=schema;
    [f renderFields];
    if (!settings) assert(!f.values);
    if (settings) { assert(!f.nameField); f.inputs[@"label"].stringValue=@"New"; }
    else f.nameField.stringValue=@"New";
    [f validate];
    NSDictionary *expected=@{(settings?@"label":@"name"):@"New"};
    assert(f.primary.enabled && [f.values isEqual:expected]);
    sent=nil;
    [f fire:f.primary];
    assert(f.waiting && !f.primary.enabled && [sent[@"op"] isEqual:(settings?@"provider.update":@"provider.create")]);
    assert([sent[@"value"][@"values"] isEqual:expected]);
    sent=nil;
    f.waiting=NO;
    row[@"name"]=@"New";
    [f renderFields];
    if (settings) assert(!f.values.count);
    f.nameField.stringValue=@"New";
    f.inputs[@"port"].stringValue=@"101";
    assert(!f.values);
    f.inputs[@"port"].stringValue=@"0";
    [(NSButton *)f.inputs[@"enabled"] setState:NSControlStateValueOff];
    [(NSPopUpButton *)f.inputs[@"choice"] selectItemWithTitle:@"A"];
    f.inputs[@"label"].stringValue=@"";
    [f controlTextDidChange:[NSNotification notificationWithName:NSControlTextDidChangeNotification object:f.inputs[@"label"]]];
    NSDictionary *v=f.values;
    assert([v[@"port"] isEqual:@0] && [v[@"choice"] isEqual:@"A"] && [v[@"label"] isEqual:@""]);
    assert((__bridge CFTypeRef)v[@"enabled"]==kCFBooleanFalse);
    if (settings) {
        row[@"values"]=v;
        [f renderFields];
        assert(f.values && !f.values.count);
        f.inputs[@"port"].stringValue=@"101";
        assert(!f.values);
    } else {
        kind[@"createFields"]=@[schema[0],@{@"key":@"a",@"title":@"A",@"type":@"bool",@"required":@YES},
            @{@"key":@"b",@"title":@"B",@"type":@"choice",@"choices":@[@"x"],@"required":@YES},
            @{@"key":@"c",@"title":@"C",@"type":@"bool",@"default":@NO}];
        [f renderFields];
        f.nameField.stringValue=@"New";
        assert(!f.values);
        [(NSButton *)f.inputs[@"a"] setState:NSControlStateValueOff];
        assert(!f.values);
        [(NSPopUpButton *)f.inputs[@"b"] selectItemWithTitle:@"x"];
        assert([f.values[@"c"] isEqual:@NO] && [f.values[@"a"] isEqual:@NO]);
        kind[@"createFields"]=@[@{@"key":@"name",@"title":@"Name",@"type":@"text",@"default":@"Line"}];
        [f renderFields];
        assert([f.values[@"name"] isEqual:@"Line"]);
        f.nameField.stringValue=@"";
        [f controlTextDidChange:[NSNotification notificationWithName:NSControlTextDidChangeNotification object:f.nameField]];
        [f rememberDraft]; [f renderFields];
        assert([f.values[@"name"] isEqual:@""]);
        kind[@"node"]=@YES;
        kind[@"id"]=@"gain";
        kind[@"create"]=@"processing";
        kind[@"createFields"]=@[@{@"key":@"name",@"type":@"text",@"maxBytes":@127,@"required":@NO}];
        [f renderFields];
        assert(f.nameField && f.nameField.editable && !f.scroll.hidden && f.primary.enabled);
        f.nameField.stringValue=[@"a" stringByPaddingToLength:128 withString:@"a" startingAtIndex:0];
        [f validate];
        assert(!f.primary.enabled);
        f.nameField.stringValue=@"  モニター  ";
        [f validate];
        assert(f.primary.enabled);
        [f fire:f.primary];
        assert([sent[@"op"] isEqual:@"processing"] && [sent[@"value"][@"values"][@"name"] isEqual:@"モニター"]);
    }
}

#ifdef AR_TEST_PANEL
#import "DeviceOptions.h"
static void unexpectedEvent(void *token,const char *data) { assert(0); }
#endif
static void managerLayout(ARDeviceForm *manager, NSString *folder) {
    NSArray *key=@[@"app",@"line"];
    NSDictionary *panel=@{@"uid":@"dev.amas.virtualmix.fixture",@"name":@"配信用ミックス",@"key":key,@"renameOp":@"provider.rename",@"nameBytes":@127,@"republish":@YES,
        @"title":@"仮想デバイス",@"source":@"AudioRouter",@"inputs":@2,@"outputs":@2,
        @"status":@"接続済み",@"hasSettings":@YES,@"panel":@YES,@"panelSize":@[@364,@238],@"managerSize":@[@320,@160],@"remove":@YES,@"revision":@4};
    NSDictionary *mic=@{@"uid":@"microphone",@"name":@"MacBook Proのマイク",@"key":@[@"",@"connected"],
        @"source":@"システム",@"title":@"物理デバイス",@"inputs":@1,@"outputs":@0,@"status":@"接続済み"};
    NSDictionary *line=@{@"uid":@"line",@"name":@"モニター",@"key":key,@"renameOp":@"provider.rename",@"nameBytes":@127,@"source":@"Example",
        @"title":@"仮想デバイス",@"hasSettings":@YES,@"revision":@3,@"shown":@YES,@"remove":@YES,
        @"removeBlocked":@"ルーティングで使用中です。先に接続を解除してください。"};
    NSDictionary *kind=@{@"key":key,@"update":@"set",@"settings":@[@{@"key":@"name",@"type":@"text",@"required":@YES},@{@"key":@"label",@"type":@"text",@"title":@"ラベル"}]};
    manager.state=@{@"rows":@[panel,mic,line],@"kinds":@[kind],@"mixRate":@48000,@"connected":@YES,@"serial":@16,@"inventory":@2,@"rev":@4};
    [manager reload]; [manager renderFields];
    assert(!manager.mixFooter.hidden && manager.mixRate.enabled && manager.mixRate.indexOfSelectedItem==1);
    sent=nil;
    [manager fire:manager.mixRate];
    assert(!sent);
    [manager.mixRate selectItemAtIndex:0];
    [manager fire:manager.mixRate];
    assert([sent[@"op"] isEqual:@"mixRate"] && [sent[@"window"] isEqual:@"devices"]);
    assert([sent[@"value"] isEqual:@44100] && [sent[@"rev"] isEqual:@4] && [sent[@"inventory"] isEqual:@2]);
    assert(manager.mixRate.indexOfSelectedItem==1 && !manager.waiting);
    NSDictionary *initial=manager.state;
    for (NSDictionary *block in @[@{@"draft":@YES},@{@"blocked":@YES},@{@"connected":@NO},
                                  @{@"virtualError":@"未復旧"},@{@"mixRate":NSNull.null}]) {
        NSMutableDictionary *state=initial.mutableCopy;
        [state addEntriesFromDictionary:block];
        manager.state=state;
        [manager validate];
        assert(!manager.mixRate.enabled);
    }
    manager.state=initial;
    [manager validate];
    snapshot(manager.window.contentView,folder,@"devices-rate.png");
    assert(manager.split.vertical && manager.itemsTable.style==NSTableViewStyleSourceList);
    assert(manager.itemsTable.numberOfColumns==1 && manager.itemsTable.selectedRow==0);
    assert(manager.remove.enabled && manager.primary.hidden && manager.panelContainer);
    assert(manager.scroll.verticalScrollElasticity==NSScrollElasticityNone);
    assert(manager.scroll.horizontalScrollElasticity==NSScrollElasticityNone);
    assert(![(ARFormScrollView *)manager.scroll hasOverflow]);
    [manager.split setPosition:300 ofDividerAtIndex:0];
    [manager.window setContentSize:NSMakeSize(610,320)];
    [manager layoutFields];
    [manager.window.contentView layoutSubtreeIfNeeded];
    assert(NSMaxY(manager.itemsTable.enclosingScrollView.frame)<=NSMinY(manager.mixFooter.frame));
    assert(NSMaxY(manager.mixFooter.frame)<=NSMinY(manager.addDevice.frame));
    assert(NSContainsRect(manager.mixFooter.bounds,manager.mixRate.frame));
    snapshot(manager.window.contentView,folder,@"devices-rate-narrow.png");
    assert(manager.scroll.contentSize.width>=320 && manager.scroll.contentSize.height>=198);
    assert(![(ARFormScrollView *)manager.scroll hasOverflow]);
    [manager.window setContentSize:NSMakeSize(728,470)];
    [manager.split setPosition:230 ofDividerAtIndex:0];
    [manager layoutFields];
    [manager.window.contentView layoutSubtreeIfNeeded];
    assert(manager.remove.image && manager.addDevice.image && manager.itemsTable.action==@selector(prepareSelection:));
    assert(manager.window.initialFirstResponder==manager.itemsTable);
    assert(!manager.addDevice.bordered && !manager.remove.bordered);
    assert(NSMinX(manager.remove.frame)-NSMinX(manager.addDevice.frame)==28);
    [manager fire:manager.addDevice];
    assert([sent[@"op"] isEqual:@"add"]);
    NSView *content=manager.window.contentView;
    ARDeviceForm *single=[ARDeviceForm new];
    single.key=@"device_settings";
    NSMutableDictionary *individual=manager.state.mutableCopy;
    individual[@"target"]=panel[@"uid"];
    individual[@"serial"]=@42;
    [single show:individual.copy main:nil];
    NSView *holder=single.panelContainer;
    assert(!single.mixRate);
    assert(holder && holder!=manager.panelContainer && !single.pin && single.titleField.hidden);
    assert([single.window.title isEqual:panel[@"name"]] && !single.renameAccessory.hidden);
    assert(single.renameButton.superview==single.renameAccessory.view && single.renameButton.enabled);
    assert(NSMinY(single.scroll.frame)==14 && NSHeight(single.window.contentView.bounds)==188);
    // An inspection started by the add window can finish after this window opens.
    NSMutableDictionary *available=panel.mutableCopy;
    available[@"prepare"]=@YES;
    individual[@"rows"]=@[available,mic,line];
    sent=nil;
    [single show:individual.copy main:nil];
    assert([sent[@"op"] isEqual:@"prepare"] && [sent[@"window"] isEqual:@"device_settings"]);
    assert([sent[@"value"][@"uid"] isEqual:panel[@"uid"]]);
    sent=nil;
    [single validate];
    assert(!sent);
    individual[@"rows"]=manager.state[@"rows"];
    assert(single.window.contentMinSize.height==188);
    assert(![(ARFormScrollView *)single.scroll hasOverflow]);
    assert(single.scroll.verticalScrollElasticity==NSScrollElasticityNone);
    individual[@"front"]=@2;
    [single show:individual.copy main:nil];
    assert(single.panelContainer==holder);
    [single finishRename:panel name:@"確認"];
    assert([sent[@"window"] isEqual:@"device_settings"] && [sent[@"serial"] isEqual:@42] && !manager.waiting);
    individual[@"reply"]=@{@"done":@YES};
    [single show:individual.copy main:nil];
    assert(single.panelContainer==holder && !single.waiting && !single.closing);
    [individual removeObjectForKey:@"reply"];
    NSMutableDictionary *fixed=panel.mutableCopy;
    [fixed addEntriesFromDictionary:@{@"uid":@"Koe_UID",@"name":@"Koe",@"renameOp":@"node.rename",@"revision":@0,@"busy":@YES}];
    [fixed removeObjectForKey:@"republish"];
    individual[@"rows"]=@[fixed.copy];
    individual[@"target"]=fixed[@"uid"];
    individual[@"serial"]=@420;
    [single show:individual.copy main:nil];
    assert(single.renameButton.enabled && !single.renameAccessory.hidden);
    [single finishRename:fixed.copy name:@"配信用ボイス"];
    assert([sent[@"op"] isEqual:@"node.rename"] && [sent[@"value"][@"_previous"] isEqual:@"Koe"]);
    fixed[@"name"]=@"配信用ボイス";
    individual[@"rows"]=@[fixed.copy];
    individual[@"reply"]=@{@"done":@YES};
    [single show:individual.copy main:nil];
    assert([single.window.title isEqual:fixed[@"name"]] && !single.waiting);
    [individual removeObjectForKey:@"reply"];
    individual[@"rows"]=manager.state[@"rows"];
    individual[@"target"]=mic[@"uid"];
    individual[@"serial"]=@43;
    [single show:individual.copy main:nil];
    assert(!single.panelContainer && single.renameAccessory.hidden && [single.window.title isEqual:mic[@"name"]]);
    individual[@"target"]=panel[@"uid"];
    for (NSNumber *height in @[@198,@900,@160]) {
        NSMutableDictionary *sized=panel.mutableCopy;
        sized[@"managerSize"]=@[@320,height];
        individual[@"serial"]=@(44+height.integerValue);
        individual[@"rows"]=@[sized];
        [single show:individual.copy main:nil];
        [single.window setContentSize:single.window.contentMinSize];
        [single.window.contentView layoutSubtreeIfNeeded];
        assert([(ARFormScrollView *)single.scroll hasOverflow]==(height.integerValue==900));
        assert(single.scroll.horizontalScrollElasticity==NSScrollElasticityNone);
    }
#ifdef AR_TEST_PANEL
    void *handle=audio_device_ui_create_v1((__bridge void *)manager.panelContainer,[panel[@"uid"] UTF8String],unexpectedEvent,NULL);
    assert(handle);
    ARManagerBind((__bridge void *)manager.panelContainer,handle,audio_device_ui_frame_v1);
    audio_device_ui_update_v1(handle,"{\"presentation\":\"manager\",\"provider_id\":\"dev.amas.virtualmix\",\"uid\":\"dev.amas.virtualmix.fixture\","
        "\"revision\":4,\"processor_id\":null,\"busy\":false,\"device\":{\"uid\":\"dev.amas.virtualmix.fixture\","
        "\"revision\":4,\"name\":\"配信用ミックス\",\"id\":\"stream-mix\",\"channels\":2,\"low_latency\":true,\"limiter\":false}}");
    NSView *original=manager.panelContainer;
    manager.search.stringValue=@"配信";
    NSMutableDictionary *front=manager.state.mutableCopy;
    front[@"front"]=@17;
    [manager show:front.copy main:nil];
    assert(manager.panelContainer==original && [manager.search.stringValue isEqual:@"配信"]);
    front[@"blocked"]=@YES;
    [manager show:front.copy main:nil];
    assert(manager.panelContainer==original && original.hidden && !manager.itemsTable.enabled);
    front[@"blocked"]=@NO;
    [manager show:front.copy main:nil];
    assert(manager.panelContainer==original && !original.hidden && manager.itemsTable.enabled);
    manager.search.stringValue=@"";
    snapshot(content,folder,@"devices-panel.png");
    assert(NSEqualSizes(original.bounds.size,NSMakeSize(457,160)));
    NSPopUpButton *channels=nil;
    for (NSView *child in original.subviews.firstObject.subviews)
        if ([child isKindOfClass:NSPopUpButton.class]) channels=(NSPopUpButton *)child;
    assert(channels);
    [channels selectItemAtIndex:5];
    [channels sendAction:channels.action to:channels.target];
    manager.search.stringValue=@"配信";
    [manager reload];
    [manager finishRename:panel name:@"ゲーム"];
    front[@"reply"]=@{@"error":@"拒否されました"};
    [manager show:front.copy main:nil];
    assert([manager.search.stringValue isEqual:@"配信"] && manager.panelContainer==original);
    [manager finishRename:panel name:@"ゲーム"];
    [front removeObjectForKey:@"reply"];
    NSMutableDictionary *renamed=panel.mutableCopy;
    renamed[@"name"]=@"ゲーム";
    renamed[@"revision"]=@5;
    front[@"rows"]=@[mic,renamed,line];
    [manager show:front.copy main:nil];
    assert([manager.search.stringValue isEqual:@"配信"] && manager.panelContainer==original);
    front[@"reply"]=@{@"done":@YES};
    [manager show:front.copy main:nil];
    assert(!manager.search.stringValue.length && [manager.uid isEqual:panel[@"uid"]] && manager.itemsTable.selectedRow==1);
    assert(manager.panelContainer==original && channels.indexOfSelectedItem==5);
    [front removeObjectForKey:@"reply"];
    front[@"rows"]=@[panel,mic,line];
    [manager show:front.copy main:nil];
    ARManagerBind((__bridge void *)original,NULL,NULL);
    audio_device_ui_destroy_v1(handle);
#endif
    [manager.itemsTable selectRowIndexes:[NSIndexSet indexSetWithIndex:1] byExtendingSelection:NO];
    assert(!manager.panelContainer && !manager.remove.enabled && manager.primary.hidden && manager.inputs.count==0);
    assert(manager.renameButton.hidden);
    snapshot(content,folder,@"devices-no-settings.png");
    [manager.itemsTable selectRowIndexes:[NSIndexSet indexSetWithIndex:2] byExtendingSelection:NO];
    assert(!manager.remove.enabled && !manager.primary.hidden && !manager.primary.enabled);
    snapshot(content,folder,@"devices-blocked.png");
    assert(!manager.nameField && manager.inputs[@"label"]);
    assert(manager.renameButton.enabled && !manager.renameButton.hidden);
    sent=nil;
    [manager finishRename:line name:@"仮想ミックス"];
    assert([sent[@"op"] isEqual:@"provider.rename"] && [sent[@"value"][@"uid"] isEqual:line[@"uid"]]);
    assert([manager.uid isEqual:@"line"]);
    manager.waiting=NO;
    sent=nil;
    NSMutableDictionary *stale=line.mutableCopy;
    stale[@"revision"]=@1;
    unsigned errors=failures;
    [manager finishRename:stale name:@"変更"];
    assert(failures==errors+1 && !sent);
    manager.inputs[@"label"].stringValue=@"変更";
    [manager validate];
    assert(manager.primary.enabled);
    [manager controlTextDidChange:[NSNotification notificationWithName:NSControlTextDidChangeNotification object:manager.inputs[@"label"]]];
    NSMutableDictionary *refresh=manager.state.mutableCopy;
    NSMutableDictionary *removable=line.mutableCopy;
    [removable removeObjectForKey:@"removeBlocked"];
    refresh[@"rows"]=@[removable,mic,panel];
    [manager show:refresh main:nil];
    assert(manager.settings && manager.itemsTable.selectedRow==0 && [manager.inputs[@"label"].stringValue isEqual:@"変更"]);
    assert(manager.remove.enabled && !sent);
    Method show=class_getInstanceMethod(NSAlert.class,@selector(beginSheetModalForWindow:completionHandler:));
    Method cancel=class_getInstanceMethod(NSAlert.class,@selector(cancelTestSheet:completionHandler:));
    method_exchangeImplementations(show,cancel);
    [manager fire:manager.remove];
    method_exchangeImplementations(show,cancel);
    assert([cancelledMessage containsString:line[@"name"]] && !sent && !manager.waiting);
    assert(manager.primary.enabled && [manager.inputs[@"label"].stringValue isEqual:@"変更"]);
    [manager fire:manager.primary];
    assert([sent[@"op"] isEqual:@"provider.update"] && [sent[@"value"][@"uid"] isEqual:@"line"]);
    manager.waiting=NO;
    [manager validate];
    manager.search.stringValue=@"マイク";
    [manager controlTextDidChange:[NSNotification notificationWithName:NSControlTextDidChangeNotification object:manager.search]];
    assert([manager.uid isEqual:@"microphone"] && !manager.nameField && !manager.remove.enabled);
    NSDictionary *routing=@{@"limiter":@{@"enabled":@YES,@"checked":@NO}};
    NSMutableDictionary *input=mic.mutableCopy;
    input[@"hasSettings"]=@YES;
    input[@"routing"]=routing;
    manager.state=@{@"rows":@[panel,input,line],@"kinds":@[kind],@"connected":@YES,@"serial":@16,@"inventory":@2,@"rev":@4};
    manager.search.stringValue=@"";
    [manager reload]; [manager renderFields];
    assert(manager.inputs.count==1 && manager.inputs[@"toggle"] && manager.primary.hidden);
    [manager fire:manager.inputs[@"toggle"]];
    assert([sent[@"op"] isEqual:@"routing"] && !sent[@"value"][@"alias"]);
    NSDictionary *inRow=@{@"uid":@"headset-i",@"name":@"ヘッドセット",@"inputs":@1,@"outputs":@0,@"duplicate":@YES};
    NSDictionary *outRow=@{@"uid":@"headset-o",@"name":@"ヘッドセット",@"inputs":@0,@"outputs":@2,@"duplicate":@YES};
    NSDictionary *koe=@{@"uid":@"voice",@"name":@"Koe",@"title":@"Koe"};
    manager.state=@{@"rows":@[inRow,outRow,koe],@"connected":@YES,@"serial":@16,@"inventory":@3,@"rev":@4};
    [manager reload]; [manager renderFields];
    NSTableColumn *column=manager.itemsTable.tableColumns.firstObject;
    for (NSInteger i=0;i<3;i++) {
        NSTableCellView *cell=(id)[manager tableView:manager.itemsTable viewForTableColumn:column row:i];
        assert([[(NSTextField *)cell.subviews.lastObject stringValue] isEqual:(@[@"入力",@"出力",@""])[i]]);
    }
    snapshot(content,folder,@"devices-duplicates.png");
    sent=nil;
}

#ifdef AR_TEST_KOE
#import "DeviceOptions.h"
#import <dlfcn.h>
static void unexpectedKoeEvent(void *token,const char *data) { assert(0); }
static void koeLayout(ARDeviceForm *manager,NSString *folder,const char *path) {
    assert(getenv("AUDIOROUTER_HOME") && path);
    void *lib=dlopen(path,RTLD_NOW|RTLD_LOCAL|RTLD_FIRST);
    assert(lib);
#define LOAD(name) __typeof__(&audio_device_ui_##name##_v1) name = dlsym(lib, "audio_device_ui_" #name "_v1"); assert(name)
    LOAD(create); LOAD(frame); LOAD(update); LOAD(destroy);
#undef LOAD
    NSDictionary *koe=@{@"uid":@"Koe_UID",@"name":@"Koe",@"title":@"Koe",@"key":@[@"voice",@"input"],
        @"hasSettings":@YES,@"shown":@YES,@"panel":@YES,@"panelSize":@[@356,@255],@"managerSize":@[@320,@198]};
    manager.state=@{@"rows":@[koe,@{@"uid":@"mic",@"name":@"MacBook Airのマイク",@"title":@"物理デバイス"}],
        @"serial":@17,@"inventory":@1,@"rev":@1,@"connected":@YES};
    [manager reload]; [manager renderFields];
    NSView *parent=manager.panelContainer;
    void *ptr=(__bridge void *)parent;
    void *h=create(ptr,"Koe_UID",unexpectedKoeEvent,&sent);
    assert(h);
    update(h,"{\"presentation\":\"manager\",\"uid\":\"Koe_UID\",\"provider_id\":\"dev.amas.koe\",\"device\":{\"uid\":\"Koe_UID\"},\"processor_id\":\"voice\"}");
    ARManagerBind(ptr,h,frame);
    for (NSNumber *width in @[@728,@610,@920,@728]) {
        [manager.window setContentSize:NSMakeSize(width.doubleValue,470)];
        [manager.split setPosition:width.integerValue==610?190:230 ofDividerAtIndex:0];
        [manager.window.contentView layoutSubtreeIfNeeded];
        [NSRunLoop.mainRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.35]];
        snapshot(manager.window.contentView,folder,[NSString stringWithFormat:@"devices-koe-%@.png",width]);
        NSLog(@"window %@ clip %@ panel %@ child %@",width,NSStringFromSize(manager.scroll.contentSize),NSStringFromRect(parent.frame),NSStringFromRect(parent.subviews.firstObject.frame));
        assert(parent==manager.panelContainer && NSHeight(parent.bounds)==198);
        assert(fabs(NSWidth(parent.bounds)-manager.scroll.contentSize.width)<=1);
        assert(NSEqualSizes(parent.bounds.size,parent.subviews.firstObject.frame.size));
    }
    ARManagerBind(ptr,NULL,NULL);
    destroy(h);
}
#endif
static void addLayout(NSString *folder) {
    ARDeviceForm *f=[ARDeviceForm new];
    f.key=@"virtuals";
    NSRect bounds=NSMakeRect(0,0,728,520);
    f.window=[[ARDeviceWindow alloc]initWithContentRect:bounds styleMask:NSWindowStyleMaskTitled|NSWindowStyleMaskResizable backing:NSBackingStoreBuffered defer:NO];
    f.window.contentView=[[TestContent alloc]initWithFrame:bounds];
    f.window.delegate=f;
    [f build:f.window.contentView];
    NSDictionary *name=@{@"key":@"name",@"type":@"text",@"required":@YES};
    NSArray *kinds=@[
        @{@"key":@[@"",@"connected"],@"title":@"接続済みのデバイス"},
        @{@"key":@[@"router",@"mix"],@"title":@"仮想ミックス",@"create":@"create",@"id":@"mix",@"createFields":@[name,
            @{@"key":@"id",@"type":@"text",@"title":@"ID（省略時は名前から生成）"},
            @{@"key":@"channels",@"type":@"integer",@"min":@1,@"max":@16,@"title":@"チャンネル数",@"default":@2},
            @{@"key":@"low_latency",@"type":@"bool",@"title":@"低遅延モード",@"default":@YES},
            @{@"key":@"limiter",@"type":@"bool",@"title":@"出力リミッター（LIM）",@"default":@NO}]},
        @{@"key":@[@"capture",@"app"],@"title":@"アプリ音声入力",@"create":@"create",@"id":@"app",@"createFields":@[name]},
        @{@"key":@[@"voice",@"fixed"],@"title":@"Koe",@"uid":@"voice"},
        @{@"key":@[@"",@"offline"],@"title":@"未接続のデバイス",@"offline":@YES,@"createFields":@[name]}];
    NSArray *rows=@[
        @{@"key":kinds[0][@"key"],@"uid":@"mic",@"name":@"MacBook Airのマイク"},
        @{@"key":kinds[0][@"key"],@"uid":@"speakers",@"name":@"MacBook Airのスピーカー"},
        @{@"key":kinds[1][@"key"],@"uid":@"mix",@"name":@"AU WET"},
        @{@"key":kinds[2][@"key"],@"uid":@"source",@"name":@"アプリ音声"},
        @{@"key":kinds[3][@"key"],@"uid":@"voice",@"name":@"Koe"}];
    NSMutableDictionary *state=[@{@"kinds":kinds,@"rows":rows,@"serial":@32,@"inventory":@1,@"rev":@2,@"connected":@YES} mutableCopy];
    [f show:state.copy main:nil];
    for (NSInteger i=0;i<5;i++) {
        [f.types selectRowIndexes:[NSIndexSet indexSetWithIndex:i] byExtendingSelection:NO];
        assert(f.search.hidden==(i!=0));
        assert(f.primary.enabled==(i==3));
        if (i==1 || i==2 || i==4) {
            assert(!f.nameField.stringValue.length);
            f.nameField.stringValue=i==1?@"配信":i==2?@"ゲーム":@"USB DAC";
            [f validate];
            assert(f.primary.enabled);
        }
        if (i==1) {
            assert([f.inputs[@"channels"] isKindOfClass:NSPopUpButton.class] && [f.inputs[@"limiter"] isKindOfClass:NSSwitch.class]);
            [(NSPopUpButton *)f.inputs[@"channels"] selectItemWithTitle:@"6"];
            [(NSSwitch *)f.inputs[@"limiter"] setState:NSControlStateValueOn];
        }
        if (i==4) assert([f.primary.title isEqual:@"パッチベイに仮置き"]);
        snapshot(f.window.contentView,folder,[NSString stringWithFormat:@"add-%ld.png",(long)i]);
    }
    [f.types selectRowIndexes:[NSIndexSet indexSetWithIndex:1] byExtendingSelection:NO];
    assert([f.nameField.stringValue isEqual:@"配信"] && [f.values[@"channels"] isEqual:@6] && [f.values[@"limiter"] isEqual:@YES]);
    [f.types selectRowIndexes:[NSIndexSet indexSetWithIndex:0] byExtendingSelection:NO];
    assert(f.items.count==4);
    assert(!f.primary.enabled && !f.nameField && !f.search.hidden);
    [f.itemsTable selectRowIndexes:[NSIndexSet indexSetWithIndex:2] byExtendingSelection:NO];
    assert(f.primary.enabled && [f.uid isEqual:@"mix"]);
    snapshot(f.window.contentView,folder,@"add-existing.png");
    f.search.stringValue=@"不存在";
    [f controlTextDidChange:[NSNotification notificationWithName:NSControlTextDidChangeNotification object:f.search]];
    assert(!f.primary.enabled && f.existing && !f.uid);
    state[@"rows"]=@[];
    [f show:state.copy main:nil];
    assert(f.kinds.count==3 && !f.kindKey && f.search.hidden);
    assert(f.types.selectedRow==-1 && !f.primary.enabled && !f.nameField);
    [f.types selectRowIndexes:[NSIndexSet indexSetWithIndex:0] byExtendingSelection:NO];
    assert([f.nameField.stringValue isEqual:@"配信"] && [f.values[@"channels"] isEqual:@6] && [f.values[@"limiter"] isEqual:@YES]);
    [f.window setContentSize:NSMakeSize(610,320)];
    [f.split setPosition:190 ofDividerAtIndex:0];
    [f layoutFields];
    snapshot(f.window.contentView,folder,@"add-narrow.png");
    assert(NSHeight(f.body.bounds)>NSHeight(f.scroll.bounds));
    state[@"rows"]=rows;
    [f show:state.copy main:nil];
    [f.types selectRowIndexes:[NSIndexSet indexSetWithIndex:3] byExtendingSelection:NO];
    assert(f.primary.enabled && [f.uid isEqual:@"voice"]);
    NSMutableArray *shown=[NSMutableArray array];
    for (NSDictionary *row in rows) {
        NSMutableDictionary *item=row.mutableCopy;
        item[@"shown"]=@YES;
        [shown addObject:item];
    }
    state[@"rows"]=shown;
    [f show:state.copy main:nil];
    assert(f.kinds.count==3 && !f.uid && f.search.hidden);
    assert(f.types.selectedRow==-1 && !f.primary.enabled && !f.nameField);
    assert([f.kinds[0][@"id"] isEqual:@"mix"] && [f.kinds[1][@"id"] isEqual:@"app"]);
    [f.types selectRowIndexes:[NSIndexSet indexSetWithIndex:2] byExtendingSelection:NO];
    f.nameField.stringValue=@"AU WET";
    [f validate];
    assert(!f.primary.enabled);
}
int main(int argc, char **argv) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyProhibited];
        optionalFields(NO); optionalFields(YES);
        NSString *folder=argc>1?[NSString stringWithUTF8String:argv[1]]:nil;
        ARDeviceForm *fields=[ARDeviceForm new];
        NSButton *low=[NSButton checkboxWithTitle:@"低遅延" target:nil action:NULL];
        NSButton *lim=[NSButton checkboxWithTitle:@"LIM" target:nil action:NULL];
        NSTextField *name=[NSTextField textFieldWithString:@"入力"];
        fields.inputs=[@{@"name":name,@"low_latency":low,@"limiter":lim} mutableCopy];
        fields.fields=@[@{@"key":@"name",@"type":@"text",@"required":@YES}];
        assert([fields.values isEqual:@{@"name":@"入力"}]);
        fields.fields=[fields.fields arrayByAddingObjectsFromArray:@[@{@"key":@"low_latency",@"type":@"bool"},@{@"key":@"limiter",@"type":@"bool"}]];
        for (NSNumber *on in @[@YES,@NO]) {
            low.state=on.boolValue;
            lim.state=!on.boolValue;
            NSData *wire=[NSJSONSerialization dataWithJSONObject:fields.values options:0 error:NULL];
            NSDictionary *v=[NSJSONSerialization JSONObjectWithData:wire options:0 error:NULL];
            for (NSString *key in @[@"low_latency",@"limiter"])
                assert(CFGetTypeID((__bridge CFTypeRef)v[key])==CFBooleanGetTypeID());
            assert([v[@"low_latency"] boolValue]==on.boolValue && [v[@"limiter"] boolValue]!=on.boolValue);
        }
        ARTools *form=[ARTools new];
        form.key=@"settings";
        NSRect frame=NSMakeRect(0,0,450,353);
        form.window=[[ARToolWindow alloc]initWithContentRect:frame styleMask:NSWindowStyleMaskTitled backing:NSBackingStoreBuffered defer:NO];
        NSView *content=[[TestContent alloc]initWithFrame:frame];
        form.window.contentView=content;
        [form buildSettings:content];
        NSMutableDictionary *state=[@{@"serial":@1,@"rev":@4,@"inventory":@9,@"connected":@YES,@"zoom":@100,@"engine":@{@"sample_rate":@96000},@"align":@YES,@"center":@YES} mutableCopy];
        form.state=state;
        [form updateControls:YES];
        assert(!sent && NSHeight(content.frame)==353 && !form.tabs);
        assert([form.rate.titleOfSelectedItem isEqual:@"96000 Hz"] && form.buffer && form.scale);
        snapshot(content,folder,@"settings.png");
        ARDeviceForm *manager=[ARDeviceForm new];
        manager.manager=YES;
        manager.key=@"devices";
        manager.uid=@"test";
        NSRect area=NSMakeRect(0,0,728,470);
        manager.window=[[ARDeviceWindow alloc]initWithContentRect:area styleMask:NSWindowStyleMaskTitled backing:NSBackingStoreBuffered defer:NO];
        manager.window.contentView=[[TestContent alloc]initWithFrame:area];
        [manager build:manager.window.contentView];
        NSString *reason=@"ルーティングの下書き「入力 → 出力」で使用中です。先に接続を解除してください。";
        NSMutableDictionary *device=[@{@"uid":@"test",@"name":@"入力",@"remove":@YES,@"removeBlocked":reason} mutableCopy];
        manager.state=@{@"connected":@YES,@"rows":@[device]};
        [manager validate];
        assert(manager.mixFooter.hidden && !manager.mixRate.enabled);
        assert(NSMaxY(manager.itemsTable.enclosingScrollView.frame)==NSMaxY(manager.mixFooter.frame));
        assert(!manager.remove.enabled && [manager.remove.toolTip isEqual:reason] && !manager.hint.stringValue.length);
        device[@"removeBlocked"]=NSNull.null;
        [manager validate];
        assert(manager.remove.enabled && !sent);

        method_exchangeImplementations(class_getInstanceMethod(NSWindow.class,@selector(makeKeyAndOrderFront:)),
                                       class_getInstanceMethod(NSWindow.class,@selector(ignoreFront:)));
        managerLayout(manager,folder);
        addLayout(folder);
#ifdef AR_TEST_KOE
        assert(argc==3);
        koeLayout(manager,folder,argv[2]);
#endif
        NSMutableDictionary *inventory=[@{@"serial":@13,@"rows":@[],@"kinds":@[],@"connected":@YES} mutableCopy];
        ARFormsSync(@{@"devices":inventory.copy},form.window);
        unsigned old=failures;
        inventory[@"reply"]=@{@"done":@YES};
        inventory[@"failures"]=@[@"デバイス一覧を取得できません"];
        inventory[@"failureKeys"]=@[@[@"provider",@"offline"]];
        ARFormsSync(@{@"devices":inventory.copy},form.window);
        assert(failures==old+1);
        [inventory removeObjectForKey:@"reply"];
        ARFormsSync(@{@"devices":inventory.copy},form.window);
        assert(failures==old+1);
        inventory[@"reply"]=@{@"cause":@[@"provider",@"denied"],@"error":@"拒否されました"};
        inventory[@"failureKeys"]=@[@[@"provider",@"denied"]];
        ARFormsSync(@{@"devices":inventory.copy},form.window);
        assert(failures==old+2);
        inventory[@"failureKeys"]=@[@[@"other",@"denied"]];
        ARFormsSync(@{@"devices":inventory.copy},form.window);
        assert(failures==old+4);
    }
    return 0;
}
