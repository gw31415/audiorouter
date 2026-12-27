#pragma GCC visibility push(default)
#import "DeviceOptions.h"
#pragma GCC visibility pop
#import <AppKit/AppKit.h>

static NSString *const provider = @"dev.amas.audiorouter";

@interface ARVirtualMixOptions : NSView {
    NSString *_uid;
    AudioDeviceUIEmit _emit;
    void *_token;
    NSTextField *_channelLabel, *_latencyLabel, *_limitLabel, *_inputLabel;
    NSPopUpButton *_channels;
    NSSwitch *_latency, *_limit, *_inputOnly;
    NSButton *_save, *_reset;
    NSDictionary *_original, *_confirmation;
    NSNumber *_revision;
    NSAlert *_alert;
    BOOL _busy, _conflict, _draft, _unavailable;
}
- (instancetype)initWithUID:(NSString *)uid emit:(AudioDeviceUIEmit)emit token:(void *)token;
- (void)update:(NSDictionary *)snapshot;
- (void)detach;
@end

@implementation ARVirtualMixOptions
- (BOOL)isFlipped { return YES; }

- (NSTextField *)label:(NSString *)title {
    NSTextField *label = [NSTextField labelWithString:title];
    [self addSubview:label];
    return label;
}

- (instancetype)initWithUID:(NSString *)uid emit:(AudioDeviceUIEmit)emit token:(void *)token {
    if (!(self = [super initWithFrame:NSZeroRect])) return nil;
    _uid = uid.copy;
    _emit = emit;
    _token = token;
    self.hidden = YES;
    self.clipsToBounds = YES;
    _channelLabel = [self label:@"チャンネル数"];
    _channels = [[NSPopUpButton alloc] initWithFrame:NSZeroRect pullsDown:NO];
    for (int i = 1; i <= 16; i++)
        [_channels addItemWithTitle:[NSString stringWithFormat:@"%d ch", i]];
    _channels.accessibilityLabel = _channelLabel.stringValue;
    _latencyLabel = [self label:@"低遅延モード"];
    _latency = [NSSwitch new];
    _latency.accessibilityLabel = _latencyLabel.stringValue;
    _inputLabel = [self label:@"入力専用（マイク）"];
    _inputOnly = [NSSwitch new];
    _inputOnly.accessibilityLabel = _inputLabel.stringValue;
    _inputOnly.toolTip = @"macOSの出力先から隠します。AudioRouterからは引き続き送信できます。";
    _limitLabel = [self label:@"出力リミッター（LIM）"];
    _limit = [NSSwitch new];
    _limit.accessibilityLabel = _limitLabel.stringValue;
    _limitLabel.toolTip = _limit.toolTip = _limit.accessibilityHelp =
        @"この出力に送る全経路・全プリセットに適用";
    for (NSControl *control in @[_channels, _latency, _inputOnly, _limit]) {
        control.target = self;
        control.action = @selector(changed:);
    }
    _save = [NSButton buttonWithTitle:@"変更を保存" target:self action:@selector(save:)];
    _reset = [NSButton buttonWithTitle:@"変更を取り消す" target:self action:@selector(reset:)];
    for (NSControl *control in @[_channels, _latency, _inputOnly, _limit, _save, _reset]) {
        [self addSubview:control];
        control.enabled = NO;
    }
    return self;
}

- (void)layout {
    [super layout];
    CGFloat right = self.bounds.size.width - 9;
    CGFloat y = 6;
    _channelLabel.frame = NSMakeRect(0, y, 150, 20);
    _channels.frame = NSMakeRect(right - 96, y - 6, 100, 30);
    _latencyLabel.frame = NSMakeRect(0, y + 42, 150, 20);
    _latency.frame = NSMakeRect(right - 40, y + 39, 40, 24);
    _limitLabel.frame = NSMakeRect(0, y + 84, 185, 20);
    _limit.frame = NSMakeRect(right - 40, y + 81, 40, 24);
    _inputLabel.frame = NSMakeRect(0, y + 126, 185, 20);
    _inputOnly.frame = NSMakeRect(right - 40, y + 123, 40, 24);
    _reset.frame = NSMakeRect(right - 236, y + 157, 126, 32);
    _save.frame = NSMakeRect(right - 106, y + 157, 110, 32);
}

