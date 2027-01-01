// Wanger runtime: allocation, strings, formatting, I/O and the parallel-for scheduler.
// There is no garbage collector, no reflection data and no background thread.
//
// Platform differences are confined to the "platform" section below.
#define _GNU_SOURCE
#define _DARWIN_C_SOURCE
#define _CRT_SECURE_NO_WARNINGS
#define _CRT_RAND_S
#include <errno.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

// ---- platform ----

#if defined(_WIN32)
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#include <fcntl.h>
#include <io.h>
#elif !defined(__wasi__)
#include <netdb.h>
#include <netinet/in.h>
#include <pthread.h>
#include <sched.h>
#include <sys/random.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <unistd.h>
#else
#include <unistd.h>
#endif

#if defined(_WIN32)
typedef HANDLE Thread;
#define THREAD_FN static DWORD WINAPI
#define THREAD_RET 0
static int thread_start(Thread *t, LPTHREAD_START_ROUTINE f, void *arg) {
    *t = CreateThread(NULL, 0, f, arg, 0, NULL);
    return *t != NULL;
}
static void thread_join(Thread t) {
    WaitForSingleObject(t, INFINITE);
    CloseHandle(t);
}
static int64_t cpu_count(void) {
    SYSTEM_INFO s;
    GetSystemInfo(&s);
    return s.dwNumberOfProcessors;
}
static void random_bytes(void *p, size_t n) {
    for (size_t i = 0; i < n; i++) {
        unsigned r = 0;
        rand_s(&r);  // the system's generator, unlike rand()
        ((unsigned char *)p)[i] = (unsigned char)r;
    }
}
#elif defined(__wasi__)
// No threads: `parallel for` runs its chunks one after another, with the same results.
typedef int Thread;
#define THREAD_FN static void *
#define THREAD_RET NULL
static int thread_start(Thread *t, void *(*f)(void *), void *arg) { return (void)t, (void)f, (void)arg, 0; }
static void thread_join(Thread t) { (void)t; }
static int64_t cpu_count(void) { return 1; }
static void random_bytes(void *p, size_t n) { (void)!getentropy(p, n); }
#else
typedef pthread_t Thread;
#define THREAD_FN static void *
#define THREAD_RET NULL
static int thread_start(Thread *t, void *(*f)(void *), void *arg) {
    // As much stack as the main thread has; the default is only 512 KiB on macOS.
    pthread_attr_t a;
    if (pthread_attr_init(&a) != 0) return 0;
    pthread_attr_setstacksize(&a, 8 << 20);
    int ok = pthread_create(t, &a, f, arg) == 0;
    pthread_attr_destroy(&a);
    return ok;
}
static void thread_join(Thread t) { pthread_join(t, NULL); }
static int64_t cpu_count(void) {
#ifdef __linux__
    cpu_set_t set;
    if (sched_getaffinity(0, sizeof set, &set) == 0) return CPU_COUNT(&set);
#endif
    return sysconf(_SC_NPROCESSORS_ONLN);
}
static void random_bytes(void *p, size_t n) { (void)!getentropy(p, n); }
#endif

// Shared layout of `List[T]` and `str`. cap == 0 means the buffer is not heap-allocated
// (empty, or a string literal) and must not be freed.
typedef struct { char *ptr; int64_t len, cap; } List;

static int g_argc;
static char **g_argv;

// ---- panics: print, flush, exit. No unwinding. ----

static _Noreturn void die(const char *loc) {
    fprintf(stderr, "\n  at %s\n", loc);
    fflush(stdout);
    _Exit(101);
}
_Noreturn void wr_panic(const char *msg, const char *loc) {
    fprintf(stderr, "panic: %s", msg);
    die(loc);
}
_Noreturn void wr_panic_bounds(int64_t i, int64_t len, const char *loc) {
    fprintf(stderr, "panic: index %lld is out of bounds for length %lld", (long long)i, (long long)len);
    die(loc);
}
_Noreturn void wr_panic_slice(int64_t a, int64_t b, int64_t len, const char *loc) {
    fprintf(stderr, "panic: slice %lld:%lld is out of range for length %lld", (long long)a, (long long)b, (long long)len);
    die(loc);
}
_Noreturn void wr_panic_str(const List *s, const char *loc) {
    fputs("panic: ", stderr);
    if (s->len) fwrite(s->ptr, 1, (size_t)s->len, stderr);
    die(loc);
}
static _Noreturn void panic_str(const char *what, const List *s, const char *loc) {
    fprintf(stderr, "panic: %s: \"%.*s\"", what, (int)(s->len > 200 ? 200 : s->len), s->ptr ? s->ptr : "");
    die(loc);
}

