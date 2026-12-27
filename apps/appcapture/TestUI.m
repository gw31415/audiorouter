// No device enumeration, socket, audio, or visible windows in this fixture.
#define main appMain
#import "App.m"
#undef main
#import "Embedded.m"
#import <assert.h>
#import <objc/runtime.h>

// Capture the real completion handler without ordering any windows onscreen.
static void (^dismiss)(NSModalResponse);
@interface NSAlert (Fixture)
- (void)fixtureSheet:(NSWindow *)parent completionHandler:(void (^)(NSModalResponse))handler;
@end
@implementation NSAlert (Fixture)
- (void)fixtureSheet:(NSWindow *)parent completionHandler:(void (^)(NSModalResponse))handler {
    assert(!parent.visible && !dismiss);
    dismiss = handler;
}
@end

static NSDictionary *sent;
static void record(void *ctx, const char *json) {
    sent = [NSJSONSerialization JSONObjectWithData:[NSData dataWithBytes:json length:strlen(json)]
                                           options:0
                                             error:nil];
}
static void picture(NSView *view, NSString *name) {
    [view layoutSubtreeIfNeeded];
    if (NSProcessInfo.processInfo.arguments.count < 2)
        return;
    NSBitmapImageRep *rep = [view bitmapImageRepForCachingDisplayInRect:view.bounds];
    [view cacheDisplayInRect:view.bounds toBitmapImageRep:rep];
    NSData *data = [rep representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
    NSString *path = [NSProcessInfo.processInfo.arguments[1]
        stringByAppendingPathComponent:[NSString
                                           stringWithFormat:@"appcapture-native-%@.png", name]];
    assert([data writeToFile:path atomically:YES]);
}
static void feed(void *handle, NSDictionary *snapshot) {
    if (snapshot[@"groups"]) {
        NSDictionary *d = [snapshot[@"groups"] firstObject];
        NSMutableDictionary *wire = [snapshot mutableCopy];
        [wire removeObjectsForKeys:@[@"groups", @"items"]];
        wire[@"uid"] = d[@"uid"];
        wire[@"display_id"] = snapshot[@"display_id"] ?: @"view-a";
        [wire removeObjectForKey:@"candidates_pending"];
        wire[@"panel"] = @{@"device":d, @"items":snapshot[@"items"],
                           @"candidates_pending":snapshot[@"candidates_pending"] ?: @NO};
        snapshot = wire;
    }
    NSData *data = [NSJSONSerialization dataWithJSONObject:snapshot options:0 error:nil];
    audio_device_ui_update_v1(
        handle, [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding].UTF8String);
}
int main(void) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        NSWindow *w = [[NSWindow alloc] initWithContentRect:NSMakeRect(0, 0, 700, 460)
                                                  styleMask:NSWindowStyleMaskBorderless
                                                    backing:NSBackingStoreBuffered
                                                      defer:NO];
        NSView *root = w.contentView;
        NSMutableDictionary *a = [@{
            @"name" : @"音楽とブラウザ",
            @"uid" : @"A",
            @"id" : @"a",
            @"bundle_ids" : @[ @"music", @"com.apple.Safari" ],
            @"unavailable_ids" : @[ @"blocked" ]
        } mutableCopy];
        NSDictionary *b = @{
            @"name" : @"動画音声",
            @"uid" : @"B",
            @"id" : @"b",
            @"bundle_ids" : @[ @"video" ]
        };
        NSMutableDictionary *s = [@{
            @"groups" : @[],
            @"revision" : @5,
            @"owner_role" : @"host",
            @"owner_epoch" : @"00000000000000000000000000000001",
            @"items" : @[
                @{@"id" : @"music", @"label" : @"ミュージック"},
                @{@"id" : @"video", @"label" : @"QuickTime Player"},
                @{@"id" : @"blocked", @"label" : @"対象外"},
                @{@"id" : @"com.apple.Safari", @"label" : @"Safari"}
            ]
        } mutableCopy];
        ACDeviceOptionsView *v = [[ACDeviceOptionsView alloc] initWithUID:nil
                                                                     send:^(NSDictionary *q) {
                                                                       sent = q;
                                                                     }];
        v.frame = root.bounds;
        [root addSubview:v];
        [v update:s];
        picture(v, @"empty");
        [[v valueForKey:@"first"] performClick:nil];
        picture(v, @"add");
        NSTextField *field = [v valueForKey:@"nameField"];
        NSButton *create = [v valueForKey:@"save"];
        assert(!create.enabled);
        NSNotification *changed = [NSNotification notificationWithName:NSControlTextDidChangeNotification object:field];
        for (NSString *invalid in @[@"  ", @"中\n間", [@"あ" stringByPaddingToLength:43 withString:@"あ" startingAtIndex:0]]) {
            field.stringValue = invalid;
            [v controlTextDidChange:changed];
            assert(!create.enabled);
        }
        s[@"groups"] = @[ b ];
        [v update:s.copy];
        field.stringValue = b[@"name"];
        [v controlTextDidChange:changed];
        assert(!create.enabled);
        picture(v, @"duplicate");
        field.stringValue = @" 音楽とブラウザ ";
        [v controlTextDidChange:changed];
        assert(create.enabled);
        picture(v, @"valid");
        [[v valueForKey:@"save"] performClick:nil];
        assert([sent[@"op"] isEqual:@"appcapture.create"] && [sent[@"name"] isEqual:a[@"name"]]);
        Method sheet = class_getInstanceMethod(NSAlert.class, @selector(beginSheetModalForWindow:completionHandler:));
        Method fixture = class_getInstanceMethod(NSAlert.class, @selector(fixtureSheet:completionHandler:));
        method_exchangeImplementations(sheet, fixture);
        for (int attempt = 0; attempt < 2; ++attempt) {
            s[@"error"] = @"保存できません";
            [v update:s.copy];
            assert(dismiss && create.enabled && [field.stringValue isEqual:@" 音楽とブラウザ "]);
            [w makeFirstResponder:nil];
            dismiss(NSAlertFirstButtonReturn);
            dismiss = nil;
            assert(field.currentEditor && w.firstResponder == field.currentEditor);
            picture(v, @"retry");
            [create performClick:nil];
        }
        method_exchangeImplementations(sheet, fixture);
        [s removeObjectForKey:@"error"];
        s[@"groups"] = @[ a ];
        s[@"created_uid"] = @"A";
        [v update:s.copy];
        [s removeObjectForKey:@"created_uid"];

        picture(v, @"single");
        s[@"groups"] = @[ a, b ];
        [v update:s.copy];
        picture(v, @"multiple");
        NSScrollView *sc = [v valueForKey:@"apps"];
        assert([sc.documentView subviews].count == 3);
        [[[sc.documentView subviews] objectAtIndex:1] performClick:nil];
        assert([sent[@"op"] isEqual:@"appcapture.put"] && [sent[@"uid"] isEqual:@"A"] &&
               [sent[@"payload"][@"bundle_ids"] containsObject:@"video"]);
        assert([sent[@"owner_epoch"] isEqual:s[@"owner_epoch"]]);
        [[v valueForKey:@"rename"] performClick:nil];
        field.stringValue = @"変更した名前";
        [v controlTextDidChange:changed];
        [[v valueForKey:@"save"] performClick:nil];
        assert([sent[@"op"] isEqual:@"appcapture.rename"] && [sent[@"uid"] isEqual:@"A"] &&
               [sent[@"name"] isEqual:@"変更した名前"]);
        temporary = true;
        App *remote = [App new];
        [remote prepareWindow];
        assert(![remote valueForKey:@"loginButton"] && ![remote valueForKey:@"approval"]);
        assert([remote applicationShouldTerminateAfterLastWindowClosed:NSApp]);
        temporary = false;
        App *app = [App new];
        [app prepareWindow];
        NSWindow *panel = [app valueForKey:@"panel"];
        ACDeviceOptionsView *windowOptions = [app valueForKey:@"options"];
        [[app valueForKey:@"approval"] setHidden:YES];
        panel.appearance = [NSAppearance appearanceNamed:NSAppearanceNameAqua];
        [windowOptions update:s.copy];
        assert(!panel.visible);
        picture(panel.contentView, @"window");
        panel.appearance = [NSAppearance appearanceNamed:NSAppearanceNameDarkAqua];
        picture(panel.contentView, @"window-dark");
        [panel setContentSize:panel.contentMinSize];
        [[app valueForKey:@"approval"] setHidden:NO];
        picture(panel.contentView, @"approval");
        [v close];
        void *p = audio_device_ui_create_v1((__bridge void *)root, "A", record, NULL);
        v = (__bridge ACDeviceOptionsView *)p;
        audio_device_ui_frame_v1(p, 0, 0, 400, 306);
        feed(p, s);
        assert(![v valueForKey:@"rename"]);
        s[@"display_id"] = @"view-b";
        s[@"presentation"] = @"manager";
        feed(p, s);
        for (NSNumber *width in @[@320, @457, @649]) {
            audio_device_ui_frame_v1(p, 0, 0, width.doubleValue, 306);
            [v layoutSubtreeIfNeeded];
            for (NSString *key in @[@"heading", @"rename", @"count"])
                assert(![v valueForKey:key]);
            NSView *find = [v valueForKey:@"search"], *choices = [v valueForKey:@"apps"];
            assert(NSMinY(find.frame) == 0 && NSWidth(find.frame) == width.doubleValue - 4);
            assert(NSWidth(choices.frame) == width.doubleValue && NSMaxY(choices.frame) == 306);
        }
        NSScrollView *embeddedList = [v valueForKey:@"apps"];
        [embeddedList.documentView.subviews[1] performClick:nil];
        assert([sent[@"op"] isEqual:@"provider.put"] &&
               [sent[@"display_id"] isEqual:@"view-b"] && [sent[@"payload"][@"id"] isEqual:@"a"] &&
               [sent[@"payload"][@"bundle_ids"] containsObject:@"video"] && !sent[@"id"]);
        [s removeObjectForKey:@"display_id"];
        audio_device_ui_frame_v1(p, 0, 0, 400, 306);
        feed(p, s);
        assert(!v.appearance);
        root.appearance = [NSAppearance appearanceNamed:NSAppearanceNameDarkAqua];
        assert([v.effectiveAppearance.name isEqual:NSAppearanceNameDarkAqua]);
        picture(v, @"selection-dark");
        root.appearance = [NSAppearance appearanceNamed:NSAppearanceNameAqua];
        assert([v.effectiveAppearance.name isEqual:NSAppearanceNameAqua]);
        picture(v, @"selection");
        audio_device_ui_frame_v1(p, 0, 0, 320, 306);
        picture(v, @"selection-narrow");
        audio_device_ui_frame_v1(p, 0, 0, 400, 306);
        [[v valueForKey:@"search"] setStringValue:@"safari"];
        feed(p, s);
        picture(v, @"search");
        NSScrollView *sources = [v valueForKey:@"apps"];
        NSRect previousFrame = sources.frame;
        sent = nil;
        a[@"message"] = @"オーディオ機器を確認しています";
        feed(p, s);
        assert(!sent);
        a[@"message"] = @"アプリ音声を取得できません。システムオーディオ録音の許可を確認してください。";
        feed(p, s);
        picture(v, @"denied");
        assert(NSEqualRects(previousFrame, sources.frame) && [sent[@"op"] isEqual:@"error"]);
        sent = nil;
        feed(p, s);
        assert(!sent);
        a[@"name"] = @"とても長い仮想デバイスの名前を使った確認用のテスト";
        feed(p, s);
        audio_device_ui_frame_v1(p, 0, 0, 320, 306);
        picture(v, @"narrow");
        [[v valueForKey:@"search"] setStringValue:@"対象外"];
        feed(p, s);
        picture(v, @"blocked");
        audio_device_ui_frame_v1(p, 0, 0, 400, 306);
        s[@"groups"] = @[ b ];
        feed(p, s);
        picture(v, @"missing");
        assert(![v valueForKey:@"device"]);
        feed(p, @{@"error" : @"通信が切断されました"});
        picture(v, @"disconnected");
        assert(![v valueForKey:@"device"]);
        NSTextField *emptyText = [v valueForKey:@"emptyText"];
        assert([emptyText.stringValue isEqual:@"未接続"]);
        sent = nil;
        feed(p, @{@"pending" : @YES, @"message":@"デバイスを準備しています…"});
        picture(v, @"pending");
        assert(!sent);
        assert(![[v valueForKey:@"detail"] isHidden] && [[v valueForKey:@"search"] isEnabled]);
        assert(!sources.documentView.subviews.count);
        [a removeObjectForKey:@"message"];
        {
            NSMutableDictionary *initial=s.mutableCopy;
            initial[@"groups"]=@[a];
            initial[@"items"]=@[];
            initial[@"candidates_pending"]=@YES;
            NSSearchField *query=[v valueForKey:@"search"];
            query.stringValue=@"";
            feed(p,initial);
            assert(query.enabled && sources.documentView.subviews.count==2);
            NSButton *choice=sources.documentView.subviews.firstObject;
            assert(choice.state && !choice.enabled);
            [choice performClick:nil];
            assert(!sent);
            query.stringValue=@"Safari";
            initial[@"items"]=s[@"items"];
            initial[@"candidates_pending"]=@NO;
            feed(p,initial);
            assert([query.stringValue isEqual:@"Safari"] && sources.documentView.subviews.count==1);
            assert([sources.documentView.subviews.firstObject isEnabled]);
        }
        feed(p, @{@"pending" : @YES, @"error" : @"提供元が更新されました。AudioRouter を終了して再起動してください。"});
        assert([emptyText.stringValue isEqual:@"未接続"]);
        picture(v, @"restart");
        s[@"groups"] = @[ a, b ];
        [[v valueForKey:@"search"] setStringValue:@""];
        s[@"provider_error"] = @"offline";
        feed(p, s);
        picture(v, @"stale");
        NSButton *source = [sources.documentView subviews].firstObject;
        assert(!source.enabled && !sent);
        [source performClick:nil];
        assert(!sent);
        [s removeObjectForKey:@"provider_error"];
        feed(p, s);
        assert(source.enabled);
        assert([v valueForKey:@"device"]);
        audio_device_ui_destroy_v1(p);
        assert(!v.superview);
        puts("AppCapture view and embedded actions passed");
    }
}
