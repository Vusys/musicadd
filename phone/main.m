// musicadd: adds and removes songs in the iOS 6 Music library.
//   musicadd serve       talks to the computer on stdin/stdout. launchd starts it (see layout/) when the computer connects.
//   musicadd list        prints the library
//   musicadd remove ID...
//   musicadd covers      lists covers that no song uses, by ID. "covers delete" deletes them
//
// serve: every message is a 4-byte big-endian length and a binary plist. Requests, and their answers:
//   {op: hello}                         {version, free, ios, model}
//   {op: list}                          {songs: [{id, title, artist, album, track, disc, ms, path}]}
//   {op: add, songs: [...], covers: [sizes]}, then the bytes of every cover and every song    {added, ms}
//   {op: remove, ids: [...]}            {removed}
// An answer with "error" means that request did nothing. "fatal" as well means the connection is over.
// Songs are imported while the next batch is still arriving, so answers can lag behind, but stay in order.
#import "library.h"
#import <fcntl.h>
#import <sys/file.h>
#import <sys/mount.h>
#import <sys/stat.h>
#import <sys/sysctl.h>
#import <sys/time.h>

#define MEDIA @"/var/mobile/Media/"
#define OURS @"MusicAdd" // Apple's orphan clean-up deletes files in its own music folders, so ours live elsewhere
#define KEEP_FREE (200LL << 20)
#define MAX_MESSAGE (32u << 20)
#define MAX_COVER (20LL << 20)

static int in = 0, out = 1, lock = -1;
static double now(void) { struct timeval t; gettimeofday(&t, 0); return t.tv_sec + t.tv_usec / 1e6; }
static int fail(NSString *why) { fprintf(stderr, "musicadd: %s\n", why.UTF8String); return 1; }

static BOOL readAll(void *to, size_t n) {
    for (ssize_t g; n; n -= g, to = (char *)to + g) {
        g = read(in, to, n);
        if (g < 0 && errno == EINTR) { g = 0; continue; }
        if (g <= 0) return NO;
    }
    return YES;
}

static BOOL writeAll(int f, const void *from, size_t n) {
    for (ssize_t g; n; n -= g, from = (const char *)from + g) {
        g = write(f, from, n);
        if (g < 0 && errno == EINTR) { g = 0; continue; }
        if (g <= 0) return NO;
    }
    return YES;
}

static void answer(NSDictionary *d) {
    NSData *body = [NSPropertyListSerialization dataWithPropertyList:d format:NSPropertyListBinaryFormat_v1_0 options:0 error:0];
    uint32_t n = htonl((uint32_t)body.length);
    if (writeAll(out, &n, 4)) writeAll(out, body.bytes, body.length);
}

// Apple's code tells Music about a change a moment later, from this process and through the main queue.
// So stay alive a little longer, and don't wait inside a main-queue block: that would hold the notice back for good.
static void finish(void) {
    flock(lock, LOCK_UN); // the next connection needn't wait for this
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 1500 * NSEC_PER_MSEC), dispatch_get_main_queue(), ^{ exit(0); });
}

static int stayAlive(void) { for (;;) [[NSRunLoop mainRunLoop] runUntilDate:[NSDate dateWithTimeIntervalSinceNow:3600]]; }

// Answers already waiting on the main thread go out first.
static void die(NSString *why) {
    dispatch_async(dispatch_get_main_queue(), ^{ answer(@{@"error": why, @"fatal": @YES}); finish(); });
}

static long long freeSpace(void) { struct statfs s; return statfs(MEDIA.UTF8String, &s) ? 0 : (long long)s.f_bavail * s.f_bsize; }
static NSString *full(NSString *path) { return [MEDIA stringByAppendingString:path]; }

static NSDictionary *hello(void) {
    char model[64] = ""; size_t n = sizeof model;
    sysctlbyname("hw.machine", model, &n, 0, 0);
    NSDictionary *v = [NSDictionary dictionaryWithContentsOfFile:@"/System/Library/CoreServices/SystemVersion.plist"];
    return @{@"version": @1, @"free": @(MAX(0, freeSpace() - KEEP_FREE)), @"ios": [v objectForKey:@"ProductVersion"] ?: @"?", @"model": @(model)};
}

static long long wholeNumber(id v) { return [v isKindOfClass:[NSNumber class]] ? [v longLongValue] : -1; }

