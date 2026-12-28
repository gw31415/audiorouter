#define main settings_layout_main
#import "settings_layout.m"
#undef main
int main(int argc,char **argv) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyProhibited];
        for (NSString *kind in @[@"gain",@"koe"]) {
            ARDeviceForm *f=[ARDeviceForm new];
            f.settings=YES;
            f.key=@"device_settings";
            f.kindKey=@[@"local",kind];
            f.uid=@"node:fx2";
            NSRect frame=NSMakeRect(0,0,470,290);
            f.window=[[ARDeviceWindow alloc]initWithContentRect:frame styleMask:NSWindowStyleMaskTitled backing:NSBackingStoreBuffered defer:NO];
            f.window.contentView=[[TestContent alloc]initWithFrame:frame];
            [f build:f.window.contentView];
            BOOL gain=[kind isEqual:@"gain"];
            NSArray *keys=gain?@[@"gain"]:@[@"pitch",@"formant"];
            NSMutableArray *fields=[NSMutableArray array];
            NSMutableDictionary *values=[NSMutableDictionary dictionary];
            for (NSString *key in keys) {
                values[key]=@0;
                [fields addObject:@{@"key":key,@"label":key.capitalizedString,@"value":@0,@"min":@-12,@"max":@12,@"unit":gain?@"dB":@"半音"}];
            }
            NSDictionary *row=@{@"uid":f.uid,@"node":@"fx2",@"key":f.kindKey,@"name":kind.capitalizedString,@"renameOp":@"node.rename",@"nameBytes":@127,@"revision":@"rev",@"hasSettings":@YES,@"publication":@{@"ports":@[@"out"],@"published":@NO},@"parameters":fields,@"values":values};
            f.state=@{@"kinds":@[@{@"key":f.kindKey,@"title":kind}],@"rows":@[row],@"connected":@YES,@"serial":@1,@"rev":@1,@"inventory":@1};
            [f renderFields];
            assert(!f.renameButton.hidden && !f.primary.enabled && !f.resetNode.hidden);
            NSSlider *slider=(NSSlider *)f.inputs[[@"slider." stringByAppendingString:keys[0]]];
            slider.doubleValue=-3.53;
            [f nodeSlider:slider];
            assert(f.primary.enabled && [f.values[keys[0]] doubleValue]==-3.5);
            if(argc>1) snapshot(f.window.contentView,[NSString stringWithUTF8String:argv[1]],[kind stringByAppendingString:@".png"]);
            [f fire:f.resetNode];
            assert(!f.primary.enabled && !f.values.count);
            [f.inputs[keys[0]] setStringValue:@"abc"];
            assert(!f.values);
            for(NSString *key in keys) [f.inputs[key] setStringValue:@"1.5"];
            [f validate];
            [f fire:f.primary];
            assert([sent[@"op"] isEqual:@"node.update"] && [sent[@"value"][@"values"] count]==keys.count);
            f.waiting=NO;
            [f finishRename:row name:@"配信用"];
            assert([sent[@"op"] isEqual:@"node.rename"] && [sent[@"value"][@"values"][@"name"] isEqual:@"配信用"]);
        }
    }
}
