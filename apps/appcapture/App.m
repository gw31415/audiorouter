#import "Handoff.m"
#import "DeviceOptions.m"
#import <Carbon/Carbon.h>
#import <ServiceManagement/ServiceManagement.h>

static NSStatusItem *item;
static NSMenu *controls;
static ADSHandle *service;
static bool temporary;
static dispatch_queue_t actions;
static bool showIcon(SMAppServiceStatus state) {
    return state == SMAppServiceStatusEnabled;
}
static void syncIcon(void) {
    bool wanted = !temporary && showIcon(SMAppService.mainAppService.status);
    if (!wanted && item) {
        item.menu = nil;
        [NSStatusBar.systemStatusBar removeStatusItem:item];
        item = nil;
    } else if (wanted && !item) {
        item = [NSStatusBar.systemStatusBar statusItemWithLength:NSVariableStatusItemLength];
        item.button.image = [NSImage imageWithSystemSymbolName:@"waveform.badge.mic"
                                      accessibilityDescription:@"AppCapture"];
        if (!item.button.image)
            item.button.title = @"AC";
        item.button.toolTip = @"AppCapture";
        item.menu = controls;
    }
}
// Sealing the queue before returning "idle" prevents a racing proxy start.
// A disconnected or uninitialized owner is never treated as idle.
static bool releaseIfIdle(void) {
    if (!groups || hosted || detachedDemand)
        return false;
    for (Group *g in groups.allValues)
        if (g->armed || g->pending || g->ring || g->consumer || (g->selection.count && !hostPID))
            return false;
    closing = true;
    return true;
}
@interface ACWindowContent : NSView
@end
@implementation ACWindowContent
- (void)drawRect:(NSRect)rect {
    [NSColor.windowBackgroundColor setFill];
    NSRectFill(rect);
    [NSColor.separatorColor setFill];
    NSRectFillUsingOperation(NSMakeRect(0, 45, self.bounds.size.width, 1),
                             NSCompositingOperationSourceOver);
}
@end
@interface App : NSObject <NSApplicationDelegate, NSMenuDelegate> {
    NSWindow *panel;
    ACDeviceOptionsView *options;
    NSButton *loginButton, *approval;
    NSDictionary *previous;
    BOOL polling, closed, checking, transferring;
}
- (void)showOptions:(id)sender;
- (void)prepareWindow;
- (void)refreshOptions;
@end
@implementation App
- (void)applicationDidFinishLaunching:(NSNotification *)note {
    actions = dispatch_queue_create("dev.amas.appcapture.window", DISPATCH_QUEUE_SERIAL);
    ADSConfig config = {sizeof config, ADS_STANDALONE, ADS_CLAIM_IF_IDLE};
    ADSState state = {sizeof state};
    [NSUUID.UUID getUUIDBytes:config.host_instance];
    serviceOpen(&config, &service, &state);
    temporary = !service || state.locality == ADS_PROXY;
    NSMenu *bar = [NSMenu new];
    NSMenu *appMenu = [[NSMenu alloc] initWithTitle:@"AppCapture"];
    [appMenu addItemWithTitle:@"AppCapture を終了" action:@selector(terminate:) keyEquivalent:@"q"];
    [bar addItemWithTitle:@"AppCapture" action:nil keyEquivalent:@""].submenu = appMenu;
    NSMenu *file = [[NSMenu alloc] initWithTitle:@"ファイル"];
    [file addItemWithTitle:@"閉じる" action:@selector(performClose:) keyEquivalent:@"w"];
    [bar addItemWithTitle:file.title action:nil keyEquivalent:@""].submenu = file;
    NSMenu *edit = [[NSMenu alloc] initWithTitle:@"編集"];
    [edit addItemWithTitle:@"取り消す" action:@selector(undo:) keyEquivalent:@"z"];
    [edit addItemWithTitle:@"カット" action:@selector(cut:) keyEquivalent:@"x"];
    [edit addItemWithTitle:@"コピー" action:@selector(copy:) keyEquivalent:@"c"];
    [edit addItemWithTitle:@"ペースト" action:@selector(paste:) keyEquivalent:@"v"];
    [edit addItemWithTitle:@"すべてを選択" action:@selector(selectAll:) keyEquivalent:@"a"];
    [bar addItemWithTitle:edit.title action:nil keyEquivalent:@""].submenu = edit;
    NSApp.mainMenu = bar;
    controls = [[NSMenu alloc] initWithTitle:@"AppCapture"];
    controls.delegate = self;
    syncIcon();
    [NSRunLoop.mainRunLoop
        addTimer:[NSTimer timerWithTimeInterval:1
                                        repeats:YES
                                          block:^(NSTimer *t) {
                                            syncIcon();
                                            [self refreshOptions];
                                            [self checkIdle];
                                          }]
         forMode:NSRunLoopCommonModes];
    NSAppleEventDescriptor *event = NSAppleEventManager.sharedAppleEventManager.currentAppleEvent;
    BOOL login =
        [event paramDescriptorForKeyword:keyAEPropData].enumCodeValue == keyAELaunchedAsLogInItem ||
        [event paramDescriptorForKeyword:keyAELaunchedAsLogInItem] != nil;
    if (!login)
        [self showOptions:nil];
    else if (temporary && service && service->ready)
        [NSApp terminate:nil];
    else {
        closed = YES;
        if (temporary)
            [self awaitHost:nowNS() + 8 * SECOND];
    }
}
- (BOOL)applicationShouldTerminateAfterLastWindowClosed:(NSApplication *)app {
    closed = YES;
    [self checkIdle];
    return temporary;
}
- (void)checkIdle {
    if (!closed || temporary || checking || transferring || panel.visible)
        return;
    BOOL exitWhenIdle = SMAppService.mainAppService.status == SMAppServiceStatusNotRegistered;
    checking = YES;
    dispatch_async(actions, ^{
        __block bool idle = false, giveToHost = false;
        dispatch_sync(controlQueue, ^{
            giveToHost = sealForHost();
            idle = giveToHost || (exitWhenIdle && !hostPID && releaseIfIdle());
        });
        dispatch_async(dispatch_get_main_queue(), ^{
            checking = NO;
            if (!idle)
                return;
            if (giveToHost && closed && !panel.visible) {
                [self awaitHost:nowNS() + 8 * SECOND];
                return;
            }
            if (closed && !panel.visible &&
                SMAppService.mainAppService.status == SMAppServiceStatusNotRegistered)
                [NSApp terminate:nil];
            else
                dispatch_async(controlQueue, ^{ closing = false; });
        });
    });
}
// Wait off the main queue. A failed takeover returns to local ownership
// through the same exclusive lock. Opening a window interrupts the wait.
- (void)awaitHost:(uint64_t)deadline {
    transferring = YES;
    temporary = YES;
    syncIcon();
    BOOL visible = !closed || panel.visible;
    dispatch_async(actions, ^{
        BOOL expired = nowNS() >= deadline;
        BOOL ready = pollHandoff(&service, visible || expired);
        BOOL local = service && !service->proxy;
        dispatch_async(dispatch_get_main_queue(), ^{
            // An existing signed owner can hold the lock while its ledger
            // needs repair. Never spin or steal its lock on a failed claim.
            if (ready || expired || local || !closed || panel.visible) {
                transferring = NO;
                temporary = !local;
                if (!local && closed && !panel.visible)
                    [NSApp terminate:nil];
                else {
                    syncIcon();
                    [self refreshOptions];
                }
                return;
            }
            dispatch_after(dispatch_time(DISPATCH_TIME_NOW, SECOND / 2),
                           dispatch_get_main_queue(), ^{ [self awaitHost:deadline]; });
        });
    });
}
- (BOOL)applicationShouldHandleReopen:(NSApplication *)app hasVisibleWindows:(BOOL)visible {
    [self showOptions:nil];
    return NO;
}
- (void)applicationWillTerminate:(NSNotification *)note {
    dispatch_sync(actions, ^{
        serviceClose(service);
        service = NULL;
    });
}
#import "Controls.m"
- (void)login:(id)sender {
    SMAppService *service = SMAppService.mainAppService;
    BOOL enabled = service.status == SMAppServiceStatusEnabled ||
                   service.status == SMAppServiceStatusRequiresApproval;
    NSError *err = nil;
    if (!(enabled ? [service unregisterAndReturnError:&err]
                  : [service registerAndReturnError:&err])) {
        [options notice:@"ログイン項目を変更できません"];
        [SMAppService openSystemSettingsLoginItems];
    } else if (service.status == SMAppServiceStatusRequiresApproval)
        [SMAppService openSystemSettingsLoginItems];
    syncIcon();
    [self refreshOptions];
}
- (void)menuNeedsUpdate:(NSMenu *)menu {
    [menu removeAllItems];
    [menu addItemWithTitle:@"AppCapture を開く…" action:@selector(showOptions:) keyEquivalent:@""]
        .target = self;
    [menu addItem:NSMenuItem.separatorItem];
    NSMenuItem *login = [menu addItemWithTitle:@"ログイン時にメニューバーに常駐"
                                        action:@selector(login:)
                                 keyEquivalent:@""];
    login.target = self;
    SMAppServiceStatus state = SMAppService.mainAppService.status;
    login.state = state == SMAppServiceStatusEnabled
                      ? NSControlStateValueOn
                      : (state == SMAppServiceStatusRequiresApproval ? NSControlStateValueMixed
                                                                     : NSControlStateValueOff);
    [menu addItemWithTitle:@"AppCapture を終了" action:@selector(terminate:) keyEquivalent:@"q"];
}
@end
int main(void) {
    @autoreleasepool {
        NSApplication *application = NSApplication.sharedApplication;
        App *delegate = [App new];
        application.delegate = delegate;
        [application run];
        (void)delegate;
    }
    return 0;
}