// Checks the request before anything is written: the types the library code relies on, and that it all fits.
static NSString *problem(NSArray *songs, NSArray *sizes) {
    if (![songs isKindOfClass:[NSArray class]] || !songs.count || ![sizes isKindOfClass:[NSArray class]]) return @"bad request";
    NSSet *text = [NSSet setWithObjects:@"title", @"artist", @"album", @"albumArtist", @"genre", @"composer", @"kind", @"ext", nil];
    NSSet *numbers = [NSSet setWithObjects:@"bytes", @"ms", @"track", @"trackCount", @"disc", @"discCount", @"year", @"compilation", @"cover", nil];
    long long total = 0;
    for (NSDictionary *s in songs) {
        if (![s isKindOfClass:[NSDictionary class]]) return @"bad song";
        for (NSString *k in s) if (![[s objectForKey:k] isKindOfClass:[text containsObject:k] ? [NSString class] : [numbers containsObject:k] ? [NSNumber class] : [NSNull class]]) return @"bad song details";
        long long bytes = wholeNumber([s objectForKey:@"bytes"]);
        if (![s objectForKey:@"title"] || bytes <= 0 || bytes > 4LL << 30 || ![@[@"mp3", @"m4a"] containsObject:[s objectForKey:@"ext"] ?: @""]) return @"bad song details";
        total += bytes;
    }
    for (id n in sizes) if (wholeNumber(n) <= 0 || wholeNumber(n) > MAX_COVER) return @"bad cover";
    return total > freeSpace() - KEEP_FREE ? @"not enough space on the phone" : nil;
}

static NSString *receive(NSString *path, long long left) {
    static char *buf;
    const size_t size = 1 << 20;
    if (!buf) buf = malloc(size);
    int f = open(path.fileSystemRepresentation, O_WRONLY | O_CREAT | O_EXCL, 0644);
    if (f < 0) return @"can't create a file on the phone";
    fcntl(f, F_NOCACHE, 1);
    NSString *bad = nil;
    while (left && !bad) {
        size_t n = MIN(left, (long long)size);
        if (!readAll(buf, n)) bad = @"the connection was lost";
        else if (!writeAll(f, buf, n)) bad = @"the phone can't write the file: is it full?";
        left -= n;
    }
    close(f);
    return bad;
}

// The library deletes the audio files. This drops the folders that leaves empty.
static BOOL removeSongs(NSArray *ids) {
    BOOL ok = MARemove(ids);
    for (int i = 0; i < 256; i++) rmdir(full([NSString stringWithFormat:OURS @"/%02x", i]).fileSystemRepresentation);
    return ok;
}

static void removeFiles(NSArray *paths) { for (NSString *p in paths) unlink(p.fileSystemRepresentation); }

// Returns NO when the connection can't be used any more.
static BOOL addBatch(NSArray *songs, NSArray *sizes) {
    NSString *bad = problem(songs, sizes);
    if (bad) { die(bad); return NO; } // the bytes that follow would be taken for a message
    NSMutableArray *covers = [NSMutableArray array], *ready = [NSMutableArray array], *temps = [NSMutableArray array];
    for (NSNumber *n in sizes) {
        NSMutableData *d = [NSMutableData dataWithLength:n.unsignedIntegerValue];
        if (!readAll(d.mutableBytes, d.length)) { die(@"the connection was lost"); return NO; }
        [covers addObject:d];
    }
    for (NSDictionary *s in songs) {
        long long pid = 0;
        while (!pid) arc4random_buf(&pid, sizeof pid);
        NSMutableDictionary *song = [s mutableCopy];
        NSString *name = [NSString stringWithFormat:@"%016llx.%@", (unsigned long long)pid, [s objectForKey:@"ext"]], *temp = full([OURS @"/incoming/" stringByAppendingString:name]);
        [temps addObject:temp];
        if ((bad = receive(temp, [[s objectForKey:@"bytes"] longLongValue]))) { removeFiles(temps); die(bad); return NO; }
        [song setObject:@(pid) forKey:@"pid"];
        [song setObject:[s objectForKey:@"bytes"] forKey:@"size"];
        [song setObject:[NSString stringWithFormat:OURS @"/%@/%@", [name substringToIndex:2], name] forKey:@"path"]; // 256 folders
        [song removeObjectForKey:@"bytes"];
        [song removeObjectForKey:@"ext"];
        [ready addObject:song];
    }
    dispatch_async(dispatch_get_main_queue(), ^{ @autoreleasepool {
        double t = now();
        NSMutableArray *placed = [NSMutableArray array];
        NSString *why = nil;
        for (NSUInteger i = 0; i < ready.count && !why; i++) { // the library stamps the path, so files move first
            NSString *to = full([[ready objectAtIndex:i] objectForKey:@"path"]);
            mkdir(to.stringByDeletingLastPathComponent.fileSystemRepresentation, 0755);
            if (rename([[temps objectAtIndex:i] fileSystemRepresentation], to.fileSystemRepresentation)) why = @"can't move a file into place";
            else [placed addObject:to];
        }
        if (!why) why = MAAdd(ready, covers);
        if (why) { removeFiles(placed); removeFiles(temps); answer(@{@"error": why}); }
        else answer(@{@"added": @(ready.count), @"ms": @((long long)((now() - t) * 1000))});
    } });
    return YES;
}

