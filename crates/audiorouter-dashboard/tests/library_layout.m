// xcrun clang -fobjc-arc -fblocks -framework AppKit tests/library_layout.m -o /tmp/library_test
// /tmp/library_test [existing directory for library.png]. No IPC or live edits.
#import "../src/native_library.m"
#include <assert.h>
static NSDictionary *event;
void AREmit(NSDictionary *e){event=e;}
static void capture(NSView *v, NSString *dir, NSString *name) {
    assert(!v.window.visible);
    if (!dir) return;
    [v layoutSubtreeIfNeeded];
    NSBitmapImageRep *image = [v bitmapImageRepForCachingDisplayInRect:v.bounds];
    [NSGraphicsContext saveGraphicsState];
    [NSGraphicsContext setCurrentContext:[NSGraphicsContext graphicsContextWithBitmapImageRep:image]];
    [NSColor.windowBackgroundColor setFill];
    NSRectFill(v.bounds);
    [v displayRectIgnoringOpacity:v.bounds inContext:NSGraphicsContext.currentContext];
    [NSGraphicsContext restoreGraphicsState];
    NSData *png = [image representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
    assert([png writeToFile:[dir stringByAppendingPathComponent:name] atomically:YES]);
}
int main(int argc,char **argv){
    @autoreleasepool{
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyProhibited];
        ARLibrary *a=[ARLibrary new];
        NSDictionary *fx=@{@"id":@"talk",@"definition":@"mic",@"revision":@1,@"values":@{@"pitch":@2.0}};
        NSDictionary *r=@{@"title":@"マイク → ヘッドホン",@"from":@"A",@"to":@"B",@"input":fx,@"output":@{@"id":NSNull.null}};
        a.snapshot=@{@"routes":@[r,r],@"revision":@102,@"selection":@101,@"inventory":@8};
        [a.routes addItemWithTitle:@"マイク → ヘッドホン"];
        [a choose];
        assert([a.instance.stringValue isEqual:@"talk"]);
        [a request:@"list" extra:@{}];
        [a reply:@{@"op":@"list",@"token":event[@"token"],@"paths":@[@"composites/mic-1.toml"]}];
        assert([event[@"op"] isEqual:@"read"]);
        NSDictionary *graph=@{@"id":@"mic",@"inputs":@[@{@"id":@"mic"}],@"outputs":@[@{@"id":@"wet"}],
            @"nodes":@[@{@"id":@"trim",@"builtin":@"gain",@"gain_db":@(-6)},@{@"id":@"voice_fx",@"plugin":@"dev.amas.koe.clap"}],
            @"edges":@[@{@"id":@"a",@"from":@[@"$in",@"mic"],@"to":@[@"trim",@"in"]},
                @{@"id":@"b",@"from":@[@"trim",@"out"],@"to":@[@"voice_fx",@"0"]},
                @{@"id":@"c",@"from":@[@"voice_fx",@"0"],@"to":@[@"$out",@"wet"]}]};
        [a reply:@{@"op":@"read",@"graph":graph,@"token":event[@"token"],@"id":@"mic",@"revision":@1,@"source":@"schema = 1\nid = \"mic\"\nrevision = 1\nrate = 48000\ninputs = [{ id = \"mic\", channels = 1 }]\noutputs = [{ id = \"wet\", channels = 1 }]\n\n[[nodes]]\nid = \"trim\"\nbuiltin = \"gain\"\ngain_db = -6.0\n\n[[nodes]]\nid = \"voice_fx\"\nplugin = \"dev.amas.koe.clap\"",@"hash":@"sha256:test",@"path":@"composites/mic-1.toml",@"controls":@[@{@"id":@"pitch",@"min":@-12,@"max":@12,@"unit":@"semitone",@"default":@4},
            @{@"id":@"formant",@"min":@-12,@"max":@12,@"unit":@"semitone",@"default":@1},
            @{@"id":@"gain",@"min":@-120,@"max":@24,@"unit":@"dB",@"default":@-6}],
            @"summary":@"mic  ·  rev.1     88 フレーム（1.83 ms）\ntrim · Gain -6 dB     voice_fx · Koe\n$in → trim    trim → voice_fx    voice_fx → $out"}];
        assert(a.apply.enabled && a.remove.enabled && a.erase.enabled);
        assert([a affected:NO].count==2);
        assert(a.fields[@"pitch"].doubleValue==2);
        [a.virtuals addItemWithTitle:@"VirtualMix 公開先…"];
        assert(a.edit.enabled && a.restore.enabled);
        capture(a.window.contentView,argc>1?@(argv[1]):nil,@"library.png");
        assert(a.source.enclosingScrollView.hidden && !a.diagram.hidden);
        [a.toggle performClick:nil];
        assert(!a.source.enclosingScrollView.hidden);
        [a.toggle performClick:nil];
        [a.openPatch performClick:nil];
        assert([event[@"op"] isEqual:@"patchOpen"]);
        [a reply:@{@"op":@"patchOpen",@"token":event[@"token"],@"graph":graph,@"catalog":@{}}];
        assert(a.patchActive && [a.patch.canvas.graph isEqual:graph]);
        NSButton *submit=nil;
        for (NSView *view in a.patch.window.contentView.subviews)
            if ([view.identifier isEqual:@"submit"]) submit=(NSButton *)view;
        assert(submit);
        [submit performClick:nil];
        assert([event[@"op"] isEqual:@"patchSubmit"] && [event[@"published"] boolValue]);
        [a reply:@{@"op":@"patchSubmit",@"token":event[@"token"],@"error":@"retry"}];
        assert(a.patchActive && submit.enabled);
        [submit performClick:nil];
        [a reply:@{@"op":@"patchSubmit",@"token":event[@"token"],@"unchanged":@YES}];
        assert(!a.patchActive && a.apply.enabled && !a.dirty);
        [a.window orderOut:nil];
        [a controls:YES];
        assert(a.fields[@"pitch"].doubleValue==4);
        a.source.string=@"updated";
        [a updateButtons];
        assert(!a.apply.enabled && !a.erase.enabled && a.save.enabled);
        [a.position selectItemAtIndex:1];
        [a choose];
        assert(!a.remove.enabled);
        NSLog(@"AppKit library fixture OK");
    }
}
