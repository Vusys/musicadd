#import <Foundation/Foundation.h>

NSString *MAOpen(void);                              // nil, or what went wrong
NSString *MAAdd(NSArray *songs, NSArray *covers);    // nil, or why nothing was added
NSArray *MAList(void);                               // nil if the library can't be read
BOOL MARemove(NSArray *ids);                         // also deletes the audio files
NSArray *MAUnusedCovers(void);
void MADropCovers(NSArray *covers);                  // checks again that each one is unused
