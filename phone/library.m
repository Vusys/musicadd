// The iOS 6 music library, through Apple's own private MusicLibrary.framework.
#import "library.h"
#import <CommonCrypto/CommonDigest.h>
#import <dlfcn.h>
#import <objc/message.h>
#import <objc/runtime.h>
#import <sqlite3.h>

#define SEND(ret, ...) ((ret (*)(id, SEL, ##__VA_ARGS__))objc_msgSend)
static id lib;
static NSString *db;
static long long zero(id self, SEL cmd, ...) { return 0; }

NSString *MAOpen(void) {
    dlopen("/System/Library/PrivateFrameworks/MusicLibrary.framework/MusicLibrary", RTLD_NOW);
    id L = objc_getClass("ML3MusicLibrary");
    db = SEND(id)(L, @selector(mainDatabasePath));
    if (!db) return @"this iOS has no MusicLibrary framework";
    if (access(db.fileSystemRepresentation, W_OK)) return @"there is no music library yet: open Music on the phone once first";
    lib = SEND(id, id, BOOL)([L alloc], @selector(initWithPath:enableWrites:), db, YES);
    return lib ? nil : @"the music library can't be opened for writing";
}

// The importer reads songs from any object with these methods. Everything not defined here answers 0 or nil.
@interface MASource : NSObject { @public NSArray *songs; NSUInteger i; }
@end
@implementation MASource
- (void)seekToStart { i = 0; }
- (void)seekToNextTrack { i++; }
- (BOOL)hasNextTrack { return i < songs.count; }
- (void)close {}
// The importer also reads once after the last song, so that has to be harmless.
- (id)get:(NSString *)key { return i < songs.count ? [[songs objectAtIndex:i] objectForKey:key] : nil; }
- (void)getCurrentTrackTitle:(sqlite3_context *)x { [self write:@"title" to:x]; }
- (void)getCurrentTrackSortTitle:(sqlite3_context *)x { [self write:@"sortTitle" to:x]; }
- (void)write:(NSString *)key to:(sqlite3_context *)x {
    NSString *s = [self get:key];
    if (s.length) sqlite3_result_text(x, s.UTF8String, -1, SQLITE_TRANSIENT); else sqlite3_result_null(x);
}
- (void)getCurrentTrackArtworkCacheID:(sqlite3_context *)x { sqlite3_result_int64(x, [[self get:@"cover"] longLongValue]); }
@end

// "The Script" sorts under S. Returns nil where there is nothing to drop.
static NSString *sortName(NSString *s) {
    for (NSString *word in @[@"the ", @"an ", @"a "])
        if (s.length > word.length && [s.lowercaseString hasPrefix:word]) return [s substringFromIndex:word.length];
    return nil;
}

static void addGetters(void) {
    NSDictionary *keys = @{
        @"currentTrackTitle": @"title", @"currentTrackArtist": @"artist", @"currentTrackAlbum": @"album",
        @"currentTrackAlbumArtist": @"albumArtist", @"currentTrackGenre": @"genre", @"currentTrackComposer": @"composer",
        @"currentTrackKind": @"kind", @"currentTrackFilePath": @"path", @"currentTrackPersistentID": @"pid",
        @"currentTrackTotalSize": @"size", @"currentTrackTotalTimeMS": @"ms", @"currentTrackMediaType": @"mediaType",
        @"currentTrackTrackNumber": @"track", @"currentTrackTrackCount": @"trackCount", @"currentTrackDiscNumber": @"disc",
        @"currentTrackDiscCount": @"discCount", @"currentTrackYear": @"year", @"currentTrackArtworkCacheID": @"cover",
        @"currentTrackIsCompilation": @"compilation", @"currentTrackSortTitle": @"sortTitle", @"currentTrackSortArtist": @"sortArtist",
        @"currentTrackSortAlbum": @"sortAlbum", @"currentTrackSortAlbumArtist": @"sortAlbumArtist" };
    unsigned n = 0;
    Method *all = class_copyMethodList(objc_getClass("HSDAAPML3TrackDataSource"), &n);
    for (unsigned j = 0; j < n; j++) {
        SEL s = method_getName(all[j]);
        NSString *name = NSStringFromSelector(s), *key = [keys objectForKey:name];
        const char *type = method_getTypeEncoding(all[j]);
        if (![name hasPrefix:@"currentTrack"] && ![name hasPrefix:@"getCurrentTrack"]) continue;
        IMP imp = (IMP)zero;
        if (key && type[0] == '@') imp = imp_implementationWithBlock(^id(MASource *o) { return [o get:key]; });
        else if (key && type[0] == 'd') imp = imp_implementationWithBlock(^double(MASource *o) { return [[o get:key] doubleValue]; });
        else if (key && type[0] == 'f') imp = imp_implementationWithBlock(^float(MASource *o) { return [[o get:key] floatValue]; });
        else if (key) imp = imp_implementationWithBlock(^long long(MASource *o) { return [[o get:key] longLongValue]; });
        class_addMethod([MASource class], s, imp, type); // leaves the methods above alone
    }
    free(all);
}