static void readRequests(void) {
    for (;;) { @autoreleasepool {
        uint32_t n;
        if (!readAll(&n, 4)) break;
        n = ntohl(n);
        if (n > MAX_MESSAGE) return die(@"bad request");
        NSMutableData *d = [NSMutableData dataWithLength:n];
        if (!readAll(d.mutableBytes, n)) break;
        NSDictionary *r = [NSPropertyListSerialization propertyListWithData:d options:0 format:0 error:0];
        if (![r isKindOfClass:[NSDictionary class]]) return die(@"bad request");
        NSString *op = [r objectForKey:@"op"];
        if ([op isEqual:@"add"]) { if (!addBatch([r objectForKey:@"songs"], [r objectForKey:@"covers"])) return; continue; }
        dispatch_async(dispatch_get_main_queue(), ^{ @autoreleasepool {
            NSArray *ids = [r objectForKey:@"ids"];
            if ([op isEqual:@"hello"]) return answer(hello());
            if ([op isEqual:@"list"]) { NSArray *l = MAList(); return answer(l ? @{@"songs": l} : @{@"error": @"can't read the library"}); }
            if (![op isEqual:@"remove"] || ![ids isKindOfClass:[NSArray class]] || !ids.count) return answer(@{@"error": @"unknown request"});
            for (id i in ids) if (![i isKindOfClass:[NSNumber class]]) return answer(@{@"error": @"bad song ID"});
            answer(removeSongs(ids) ? @{@"removed": @(ids.count)} : @{@"error": @"the library didn't remove them"});
        } });
    } }
    dispatch_async(dispatch_get_main_queue(), ^{ finish(); });
}

static int serve(void) {
    in = dup(0); out = dup(1); // launchd points stderr at the computer too, and Apple's frameworks like to log
    int null = open("/dev/null", O_RDWR);
    dup2(null, 0); dup2(null, 1); dup2(null, 2);
    signal(SIGPIPE, SIG_IGN); // if the computer goes away, still finish the songs that arrived
    NSString *incoming = full(OURS @"/incoming");
    mkdir(full(OURS).fileSystemRepresentation, 0755);
    mkdir(incoming.fileSystemRepresentation, 0755);
    lock = open(incoming.fileSystemRepresentation, O_RDONLY);
    int tries = 20; // two seconds, for a session that is just ending
    while (flock(lock, LOCK_EX | LOCK_NB) && --tries) usleep(100000);
    if (!tries) { answer(@{@"error": @"the phone is still busy with another transfer", @"fatal": @YES}); return 1; }
    for (NSString *left in [[NSFileManager defaultManager] contentsOfDirectoryAtPath:incoming error:0]) // from a transfer that was cut off
        unlink([incoming stringByAppendingPathComponent:left].fileSystemRepresentation);
    NSString *why = MAOpen();
    if (why) { answer(@{@"error": why, @"fatal": @YES}); return 1; }
    dispatch_async(dispatch_get_global_queue(0, 0), ^{ readRequests(); });
    return stayAlive();
}

int main(int c, char **v) { @autoreleasepool {
    if (getuid() == 0) { setgid(501); setuid(501); }
    if (getuid() != 501) return fail(@"run as root or mobile");
    setenv("HOME", "/var/mobile", 1);
    if (c == 2 && !strcmp(v[1], "serve")) return serve();
    BOOL remove = c > 2 && !strcmp(v[1], "remove"), covers = c > 1 && !strcmp(v[1], "covers");
    BOOL drop = covers && c == 3 && !strcmp(v[2], "delete");
    if (!remove && !(covers && (c == 2 || drop)) && !(c == 2 && !strcmp(v[1], "list"))) return fail(@"usage: musicadd serve | list | remove ID... | covers [delete]");
    NSString *why = MAOpen();
    if (why) return fail(why);
    if (covers) {
        NSArray *unused = MAUnusedCovers();
        if (!drop) { for (NSNumber *n in unused) printf("%s\n", n.stringValue.UTF8String); return 0; }
        MADropCovers(unused);
        printf("deleted %u covers\n", (unsigned)unused.count);
        return 0;
    }
    if (!remove) {
        for (NSDictionary *s in MAList()) printf("%lld\t%s\t%s\t%s\n", [[s objectForKey:@"id"] longLongValue], [[s objectForKey:@"title"] UTF8String],
            [[s objectForKey:@"artist"] UTF8String], [[s objectForKey:@"path"] UTF8String]);
        return 0;
    }
    NSMutableArray *ids = [NSMutableArray array];
    for (int i = 2; i < c; i++) {
        long long pid = strtoll(v[i], 0, 10);
        if (!pid) return fail(@"not a song ID");
        [ids addObject:@(pid)];
    }
    if (!removeSongs(ids)) return fail(@"the library didn't remove them");
    finish();
    return stayAlive();
} }
