// Test helper: prints what the phone is playing, twice, so a moving clock proves playback.
#import <Foundation/Foundation.h>
#import <dlfcn.h>
int main(void) { @autoreleasepool {
    void *h = dlopen("/System/Library/PrivateFrameworks/MediaRemote.framework/MediaRemote", RTLD_NOW);
    void (*get)(dispatch_queue_t, void (^)(CFDictionaryRef)) = dlsym(h, "MRMediaRemoteGetNowPlayingInfo");
    void (*playing)(dispatch_queue_t, void (^)(BOOL)) = dlsym(h, "MRMediaRemoteGetNowPlayingApplicationIsPlaying");
    if (!get) { puts("no MediaRemote"); return 1; }
    dispatch_queue_t q = dispatch_queue_create("np", 0);
    for (int i = 0; i < 2; i++) {
        dispatch_semaphore_t s = dispatch_semaphore_create(0);
        get(q, ^(CFDictionaryRef d) {
            for (NSString *k in (__bridge NSDictionary *)d)
                if (![k hasSuffix:@"ArtworkData"]) printf("%s = %s\n", k.UTF8String, [[[(__bridge NSDictionary *)d objectForKey:k] description] UTF8String]);
            dispatch_semaphore_signal(s);
        });
        dispatch_semaphore_wait(s, dispatch_time(DISPATCH_TIME_NOW, 5 * NSEC_PER_SEC));
        if (playing) {
            playing(q, ^(BOOL p) { printf("playing: %d\n", p); dispatch_semaphore_signal(s); });
            dispatch_semaphore_wait(s, dispatch_time(DISPATCH_TIME_NOW, 5 * NSEC_PER_SEC));
        }
        puts("--");
        if (!i) sleep(3);
    }
} return 0; }