static NSArray *numbers(NSString *sql) {
    NSMutableArray *found = [NSMutableArray array]; sqlite3 *h = 0; sqlite3_stmt *q = 0;
    if (!sqlite3_open_v2(db.UTF8String, &h, SQLITE_OPEN_READONLY, 0) && !sqlite3_prepare_v2(h, sql.UTF8String, -1, &q, 0))
        while (sqlite3_step(q) == SQLITE_ROW) [found addObject:@(sqlite3_column_int64(q, 0))];
    else NSLog(@"musicadd: %s", sqlite3_errmsg(h));
    sqlite3_finalize(q); sqlite3_close(h);
    return found;
}

// Apple's own delete leaves one of a cover's pictures on disk. The name is the SHA-1 of the ID: Artwork/<byte>/<next 8 bytes>_<format>.jpg, in hex without padding
static void unlinkCover(NSNumber *cover) {
    unsigned char d[CC_SHA1_DIGEST_LENGTH]; const char *id = cover.stringValue.UTF8String;
    CC_SHA1(id, (CC_LONG)strlen(id), d);
    NSString *folder = [db.stringByDeletingLastPathComponent stringByAppendingFormat:@"/Artwork/%x", d[0]];
    NSMutableString *name = [NSMutableString string];
    for (int i = 1; i <= 8; i++) [name appendFormat:@"%x", d[i]];
    [name appendString:@"_"];
    for (NSString *file in [[NSFileManager defaultManager] contentsOfDirectoryAtPath:folder error:0])
        if ([file hasPrefix:name]) unlink([folder stringByAppendingPathComponent:file].fileSystemRepresentation);
    rmdir(folder.fileSystemRepresentation); // only goes if it is empty
}

// Deletes covers that no song, album, artist or composer uses any more. Only ever given covers of songs we removed.
static void dropCovers(NSArray *covers) {
    for (NSNumber *c in covers) {
        NSString *sql = [NSString stringWithFormat:@"SELECT 1 FROM item_extra WHERE artwork_cache_id=%1$@ UNION ALL SELECT 1 FROM album WHERE artwork_cache_id=%1$@ "
            "UNION ALL SELECT 1 FROM album_artist WHERE artwork_cache_id=%1$@ UNION ALL SELECT 1 FROM composer WHERE artwork_cache_id=%1$@ LIMIT 1", c];
        if (!c.longLongValue || numbers(sql).count) continue;
        SEND(BOOL, id)(lib, @selector(deleteArtworkForCacheID:), c);
        unlinkCover(c);
    }
}

// IDs of covers that nothing in the library uses. Deleting music in Settings leaves these behind.
NSArray *MAUnusedCovers(void) {
    return numbers(@"SELECT DISTINCT cache_id FROM artwork_info WHERE cache_id<>0 AND cache_id NOT IN (SELECT artwork_cache_id FROM item_extra) "
        "AND cache_id NOT IN (SELECT artwork_cache_id FROM album) AND cache_id NOT IN (SELECT artwork_cache_id FROM album_artist) AND cache_id NOT IN (SELECT artwork_cache_id FROM composer)");
}

void MADropCovers(NSArray *covers) { dropCovers(covers); }

// Songs need path, size and pid. "cover" is an index into covers. Returns nil, or why nothing was added.
NSString *MAAdd(NSArray *input, NSArray *covers) {
    NSMutableArray *songs = [NSMutableArray array];
    NSMutableDictionary *saved = [NSMutableDictionary dictionary]; // cover index -> its ID, the first song that uses it
    for (NSDictionary *in in input) {
        NSMutableDictionary *song = [in mutableCopy];
        [song setObject:@8 forKey:@"mediaType"]; // ML3's number for a song
        if (![song objectForKey:@"albumArtist"] && [song objectForKey:@"artist"]) [song setObject:[song objectForKey:@"artist"] forKey:@"albumArtist"];
        for (NSString *key in @[@"title", @"artist", @"album", @"albumArtist"]) {
            NSString *sorted = sortName([song objectForKey:key]);
            if (sorted) [song setObject:sorted forKey:[@"sort" stringByAppendingFormat:@"%@%@", [key substringToIndex:1].uppercaseString, [key substringFromIndex:1]]];
        }
        NSNumber *cover = [in objectForKey:@"cover"];
        [song removeObjectForKey:@"cover"];
        if (cover && cover.unsignedIntegerValue < covers.count) {
            if (![saved objectForKey:cover]) {
                BOOL ok = SEND(BOOL, id, id)(lib, @selector(insertArtworkWithImageData:forCacheID:), [covers objectAtIndex:cover.unsignedIntegerValue], [in objectForKey:@"pid"]);
                [saved setObject:ok ? [in objectForKey:@"pid"] : @0 forKey:cover]; // a bad picture costs the cover, not the song
            }
            [song setObject:[saved objectForKey:cover] forKey:@"cover"];
        }
        [songs addObject:song];
    }
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        dlopen("/System/Library/PrivateFrameworks/HomeSharing.framework/HomeSharing", RTLD_NOW);
        addGetters();
    });
    MASource *source = [MASource new];
    source->songs = songs;
    BOOL ok = NO;
    NSString *why = @"the library refused the songs";
    @try { ok = SEND(BOOL, id, id)(lib, @selector(importTracksFromDataSource:progressHandler:), source, ^(float p) {}); }
    @catch (NSException *e) { why = e.reason; }
    if (ok) return nil;
    dropCovers(saved.allValues);
    return why;
}

