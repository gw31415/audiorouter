// Keep the signed CLI entry point and its PID. Resolve Homebrew links without
// trusting argv[0], PATH or the caller's working directory.
#include <mach-o/dyld.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

int main(int argc, char **argv) {
    (void)argc;
    char path[PATH_MAX], exe[PATH_MAX];
    uint32_t size = sizeof path;
    if (_NSGetExecutablePath(path, &size) || !realpath(path, exe)) {
        fputs("Cannot resolve AudioRouter executable\n", stderr);
        return 126;
    }
    char *name = strrchr(exe, '/');
    if (!name) return 126;
    *name = '\0';
    const char helper[] = "/../Helpers/AudioRouterMenu.app/Contents/MacOS/AudioRouterMenu";
    if (strlcat(exe, helper, sizeof exe) >= sizeof exe) return 126;
    execv(exe, argv);
    perror("AudioRouterMenu");
    return 126;
}
