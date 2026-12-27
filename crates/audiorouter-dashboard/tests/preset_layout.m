// xcrun clang -fobjc-arc -framework AppKit tests/preset_layout.m -o /tmp/test-presets
// /tmp/test-presets [existing directory for PNG evidence]
#import "../src/native_preset.m"
#include <assert.h>

@interface TestContent : NSView
@end
@implementation TestContent
- (void)drawRect:(NSRect)rect {
    [NSColor.windowBackgroundColor setFill];
    NSRectFill(rect);
}
@end
@implementation ARSlider
@end
static unsigned presentations;
@implementation NSWindow (SkipPresentation)
- (void)skipFront:(id)sender { presentations++; }
@end
@implementation NSAlert (ConfirmDeletion)
- (void)confirmTestSheet:(NSWindow *)window completionHandler:(void (^)(NSModalResponse))handler {
    assert([self.buttons.firstObject hasDestructiveAction]);
    handler(NSAlertFirstButtonReturn);
}
@end
static NSDictionary *sent;
void AREmit(NSDictionary *event) { sent = event; }
static void snapshot(NSView *view, NSString *folder, NSString *name) {
    if (!folder) return;
    [view layoutSubtreeIfNeeded];
    NSBitmapImageRep *image = [view bitmapImageRepForCachingDisplayInRect:view.bounds];
    [view cacheDisplayInRect:view.bounds toBitmapImageRep:image];
    NSData *png = [image representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
    assert([png writeToFile:[folder stringByAppendingPathComponent:name] atomically:YES]);
}
int main(int argc, char **argv) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        method_exchangeImplementations(class_getInstanceMethod(NSWindow.class,@selector(makeKeyAndOrderFront:)),
            class_getInstanceMethod(NSWindow.class,@selector(skipFront:)));
        method_exchangeImplementations(class_getInstanceMethod(NSAlert.class,@selector(beginSheetModalForWindow:completionHandler:)),
            class_getInstanceMethod(NSAlert.class,@selector(confirmTestSheet:completionHandler:)));
        NSString *folder = argc>1 ? @(argv[1]) : nil;
        ARPreset *p = [ARPreset new];
        NSArray *rows = @[
            @{@"label":@"あまいも",@"key":@[@"scene",@"あまいも"],@"enabled":@YES,@"remove":@NO},
            @{@"label":@"通話",@"key":@[@"preset",@"通話"],@"enabled":@YES,@"remove":@YES}];
        NSArray *fields = @[
            @{@"label":@"ピッチ",@"id":@"pitch",@"type":@"number",@"editable":@YES,@"value":@0},
            @{@"label":@"フォルマント",@"id":@"formant",@"type":@"number",@"editable":@YES,@"value":@1.5},
            @{@"label":@"モニター音量",@"id":@"monitor",@"type":@"number",@"editable":@YES,@"value":@(-12),@"unit":@"dB"},
            @{@"label":@"マイクをミュート",@"id":@"mute",@"type":@"boolean",@"editable":@YES,@"value":@NO}];
        NSArray *mic = @[@{@"label":@"マイク",@"id":@"input_device",@"type":@"device",@"editable":@YES,
            @"value":@"mic",@"options":@[@{@"id":@"mic",@"label":@"Razer Kraken X USB"},@{@"id":@"built-in",@"label":@"内蔵マイク"}]}];
        for (int i=0; i<2; i++) {
            NSDictionary *state = @{@"manager":@YES,@"rows":rows,@"item":rows[i],@"fields":i?fields:mic,
                @"target":@[rows[i][@"key"],@18],@"message":@""};
            [p update:state main:nil];
            assert(!p.panel.visible && p.table.selectedRow==i && p.table.style==NSTableViewStyleSourceList);
            assert(p.remove.enabled==i && p.table.numberOfRows==2);
            assert([p.heading.stringValue containsString:@"一時変更"] == (i == 1));
            if (i) assert(p.sliders.count==3 && p.sliders[@"formant"].doubleValue==1.5);
            assert(!p.remove.bordered && p.remove.image != nil);
            if (!i) {
                NSView *old = p.panel.contentView;
                assert(NSEqualSizes(old.bounds.size,NSMakeSize(728,470)));
                assert(p.panel.styleMask & NSWindowStyleMaskResizable);
                [p.panel setContentSize:p.panel.contentMinSize];
                [old layoutSubtreeIfNeeded];
                assert(NSMaxY(p.scroll.frame)==308);
                assert(NSMaxY(p.table.enclosingScrollView.frame)==294);
                assert(NSMaxX(p.scroll.documentView.subviews.lastObject.frame)<=p.scroll.contentSize.width);
                [p.panel setContentSize:NSMakeSize(728,470)];
                p.panel.contentView = [[TestContent alloc] initWithFrame:old.bounds];
                [p.panel.contentView addSubview:old];
            }
            snapshot(p.panel.contentView,folder,i?@"presets-edit.png":@"presets-mic.png");
            if (!i) {
                NSPopUpButton *popup = p.scroll.documentView.subviews.lastObject;
                assert([popup isKindOfClass:NSPopUpButton.class] && popup.numberOfItems==2);
                [popup selectItemAtIndex:1];
                [p fire:popup];
                assert([sent[@"op"] isEqual:@"option"] && [sent[@"option"] isEqual:@"built-in"]);
                [p.table selectRowIndexes:[NSIndexSet indexSetWithIndex:1] byExtendingSelection:NO];
                assert([sent[@"op"] isEqual:@"select"] && [sent[@"key"] isEqual:rows[1][@"key"]]);
            } else {
                NSMutableDictionary *reopen = [state mutableCopy];
                reopen[@"presentation"] = @2;
                unsigned before = presentations;
                [p update:reopen main:nil];
                [p update:reopen main:nil];
                assert(presentations == before+1 && p.table.selectedRow == 1);
                [p removePreset:nil];
                assert([sent[@"op"] isEqual:@"delete"] && [sent[@"target"] isEqual:state[@"target"]]);
                [p fire:p.sliders[@"pitch"]];
                assert([sent[@"op"] isEqual:@"slide"] && [sent[@"target"] isEqual:state[@"target"]]);
            }
        }
        [p update:@{@"manager":@YES,@"rows":@[],@"fields":@[],@"item":@{@"label":@""},@"target":@[NSNull.null,@19],@"message":@"プリセットがありません。"} main:nil];
        assert(p.table.numberOfRows==0 && !p.remove.enabled && !p.empty.hidden);
    }
}