NSArray *MAList(void) {
    NSMutableArray *found = [NSMutableArray array]; sqlite3 *h = 0; sqlite3_stmt *q = 0;
    const char *names[] = {"id", "title", "artist", "album", "track", "disc", "ms", "path"};
    if (!sqlite3_open_v2(db.UTF8String, &h, SQLITE_OPEN_READONLY, 0) &&
        !sqlite3_prepare_v2(h, "SELECT i.item_pid, e.title, a.item_artist, l.album, i.track_number, i.disc_number, e.total_time_ms, b.path||'/'||e.location "
            "FROM item i JOIN item_extra e USING (item_pid) LEFT JOIN item_artist a USING (item_artist_pid) LEFT JOIN album l USING (album_pid) "
            "LEFT JOIN base_location b USING (base_location_id) WHERE i.media_type = 8", -1, &q, 0)) {
        while (sqlite3_step(q) == SQLITE_ROW) {
            NSMutableDictionary *row = [NSMutableDictionary dictionary];
            for (int c = 0; c < 8; c++) {
                BOOL text = (c >= 1 && c <= 3) || c == 7;
                id v = text ? (id)@((const char *)sqlite3_column_text(q, c) ?: "") : (id)@(sqlite3_column_int64(q, c));
                [row setObject:v ?: @"" forKey:@(names[c])];
            }
            [found addObject:row];
        }
    } else { NSLog(@"musicadd: %s", sqlite3_errmsg(h)); found = nil; }
    sqlite3_finalize(q); sqlite3_close(h);
    return found;
}

BOOL MARemove(NSArray *ids) {
    long long *pids = calloc(ids.count ?: 1, sizeof *pids);
    for (NSUInteger i = 0; i < ids.count; i++) pids[i] = [[ids objectAtIndex:i] longLongValue];
    NSString *in = [ids componentsJoinedByString:@","];
    NSArray *covers = numbers([NSString stringWithFormat:@"SELECT DISTINCT artwork_cache_id FROM item_extra WHERE item_pid IN (%@)", in]);
    // Artists, albums and so on that only these songs use. Left behind, they keep their old covers and sorting.
    NSDictionary *groups = @{@"album": @"album_pid", @"album_artist": @"album_artist_pid", @"item_artist": @"item_artist_pid", @"composer": @"composer_pid", @"genre": @"genre_id"};
    NSMutableArray *tidy = [NSMutableArray array];
    for (NSString *table in groups) {
        NSString *column = [groups objectForKey:table];
        NSArray *used = numbers([NSString stringWithFormat:@"SELECT DISTINCT %@ FROM item WHERE item_pid IN (%@)", column, in]);
        if (used.count) [tidy addObject:[NSString stringWithFormat:@"DELETE FROM %1$@ WHERE %2$@ IN (%3$@) AND %2$@ NOT IN (SELECT %2$@ FROM item)", table, column, [used componentsJoinedByString:@","]]];
    }
    BOOL ok = SEND(BOOL, id, int, const long long *, unsigned)((id)objc_getClass("ML3Track"),
        @selector(deleteFromLibrary:deletionType:persistentIDs:count:), lib, 0, pids, (unsigned)ids.count); // also deletes the audio files
    if (ok) {
        SEND(BOOL, id)(lib, @selector(executeSQL:), [NSString stringWithFormat:@"DELETE FROM item_stats WHERE item_pid IN (%@) AND item_pid NOT IN (SELECT item_pid FROM item)", in]);
        for (NSString *sql in tidy) SEND(BOOL, id)(lib, @selector(executeSQL:), sql);
        dropCovers(covers);
    }
    free(pids);
    return ok;
}
