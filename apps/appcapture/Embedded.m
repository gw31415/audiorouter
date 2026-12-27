#pragma GCC visibility push(default)
#import "DeviceOptions.h"
#pragma GCC visibility pop
#import "DeviceOptions.m"

void *audio_device_ui_create_v1(void *parent, const char *uid, AudioDeviceUIEmit emit, void *ctx) {
    if (!NSThread.isMainThread || !parent || !emit)
        return NULL;
    NSString *key = uid ? [NSString stringWithUTF8String:uid] : nil;
    if (!key.length)
        return NULL;
    ACDeviceOptionsView *view = [[ACDeviceOptionsView alloc]
        initWithUID:key
               send:^(NSDictionary *q) {
                 NSData *data = [NSJSONSerialization dataWithJSONObject:q options:0 error:nil];
                 NSString *json = [[NSString alloc] initWithData:data
                                                        encoding:NSUTF8StringEncoding];
                 if (json)
                     emit(ctx, json.UTF8String);
               }];
    view.hidden = YES;
    [(__bridge NSView *)parent addSubview:view positioned:NSWindowAbove relativeTo:nil];
    return (__bridge_retained void *)view;
}
void audio_device_ui_frame_v1(void *handle, double x, double y, double w, double h) {
    if (!NSThread.isMainThread || !handle)
        return;
    NSView *view = (__bridge NSView *)handle;
    NSView *parent = view.superview;
    NSRect b = parent.bounds;
    if (!isfinite(x) || !isfinite(y) || !isfinite(w) || !isfinite(h) || w <= 0 || h <= 0) {
        view.hidden = YES;
        return;
    }
    acBox(view, NSMinX(b) + x, parent.flipped ? NSMinY(b) + y : NSMaxY(b) - y - h, w, h);
    NSRect visible = NSIntersectionRect(view.frame, b);
    view.hidden = NSIsEmptyRect(visible);
    if (!view.hidden && !NSEqualRects(visible, view.frame)) {
        CAShapeLayer *mask = [CAShapeLayer layer];
        CGPathRef path = CGPathCreateWithRect([view convertRect:visible fromView:parent], NULL);
        mask.path = path;
        CGPathRelease(path);
        view.layer.mask = mask;
    } else
        view.layer.mask = nil;
}
static BOOL validSnapshot(id value) {
    if (![value isKindOfClass:NSDictionary.class] ||
        (value[@"busy"] && ![value[@"busy"] isKindOfClass:NSNumber.class]))
        return NO;
    if (!value[@"groups"])
        return YES;
    if (![value[@"revision"] isKindOfClass:NSNumber.class] ||
        ![value[@"groups"] isKindOfClass:NSArray.class] ||
        ![value[@"items"] isKindOfClass:NSArray.class] ||
        (value[@"inventory_error"] && ![value[@"inventory_error"] isKindOfClass:NSNumber.class]))
        return NO;
    NSMutableSet *ids = [NSMutableSet set];
    for (id d in value[@"groups"]) {
        if (![d isKindOfClass:NSDictionary.class] ||
            ![d[@"bundle_ids"] isKindOfClass:NSArray.class] ||
            (d[@"message"] && ![d[@"message"] isKindOfClass:NSString.class]))
            return NO;
        for (NSString *key in @[ @"uid", @"id", @"name" ])
            if (!acString(d[key]).length)
                return NO;
        if ([ids containsObject:d[@"uid"]])
            return NO;
        [ids addObject:d[@"uid"]];
        for (NSString *key in @[ @"bundle_ids", @"unavailable_ids", @"refused" ]) {
            if (!d[key])
                continue;
            if (![d[key] isKindOfClass:NSArray.class])
                return NO;
            for (id entry in d[key])
                if (!acString(entry).length)
                    return NO;
        }
    }
    [ids removeAllObjects];
    for (id a in value[@"items"]) {
        if (![a isKindOfClass:NSDictionary.class] || !acString(a[@"id"]).length ||
            !acString(a[@"label"]).length || [ids containsObject:a[@"id"]])
            return NO;
        [ids addObject:a[@"id"]];
    }
    return YES;
}
void audio_device_ui_update_v1(void *handle, const char *json) {
    if (!NSThread.isMainThread || !handle)
        return;
    NSData *data = json ? [NSData dataWithBytes:json length:strlen(json)] : nil;
    id value = data ? [NSJSONSerialization JSONObjectWithData:data options:0 error:nil] : nil;
    NSMutableDictionary *model = [value isKindOfClass:NSDictionary.class] ? [value mutableCopy] : nil;
    // Never interpret a host list as panel content. Only this provider knows
    // the device schema. The display ID remains the host's opaque correlation.
    [model removeObjectsForKeys:@[@"groups", @"items"]];
    NSDictionary *panel = model[@"panel"];
    if ([panel isKindOfClass:NSDictionary.class]) {
        NSDictionary *device = panel[@"device"];
        if ([device isKindOfClass:NSDictionary.class] &&
            [acString(model[@"uid"]) isEqual:device[@"uid"]] &&
            acString(model[@"owner_epoch"]).length && acString(model[@"display_id"]).length) {
            model[@"groups"] = @[device];
            model[@"items"] = panel[@"items"];
            model[@"message"] = panel[@"message"];
            if ([panel[@"candidates_pending"] isEqual:@YES])
                model[@"candidates_pending"] = @YES;
        }
    }
    [(__bridge ACDeviceOptionsView *)handle update:validSnapshot(model) ? model : @{}];
}
void audio_device_ui_destroy_v1(void *handle) {
    if (NSThread.isMainThread && handle)
        [(__bridge_transfer ACDeviceOptionsView *)handle close];
}
