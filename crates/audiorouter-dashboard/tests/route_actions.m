// From the repository root, compile with xcrun clang -fobjc-arc -fblocks
// -framework AppKit -Iprotocol/include crates/audiorouter-dashboard/tests/route_actions.m
// Run with an optional existing directory for PNGs. No IPC or hardware access.
#import "../src/native.m"
#import <objc/runtime.h>
#include <assert.h>

void ARWake(void) {}
@interface NSWindow (NoShow)
@end
@implementation NSWindow (NoShow)
- (void)skipOrder:(id)sender {}
@end

static void capture(NSView *v, NSString *dir, NSString *name) {
    assert(!v.window.visible);
    if (!dir) return;
    [v layoutSubtreeIfNeeded];
    NSBitmapImageRep *image = [v bitmapImageRepForCachingDisplayInRect:v.bounds];
    [NSGraphicsContext saveGraphicsState];
    [NSGraphicsContext setCurrentContext:[NSGraphicsContext graphicsContextWithBitmapImageRep:image]];
    [NSColor.windowBackgroundColor setFill];
    NSRectFill(v.bounds);
    [v displayRectIgnoringOpacity:v.bounds inContext:NSGraphicsContext.currentContext];
    [NSGraphicsContext restoreGraphicsState];
    NSData *png = [image representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
    assert([png writeToFile:[dir stringByAppendingPathComponent:name] atomically:YES]);
}
int main(int argc, char **argv) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyProhibited];
        method_exchangeImplementations(class_getInstanceMethod(NSWindow.class,@selector(orderFront:)),
                                       class_getInstanceMethod(NSWindow.class,@selector(skipOrder:)));
        NSString *dir = argc > 1 ? @(argv[1]) : nil;
        NSWindow *w = [[NSWindow alloc] initWithContentRect:NSMakeRect(0,0,320,160)
            styleMask:NSWindowStyleMaskTitled backing:NSBackingStoreBuffered defer:NO];
        ARRoute *route = [ARRoute new];
        NSMutableDictionary *state = [@{@"target":@[@"a"], @"revision":@8, @"name":@"マイク → Koe",
            @"status":@"接続中",
            @"muteEnabled":@YES, @"channelsEnabled":@YES,
            @"channels":@"チャンネル　1 → 1、1 → 2…", @"removeEnabled":@NO,
            @"removeTitle":@"接続を削除（プリセットで必須）",
            @"removeReason":@"この接続はプリセットの音声処理に必要です。",
            @"limiterScope":@"この出力では LIM を変更できません。"} mutableCopy];
        [route update:state.copy main:w];
        assert(!route.removeRoute.enabled && route.channels.enabled && route.mute.enabled);
        capture(route.panel.contentView, dir, @"route-actions-required.png");
        NSRect initial = route.panel.contentView.bounds;
        state[@"fx"] = @"FX  voiceA　voice  rev.3\n処理遅延  88 フレーム（1.83 ms）\nKoe　Pitch +4 / Formant -3.5 半音";
        [route update:state.copy main:w];
        assert(route.processing && !route.processing.hidden);
        assert([route.processingText.string isEqualToString:state[@"fx"]]);
        assert(NSMaxY(route.mute.frame) < NSMinY(route.processing.frame));
        assert(NSMaxY(route.processing.frame) < NSMinY(route.status.frame));
        capture(route.panel.contentView, dir, @"route-actions-fx.png");
        [state removeObjectForKey:@"fx"];
        [route update:state.copy main:w];
        assert(route.processing.hidden && NSEqualRects(initial, route.panel.contentView.bounds));
        state[@"channelsEnabled"] = @NO;
        state[@"muteEnabled"] = @NO;
        state[@"removeTitle"] = @"接続を削除（下書きあり）";
        [route update:state.copy main:w];
        assert(!route.removeRoute.enabled && !route.channels.enabled && !route.mute.enabled);
        for (NSView *v in route.panel.contentView.subviews) assert(![v isKindOfClass:NSSlider.class]);
        [route fire:route.channels];
        assert([events.lastObject[@"revision"] isEqual:@8]);
    }
}
