#pragma once
#include "../../protocol/include/AppCapture.h"

// Keys belong to this installation, never to the portable group inventory.
static NSData *inputKey(NSString *uid, bool createKey) {
    NSURL *support = [NSFileManager.defaultManager URLsForDirectory:NSApplicationSupportDirectory
                                                         inDomains:NSUserDomainMask].firstObject;
    NSURL *keys = [support URLByAppendingPathComponent:@"AppCapture/InputKeys" isDirectory:YES];
    if (!keys || [uid containsString:@"/"] || ![uid hasPrefix:@"dev.amas.appcapture."])
        return nil;
    if (createKey && ![NSFileManager.defaultManager createDirectoryAtURL:keys
                                             withIntermediateDirectories:YES
                                                              attributes:@{NSFilePosixPermissions : @0700}
                                                                   error:NULL])
        return nil;
    int dir = open(keys.fileSystemRepresentation, O_RDONLY | O_NOFOLLOW | O_CLOEXEC | O_DIRECTORY);
    if (dir < 0)
        return nil;
    struct stat st;
    NSData *result = nil;
    if (!fstat(dir, &st) && st.st_uid == getuid() && !(st.st_mode & 077)) {
        const char *name = uid.UTF8String;
        int flags = O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK;
        int fd = openat(dir, name, flags | O_RDONLY);
        uint8_t key[32];
        if (fd >= 0) {
            if (!fstat(fd, &st) && S_ISREG(st.st_mode) && st.st_uid == getuid() &&
                !(st.st_mode & 077) && st.st_size == sizeof key && read(fd, key, sizeof key) == sizeof key)
                result = [NSData dataWithBytes:key length:sizeof key];
            close(fd);
        } else if (createKey && errno == ENOENT) {
            fd = openat(dir, name, flags | O_WRONLY | O_CREAT | O_EXCL, 0600);
            if (fd >= 0) {
                arc4random_buf(key, sizeof key);
                if (write(fd, key, sizeof key) == sizeof key && !fsync(fd))
                    result = [NSData dataWithBytes:key length:sizeof key];
                else
                    unlinkat(dir, name, 0);
                close(fd);
            }
        }
    }
    close(dir);
    return result;
}
static NSUUID *inputUUID(NSString *uid) {
    NSString *prefix = @"dev.amas.appcapture.";
    if (![uid isKindOfClass:NSString.class] || ![uid hasPrefix:prefix] ||
        uid.length != prefix.length + 32)
        return nil;
    NSMutableString *s = [[uid substringFromIndex:prefix.length] mutableCopy];
    for (NSNumber *index in @[@20, @16, @12, @8])
        [s insertString:@"-" atIndex:index.unsignedIntegerValue];
    return [[NSUUID alloc] initWithUUIDString:s];
}
