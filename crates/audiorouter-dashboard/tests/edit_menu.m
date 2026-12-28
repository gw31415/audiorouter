// Exercise the main menu without activating the application or opening audio devices.
#import "../src/native.m"
#include <assert.h>
void ARWake(void) {}
@interface EditTestApp : NSApplication
@property(nonatomic, strong) NSWindow *fakeKey;
@end
@implementation EditTestApp
- (NSWindow *)keyWindow { return self.fakeKey; }
@end
int main(void) {
    @autoreleasepool {
        EditTestApp *app=(EditTestApp *)[EditTestApp sharedApplication];
        app.activationPolicy=NSApplicationActivationPolicyProhibited;
        NSWindow *w=[[NSWindow alloc] initWithContentRect:NSMakeRect(0,0,400,300)
            styleMask:NSWindowStyleMaskTitled backing:NSBackingStoreBuffered defer:NO];
        ARMainWindow=w;
        app.fakeKey=w;
        NSMenu *bar=[NSMenu new], *menu=[[NSMenu alloc] initWithTitle:@"編集"];
        [bar addItemWithTitle:@"編集" action:nil keyEquivalent:@""].submenu=menu;
        for(NSString *key in @[@"a",@"z",@"Z",@"x",@"c",@"v"])
            [menu addItemWithTitle:key action:nil keyEquivalent:key];
        app.mainMenu=bar;
        ARSyncEdit(@{@"selectAll":@YES,@"undo":@YES,@"redo":@NO});
        [menu update];
        assert([menu itemAtIndex:0].enabled && [menu itemAtIndex:1].enabled);
        assert(![menu itemAtIndex:2].enabled && ![menu itemAtIndex:4].enabled);
        for(int i=0;i<50;i++){
            [menu performActionForItemAtIndex:0];
            const char *event=ARNext();
            assert(event && strstr(event,"selectAll"));
            free((void *)event);
        }
        NSTextView *field=[[NSTextView alloc]initWithFrame:w.contentView.bounds];
        field.string=@"Pitch";
        [w.contentView addSubview:field];
        assert([w makeFirstResponder:field]);
        [menu update];
        [menu performActionForItemAtIndex:0];
        assert(field.selectedRange.length==5 && !ARNext());
    }
    return 0;
}
