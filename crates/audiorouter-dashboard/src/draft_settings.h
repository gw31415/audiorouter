#import <AppKit/AppKit.h>
extern void AREmit(NSDictionary *event);
// A single name sheet for the selected wiring. No template or editor transition.
void ARRegisterPatch(const char *data) {
    NSDictionary *selection=[NSJSONSerialization JSONObjectWithData:[NSData dataWithBytes:data length:strlen(data)] options:0 error:NULL];
    NSAlert *alert=[NSAlert new];
    alert.messageText=@"複合デバイスとして登録";
    alert.informativeText=@"名前を英数字、ハイフン、下線で入力してください。登録済みの名前は上書きしません。";
    NSTextField *name=[[NSTextField alloc]initWithFrame:NSMakeRect(0,0,280,26)];
    name.stringValue=selection[@"name"]?:@"";
    alert.accessoryView=name;
    [alert addButtonWithTitle:@"登録"];
    [alert addButtonWithTitle:@"キャンセル"];
    alert.window.initialFirstResponder=name;
    [alert beginSheetModalForWindow:NSApp.keyWindow completionHandler:^(NSModalResponse r){
        if(r==NSAlertFirstButtonReturn)AREmit(@{@"registerPatch":@YES,@"selection":selection,@"name":name.stringValue});
    }];
}

void ARDiscardPatch(void) {
    NSAlert *alert=[NSAlert new];
    alert.messageText=@"未保存の変更を破棄しますか？";
    [alert addButtonWithTitle:@"編集を続ける"];
    [alert addButtonWithTitle:@"破棄"].hasDestructiveAction=YES;
    [alert beginSheetModalForWindow:NSApp.keyWindow completionHandler:^(NSModalResponse r){
        AREmit(@{@"discardPatch":@(r==NSAlertSecondButtonReturn)});
    }];
}
