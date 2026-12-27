// The window never touches owner state directly. UI actions and polling use
// the same serialized requests when acting as a temporary remote window.
static NSDictionary *windowRequest(NSString *op, NSDictionary *args) {
    if (!service)
        return answer(ADS_UNAVAILABLE, nil);
    NSMutableDictionary *fields = args.mutableCopy;
    [fields removeObjectsForKeys:@[@"op", @"owner_epoch"]];
    NSDictionary *q = @{@"op":op, @"args":fields, @"request_id":NSUUID.UUID.UUIDString,
                         @"owner_epoch":args[@"owner_epoch"] ?: hexID(service->epoch)};
    return exchangeRequest(service, q);
}
- (void)performLocal:(NSDictionary *)q {
    dispatch_async(actions, ^{
        NSString *op = q[@"op"];
        if (!op && (!service || (service->proxy && service->fd < 0))) {
            serviceClose(service);
            ADSConfig config = {sizeof config, ADS_STANDALONE, ADS_CLAIM_IF_IDLE};
            ADSState state = {sizeof state};
            [NSUUID.UUID getUUIDBytes:config.host_instance];
            serviceOpen(&config, &service, &state);
            BOOL proxy = !service || service->proxy;
            dispatch_async(dispatch_get_main_queue(), ^{ temporary = proxy; });
        }
        NSDictionary *result = nil;
        if (op)
            result = windowRequest(op, q);
        NSDictionary *response = windowRequest(@"appcapture.window", @{});
        NSMutableDictionary *value = [response[@"result"] mutableCopy];
        if ([response[@"status"] intValue])
            value[@"error"] = @"入力の設定を確認できません。";
        else if ([result[@"status"] intValue])
            value[@"error"] = result[@"result"][@"message"] ?: @"操作を確認できません";
        else if ([op isEqual:@"appcapture.create"])
            value[@"created_uid"] = result[@"result"][@"uid"];
        dispatch_async(dispatch_get_main_queue(), ^{
            if (!op)
                polling = NO;
            if (op || ![previous isEqual:value])
                [options update:value];
            previous = value;
        });
    });
}
- (void)refreshOptions {
    if (!panel.visible || polling || transferring)
        return;
    if (!temporary) {
        SMAppServiceStatus state = SMAppService.mainAppService.status;
        loginButton.state = state == SMAppServiceStatusEnabled ? NSControlStateValueOn
                            : state == SMAppServiceStatusRequiresApproval ? NSControlStateValueMixed
                                                                         : NSControlStateValueOff;
        approval.hidden = state != SMAppServiceStatusRequiresApproval;
    }
    polling = YES;
    [self performLocal:nil];
}
- (void)prepareWindow {
    if (!panel) {
        panel = [[NSWindow alloc]
            initWithContentRect:NSMakeRect(0, 0, 750, temporary ? 425 : 471)
                      styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskClosable |
                                NSWindowStyleMaskMiniaturizable | NSWindowStyleMaskResizable
                        backing:NSBackingStoreBuffered
                          defer:NO];
        panel.releasedWhenClosed = NO;
        panel.title = @"AppCapture";
        panel.contentMinSize = NSMakeSize(620, temporary ? 323 : 369);
        [panel center];
        [panel setFrameAutosaveName:@"AppCapture Devices"];
        __weak App *weakSelf = self;
        options = [[ACDeviceOptionsView alloc] initWithUID:nil
                                                      send:^(NSDictionary *q) {
                                                        [weakSelf performLocal:q];
                                                      }];
        panel.contentView = [[ACWindowContent alloc] initWithFrame:panel.contentView.bounds];
        NSView *content = panel.contentView;
        CGFloat footer = temporary ? 0 : 46;
        options.frame = NSMakeRect(0, footer, content.bounds.size.width, content.bounds.size.height - footer);
        options.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
        [content addSubview:options];
        if (temporary)
            return;
        loginButton = [NSButton checkboxWithTitle:@"ログイン時にメニューバーに常駐"
                                           target:self
                                           action:@selector(login:)];
        [content addSubview:loginButton];
        loginButton.frame = NSMakeRect(16, 12, 235, 23);
        approval = acButton(content, @"ログイン項目で許可…", self, @selector(approve:));
        approval.frame = NSMakeRect(250, 9, 180, 28);
        NSButton *quit = acButton(content, @"AppCapture を終了", NSApp, @selector(terminate:));
        quit.frame = NSMakeRect(content.bounds.size.width - 175, 9, 160, 28);
        quit.autoresizingMask = NSViewMinXMargin;
    }
}
- (void)showOptions:(id)sender {
    closed = NO;
    [self prepareWindow];
    [panel makeKeyAndOrderFront:nil];
    [NSApp activateIgnoringOtherApps:YES];
    [self refreshOptions];
}
- (void)approve:(id)sender {
    [SMAppService openSystemSettingsLoginItems];
}
