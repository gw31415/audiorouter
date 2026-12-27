// From the repository root, compile with xcrun clang -fobjc-arc -fblocks
// -framework AppKit -Iprotocol/include crates/audiorouter-dashboard/tests/route_actions.m
// Run with an optional existing directory for PNGs. No IPC or hardware access.
#import "../src/native.m"
#import "../../../apps/virtual-device/AudioRouterUI.m"
#import <objc/runtime.h>
#include <assert.h>

void ARWake(void) {}
@interface NSWindow (NoShow)
@end
@implementation NSWindow (NoShow)
- (void)skipOrder:(id)sender {}
@end

static NSDictionary *sent;
static void receive(void *ctx, const char *json) {
    sent = [NSJSONSerialization JSONObjectWithData:[NSData dataWithBytes:json length:strlen(json)]
                                             options:0 error:NULL];
}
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
static NSDictionary *snapshot(int revision, NSString *name, BOOL limiter) {
    NSString *uid = @"dev.amas.audiorouter.test";
    NSDictionary *row = @{@"uid":uid, @"id":@"mix", @"name":name, @"channels":@2,
                          @"low_latency":@YES, @"limiter":@(limiter), @"revision":@(revision)};
    return @{@"provider_id":provider, @"uid":uid, @"device":row, @"revision":@(revision)};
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
        ARVirtualMixOptions *mix = [[ARVirtualMixOptions alloc] initWithUID:@"dev.amas.audiorouter.test"
            emit:receive token:NULL];
        [w.contentView addSubview:mix];
        mix.frame = w.contentView.bounds;
        mix.hidden = NO;
        [mix update:snapshot(1, @"収録", NO)];
        NSSwitch *limit = [mix valueForKey:@"limit"];
        NSPopUpButton *channels = [mix valueForKey:@"channels"];
        NSButton *save = [mix valueForKey:@"save"];
        limit.state = 1;
        [mix changed:limit];
        NSMutableDictionary *draft = snapshot(2, @"収録", NO).mutableCopy;
        draft[@"routing_has_draft"] = @YES;
        [mix update:draft];
        assert(limit.state == 1);
        capture(w.contentView, dir, @"route-actions-mix.png");
        [mix save:nil];
        assert([sent[@"revision"] isEqual:@2] && [sent[@"values"][@"limiter"] isEqual:@YES]);
        for (NSString *key in @[@"low_latency", @"limiter"])
            assert(CFGetTypeID((__bridge CFTypeRef)sent[@"values"][key]) == CFBooleanGetTypeID());
        [mix update:snapshot(3, @"収録", YES)];
        sent = nil;
        [channels selectItemAtIndex:5];
        [mix changed:channels];
        draft = snapshot(3, @"収録", YES).mutableCopy;
        draft[@"routing_has_draft"] = @YES;
        [mix update:draft];
        [mix save:nil];
        assert(!sent && [save.toolTip containsString:@"下書き"]);
        [mix update:snapshot(4, @"録音", YES)];
        assert(channels.indexOfSelectedItem == 5 && ![save.toolTip containsString:@"ほかで"]);
        // Renaming alone preserves the draft. A concurrent channel change conflicts.
        NSMutableDictionary *concurrent = snapshot(5, @"録音", YES).mutableCopy;
        NSMutableDictionary *device = [concurrent[@"device"] mutableCopy];
        device[@"channels"] = @4;
        concurrent[@"device"] = device;
        [mix update:concurrent];
        assert(channels.indexOfSelectedItem == 5 && [save.toolTip containsString:@"ほかで"]);
        capture(w.contentView, dir, @"route-actions-conflict.png");
        [mix save:nil];
        NSAlert *alert = [mix valueForKey:@"alert"];
        assert(!sent && [alert.informativeText containsString:@"途切れ"]);
        [mix finishConfirmation:YES];
        assert([sent[@"revision"] isEqual:@5] && [sent[@"values"][@"channels"] isEqual:@6]);
        assert(!sent[@"values"][@"name"]);
        device[@"channels"] = @6;
        concurrent[@"revision"] = device[@"revision"] = @6;
        [mix update:concurrent];
        sent = nil;
        NSSwitch *latency = [mix valueForKey:@"latency"];
        latency.state = limit.state = NSControlStateValueOff;
        [mix changed:latency];
        [mix save:nil];
        assert(!sent);
        [mix finishConfirmation:YES];
        assert(sent && [sent[@"revision"] isEqual:@6]);
        for (NSString *key in @[@"low_latency", @"limiter"]) {
            assert(CFGetTypeID((__bridge CFTypeRef)sent[@"values"][key]) == CFBooleanGetTypeID());
            assert(![sent[@"values"][key] boolValue]);
        }
        // A pending or failed write must preserve the two changes for retry.
        sent = nil;
        NSMutableDictionary *pending = concurrent.mutableCopy;
        pending[@"busy"] = @YES;
        [mix update:pending];
        [mix save:nil];
        assert(!sent && !save.enabled);
        pending[@"busy"] = @NO;
        pending[@"error"] = @"保存できませんでした。";
        [mix update:pending];
        assert(save.enabled && !latency.state && !limit.state);
        [mix save:nil];
        [mix finishConfirmation:YES];
        assert(sent && [sent[@"revision"] isEqual:@6]);
        for (NSString *key in @[@"low_latency", @"limiter"])
            assert((__bridge CFTypeRef)sent[@"values"][key] == kCFBooleanFalse);
        [mix detach];

        ARRoute *route = [ARRoute new];
        NSMutableDictionary *state = [@{@"target":@[@"a"], @"revision":@8, @"name":@"マイク → Koe",
            @"status":@"接続中", @"gain":@0, @"min":@(-60), @"max":@20, @"step":@0.5,
            @"gainEnabled":@YES, @"muteEnabled":@YES, @"channelsEnabled":@YES,
            @"channels":@"チャンネル　1 → 1、1 → 2…", @"removeEnabled":@NO,
            @"removeTitle":@"接続を削除（プリセットで必須）",
            @"removeReason":@"この接続はプリセットの音声処理に必要です。",
            @"limiterScope":@"この出力では LIM を変更できません。"} mutableCopy];
        [route update:state.copy main:w];
        assert(!route.removeRoute.enabled && route.channels.enabled && route.mute.enabled);
        capture(route.panel.contentView, dir, @"route-actions-required.png");
        state[@"channelsEnabled"] = @NO;
        state[@"muteEnabled"] = @NO;
        state[@"removeTitle"] = @"接続を削除（下書きあり）";
        [route update:state.copy main:w];
        assert(!route.removeRoute.enabled && !route.channels.enabled && !route.mute.enabled);
        assert(route.slider.enabled && route.value.enabled);
        [route fire:route.slider];
        assert([events.lastObject[@"revision"] isEqual:@8]);
    }
}