// ---- memory ----

// n * size, which must be addressable. Computed in 64 bits even where size_t has 32.
static size_t byte_count(int64_t n, int64_t size) {
    int64_t b;
    if (__builtin_mul_overflow(n, size, &b) || b > PTRDIFF_MAX) wr_panic("out of memory", "allocator");
    return (size_t)b;
}
void *wr_alloc(int64_t n, int64_t size, int32_t zero) {
    if (n <= 0) return NULL;
    size_t bytes = byte_count(n, size);
    void *p = zero ? calloc(1, bytes) : malloc(bytes);
    if (!p) wr_panic("out of memory", "allocator");
    return p;
}
static void reserve(List *l, int64_t size, int64_t need) {
    if (need <= l->cap) return;
    int64_t cap = l->cap * 2;
    if (cap < need) cap = need;
    if (cap < 4) cap = 4;
    size_t bytes = byte_count(cap, size);
    char *p = realloc(l->cap ? l->ptr : NULL, bytes);
    if (!p) wr_panic("out of memory", "allocator");
    if (!l->cap && l->len) memcpy(p, l->ptr, (size_t)(l->len * size));
    l->ptr = p;
    l->cap = cap;
}
__attribute__((noinline)) void wr_grow(List *l, int64_t size) { reserve(l, size, l->len + 1); }
void wr_free_buf(const List *l) {
    if (l->cap) free(l->ptr);
}
// Bitwise clone; only used when elements need no deep copy. Always allocates: `l` may be a view
// (cap == 0) of a buffer that will not live as long as the clone.
void wr_list_clone(List *out, const List *l, int64_t size) {
    char *p = wr_alloc(l->len, size, 0);
    if (p) memcpy(p, l->ptr, (size_t)(l->len * size));
    *out = (List){p, l->len, l->len};
}

// ---- strings ----

