// The view only renders snapshots and emits explicit user actions. No IPC,
// audio APIs, persistence, permission requests or polling in this image.
#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>

@interface ACFlipped : NSView
@end
@implementation ACFlipped
- (BOOL)isFlipped {
    return YES;
}
@end
static NSTextField *acLabel(NSView *parent, CGFloat size, BOOL bold) {
    NSTextField *v = [NSTextField labelWithString:@""];
    v.font = [NSFont systemFontOfSize:size
                               weight:bold ? NSFontWeightSemibold : NSFontWeightRegular];
    v.lineBreakMode = NSLineBreakByTruncatingTail;
    v.maximumNumberOfLines = 1;
    [parent addSubview:v];
    return v;
}
static NSButton *acButton(NSView *parent, NSString *title, id target, SEL action) {
    NSButton *b = [NSButton buttonWithTitle:title target:target action:action];
    [parent addSubview:b];
    return b;
}
static NSScrollView *acScroll(NSView *parent) {
    NSScrollView *s = [NSScrollView new];
    s.hasVerticalScroller = YES;
    s.drawsBackground = NO;
    s.documentView = [ACFlipped new];
    [parent addSubview:s];
    return s;
}
static void acBox(NSView *v, CGFloat x, CGFloat y, CGFloat w, CGFloat h) {
    NSRect f = NSMakeRect(x, y, MAX(w, 0), MAX(h, 0));
    if (!NSEqualRects(v.frame, f))
        v.frame = f;
}
static NSString *acString(id s) { return [s isKindOfClass:NSString.class] ? s : @""; }

@interface ACDeviceOptionsView : ACFlipped <NSSearchFieldDelegate> {
    NSString *fixedUID, *selectedUID;
    NSDictionary *snapshot, *device, *editing;
    NSArray *devices;
    BOOL submitting, busy;
    NSString *lastIssue;
    void (^sendAction)(NSDictionary *);
    ACFlipped *sidebar, *detail, *empty, *form;
    NSScrollView *list, *apps;
    NSSearchField *search;
    NSTextField *heading, *count, *emptyText, *formTitle, *nameField,
        *formHelp, *deviceTitle, *noApps;
    NSButton *add, *remove, *rename, *first, *save, *cancel;
}
- (instancetype)initWithUID:(NSString *)uid send:(void (^)(NSDictionary *))send;
- (void)update:(NSDictionary *)value;
- (void)close;
@end

