#import "../src/draft_settings.h"
#include <assert.h>
static NSDictionary *reply;
void AREmit(NSDictionary *event){reply=event;}
int main(void) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyProhibited];
        ARDraftControls *sheet=[ARDraftControls new];
        sheet.model=@{@"id":@"koe1",@"rows":@[
            @{@"key":@"pitch",@"label":@"ピッチ",@"value":@0,@"min":@-12,@"max":@12,@"unit":@"半音"},
            @{@"key":@"formant",@"label":@"フォルマント",@"value":@1,@"min":@-12,@"max":@12,@"unit":@"半音"}]};
        [sheet build];
        assert(sheet.fields.count==2 && sheet.sliders.count==2);
        sheet.sliders[0].doubleValue=-3.53;
        [sheet slider:sheet.sliders[0]];
        assert(sheet.fields[0].doubleValue==-3.5);
        sheet.fields[1].stringValue=@"4.0";
        [sheet complete:NSAlertFirstButtonReturn];
        assert([reply[@"draftSettings"] boolValue] && [reply[@"values"] count]==2);
        assert([reply[@"values"][0][@"key"] isEqual:@"pitch"]);
        assert([reply[@"values"][1][@"value"] doubleValue]==4.);
        [sheet complete:NSAlertSecondButtonReturn];
        assert([reply[@"values"] count]==0);
        NSLog(@"Draft settings OK");
    }
}