void wr_str_append(List *s, const char *p, int64_t n) {
    if (n <= 0) return;
    reserve(s, 1, s->len + n);
    memcpy(s->ptr + s->len, p, (size_t)n);
    s->len += n;
}
void wr_str_cat(List *out, const List *a, const List *b) {
    *out = (List){0};
    reserve(out, 1, a->len + b->len);
    wr_str_append(out, a->ptr, a->len);
    wr_str_append(out, b->ptr, b->len);
}
int32_t wr_str_cmp(const List *a, const List *b) {
    int64_t n = a->len < b->len ? a->len : b->len;
    int c = n ? memcmp(a->ptr, b->ptr, (size_t)n) : 0;
    return c ? c : (a->len > b->len) - (a->len < b->len);
}
uint8_t wr_str_eq(const List *a, const List *b) {
    return a->len == b->len && (!a->len || memcmp(a->ptr, b->ptr, (size_t)a->len) == 0);
}
static void substr(List *out, const List *s, int64_t a, int64_t b) {
    *out = (List){0};
    wr_str_append(out, s->ptr + a, b - a);
}
void wr_str_slice(List *out, const List *s, int64_t a, int64_t b, const char *loc) {
    if (a < 0 || a > s->len) wr_panic_bounds(a, s->len, loc);
    if (b < a || b > s->len) wr_panic_bounds(b, s->len, loc);
    substr(out, s, a, b);
}
static int64_t find_from(const List *s, const List *sub, int64_t from) {
    if (!sub->len) return from;
    if (s->len - from < sub->len) return -1;
    const char *p = s->ptr + from, *last = s->ptr + s->len - sub->len;
#if defined(_WIN32)
    while (p <= last && (p = memchr(p, sub->ptr[0], (size_t)(last - p) + 1))) {
        if (!memcmp(p, sub->ptr, (size_t)sub->len)) return p - s->ptr;
        p++;
    }
    return -1;
#else
    (void)last;
    p = memmem(p, (size_t)(s->len - from), sub->ptr, (size_t)sub->len);
    return p ? p - s->ptr : -1;
#endif
}
int64_t wr_str_find(const List *s, const List *sub) { return find_from(s, sub, 0); }
void wr_str_split(List *out, const List *s, const List *sep, const char *loc) {
    if (!sep->len) wr_panic("split separator is empty", loc);
    *out = (List){0};
    for (int64_t at = 0;;) {
        int64_t e = find_from(s, sep, at);
        List part;
        substr(&part, s, at, e < 0 ? s->len : e);
        reserve(out, sizeof(List), out->len + 1);
        ((List *)out->ptr)[out->len++] = part;
        if (e < 0) return;
        at = e + sep->len;
    }
}
uint8_t wr_parse_int(const List *s, int64_t *out) {
    int64_t i = 0, n = s->len, v = 0;
    while (i < n && (s->ptr[i] == ' ' || s->ptr[i] == '\n' || s->ptr[i] == '\r' || s->ptr[i] == '\t')) i++;
    while (n > i && (s->ptr[n - 1] == ' ' || s->ptr[n - 1] == '\n' || s->ptr[n - 1] == '\r' || s->ptr[n - 1] == '\t')) n--;
    int neg = i < n && s->ptr[i] == '-';
    if (i < n && (s->ptr[i] == '-' || s->ptr[i] == '+')) i++;
    if (i == n) return 0;
    for (; i < n; i++) {
        int d = s->ptr[i] - '0';
        // Accumulate negatively so the minimum value parses.
        if (d < 0 || d > 9 || __builtin_mul_overflow(v, 10, &v) || __builtin_sub_overflow(v, d, &v)) return 0;
    }
    if (!neg && v == INT64_MIN) return 0;
    *out = neg ? v : -v;
    return 1;
}
int64_t wr_int_of_str(const List *s, const char *loc) {
    int64_t v;
    if (!wr_parse_int(s, &v)) panic_str("not a valid int", s, loc);
    return v;
}
uint8_t wr_parse_float(const List *s, double *out) {
    char *z = wr_alloc(s->len + 1, 1, 0), *end;
    if (s->len) memcpy(z, s->ptr, (size_t)s->len);
    z[s->len] = 0;
    double v = strtod(z, &end);
    int ok = end != z;
    while (*end == ' ' || *end == '\n' || *end == '\r' || *end == '\t') end++;
    ok = ok && end == z + s->len;
    free(z);
    *out = v;
    return (uint8_t)ok;
}
double wr_float_of_str(const List *s, const char *loc) {
    double v;
    if (!wr_parse_float(s, &v)) panic_str("not a valid float", s, loc);
    return v;
}
void wr_str_push(List *s, uint8_t b) { wr_str_append(s, (const char *)&b, 1); }

// ---- hashing: keyed per process, so crafted input cannot force collisions in dictionaries ----

static uint64_t seed[2];

static uint64_t mum(uint64_t a, uint64_t b) {
    unsigned __int128 r = (unsigned __int128)a * b;
    return (uint64_t)r ^ (uint64_t)(r >> 64);
}
int64_t wr_hash_int(int64_t x) { return (int64_t)mum((uint64_t)x ^ seed[0], seed[1] | 1); }
int64_t wr_hash_mix(int64_t h, int64_t x) { return (int64_t)mum((uint64_t)h ^ seed[1], (uint64_t)x ^ 0x9E3779B97F4A7C15u ^ seed[0]); }
// SipHash-1-3
int64_t wr_hash_str(const List *s) {
#define ROT(x, b) ((x) << (b) | (x) >> (64 - (b)))
#define ROUND (a += b, b = ROT(b, 13) ^ a, a = ROT(a, 32), c += d, d = ROT(d, 16) ^ c, a += d, d = ROT(d, 21) ^ a, c += b, b = ROT(b, 17) ^ c, c = ROT(c, 32))
    uint64_t a = seed[0] ^ 0x736f6d6570736575u, b = seed[1] ^ 0x646f72616e646f6du, c = seed[0] ^ 0x6c7967656e657261u, d = seed[1] ^ 0x7465646279746573u, m;
    size_t n = (size_t)s->len, i = 0;
    for (; i + 8 <= n; i += 8) {
        memcpy(&m, s->ptr + i, 8);
        d ^= m, ROUND, a ^= m;
    }
    m = (uint64_t)n << 56;
    if (i < n) {
        uint64_t t = 0;
        memcpy(&t, s->ptr + i, n - i);
        m |= t;
    }
    d ^= m, ROUND, a ^= m;
    c ^= 0xff;
    ROUND, ROUND, ROUND;
    return (int64_t)(a ^ b ^ c ^ d);
}