@implementation ACDeviceOptionsView
- (instancetype)initWithUID:(NSString *)uid send:(void (^)(NSDictionary *))send {
    if (!(self = [super initWithFrame:NSZeroRect]))
        return nil;
    fixedUID = selectedUID = uid.copy;
    sendAction = [send copy];
    self.wantsLayer = YES;
    self.layer.masksToBounds = YES;
    sidebar = [ACFlipped new];
    detail = [ACFlipped new];
    empty = [ACFlipped new];
    form = [ACFlipped new];
    for (NSView *v in @[ sidebar, detail, empty, form ])
        [self addSubview:v];
    sidebar.wantsLayer = YES;
    deviceTitle = acLabel(sidebar, 12, YES);
    deviceTitle.stringValue = @"仮想デバイス";
    deviceTitle.textColor = NSColor.secondaryLabelColor;
    list = acScroll(sidebar);
    add = acButton(sidebar, @"＋ 追加…", self, @selector(begin:));
    add.accessibilityLabel = @"仮想デバイスを追加";
    remove = acButton(sidebar, @"−", self, @selector(begin:));
    remove.accessibilityLabel = @"選択中のデバイスを削除";
    if (!fixedUID) {
        heading = acLabel(detail, 19, YES);
        rename = acButton(detail, @"名前を変更…", self, @selector(begin:));
        count = acLabel(detail, 13, YES);
    }
    search = [NSSearchField new];
    search.delegate = self;
    search.placeholderString = @"アプリを検索";
    search.accessibilityLabel = search.placeholderString;
    [detail addSubview:search];
    apps = acScroll(detail);
    noApps = acLabel(detail, 12, NO);
    noApps.textColor = NSColor.secondaryLabelColor;
    noApps.alignment = NSTextAlignmentCenter;
    emptyText = acLabel(empty, 14, NO);
    emptyText.alignment = NSTextAlignmentCenter;
    emptyText.maximumNumberOfLines = 3;
    emptyText.lineBreakMode = NSLineBreakByWordWrapping;
    first = acButton(empty, @"仮想デバイスを追加…", self, @selector(begin:));
    first.bezelColor = NSColor.controlAccentColor;
    formTitle = acLabel(form, 17, YES);
    formHelp = acLabel(form, 13, NO);
    formHelp.maximumNumberOfLines = 4;
    formHelp.lineBreakMode = NSLineBreakByWordWrapping;
    nameField = [NSTextField textFieldWithString:@""];
    nameField.accessibilityLabel = @"名前";
    nameField.placeholderString = @"名前（例　ゲーム音声）";
    nameField.delegate = self;
    nameField.target = self;
    nameField.action = @selector(submit:);
    nameField.cell.scrollable = YES;
    [form addSubview:nameField];
    cancel = acButton(form, @"キャンセル", self, @selector(cancelOperation:));
    save = acButton(form, @"追加", self, @selector(submit:));
    [self update:@{}];
    return self;
}
- (void)drawRect:(NSRect)rect {
    if (fixedUID) return;
    [NSColor.windowBackgroundColor setFill];
    NSRectFill(rect);
    if (!sidebar.hidden) {
        [[NSColor.labelColor colorWithAlphaComponent:.045] setFill];
        NSRectFillUsingOperation(NSIntersectionRect(rect, sidebar.frame),
                                 NSCompositingOperationSourceOver);
    }
}
- (void)close {
    sendAction = nil;
    [self removeFromSuperview];
}
- (void)layout {
    [super layout];
    CGFloat w = self.bounds.size.width, h = self.bounds.size.height;
    CGFloat left = sidebar.hidden ? 0 : MIN(240, MAX(180, floor(w * .31)));
    acBox(sidebar, 0, 0, left, h);
    acBox(deviceTitle, 18, 17, left - 28, 20);
    acBox(list, 8, 47, left - 16, h - 100);
    acBox(add, 12, h - 40, 86, 28);
    acBox(remove, left - 52, h - 40, 40, 28);
    CGFloat right = w - left;
    CGFloat body = h;
    acBox(detail, left, 0, right, body);
    CGFloat inset = fixedUID ? 2 : 18;
    CGFloat width = right - inset * 2;
    CGFloat searchTop = fixedUID ? 0 : 74;
    CGFloat listInset = MAX(0, inset - 3);
    acBox(heading, inset, 14, width - 112, 28);
    acBox(rename, right - 124, 14, 108, 28);
    acBox(count, inset, 48, width, 20);
    acBox(search, inset, searchTop, width, 26);
    acBox(apps, listInset, searchTop + 34, right - 2 * listInset, body - searchTop - (fixedUID ? 34 : 45));
    acBox(noApps, inset, searchTop + 46, width, 20);
    for (NSScrollView *s in @[ list, apps ]) {
        NSView *doc = s.documentView;
        CGFloat rowHeight = s == list ? 52 : 34;
        CGFloat cw = s.contentSize.width;
        acBox(doc, 0, 0, cw, rowHeight * doc.subviews.count);
        NSInteger i = 0;
        for (NSView *v in doc.subviews) {
            acBox(v, 0, rowHeight * i++, cw, rowHeight - 2);
            if (s == list) {
                acBox(v.subviews[0], 12, 8, cw - 24, 18);
                acBox(v.subviews[1], 12, 26, cw - 24, 16);
            }
        }
    }
    acBox(empty, left, 0, right, body);
    CGFloat mid = right / 2, y = floor(body / 2);
    acBox(emptyText, 16, y - (first.hidden ? 11 : 35), right - 32, 22);
    acBox(first, mid - 104, y, 208, 32);
    CGFloat fw = MIN(420, right - 40);
    CGFloat fh = nameField.hidden ? 148 : 114;
    acBox(form, floor(left + (right - fw) / 2), MAX(12, floor((body - fh) / 2)), fw, fh);
    acBox(formTitle, 0, 0, fw, 30);
    acBox(formHelp, 0, 36, fw, 70);
    acBox(nameField, 0, 40, fw, 25);
    acBox(cancel, fw - 201, fh - 30, 112, 30);
    acBox(save, fw - 85, fh - 30, 85, 30);
}
- (NSDictionary *)command:(NSString *)op {
    if (!device)
        return nil;
    NSMutableDictionary *request = [@{
        @"op" : fixedUID ? @"provider.put" : op,
        @"uid" : device[@"uid"],
        @"expected_revision" : snapshot[@"revision"]
    } mutableCopy];
    if (acString(snapshot[@"owner_epoch"]).length)
        request[@"owner_epoch"] = snapshot[@"owner_epoch"];
    if (fixedUID && acString(snapshot[@"display_id"]).length)
        request[@"display_id"] = snapshot[@"display_id"];
    return request;
}
- (void)toggleApp:(NSButton *)sender {
    if (!sendAction || !device || detail.hidden || !sender.enabled ||
        sender.superview != apps.documentView)
        return;
    NSMutableDictionary *q = [self command:@"appcapture.put"].mutableCopy;
    NSMutableArray *ids = [device[@"bundle_ids"] mutableCopy];
    BOOL checked = [ids containsObject:sender.identifier];
    sender.state = checked;
    if (checked)
        [ids removeObject:sender.identifier];
    else
        [ids addObject:sender.identifier];
    q[@"payload"] = @{@"id":device[@"id"], @"bundle_ids":ids};
    sendAction(q);
}
- (void)pickDevice:(NSButton *)sender {
    if (sender.superview != list.documentView || !sender.enabled)
        return;
    selectedUID = sender.identifier;
    search.stringValue = @"";
    [self update:snapshot];
    [apps.documentView scrollPoint:NSZeroPoint];
}
- (NSString *)validatedName {
    NSString *n = [nameField.stringValue
        stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
    NSString *reason = nil;
    if (!n.length || [n lengthOfBytesUsingEncoding:NSUTF8StringEncoding] > 127 ||
        [n rangeOfCharacterFromSet:NSCharacterSet.controlCharacterSet].length)
        reason = @"空白だけの名前や制御文字は使えません。UTF-8で127バイト以内にしてください。";
    else
        for (NSDictionary *d in devices)
            if (![d[@"uid"] isEqual:editing[@"uid"]] &&
                [d[@"name"] caseInsensitiveCompare:n] == NSOrderedSame) {
                reason = @"同じ名前のデバイスがあります";
                break;
            }
    nameField.toolTip = nameField.accessibilityHelp = reason;
    return reason ? nil : n;
}
- (void)validateForm {
    save.enabled = !busy && !submitting && editing && !form.hidden &&
                   (nameField.hidden || self.validatedName.length);
}
- (void)controlTextDidChange:(NSNotification *)note {
    if (note.object == nameField) [self validateForm];
    if (note.object == search) {
        [self renderApps];
        [apps.documentView scrollPoint:NSZeroPoint];
        self.needsLayout = YES;
    }
}
- (void)begin:(NSButton *)sender {
    if (fixedUID || !sender.enabled || busy || submitting) return;
    editing = sender == remove   ? [self command:@"appcapture.remove"]
              : sender == rename ? [self command:@"appcapture.rename"]
                                 : @{@"op" : @"appcapture.create"};
    nameField.stringValue = sender == rename ? device[@"name"] : @"";
    [self update:snapshot];
    [self.window makeFirstResponder:sender == remove ? cancel : nameField];
}
- (void)cancelOperation:(id)sender {
    if (submitting || cancel.hidden || !editing)
        return;
    editing = nil;
    [self update:snapshot];
}
- (void)notice:(NSString *)s {
    if (!s.length || !sendAction) return;
    if (fixedUID) {
        sendAction(@{@"op":@"error", @"uid":fixedUID, @"message":s, @"display_id":snapshot[@"display_id"] ?: @""});
        return;
    }
    NSWindow *window = self.window;
    if (!window) return;
    NSAlert *alert = [NSAlert new];
    alert.messageText = @"AppCapture";
    alert.informativeText = s;
    NSDictionary *draft = editing;
    __weak ACDeviceOptionsView *weakSelf = self;
    [alert beginSheetModalForWindow:window completionHandler:^(NSModalResponse response) {
        ACDeviceOptionsView *owner = weakSelf;
        if (draft && owner && owner->editing == draft && owner.window == window &&
            !owner->form.hidden && !owner->nameField.hidden && owner->nameField.enabled)
            [window makeFirstResponder:owner->nameField];
    }];
}
- (void)submit:(id)sender {
    if (!sendAction || !editing || form.hidden || !save.enabled || submitting)
        return;
    NSMutableDictionary *q = editing.mutableCopy;
    if (!nameField.hidden) {
        NSString *n = self.validatedName;
        if (!n) {
            [self validateForm];
            return;
        }
        q[@"name"] = n;
    }
    submitting = YES;
    nameField.enabled = cancel.enabled = save.enabled = NO;
    sendAction(q);
}
// Reuse checkboxes by Bundle ID so polling doesn't interrupt keyboard focus
// or change the scroll position. Never sort by checked state.
- (void)renderApps {
    if (!device)
        return;
    NSArray *chosen = device[@"bundle_ids"];
    NSArray *bad = device[@"unavailable_ids"];
    NSString *filter = search.stringValue;
    NSMutableArray *missing = chosen.mutableCopy;
    NSMutableArray *rows = [snapshot[@"items"] mutableCopy] ?: [NSMutableArray array];
    for (NSDictionary *row in rows)
        [missing removeObject:row[@"id"]];
    for (NSString *key in missing)
        [rows addObject:@{@"id" : key, @"label" : key}];
    NSMutableDictionary *old = [NSMutableDictionary dictionary];
    for (NSButton *b in [apps.documentView subviews])
        old[b.identifier] = b;
    NSMutableArray *next = [NSMutableArray array];
    NSUInteger outside = 0;
    NSCountedSet *labels = [[NSCountedSet alloc] initWithArray:[rows valueForKey:@"label"]];
    NSMutableArray *blocked = [NSMutableArray array];
    for (NSDictionary *row in rows) {
        NSString *key = row[@"id"], *label = row[@"label"];
        BOOL on = [chosen containsObject:key];
        if (filter.length && ![key localizedCaseInsensitiveContainsString:filter] &&
            ![label localizedCaseInsensitiveContainsString:filter]) {
            if (on)
                outside++;
            continue;
        }
        if (!on && [bad containsObject:key]) {
            [blocked addObject:label];
            continue;
        }
        NSButton *b =
            old[key] ?: [NSButton checkboxWithTitle:@"" target:self action:@selector(toggleApp:)];
        b.identifier = key;
        b.state = on;
        b.enabled = !busy && ![snapshot[@"candidates_pending"] boolValue];
        b.lineBreakMode = NSLineBreakByTruncatingTail;
        NSString *title = [missing containsObject:key] && ![snapshot[@"candidates_pending"] boolValue]
                              ? [NSString stringWithFormat:@"%@（起動待ち）", key]
                              : label;
        NSMutableAttributedString *text = [[NSMutableAttributedString alloc]
            initWithString:title
                attributes:@{
                    NSFontAttributeName : [NSFont systemFontOfSize:13],
                    NSForegroundColorAttributeName : b.enabled ? NSColor.labelColor : NSColor.disabledControlTextColor
                }];
        if ([labels countForObject:label] > 1 && ![label isEqual:key])
            [text appendAttributedString:[[NSAttributedString alloc]
                                             initWithString:[@"    " stringByAppendingString:key]
                                                 attributes:@{
                                                     NSFontAttributeName :
                                                         [NSFont systemFontOfSize:11],
                                                     NSForegroundColorAttributeName :
                                                         NSColor.secondaryLabelColor
                                                 }]];
        b.attributedTitle = text;
        b.accessibilityLabel = b.toolTip = [NSString stringWithFormat:@"%@  %@", title, key];
        [next addObject:b];
    }
    NSView *doc = apps.documentView;
    if (![doc.subviews isEqual:next])
        doc.subviews = next;
    NSString *suffix = outside ? [NSString stringWithFormat:@"（検索外 %lu 件）", outside] : @"";
    count.stringValue =
        [NSString stringWithFormat:@"音源アプリ　%lu 件選択%@", chosen.count, suffix];
    noApps.hidden = next.count > 0;
    noApps.stringValue = [snapshot[@"candidates_pending"] boolValue] ? @"読み込み中…" : blocked.count ? @"選択できるアプリはありません"
        : filter.length ? @"一致するアプリはありません" : @"音源アプリを起動してください";
    noApps.toolTip = blocked.count ? [NSString stringWithFormat:@"音声が戻るため選択できません：%@",
        [blocked componentsJoinedByString:@"、"]] : nil;
}
- (void)renderList {
    if (sidebar.hidden)
        return;
    NSMutableDictionary *old = [NSMutableDictionary dictionary];
    for (NSButton *b in [list.documentView subviews])
        old[b.identifier] = b;
    NSMutableArray *next = [NSMutableArray array];
    for (NSDictionary *d in devices) {
        NSButton *b = old[d[@"uid"]]
                          ?: [NSButton buttonWithTitle:@""
                                                target:self
                                                action:@selector(pickDevice:)];
        b.identifier = d[@"uid"];
        b.bordered = NO;
        b.wantsLayer = YES;
        b.layer.cornerRadius = 9;
        b.enabled = !busy && !editing;
        BOOL picked = [selectedUID isEqual:b.identifier];
        b.layer.backgroundColor =
            picked ? [NSColor.controlAccentColor colorWithAlphaComponent:.20].CGColor
                   : NSColor.clearColor.CGColor;
        NSString *summary = [NSString stringWithFormat:@"音源アプリ %lu 件", [d[@"bundle_ids"] count]];
        b.accessibilitySelected = picked;
        b.accessibilityLabel = b.toolTip =
            [NSString stringWithFormat:@"%@、%@", d[@"name"], summary];
        if (!b.subviews.count) {
            acLabel(b, 13, YES);
            acLabel(b, 11, NO);
        }
        NSTextField *name = b.subviews[0], *state = b.subviews[1];
        name.stringValue = d[@"name"];
        state.stringValue = summary;
        state.textColor = NSColor.secondaryLabelColor;
        [next addObject:b];
    }
    NSView *doc = list.documentView;
    if (![doc.subviews isEqual:next])
        doc.subviews = next;
}
- (void)update:(NSDictionary *)value {
    if (fixedUID &&
        ((value[@"uid"] && ![fixedUID isEqual:value[@"uid"]]) ||
         (value[@"provider_id"] && ![value[@"provider_id"] isEqual:@"dev.amas.appcapture"])))
        value = @{};
    BOOL pending = [value[@"pending"] isEqual:@YES];
    BOOL unavailable = acString(value[@"provider_error"]).length > 0;
    busy = pending || unavailable || [value[@"busy"] boolValue];

    NSString *error = acString(value[@"error"]);
    NSString *created = acString(value[@"created_uid"]);
    BOOL known = [value[@"groups"] isKindOfClass:NSArray.class] &&
                 [value[@"revision"] unsignedLongLongValue] > 0;
    busy |= !known;
    BOOL preparing = fixedUID && pending && !known && !unavailable && !error.length && !editing;
    search.enabled = preparing || !busy;
    if (created.length && !fixedUID) {
        selectedUID = created;
        search.stringValue = @"";
        editing = nil;
        submitting = NO;
    }
    BOOL failedAttempt = submitting && error.length && value != snapshot;
    if (failedAttempt) submitting = NO;
    if (submitting && !busy && known && value != snapshot) {
        submitting = NO;
        if (!error.length && ![editing[@"op"] isEqual:@"appcapture.create"])
            editing = nil;
    }
    if (created.length) {
        NSMutableDictionary *copy = value.mutableCopy;
        [copy removeObjectForKey:@"created_uid"];
        value = copy;
    }
    snapshot = value;
    devices = known ? [value[@"groups"] sortedArrayUsingDescriptors:@[
        [NSSortDescriptor sortDescriptorWithKey:@"name"
                                      ascending:YES
                                       selector:@selector(localizedStandardCompare:)]
    ]]
                    : @[];
    device = nil;
    for (NSDictionary *d in devices)
        if ([d[@"uid"] isEqual:selectedUID])
            device = d;
    if (!device && !fixedUID && !editing && !created.length) {
        device = devices.firstObject;
        selectedUID = device[@"uid"];
    }
    if (editing[@"uid"] && known && !busy &&
        (!device || ![editing[@"owner_epoch"] isEqual:value[@"owner_epoch"]] ||
         ![editing[@"expected_revision"] isEqual:value[@"revision"]])) {
        editing = nil;
        if (!error.length) [self notice:@"設定が変わりました。対象を確認してやり直してください。"];
    }
    sidebar.hidden = fixedUID || !devices.count;
    detail.hidden = (!device && !preparing) || editing;
    form.hidden = !known || !editing;
    empty.hidden = !detail.hidden || !form.hidden;
    remove.enabled = rename.enabled = !fixedUID && device && !busy && !editing;
    add.enabled = first.enabled = !busy && !editing;
    [self renderList];
    if (!form.hidden) {
        BOOL deleting = [editing[@"op"] isEqual:@"appcapture.remove"];
        formTitle.stringValue = deleting          ? @"仮想デバイスを削除しますか？"
                                : editing[@"uid"] ? @"名前を変更"
                                                  : @"仮想デバイスを追加";
        formHelp.hidden = !deleting;
        formHelp.toolTip = formHelp.stringValue = deleting ?
            [NSString stringWithFormat:@"「%@」と音源の選択を削除します。作り直す場合は入力を選び直してください。", device[@"name"]] : @"";
        nameField.hidden = deleting;
        cancel.hidden = NO;
        nameField.enabled = cancel.enabled = !busy && !submitting;
        [self validateForm];
        save.title = deleting ? @"削除" : editing[@"uid"] ? @"変更" : @"追加";
        save.bezelColor = deleting ? NSColor.systemRedColor : NSColor.controlAccentColor;
    }
    NSString *issue = acString(value[@"message"]);
    if (!empty.hidden) {
        emptyText.stringValue = !known ? (error.length || unavailable || (!pending && issue.length) ? @"未接続" : @"準備中…")
                              : selectedUID ? @"デバイスなし" : @"仮想デバイスなし";
        first.hidden = !known || selectedUID || fixedUID || [value[@"inventory_error"] boolValue];
    }
    if (preparing) {
        apps.documentView.subviews = @[];
        noApps.hidden = NO;
        noApps.stringValue = @"読み込み中…";
        noApps.toolTip = nil;
    } else if (!detail.hidden) {
        heading.toolTip = heading.stringValue = device[@"name"];
        if ([device[@"message"] length])
            issue = device[@"message"];
        if ([device[@"refused"] count] && (!issue.length || [issue containsString:@"除外"]))
            issue = [NSString
                stringWithFormat:
                    @"音声が戻るため %@ を除外しました。入力を変更して選び直してください。",
                    [device[@"refused"] componentsJoinedByString:@"、"]];
        [self renderApps];
    }
    // The host owns update.error. A persistent provider failure is one incident.
    if (pending || unavailable) issue = nil;
    else if (error.length) issue = fixedUID ? nil : error;
    if ([issue isEqual:@"macOS の応答を待っています"] ||
        [issue isEqual:@"オーディオ機器を確認しています"]) issue = nil;
    if (issue.length && (failedAttempt || ![issue isEqual:lastIssue])) [self notice:issue];
    lastIssue = issue.copy;
    self.needsLayout = YES;
    self.needsDisplay = YES;
    if (created.length) {
        [self layoutSubtreeIfNeeded];
        for (NSButton *b in [list.documentView subviews])
            if ([b.identifier isEqual:created])
                [b scrollRectToVisible:b.bounds];
    }
}
@end