- (NSDictionary *)values {
    return @{@"channels":@(_channels.indexOfSelectedItem + 1),
             @"input_only":@(_inputOnly.state == NSControlStateValueOn),
             @"low_latency":(_latency.state == NSControlStateValueOn ? @YES : @NO),
             @"limiter":(_limit.state == NSControlStateValueOn ? @YES : @NO)};
}

// Only the limiter runs entirely in the host.
- (BOOL)publishes:(NSDictionary *)values {
    return ![values[@"input_only"] isEqual:_original[@"input_only"]] ||
        ![values[@"channels"] isEqual:_original[@"channels"]] ||
        ![values[@"low_latency"] isEqual:_original[@"low_latency"]];
}

- (void)refresh {
    NSDictionary *v = self.values;
    BOOL dirty = _original && ![v isEqual:_original];
    BOOL blocked = _draft && dirty && [self publishes:v];
    BOOL editable = _original && _revision && !_busy && !_unavailable && _emit;
    for (NSControl *control in @[_channels, _latency, _inputOnly, _limit]) control.enabled = editable;
    _reset.enabled = editable && dirty;
    _save.enabled = _reset.enabled && !blocked;
    _save.title = _busy ? @"保存中…" : @"変更を保存";
    _save.toolTip = _save.accessibilityHelp = blocked ? @"先に配線の下書きを適用または破棄してください。"
        : _conflict ? @"ほかで変更された設定を上書きします。" : nil;
}

- (void)changed:(id)sender {
    _confirmation = nil;
    [self refresh];
}
- (void)reset:(id)sender {
    _conflict = NO;
    [_channels selectItemAtIndex:[_original[@"channels"] integerValue] - 1];
    _inputOnly.state = [_original[@"input_only"] boolValue];
    _latency.state = [_original[@"low_latency"] boolValue];
    _limit.state = [_original[@"limiter"] boolValue];
    [self changed:sender];
}

- (void)save:(id)sender {
    [self refresh];
    if (!_save.enabled) return;
    NSDictionary *values = self.values;
    if (_alert) return;
    if (![self publishes:values] && !_conflict) {
        [self submit:values];
        return;
    }
    NSWindow *window = self.window;
    if (!window || window.attachedSheet) return;
    _confirmation = values;
    _alert = [NSAlert new];
    _alert.messageText = _conflict ? @"ほかで変更された設定を上書きしますか？" : @"デバイスの設定を変更しますか？";
    _alert.informativeText = [self publishes:values] ? @"使用中の音声が途切れる場合があります。" : @"このデバイスのオプションを変更します。";
    [_alert addButtonWithTitle:_conflict ? @"上書き" : @"変更"];
    [_alert addButtonWithTitle:@"キャンセル"];
    __weak ARVirtualMixOptions *weakSelf = self;
    __weak NSAlert *shown = _alert;
    [_alert beginSheetModalForWindow:window completionHandler:^(NSModalResponse result) {
        ARVirtualMixOptions *owner = weakSelf;
        if (owner && owner->_alert == shown)
            [owner finishConfirmation:result == NSAlertFirstButtonReturn];
    }];
}

- (void)finishConfirmation:(BOOL)accepted {
    NSDictionary *values = _confirmation;
    _confirmation = nil;
    NSWindow *sheet = _alert.window;
    _alert = nil;
    if (sheet.sheetParent) [sheet.sheetParent endSheet:sheet];
    [self refresh];
    if (accepted && _save.enabled && [values isEqual:self.values]) [self submit:values];
}

- (void)submit:(NSDictionary *)values {
    NSDictionary *request = @{@"op":@"provider.update", @"provider":provider, @"uid":_uid,
                              @"revision":_revision, @"values":values};
    NSData *data = [NSJSONSerialization dataWithJSONObject:request options:0 error:nil];
    NSString *json = [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding];
    _confirmation = nil;
    _busy = YES;
    [self refresh];
    _emit(_token, json.UTF8String);
}