// ---- formatting: every value is appended to a string buffer ----

void wr_fmt_int(List *s, int64_t v) {
    char b[24];
    int i = sizeof b;
    uint64_t u = v < 0 ? 0 - (uint64_t)v : (uint64_t)v;
    do b[--i] = (char)('0' + u % 10); while (u /= 10);
    if (v < 0) b[--i] = '-';
    wr_str_append(s, b + i, (int64_t)sizeof b - i);
}
void wr_fmt_float(List *s, double v, int32_t prec) {
    char b[400];
    int n;
    if (isnan(v)) {
        wr_str_append(s, "nan", 3);
        return;
    }
    if (prec >= 0) {
        n = snprintf(b, sizeof b, "%.*f", prec, v);
    } else {
        // Shortest of 15..17 digits that reads back exactly.
        for (int p = 15;; p++) {
            n = snprintf(b, sizeof b, "%.*g", p, v);
            if (p == 17 || strtod(b, NULL) == v) break;
        }
        if (!strpbrk(b, ".en")) {
            memcpy(b + n, ".0", 2);
            n += 2;
        }
    }
    wr_str_append(s, b, n);
}
void wr_fmt_bool(List *s, int64_t v) { wr_str_append(s, v ? "True" : "False", v ? 4 : 5); }

// ---- I/O ----

