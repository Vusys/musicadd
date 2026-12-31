// recvtest PORT : accepts one connection, writes at most 600 MB to one fixed file, fsyncs, prints the speed. Then exits.
#import <arpa/inet.h>
#import <fcntl.h>
#import <stdio.h>
#import <stdlib.h>
#import <sys/socket.h>
#import <sys/time.h>
#import <unistd.h>
static double now(void) { struct timeval t; gettimeofday(&t, 0); return t.tv_sec + t.tv_usec / 1e6; }
int main(int c, char **v) {
    alarm(100);
    int s = socket(AF_INET, SOCK_STREAM, 0), on = 1, buf = 1 << 20; setsockopt(s, SOL_SOCKET, SO_REUSEADDR, &on, 4); setsockopt(s, SOL_SOCKET, SO_RCVBUF, &buf, 4);
    struct sockaddr_in a = {.sin_family = AF_INET, .sin_port = htons(atoi(v[1])), .sin_addr.s_addr = INADDR_ANY};
    if (bind(s, (void *)&a, sizeof a) || listen(s, 1)) { perror("bind"); return 1; }
    int k = accept(s, 0, 0); close(s);
    int f = open("/var/mobile/Media/speedtest.bin", O_WRONLY | O_CREAT | O_TRUNC, 0644); fcntl(f, F_NOCACHE, 1);
    static char b[1 << 20]; long long n = 0; double t = now(), r; size_t have = 0; ssize_t g;
    while (n < 600000000LL) {
        g = read(k, b + have, sizeof b - have); if (g > 0) { have += g; n += g; }
        if (have == sizeof b || g <= 0) { if (have && write(f, b, have) != (ssize_t)have) { perror("write"); return 1; } have = 0; }
        if (g <= 0) break;
    }
    r = now(); fsync(f); printf("%lld bytes, %.1f MB/s received, %.1f MB/s with the final flush\n", n, n / 1e6 / (r - t), n / 1e6 / (now() - t));
    return 0;
}
