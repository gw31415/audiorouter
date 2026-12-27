#import <AppKit/AppKit.h>
#import "DeviceOptions.h"
#include <assert.h>

@interface NSView (ConfirmationTest)
- (void)finishConfirmation:(BOOL)accepted;
@end

static NSDictionary *sent;
static unsigned sends;
static void receive(void *ctx, const char *json) {
    assert(ctx == &sent && !sent);
    sends++;
    sent = [NSJSONSerialization JSONObjectWithData:[NSData dataWithBytes:json length:strlen(json)]
                                           options:0 error:nil];
}

static void snapshot(NSView *view, NSString *dir, NSString *file) {
    if (!dir) return;
    [view layoutSubtreeIfNeeded];
    NSBitmapImageRep *bitmap = [view bitmapImageRepForCachingDisplayInRect:view.bounds];
    [view cacheDisplayInRect:view.bounds toBitmapImageRep:bitmap];
    NSData *png = [bitmap representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
    assert([png writeToFile:[dir stringByAppendingPathComponent:file] atomically:YES]);
}

int main(int argc, char **argv) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyProhibited];
        NSString *dir = argc > 1 ? [NSString stringWithUTF8String:argv[1]] : nil;
        for (int dark = 0; dark < 2; dark++) {
            CGFloat height = 202;
            CGFloat width = dark ? 320 : 649;
            NSWindow *window = [[NSWindow alloc] initWithContentRect:NSMakeRect(0, 0, width, height)
                styleMask:NSWindowStyleMaskBorderless backing:NSBackingStoreBuffered defer:NO];
            window.appearance = [NSAppearance appearanceNamed:dark ? NSAppearanceNameDarkAqua : NSAppearanceNameAqua];
            NSView *parent = window.contentView;
            parent.wantsLayer = YES;
            [window.appearance performAsCurrentDrawingAppearance:^{
                parent.layer.backgroundColor = NSColor.windowBackgroundColor.CGColor;
            }];
            NSDictionary *changes = @{@"input_only":@YES, @"limiter":@YES, @"channels":@4, @"low_latency":@NO};
            for (NSString *key in changes) {
                BOOL limiterOnly = [key isEqual:@"limiter"];
                sent = nil;
                sends = 0;
                void *h = audio_device_ui_create_v1((__bridge void *)parent, "dev.amas.audiorouter.fixture", receive, &sent);
                assert(h);
                NSView *view = (__bridge NSView *)h;
                audio_device_ui_frame_v1(h, 0, 0, width, height);
                assert(!view.hidden);
                const char *state = "{\"presentation\":\"manager\",\"provider_id\":\"dev.amas.audiorouter\",\"uid\":\"dev.amas.audiorouter.fixture\","
                    "\"revision\":4,\"processor_id\":null,\"busy\":false,\"device\":{\"uid\":\"dev.amas.audiorouter.fixture\","
                    "\"revision\":4,\"name\":\"配信用ミックス\",\"id\":\"stream-mix\",\"channels\":2,\"low_latency\":true,\"limiter\":false}}";
                NSString *initial = @(state);
                audio_device_ui_update_v1(h, initial.UTF8String);
                assert(!sent);
                if (limiterOnly)
                    snapshot(parent, dir, dark ? @"virtual-mix-manager-dark.png" : @"virtual-mix-manager-light.png");
                NSButton *save = nil;
                NSSwitch *lim = nil, *latency = nil, *inputOnly = nil;
                NSPopUpButton *channels = nil;
                for (NSControl *item in view.subviews) {
                    assert(![item.accessibilityLabel isEqual:@"名前"]);
                    if ([item.accessibilityLabel isEqual:@"チャンネル数"]) channels = (NSPopUpButton *)item;
                    if ([item.accessibilityLabel isEqual:@"入力専用（マイク）"]) inputOnly = (NSSwitch *)item;
                    if ([item.accessibilityLabel isEqual:@"低遅延モード"]) latency = (NSSwitch *)item;
                    if (item.action == NSSelectorFromString(@"save:")) save = (NSButton *)item;
                    if ([item.accessibilityLabel isEqual:@"出力リミッター（LIM）"]) lim = (NSSwitch *)item;
                }
                assert(lim && latency && channels && save && !save.enabled);
                NSMutableDictionary *values = [@{@"channels":@2,
                    @"input_only":@NO, @"low_latency":@YES, @"limiter":@NO} mutableCopy];
                values[key] = changes[key];
                if ([key isEqual:@"channels"]) {
                    [channels selectItemAtIndex:[values[key] integerValue] - 1];
                    [channels sendAction:channels.action to:channels.target];
                } else {
                    NSSwitch *toggle = limiterOnly ? lim : [key isEqual:@"input_only"] ? inputOnly : latency;
                    toggle.state = [values[key] boolValue] ? NSControlStateValueOn : NSControlStateValueOff;
                    [toggle sendAction:toggle.action to:toggle.target];
                }
                audio_device_ui_frame_v1(h, 0, 0, 379, height);
                [view layoutSubtreeIfNeeded];
                assert(NSMaxX(save.frame) <= 379 && NSMaxX(save.frame) > 360);
                audio_device_ui_frame_v1(h, 0, 0, width, height);
                initial = [[initial stringByReplacingOccurrencesOfString:@"配信用ミックス" withString:@"改名済み"]
                    stringByReplacingOccurrencesOfString:@"\"revision\":4" withString:@"\"revision\":6"];
                audio_device_ui_update_v1(h, initial.UTF8String);
                assert(![[view valueForKey:@"conflict"] boolValue]);
                assert(save.enabled && !sends);
                [save sendAction:save.action to:save.target];
                if (!limiterOnly) {
                    assert(!sent && !sends && [view valueForKey:@"alert"]);
                    NSString *newer = [initial stringByReplacingOccurrencesOfString:@"\"revision\":6"
                                                                         withString:@"\"revision\":5"];
                    audio_device_ui_update_v1(h, newer.UTF8String);
                    [view finishConfirmation:YES];
                    assert(!sent && !sends);
                    audio_device_ui_update_v1(h, initial.UTF8String);
                    [save sendAction:save.action to:save.target];
                    [view finishConfirmation:NO];
                    assert(!sent && !sends);
                    [save sendAction:save.action to:save.target];
                    [view finishConfirmation:YES];
                }
                NSDictionary *expected = @{@"op":@"provider.update", @"provider":@"dev.amas.audiorouter",
                    @"uid":@"dev.amas.audiorouter.fixture", @"revision":@6, @"values":values};
                assert(sends == 1 && [sent isEqual:expected] && !save.enabled);
                [save sendAction:save.action to:save.target];
                assert(sends == 1);
                audio_device_ui_update_v1(h, "{\"uid\":\"replacement\"}");
                assert(!lim.enabled && !save.enabled);
                audio_device_ui_frame_v1(h, 0, 0, 0, 0);
                assert(view.hidden);
                audio_device_ui_destroy_v1(h);
                assert(!view.superview);
            }
        }
    }
}