- (void)update:(NSDictionary *)s {
    NSDictionary *d = s[@"device"];
    NSNumber *rev = s[@"revision"];
    if (![s[@"uid"] isEqual:_uid] || ![s[@"provider_id"] isEqual:provider] ||
        ![d isKindOfClass:NSDictionary.class] || ![d[@"uid"] isEqual:_uid] ||
        ![d[@"id"] isKindOfClass:NSString.class] || ![d[@"name"] isKindOfClass:NSString.class] ||
        ![rev isKindOfClass:NSNumber.class] || ![d[@"revision"] isEqual:rev] ||
        ![d[@"channels"] isKindOfClass:NSNumber.class] || [d[@"channels"] integerValue] < 1 ||
        [d[@"channels"] integerValue] > 16 || ![d[@"low_latency"] isKindOfClass:NSNumber.class] ||
        ![d[@"limiter"] isKindOfClass:NSNumber.class]) {
        _revision = nil;
        _busy = NO;
        _confirmation = nil;
        [self refresh];
        return;
    }
    if (![_revision isEqual:rev]) {
        _confirmation = nil;
        _revision = rev;
        // The manager owns rename. A new name alone must not conflict with
        // unsaved options, and the panel must never send an old name back.
        NSArray *keys = @[@"channels", @"low_latency", @"limiter"];
        NSMutableDictionary *latest = [[d dictionaryWithValuesForKeys:keys] mutableCopy];
        latest[@"input_only"] = @([d[@"input_only"] boolValue]);
        if (![latest isEqual:_original]) {
            BOOL editing = _original && ![self.values isEqual:_original] && ![self.values isEqual:latest];
            _original = latest;
            _confirmation = nil;
            if (editing) _conflict = YES;
            else [self reset:nil];
        }
    }
    _draft = [s[@"routing_has_draft"] isEqual:@YES];
    _unavailable = [s[@"provider_error"] isKindOfClass:NSString.class];
    if (_unavailable || (_draft && _confirmation && [self publishes:_confirmation])) _confirmation = nil;
    _busy = [s[@"busy"] isEqual:@YES];
    if (_busy) _confirmation = nil;
    [self refresh];
}

- (void)detach {
    _emit = NULL;
    if (_alert) [self finishConfirmation:NO];
    _token = NULL;
    [self removeFromSuperview];
}
@end

void *audio_device_ui_create_v1(void *parent, const char *uid, AudioDeviceUIEmit emit, void *ctx) {
    if (!NSThread.isMainThread || !parent || !uid || !emit) return NULL;
    NSString *key = [NSString stringWithUTF8String:uid];
    if (![key hasPrefix:@"dev.amas.audiorouter."]) return NULL;
    ARVirtualMixOptions *view = [[ARVirtualMixOptions alloc] initWithUID:key emit:emit token:ctx];
    [(__bridge NSView *)parent addSubview:view positioned:NSWindowAbove relativeTo:nil];
    return (__bridge_retained void *)view;
}

void audio_device_ui_frame_v1(void *handle, double x, double y, double w, double h) {
    if (!NSThread.isMainThread || !handle) return;
    NSView *view = (__bridge NSView *)handle;
    NSView *parent = view.superview;
    if (!isfinite(x) || !isfinite(y) || !isfinite(w) || !isfinite(h) || w <= 0 || h <= 0) {
        view.hidden = YES;
        return;
    }
    NSRect bounds = parent.bounds;
    view.frame = NSMakeRect(NSMinX(bounds) + x, parent.flipped ? NSMinY(bounds) + y : NSMaxY(bounds) - y - h, w, h);
    view.hidden = !NSIntersectsRect(bounds, view.frame);
}

void audio_device_ui_update_v1(void *handle, const char *json) {
    if (!NSThread.isMainThread || !handle) return;
    NSData *data = json ? [NSData dataWithBytes:json length:strlen(json)] : nil;
    id s = data ? [NSJSONSerialization JSONObjectWithData:data options:0 error:nil] : nil;
    [(__bridge ARVirtualMixOptions *)handle update:[s isKindOfClass:NSDictionary.class] ? s : nil];
}

void audio_device_ui_destroy_v1(void *handle) {
    if (NSThread.isMainThread && handle) [(__bridge_transfer ARVirtualMixOptions *)handle detach];
}
