// Standalone example.sound fixture. No HAL, application or router code is linked.
#import <Foundation/Foundation.h>
#include <unistd.h>

int main(void) {
    @autoreleasepool {
        NSData *data = NSFileHandle.fileHandleWithStandardInput.readDataToEndOfFile;
        NSDictionary *request = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
        NSString *op = request[@"op"];
        NSDictionary *args = request[@"args"];
        NSDictionary *reply;
        if ([op isEqual:@"enumerate"]) {
            reply = @{@"revision":@7, @"devices":@[@{@"uid":@"example.sound.line.intent",
                @"id":@"line1", @"name":@"Voice", @"values":@{@"pad":@NO}}]};
        } else if ([op isEqual:@"make"]) {
            if (![args[@"values"][@"name"] isEqual:@"Voice"]) return 1;
            NSString *intent = args[@"request_id"];
            if ([intent isEqual:@"timeout"]) sleep(10);
            NSString *uid = [intent isEqual:@"foreign"] ? @"other.device" :
                [@"example.sound.line." stringByAppendingString:intent];
            reply = @{@"uid":uid, @"name":@"Voice"};
        } else if ([op isEqual:@"edit"] && [args[@"uid"] isEqual:@"example.sound.line.intent"]
                   && [args[@"id"] isEqual:@"line1"] && [args[@"expected_revision"] isEqual:@7]
                   && [args[@"values"][@"pad"] isEqual:@YES]) {
            reply = @{@"revision":@8};
        } else return 1;
        [NSFileHandle.fileHandleWithStandardOutput writeData:
            [NSJSONSerialization dataWithJSONObject:reply options:0 error:nil]];
    }
    return 0;
}
