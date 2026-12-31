// playctl N : sends a media command (0 play, 1 pause, 4 next). "playctl lock" prints whether the phone is locked.
#import <Foundation/Foundation.h>
#import <dlfcn.h>
int main(int c, char **v) { @autoreleasepool {
    if (c > 1 && !strcmp(v[1], "lock")) {
        void *s = dlopen("/System/Library/PrivateFrameworks/SpringBoardServices.framework/SpringBoardServices", RTLD_NOW);
        mach_port_t (*port)(void) = dlsym(s, "SBSSpringBoardServerPort");
        void (*st)(mach_port_t, BOOL *, BOOL *) = dlsym(s, "SBGetScreenLockStatus");
        BOOL l = 9, p = 9; st(port(), &l, &p); printf("locked %d passcode %d\n", l, p); return 0;
    }
    void *h = dlopen("/System/Library/PrivateFrameworks/MediaRemote.framework/MediaRemote", RTLD_NOW);
    BOOL (*send)(int, id) = dlsym(h, "MRMediaRemoteSendCommand");
    printf("sent %d\n", send ? send(atoi(v[1]), nil) : -1);
    [[NSRunLoop mainRunLoop] runUntilDate:[NSDate dateWithTimeIntervalSinceNow:1]];
} return 0; }