// Takes ownership of the buffer. fwrite locks stdout, so a printed line is never interleaved.
void wr_print(List *s) {
    if (s->len) fwrite(s->ptr, 1, (size_t)s->len, stdout);
    wr_free_buf(s);
}
// Error codes are errno values; name resolution errors are offset to stay distinct.
#define GAI_BASE 1000000
static char *c_path(const List *p) {
    if (p->len && memchr(p->ptr, 0, (size_t)p->len)) return NULL;
    char *z = wr_alloc(p->len + 1, 1, 0);
    if (p->len) memcpy(z, p->ptr, (size_t)p->len);
    z[p->len] = 0;
    return z;
}
static int64_t last_error(void) { return errno ? errno : EIO; }
int64_t wr_read_text(const List *path, List *out) {
    char *z = c_path(path);
    if (!z) return EINVAL;
    errno = 0;
    FILE *f = fopen(z, "rb");
    free(z);
    if (!f) return last_error();
    setvbuf(f, NULL, _IONBF, 0);
    // Size hint for regular files; pipes and /proc report 0 or fail and just grow.
    if (fseek(f, 0, SEEK_END) == 0) {
        long n = ftell(f);
        rewind(f);
        // A directory reports LONG_MAX on Linux.
        if (n > 0 && n < (long)1 << 30) reserve(out, 1, (int64_t)n + 1);
    }
    clearerr(f);
    errno = 0;
    for (;;) {
        if (out->cap - out->len < 1) reserve(out, 1, out->len + 65536);
        size_t n = fread(out->ptr + out->len, 1, (size_t)(out->cap - out->len), f);
        out->len += (int64_t)n;
        if (ferror(f)) {
            int64_t e = last_error();
            fclose(f);
            return e;
        }
        if (!n) break;
    }
    fclose(f);
    return 0;
}
int64_t wr_write_text(const List *path, const List *data, uint8_t append) {
    char *z = c_path(path);
    if (!z) return EINVAL;
    errno = 0;
    FILE *f = fopen(z, append ? "ab" : "wb");
    free(z);
    if (!f) return last_error();
    setvbuf(f, NULL, _IONBF, 0);
    int64_t e = data->len && fwrite(data->ptr, 1, (size_t)data->len, f) != (size_t)data->len ? last_error() : 0;
    if (fclose(f) != 0 && !e) e = last_error();
    return e;
}
int64_t wr_remove_file(const List *path) {
    char *z = c_path(path);
    if (!z) return EINVAL;
    errno = 0;
    int64_t e = remove(z) ? last_error() : 0;
    free(z);
    return e;
}
// 1: a line was read (without its newline), 0: end of input, negative: error.
int64_t wr_read_line(List *out) {
    int c;
    fflush(stdout);
    errno = 0;
    while ((c = getc(stdin)) != EOF && c != '\n') wr_str_push(out, (uint8_t)c);
    if (c == EOF && ferror(stdin)) return -last_error();
    return c != EOF || out->len > 0;
}
void wr_eprint(const List *s) {
    if (s->len) fwrite(s->ptr, 1, (size_t)s->len, stderr);
    fputc('\n', stderr);
}
void wr_flush(void) { fflush(stdout); }
void wr_exit(int64_t code) {
    fflush(stdout);
    _Exit((int)(code & 255));
}
uint8_t wr_env(const List *name, List *out) {
    char *z = c_path(name);
    const char *v = z ? getenv(z) : NULL;
    free(z);
    if (!v) return 0;
    wr_str_append(out, v, (int64_t)strlen(v));
    return 1;
}
void wr_strerror(int64_t code, List *out) {
    const char *m;
#if defined(_WIN32)
    char b[256] = "network error";
    if (code >= 10000) {
        DWORD n = FormatMessageA(FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS, NULL, (DWORD)(code >= GAI_BASE ? code - GAI_BASE : code), 0, b, sizeof b, NULL);
        while (n && (b[n - 1] == '\n' || b[n - 1] == '\r' || b[n - 1] == '.')) b[--n] = 0;
        m = b;
    } else
#elif !defined(__wasi__)
    if (code >= GAI_BASE) m = gai_strerror((int)(code - GAI_BASE));
    else
#endif
        m = strerror((int)code);
    wr_str_append(out, m, (int64_t)strlen(m));
}
// Position in `ErrorKind` of the standard library.
int64_t wr_error_kind(int64_t code) {
    if (code >= GAI_BASE) return 0;
#if defined(_WIN32)
    if (code == WSAECONNREFUSED) return 1;
    if (code == WSAETIMEDOUT || code == WSAEWOULDBLOCK) return 5;
#endif
    switch (code) {
        case ENOENT: return 0;
        case ECONNREFUSED: return 1;
        case ECONNRESET: case EPIPE: return 2;
        case EACCES: case EPERM: return 3;
        case EEXIST: case EADDRINUSE: return 4;
        case ETIMEDOUT: case EAGAIN: return 5;
        case EINVAL: return 6;
        default: return 7;
    }
}
static _Noreturn void panic_io(const char *op, const List *path, int64_t code, const char *loc) {
    List m = {0};
    wr_strerror(code, &m);
    fprintf(stderr, "panic: cannot %s \"%.*s\": %.*s", op, (int)path->len, path->ptr ? path->ptr : "", (int)m.len, m.ptr);
    die(loc);
}
void wr_read_file(List *out, const List *path, const char *loc) {
    *out = (List){0};
    int64_t e = wr_read_text(path, out);
    if (e) panic_io("read", path, e, loc);
}
void wr_write_file(const List *path, const List *data, const char *loc) {
    int64_t e = wr_write_text(path, data, 0);
    if (e) panic_io("write", path, e, loc);
}
void wr_args(List *out) {
    *out = (List){0};
    for (int i = 1; i < g_argc; i++) {
        List a = {0};
        wr_str_append(&a, g_argv[i], (int64_t)strlen(g_argv[i]));
        reserve(out, sizeof(List), out->len + 1);
        ((List *)out->ptr)[out->len++] = a;
    }
}
double wr_clock(void) {
#if defined(_WIN32)
    LARGE_INTEGER c, f;
    QueryPerformanceCounter(&c);
    QueryPerformanceFrequency(&f);
    return (double)c.QuadPart / (double)f.QuadPart;
#else
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (double)t.tv_sec + (double)t.tv_nsec * 1e-9;
#endif
}

// ---- TCP. Functions returning a descriptor or count return a negative error code on failure. ----

