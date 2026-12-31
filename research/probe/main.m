// Throwaway research probe: drives ML3's bulk importer against a scratch database only.
#import <Foundation/Foundation.h>
#import <objc/runtime.h>
#import <objc/message.h>
#import <dlfcn.h>
#import <sys/time.h>
#import <sqlite3.h>
#define PF "/System/Library/PrivateFrameworks/"
#import <signal.h>
#import <execinfo.h>
static void crash(int g,siginfo_t*si,void*u){void*b[32];int n=backtrace(b,32);printf("CRASH addr=%p\n",si->si_addr);backtrace_symbols_fd(b,n,1);_exit(9);}
static double now(void){struct timeval t;gettimeofday(&t,0);return t.tv_sec+t.tv_usec/1e6;}
static long long zero(id s,SEL c,...){return 0;}
@interface DS:NSObject{@public int i,n,base;}@end
@implementation DS
-(void)seekToStart{i=0;}
-(void)seekToNextTrack{i++;}
-(BOOL)hasNextTrack{return i<n;}
-(void)close{}
-(long long)currentTrackPersistentID{return 0x1000000000LL+(long long)(base+i)*7919;}
-(id)currentTrackTitle{return [NSString stringWithFormat:@"%c Song %d",'A'+(base+i)*7%26,base+i];}
-(void)getCurrentTrackTitle:(sqlite3_context*)x{sqlite3_result_text(x,[[self currentTrackTitle] UTF8String],-1,SQLITE_TRANSIENT);}
-(double)currentTrackTotalTimeMS{return 240000;}
-(id)currentTrackAlbum{return [NSString stringWithFormat:@"%c Album %d",'A'+(base+i)/10*11%26,(base+i)/10];}
-(id)currentTrackArtist{return [NSString stringWithFormat:@"%c Artist %d",'A'+(base+i)/20*5%26,(base+i)/20];}
-(id)currentTrackAlbumArtist{return [self currentTrackArtist];}
-(id)currentTrackGenre{return [NSString stringWithFormat:@"Genre %d",(base+i)%12];}
-(id)currentTrackKind{return @"AAC audio file";}
-(id)currentTrackFilePath{return [NSString stringWithFormat:@"iTunes_Control/Music/F%02d/T%05d.m4a",(base+i)%50,base+i];}
@end
typedef void(^B)(BOOL,long long);
int main(int c,char**v){@autoreleasepool{
 setgid(501);setuid(501);setvbuf(stdout,0,_IONBF,0);
 struct sigaction sa={0};sa.sa_sigaction=crash;sa.sa_flags=SA_SIGINFO;sigaction(SIGSEGV,&sa,0);sigaction(SIGBUS,&sa,0);
 if(c<4){puts("db mode n base");return 1;}
 NSString*db=[NSString stringWithUTF8String:v[1]];
 if(![db hasPrefix:@"/tmp/mlprobe/"]){puts("refusing: scratch only");return 1;}
 int n=atoi(v[3]),base=c>4?atoi(v[4]):0;
 void*ml=dlopen(PF"MusicLibrary.framework/MusicLibrary",RTLD_NOW);
 Class L=objc_getClass("ML3MusicLibrary");
 id lib=((id(*)(id,SEL,id,BOOL))objc_msgSend)([L alloc],@selector(initWithPath:enableWrites:),db,YES);
 if(!lib){puts("no library");return 1;}
 if(access([[db stringByAppendingString:@".built"] UTF8String],0)){
  BOOL b=((BOOL(*)(id,SEL))objc_msgSend)(lib,@selector(buildDatabaseTables));BOOL x=((BOOL(*)(id,SEL))objc_msgSend)(lib,@selector(createIndexes));
  printf("built tables=%d indexes=%d\n",b,x);fclose(fopen([[db stringByAppendingString:@".built"] UTF8String],"w"));}
 double t=now();
 if(!strcmp(v[2],"bulk")){
  dlopen(PF"HomeSharing.framework/HomeSharing",RTLD_NOW);
  Class H=objc_getClass("HSDAAPML3TrackDataSource");unsigned k=0,added=0;Method*ms=class_copyMethodList(H,&k);
  for(unsigned j=0;j<k;j++){SEL s=method_getName(ms[j]);if(!strncasecmp(sel_getName(s),"currentTrack",12)||!strncmp(sel_getName(s),"get",3)){
    const char*e=method_getTypeEncoding(ms[j]);
    Method mine=class_getInstanceMethod([DS class],s);if(mine)continue;
    if(!strcmp(sel_getName(s),"currentTrackMediaType"))class_addMethod([DS class],s,imp_implementationWithBlock(^(id x){return 8;}),e);
    else if(!strcmp(sel_getName(s),"currentTrackTotalSize"))class_addMethod([DS class],s,imp_implementationWithBlock(^(id x){return 5242880LL;}),e);
    else if(!strcmp(sel_getName(s),"currentTrackTotalTimeMS"))printf("TotalTimeMS %s\n",e),class_addMethod([DS class],s,(IMP)zero,e);
    else class_addMethod([DS class],s,(IMP)zero,e);added++;}}
  DS*d=[DS new];d->n=n;d->base=base;__block int prog=0;
  BOOL ok=((BOOL(*)(id,SEL,id,id))objc_msgSend)(lib,@selector(importTracksFromDataSource:progressHandler:),d,^(float p){prog++;});
  printf("bulk n=%d defaults=%u ok=%d %.2fs\n",n,added,ok,now()-t);
 }else if(!strcmp(v[2],"single")){
  id im=((id(*)(id,SEL,id))objc_msgSend)([objc_getClass("ML3TrackImporter") alloc],@selector(initWithMusicLibrary:),lib);
  DS*d=[DS new];d->n=n;d->base=base;int good=0;
  struct{const char*s;SEL g;}p[]={{"ML3TrackPropertyTitle",@selector(currentTrackTitle)},{"ML3TrackPropertyArtist",@selector(currentTrackArtist)},{"ML3TrackPropertyAlbum",@selector(currentTrackAlbum)},{"ML3TrackPropertyAlbumArtist",@selector(currentTrackAlbumArtist)},{"ML3TrackPropertyGenre",@selector(currentTrackGenre)}};
  for(d->i=0;d->i<n;d->i++){@autoreleasepool{
   id tr=[[[objc_getClass("MLTrackImport") alloc]init]autorelease];
   for(int j=0;j<5;j++){id*key=dlsym(ml,p[j].s);((void(*)(id,SEL,id,id))objc_msgSend)(tr,@selector(setValue:forEntityProperty:),[d performSelector:p[j].g],*key);}
   ((void(*)(id,SEL,unsigned))objc_msgSend)(tr,@selector(setMediaType:),8);
   [tr performSelector:@selector(setAssetFilePath:) withObject:[@"/var/mobile/Media/" stringByAppendingString:[d currentTrackFilePath]]];
   __block BOOL r=NO;B b=^(BOOL ok,long long pid){r=ok;};
   ((void(*)(id,SEL,id,B))objc_msgSend)(im,@selector(importTrack:withCompletionBlock:),tr,b);good+=r;
   if(d->i%50==49)printf("  %d at %.2fs\n",d->i+1,now()-t);
  }}
  printf("single n=%d good=%d %.2fs\n",n,good,now()-t);
 }else if(!strcmp(v[2],"integrity")){
  ((void(*)(id,SEL))objc_msgSend)(lib,@selector(updateTrackIntegrity));printf("integrity %.2fs\n",now()-t);
 }else if(!strcmp(v[2],"art")){
  NSData*j=[NSData dataWithContentsOfFile:@"/tmp/mlprobe/cover.jpg"];
  for(int k=0;k<n;k++)@autoreleasepool{BOOL ok=((BOOL(*)(id,SEL,id,id))objc_msgSend)(lib,@selector(insertArtworkWithImageData:forCacheID:),j,[NSNumber numberWithLongLong:900000+base+k]);if(!k)printf("first ok=%d %.2fs\n",ok,now()-t);}
  printf("art n=%d %.2fs\n",n,now()-t);
 }else if(!strcmp(v[2],"delete")){
  long long*ids=malloc(n*8);for(int j=0;j<n;j++)ids[j]=0x1000000000LL+(long long)(base+j)*7919;
  BOOL ok=((BOOL(*)(id,SEL,id,int,const long long*,unsigned))objc_msgSend)(objc_getClass("ML3Track"),@selector(deleteFromLibrary:deletionType:persistentIDs:count:),lib,0,ids,n);
  printf("delete n=%d ok=%d %.2fs\n",n,ok,now()-t);
 }
}return 0;}
