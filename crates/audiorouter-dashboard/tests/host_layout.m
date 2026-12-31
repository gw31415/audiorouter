// Offscreen AppKit fixture. No IPC, device enumeration, activation or visible sheets.
// xcrun clang -fobjc-arc -framework AppKit host_layout.m -o /tmp/host-layout
#ifdef BEFORE
#import "before.m"
#define PHASE @"before-"
#else
#import "../src/native.m"
#define PHASE @"after-"
#endif
#import <objc/runtime.h>
#include <assert.h>
void ARWake(void) {}
@implementation NSWindow (SilentHost)
- (void)skipOrder:(id)sender {}
- (void)skipSheet:(NSWindow *)sheet completionHandler:(void (^)(NSModalResponse))handler {}
@end
static void swap(Class c,SEL a,SEL b){
    method_exchangeImplementations(class_getInstanceMethod(c,a),class_getInstanceMethod(c,b));
}
static NSString *dir;
static void capture(NSView *view,NSString *name){
    assert(!view.window.visible);
    [view layoutSubtreeIfNeeded];
    NSBitmapImageRep *image=[view bitmapImageRepForCachingDisplayInRect:view.bounds];
    [NSGraphicsContext saveGraphicsState];
    [NSGraphicsContext setCurrentContext:[NSGraphicsContext graphicsContextWithBitmapImageRep:image]];
    [NSColor.windowBackgroundColor setFill];
    NSRectFill(view.bounds);
    [view displayRectIgnoringOpacity:view.bounds inContext:NSGraphicsContext.currentContext];
    [NSGraphicsContext restoreGraphicsState];
    NSLog(@"%@ %@",name,NSStringFromRect(view.frame));
    if(dir) assert([[image representationUsingType:NSBitmapImageFileTypePNG properties:@{}] writeToFile:[dir stringByAppendingPathComponent:[PHASE stringByAppendingString:name]] atomically:YES]);
}
#ifndef BEFORE
static int presented;
static NSWindow *lastOwner;
static void (^finish)(NSModalResponse);
@interface ProbeWindow : NSWindow
@property BOOL available;
@property NSWindowOcclusionState coverage;
@property NSWindow *editor;
@end
@implementation ProbeWindow
- (BOOL)isVisible {return _available;}
- (NSWindowOcclusionState)occlusionState {return _coverage;}
- (NSWindow *)attachedSheet {return _editor;}
@end
@implementation NSApplication (PretendActive)
- (BOOL)probeActive {return YES;}
@end
@implementation NSAlert (SilentHost)
- (void)probeSheet:(NSWindow *)window completionHandler:(void (^)(NSModalResponse))handler{
    assert([window isKindOfClass:ProbeWindow.class]);
    lastOwner=window;
    NSLog(@"alert %d %@",++presented,self.messageText);
    finish=[handler copy];
}
@end
static void drain(void){
    [[NSRunLoop mainRunLoop] runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.04]];
}
// Sheet presentation is dispatched asynchronously. A busy runner can use
// the entire first run-loop turn before it delivers the queued block.
static void waitForAlert(int expected) {
    NSTimeInterval deadline = NSProcessInfo.processInfo.systemUptime + 5.0;
    do {
        drain();
    } while (presented < expected && NSProcessInfo.processInfo.systemUptime < deadline);
}
#endif
int main(int argc,char **argv){@autoreleasepool{
    [NSApplication sharedApplication];
    [NSApp setActivationPolicy:NSApplicationActivationPolicyProhibited];
    swap(NSWindow.class,@selector(orderFront:),@selector(skipOrder:));
    swap(NSWindow.class,@selector(beginSheet:completionHandler:),@selector(skipSheet:completionHandler:));
    if(argc>1)dir=@(argv[1]);
    NSWindow *w=[[NSWindow alloc]initWithContentRect:NSMakeRect(30,100,430,465)
        styleMask:NSWindowStyleMaskTitled|NSWindowStyleMaskResizable backing:NSBackingStoreBuffered defer:NO];
    AREditSheet *edit=[AREditSheet new];
    NSMutableDictionary *s=[@{@"token":@"1",@"title":@"ゲインを変更",@"label":@"ゲイン（dB）",@"value":@"-8",@"verb":@"変更",@"hint":@"−60 〜 20（0.5 刻み）",@"error":@""} mutableCopy];
    [edit update:s.copy main:w];NSRect original=edit.panel.frame;
    capture(edit.panel.contentView,@"01-edit.png");
    s[@"error"]=@"変更を反映できません。\nデバイスの接続を確認してから、もう一度操作してください。";
    [edit update:s.copy main:w];capture(edit.panel.contentView,@"02-failure.png");
    NSRect failure=edit.panel.frame;
    s[@"error"]=@"";[edit update:s.copy main:w];
    assert(NSEqualRects(original,edit.panel.frame));
#ifdef BEFORE
    assert(!NSEqualRects(original,failure));
#else
    assert(NSEqualRects(original,failure));
    [edit submit:nil];
    const char *wire=ARNext();
    assert(wire);
    NSDictionary *event=[NSJSONSerialization JSONObjectWithData:[NSData dataWithBytes:wire length:strlen(wire)] options:0 error:NULL];
    free((void *)wire);
    assert([event[@"op"] isEqual:@"save"] && event[@"text"] && event.count==4);
#endif
    ARDetail *detail=[ARDetail new];
    NSDictionary *physical=@{@"target":@[@"device",@"USB"],@"title":@"USB マイク　接続一覧",@"rows":@[@{@"op":@"focus",@"index":@0,@"title":@"→ ヘッドフォン"}]};
    [detail update:physical main:w];
    capture(detail.panel.contentView,@"03-device.png");
    NSMutableDictionary *matrix=[@{@"target":@[@"channels",@1],@"title":@"マイク → 配信",@"start":@[@0,@0],@"sizes":@[@2,@2],@"page":@6,@"maps":@[@"モノ",@"デュアル",@"ステレオ"],@"enabled":@YES,@"existing":@YES,@"cells":@[@[@1,@1],@[@2,@2]]} mutableCopy];
    [detail update:matrix.copy main:w];
    capture(detail.panel.contentView,@"04-channels.png");
    original=detail.panel.frame;
    matrix[@"stale"]=@YES;[detail update:matrix.copy main:w];
    capture(detail.panel.contentView,@"05-stale.png");
#ifndef BEFORE
    assert(NSEqualRects(original,detail.panel.frame));
    matrix[@"stale"]=@NO;[detail update:matrix.copy main:w];
    assert(NSEqualRects(original,detail.panel.frame));
    drain();
    swap(NSApplication.class,@selector(isActive),@selector(probeActive));
    swap(NSAlert.class,@selector(beginSheetModalForWindow:completionHandler:),@selector(probeSheet:completionHandler:));
    ProbeWindow *probe=[ProbeWindow new];probe.available=YES;
    // A settings window can be key while the dashboard remains partly visible.
    ARBackdrop *back = [ARBackdrop new];
    [probe.contentView addSubview:back];
    probe.coverage = NSWindowOcclusionStateVisible;
    assert(!probe.isKeyWindow);
    [back observeVisibility:probe];
    assert([events.lastObject[@"dashboardVisible"] isEqual:@YES]);
    [events removeLastObject];
    NSUInteger count = events.count;
    [NSNotificationCenter.defaultCenter postNotificationName:NSWindowDidChangeOcclusionStateNotification object:w];
    assert(events.count == count);
    for (NSNumber *shown in @[@NO, @YES]) {
        probe.coverage = shown.boolValue ? NSWindowOcclusionStateVisible : 0;
        [NSNotificationCenter.defaultCenter postNotificationName:NSWindowDidChangeOcclusionStateNotification object:probe];
        assert([events.lastObject[@"dashboardVisible"] isEqual:shown]);
        [events removeLastObject];
    }
    [back removeFromSuperview];
    ARPresentFailure(probe,@"1"); ARPresentFailure(probe,@"2"); waitForAlert(1);
    assert(presented==1); finish(NSAlertFirstButtonReturn); waitForAlert(2);
    assert(presented==2); finish(NSAlertFirstButtonReturn); drain();
    assert(!ARPresenting && !ARFailures.count);
    ProbeWindow *editor=[ProbeWindow new];editor.available=YES;editor.identifier=@"ar.edit";
    probe.editor=editor;
    ARPresentFailure(probe,@"入力を確認してください");waitForAlert(3);
    assert(lastOwner==editor && presented==3);finish(NSAlertFirstButtonReturn);drain();
    editor.available=NO;probe.editor=nil;
    ARMainWindow=probe;
    ARPresentFailure(editor,@"保存失敗");waitForAlert(4);
    assert(lastOwner==probe && presented==4);finish(NSAlertFirstButtonReturn);drain();
    probe.available=NO;
#endif
}}
