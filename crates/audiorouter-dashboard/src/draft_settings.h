// Node settings are a sheet of the patchbay window. No live device RPCs.
#import <AppKit/AppKit.h>
extern void AREmit(NSDictionary *event);

@interface ARDraftControls : NSObject <NSTextFieldDelegate>
@property NSDictionary *model;
@property NSMutableArray<NSTextField *> *fields;
@property NSMutableArray<NSSlider *> *sliders;
@property NSAlert *alert;
@property (weak) NSWindow *owner;
@end

@implementation ARDraftControls
- (void)slider:(NSSlider *)sender {
    double v=MAX(sender.minValue,MIN(sender.maxValue,round(sender.doubleValue*10.)/10.));
    _fields[sender.tag].doubleValue=v;
}
- (void)controlTextDidChange:(NSNotification *)notification {
    NSTextField *field=notification.object;
    _sliders[field.tag].doubleValue=field.doubleValue;
}
- (void)complete:(NSModalResponse)response {
    NSMutableArray *changes=[NSMutableArray array];
    if (response==NSAlertFirstButtonReturn) {
        for (NSUInteger i=0;i<_fields.count;i++) {
            NSDictionary *row=_model[@"rows"][i];
            NSScanner *scanner=[NSScanner scannerWithString:_fields[i].stringValue];
            double v;
            NSSlider *slider=_sliders[i];
            if (![scanner scanDouble:&v] || !scanner.isAtEnd || !isfinite(v) ||
                v<slider.minValue || v>slider.maxValue) {
                _alert.informativeText=[NSString stringWithFormat:@"%@ は %@ 〜 %@ %@ で入力してください。",
                    row[@"label"],row[@"min"],row[@"max"],row[@"unit"]];
                [self present];
                return;
            }
            if ((float)v!=[row[@"value"] floatValue])
                [changes addObject:@{@"key":row[@"key"],@"value":@(v)}];
        }
    }
    AREmit(@{@"draftSettings":@YES,@"id":_model[@"id"],@"values":changes});
}
- (void)present {
    if (!_owner.visible) { [self complete:NSAlertSecondButtonReturn];return; }
    [_alert beginSheetModalForWindow:_owner completionHandler:^(NSModalResponse result){
        [self complete:result];
    }];
}
- (void)build {
    _alert=[NSAlert new];
    _alert.messageText=[NSString stringWithFormat:@"%@ の設定",_model[@"id"]];
    _alert.informativeText=@"複合デバイスの下書きに反映します。";
    [_alert addButtonWithTitle:@"変更"];
    [_alert addButtonWithTitle:@"キャンセル"];
    _fields=[NSMutableArray array];
    _sliders=[NSMutableArray array];
    NSArray *rows=_model[@"rows"];
    NSView *form=[[NSView alloc]initWithFrame:NSMakeRect(0,0,386,64*rows.count)];
    NSInteger i=0;
    for (NSDictionary *row in rows) {
        CGFloat y=NSHeight(form.bounds)-64*(i+1);
        NSTextField *label=[NSTextField labelWithString:row[@"label"]];
        label.frame=NSMakeRect(0,y+36,378,20);
        [form addSubview:label];
        NSSlider *slider=[NSSlider sliderWithValue:[row[@"value"] doubleValue]
            minValue:[row[@"min"] doubleValue] maxValue:[row[@"max"] doubleValue]
            target:self action:@selector(slider:)];
        slider.frame=NSMakeRect(0,y+5,245,24);
        slider.tag=i;
        slider.accessibilityLabel=row[@"label"];
        slider.continuous=YES;
        [_sliders addObject:slider];[form addSubview:slider];
        NSTextField *field=[NSTextField textFieldWithString:[row[@"value"] stringValue]];
        field.frame=NSMakeRect(253,y+5,74,24);
        field.delegate=self;
        field.tag=i++;
        field.accessibilityLabel=row[@"label"];
        [_fields addObject:field];[form addSubview:field];
        NSTextField *unit=[NSTextField labelWithString:row[@"unit"]];
        unit.frame=NSMakeRect(334,y+7,52,20);
        [form addSubview:unit];
    }
    _alert.accessoryView=form;
}
@end

void ARDraftSettings(const char *data) {
    ARDraftControls *sheet=[ARDraftControls new];
    sheet.model=[NSJSONSerialization JSONObjectWithData:[NSData dataWithBytes:data length:strlen(data)] options:0 error:NULL];
    sheet.owner=NSApp.keyWindow;
    [sheet build];
    [sheet present];
}