#if defined(__wasi__)
int64_t wr_tcp_connect(const List *host, int64_t port) { return (void)host, (void)port, -ENOSYS; }
int64_t wr_tcp_listen(const List *host, int64_t port) { return (void)host, (void)port, -ENOSYS; }
int64_t wr_tcp_accept(int64_t fd) { return (void)fd, -ENOSYS; }
int64_t wr_tcp_port(int64_t fd) { return (void)fd, -ENOSYS; }
int64_t wr_tcp_read(int64_t fd, int64_t max, List *out) { return (void)fd, (void)max, (void)out, -ENOSYS; }
int64_t wr_tcp_write(int64_t fd, const List *data) { return (void)fd, (void)data, -ENOSYS; }
int64_t wr_tcp_timeout(int64_t fd, double s) { return (void)fd, (void)s, -ENOSYS; }
void wr_tcp_close(int64_t fd) { (void)fd; }
#else
#if defined(_WIN32)
typedef SOCKET Sock;
#define BAD INVALID_SOCKET
#define NET_ERR (-(int64_t)WSAGetLastError())
#define INTERRUPTED 0
#define MSG_NOSIGNAL 0
#define sock_close closesocket
static void net_init(void) {
    static volatile LONG done;
    WSADATA d;
    if (!InterlockedExchange(&done, 1)) WSAStartup(MAKEWORD(2, 2), &d);
}
#else
typedef int Sock;
#define BAD (-1)
#define NET_ERR (-last_error())
#define INTERRUPTED (errno == EINTR)
#define sock_close close
#ifndef MSG_NOSIGNAL
#define MSG_NOSIGNAL 0
#endif
static void net_init(void) {}
#endif
static void sock_setup(Sock s) {
#ifdef SO_NOSIGPIPE
    setsockopt(s, SOL_SOCKET, SO_NOSIGPIPE, (const char *)&(int){1}, sizeof(int));
#endif
    (void)s;
}
static int64_t tcp_open(const List *host, int64_t port, int server) {
    net_init();
    char *h = c_path(host), p[24];
    if (!h || port < 0 || port > 65535) return free(h), -EINVAL;
    snprintf(p, sizeof p, "%lld", (long long)port);
    struct addrinfo hints = {.ai_socktype = SOCK_STREAM, .ai_flags = server ? AI_PASSIVE : 0}, *list, *a;
    int r = getaddrinfo(*h ? h : NULL, p, &hints, &list);
    free(h);
    if (r) return -(int64_t)(GAI_BASE + (r < 0 ? -r : r));
    int64_t e = -EINVAL;
    for (a = list; a; a = a->ai_next) {
        Sock s = socket(a->ai_family, a->ai_socktype, a->ai_protocol);
        if (s == BAD) {
            e = NET_ERR;
            continue;
        }
        sock_setup(s);
#ifndef _WIN32
        if (server) setsockopt(s, SOL_SOCKET, SO_REUSEADDR, &(int){1}, sizeof(int));
#endif
        int ok = server ? bind(s, a->ai_addr, a->ai_addrlen) == 0 && listen(s, 128) == 0 : connect(s, a->ai_addr, a->ai_addrlen) == 0;
        if (ok) {
            freeaddrinfo(list);
            return (int64_t)s;
        }
        e = NET_ERR;
        sock_close(s);
    }
    freeaddrinfo(list);
    return e;
}
int64_t wr_tcp_connect(const List *host, int64_t port) { return tcp_open(host, port, 0); }
int64_t wr_tcp_listen(const List *host, int64_t port) { return tcp_open(host, port, 1); }
int64_t wr_tcp_accept(int64_t fd) {
    Sock s;
    do s = accept((Sock)fd, NULL, NULL);
    while (s == BAD && INTERRUPTED);
    if (s == BAD) return NET_ERR;
    sock_setup(s);
    return (int64_t)s;
}
int64_t wr_tcp_port(int64_t fd) {
    struct sockaddr_storage a;
    socklen_t n = sizeof a;
    if (getsockname((Sock)fd, (struct sockaddr *)&a, &n)) return NET_ERR;
    return ntohs(a.ss_family == AF_INET6 ? ((struct sockaddr_in6 *)&a)->sin6_port : ((struct sockaddr_in *)&a)->sin_port);
}
int64_t wr_tcp_read(int64_t fd, int64_t max, List *out) {
    if (max <= 0) return -EINVAL;
    if (max > 1 << 20) max = 1 << 20;
    reserve(out, 1, out->len + max);
    int64_t n;
    do n = recv((Sock)fd, out->ptr + out->len, (size_t)max, 0);
    while (n < 0 && INTERRUPTED);
    if (n < 0) return NET_ERR;
    out->len += n;
    return n;
}
int64_t wr_tcp_write(int64_t fd, const List *data) {
    for (int64_t at = 0; at < data->len;) {
        int64_t left = data->len - at;
        int64_t n = send((Sock)fd, data->ptr + at, (size_t)(left > 1 << 20 ? 1 << 20 : left), MSG_NOSIGNAL);
        if (n < 0 && INTERRUPTED) continue;
        if (n < 0) return NET_ERR;
        at += n;
    }
    return 0;
}
int64_t wr_tcp_timeout(int64_t fd, double s) {
    if (!(s >= 0 && s < 1e9)) return -EINVAL;
#if defined(_WIN32)
    DWORD t = (DWORD)(s * 1e3);
#else
    struct timeval t = {.tv_sec = (time_t)s, .tv_usec = (suseconds_t)((s - floor(s)) * 1e6)};
#endif
    if (setsockopt((Sock)fd, SOL_SOCKET, SO_RCVTIMEO, (const char *)&t, sizeof t)) return NET_ERR;
    if (setsockopt((Sock)fd, SOL_SOCKET, SO_SNDTIMEO, (const char *)&t, sizeof t)) return NET_ERR;
    return 0;
}
void wr_tcp_close(int64_t fd) { sock_close((Sock)fd); }
#endif

