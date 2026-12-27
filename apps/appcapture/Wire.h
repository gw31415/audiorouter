#pragma once
#import <Foundation/Foundation.h>
#import <Security/Security.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>
#include <fcntl.h>
#include <poll.h>
#include "AudioNode.h"
#include "Ring.h"

static struct sockaddr_un endpoint(void) {
    struct sockaddr_un a = {.sun_family = AF_UNIX, .sun_len = sizeof(a)};
    snprintf(a.sun_path, sizeof(a.sun_path), "/tmp/dev.amas.appcapture.%u/socket", getuid());
    return a;
}

static bool signedRole(NSDictionary *attributes, NSString *identifier) {
    NSString *rule = [NSString
        stringWithFormat:
            @"anchor apple generic and certificate leaf[subject.OU] = \"P5X9736J6B\" and "
            @"certificate leaf[field.1.2.840.113635.100.6.1.13] exists and identifier \"%@\"",
            identifier];
    SecCodeRef peer = NULL;
    SecRequirementRef requirement = NULL;
    bool ok =
        !SecCodeCopyGuestWithAttributes(NULL, (__bridge CFDictionaryRef)attributes, 0, &peer) &&
        !SecRequirementCreateWithString((__bridge CFStringRef)rule, 0, &requirement) &&
        !SecCodeCheckValidity(peer, kSecCSStrictValidate, requirement);
    if (peer)
        CFRelease(peer);
    if (requirement)
        CFRelease(requirement);
    return ok;
}
// Authenticate the running peer, never a PID lookup or a pathname.
static bool verify(int fd, NSString *identifier) {
    audit_token_t token;
    socklen_t size = sizeof(token);
    uid_t user;
    gid_t group;
    if (getpeereid(fd, &user, &group) || user != getuid() ||
        getsockopt(fd, SOL_LOCAL, LOCAL_PEERTOKEN, &token, &size) || size != sizeof(token))
        return false;
    NSDictionary *attributes =
        @{(__bridge NSString *)kSecGuestAttributeAudit : [NSData dataWithBytes:&token length:size]};
    return signedRole(attributes, identifier);
}
static void configure(int fd) {
    int one = 1;
    setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &one, sizeof(one));
    fcntl(fd, F_SETFD, FD_CLOEXEC);
    fcntl(fd, F_SETFL, O_NONBLOCK);
}
static bool transfer(int fd, void *ptr, size_t n, bool sendData) {
    uint64_t limit = nowNS() + 300000000;
    while (n && nowNS() < limit) {
        struct pollfd p = {fd, sendData ? POLLOUT : POLLIN, 0};
        if (poll(&p, 1, 100) <= 0)
            continue;
        ssize_t b = sendData ? write(fd, ptr, n) : read(fd, ptr, n);
        if (b <= 0)
            return false;
        ptr = (char *)ptr + b;
        n -= b;
    }
    return n == 0;
}
static bool sendJSON(int fd, NSDictionary *v) {
    NSData *d = [NSJSONSerialization dataWithJSONObject:v options:0 error:NULL];
    uint32_t n = (uint32_t)d.length;
    return n && n <= 2 * 1024 * 1024 && transfer(fd, &n, 4, true) &&
           transfer(fd, (void *)d.bytes, n, true);
}
static NSDictionary *receiveJSON(int fd) {
    uint32_t n = 0;
    if (!transfer(fd, &n, 4, false) || !n || n > 2 * 1024 * 1024)
        return nil;
    NSMutableData *d = [NSMutableData dataWithLength:n];
    if (!transfer(fd, d.mutableBytes, n, false))
        return nil;
    id obj = [NSJSONSerialization JSONObjectWithData:d options:0 error:NULL];
    return [obj isKindOfClass:NSDictionary.class] ? obj : nil;
}