// ---- parallel for ----
// The range is cut into min(256, n) chunks claimed from an atomic counter. Chunk boundaries do not
// depend on the thread count, and reductions are combined in chunk order, so results are
// deterministic, including for floating point.

#include <stdatomic.h>
#define MAX_CHUNKS 256
#define MAX_THREADS 256
typedef void (*Body)(void *env, int64_t chunk, int64_t lo, int64_t hi);
typedef struct {
    Body body;
    void *env;
    int64_t start, chunks;
    uint64_t n;
    _Atomic int64_t next;
} Job;
static _Thread_local int in_parallel;

THREAD_FN work(void *arg) {
    Job *j = arg;
    in_parallel = 1;
    for (;;) {
        int64_t c = atomic_fetch_add_explicit(&j->next, 1, memory_order_relaxed);
        if (c >= j->chunks) return THREAD_RET;
        uint64_t q = j->n / (uint64_t)j->chunks, r = j->n % (uint64_t)j->chunks, uc = (uint64_t)c;
        uint64_t lo = uc * q + (uc < r ? uc : r), hi = lo + q + (uc < r);
        j->body(j->env, c, (int64_t)((uint64_t)j->start + lo), (int64_t)((uint64_t)j->start + hi));
    }
}
static int64_t thread_count(void) {
    const char *e = getenv("WANGER_THREADS");
    long n = e ? strtol(e, NULL, 10) : 0;
    if (n <= 0) n = (long)cpu_count();
    if (n <= 0) n = 1;
    return n > MAX_THREADS ? MAX_THREADS : n;
}
void wr_parallel(Body body, void *env, int64_t start, int64_t end) {
    if (end <= start) return;
    uint64_t n = (uint64_t)end - (uint64_t)start;
    Job j = {.body = body, .env = env, .start = start, .n = n, .chunks = n < MAX_CHUNKS ? (int64_t)n : MAX_CHUNKS};
    int nested = in_parallel;
    int64_t want = nested ? 1 : thread_count();
    if (want > j.chunks) want = j.chunks;
    Thread t[MAX_THREADS];
    int64_t started = 0;
    // If a thread cannot be created, the remaining ones pick up its chunks.
    while (started < want - 1 && thread_start(&t[started], work, &j)) started++;
    work(&j);
    for (int64_t i = 0; i < started; i++) thread_join(t[i]);
    in_parallel = nested;
}

// ---- entry ----

void wr_test_begin(const char *name) {
    printf("test %s ... ", name);
    fflush(stdout);
}
void wr_test_ok(void) { puts("ok"); }

extern void wr_main(void);
int main(int argc, char **argv) {
    g_argc = argc;
    g_argv = argv;
    random_bytes(seed, sizeof seed);
#if defined(_WIN32)
    _setmode(_fileno(stdout), _O_BINARY);
    _setmode(_fileno(stderr), _O_BINARY);
    _setmode(_fileno(stdin), _O_BINARY);
#endif
    wr_main();
    if (fflush(stdout) != 0) {
        perror("panic: cannot write to stdout");
        return 101;
    }
    return 0;
}
