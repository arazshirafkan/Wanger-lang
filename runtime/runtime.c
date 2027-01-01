// Wanger runtime: allocation, strings, formatting, I/O and the parallel-for scheduler.
// There is no garbage collector, no reflection data and no background thread.
#define _GNU_SOURCE
#include <errno.h>
#include <math.h>
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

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
static _Noreturn void panic_str(const char *what, const List *s, const char *loc) {
    fprintf(stderr, "panic: %s: \"%.*s\"", what, (int)(s->len > 200 ? 200 : s->len), s->ptr ? s->ptr : "");
    die(loc);
}

// ---- memory ----

void *wr_alloc(int64_t n, int64_t size, int32_t zero) {
    size_t bytes;
    if (n <= 0) return NULL;
    if (__builtin_mul_overflow((size_t)n, (size_t)size, &bytes) || bytes > INT64_MAX) wr_panic("out of memory", "allocator");
    void *p = zero ? calloc(1, bytes) : malloc(bytes);
    if (!p) wr_panic("out of memory", "allocator");
    return p;
}
static void reserve(List *l, int64_t size, int64_t need) {
    if (need <= l->cap) return;
    int64_t cap = l->cap * 2;
    if (cap < need) cap = need;
    if (cap < 4) cap = 4;
    size_t bytes;
    if (__builtin_mul_overflow((size_t)cap, (size_t)size, &bytes) || bytes > INT64_MAX) wr_panic("out of memory", "allocator");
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
// Bitwise clone; only used when elements need no deep copy.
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
    char *p = memmem(s->ptr + from, (size_t)(s->len - from), sub->ptr, (size_t)sub->len);
    return p ? p - s->ptr : -1;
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
int64_t wr_int_of_str(const List *s, const char *loc) {
    int64_t i = 0, n = s->len, v = 0;
    while (i < n && (s->ptr[i] == ' ' || s->ptr[i] == '\n' || s->ptr[i] == '\r' || s->ptr[i] == '\t')) i++;
    while (n > i && (s->ptr[n - 1] == ' ' || s->ptr[n - 1] == '\n' || s->ptr[n - 1] == '\r' || s->ptr[n - 1] == '\t')) n--;
    int neg = i < n && s->ptr[i] == '-';
    if (i < n && (s->ptr[i] == '-' || s->ptr[i] == '+')) i++;
    if (i == n) panic_str("not a valid int", s, loc);
    for (; i < n; i++) {
        int d = s->ptr[i] - '0';
        // Accumulate negatively so the minimum value parses.
        if (d < 0 || d > 9 || __builtin_mul_overflow(v, 10, &v) || __builtin_sub_overflow(v, d, &v)) panic_str("not a valid int", s, loc);
    }
    if (!neg && v == INT64_MIN) panic_str("not a valid int", s, loc);
    return neg ? v : -v;
}
double wr_float_of_str(const List *s, const char *loc) {
    char *z = wr_alloc(s->len + 1, 1, 0), *end;
    if (s->len) memcpy(z, s->ptr, (size_t)s->len);
    z[s->len] = 0;
    double v = strtod(z, &end);
    int ok = end != z;
    while (*end == ' ' || *end == '\n' || *end == '\r' || *end == '\t') end++;
    if (!ok || end != z + s->len) panic_str("not a valid float", s, loc);
    free(z);
    return v;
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
static char *c_path(const List *p, const char *loc) {
    if (p->len && memchr(p->ptr, 0, (size_t)p->len)) panic_str("path contains a NUL byte", p, loc);
    char *z = wr_alloc(p->len + 1, 1, 0);
    if (p->len) memcpy(z, p->ptr, (size_t)p->len);
    z[p->len] = 0;
    return z;
}
static _Noreturn void panic_io(const char *op, const char *path, const char *loc) {
    fprintf(stderr, "panic: cannot %s \"%s\": %s", op, path, strerror(errno));
    die(loc);
}
void wr_read_file(List *out, const List *path, const char *loc) {
    char *z = c_path(path, loc);
    FILE *f = fopen(z, "rb");
    if (!f) panic_io("read", z, loc);
    setvbuf(f, NULL, _IONBF, 0);
    *out = (List){0};
    // Size hint for regular files; pipes and /proc report 0 or fail and just grow.
    if (fseek(f, 0, SEEK_END) == 0) {
        long n = ftell(f);
        rewind(f);
        if (n > 0 && n < INT64_MAX / 4) reserve(out, 1, (int64_t)n + 1);
    }
    clearerr(f);
    for (;;) {
        if (out->cap - out->len < 1) reserve(out, 1, out->len + 65536);
        size_t n = fread(out->ptr + out->len, 1, (size_t)(out->cap - out->len), f);
        out->len += (int64_t)n;
        if (ferror(f)) panic_io("read", z, loc);
        if (!n) break;
    }
    fclose(f);
    free(z);
}
void wr_write_file(const List *path, const List *data, const char *loc) {
    char *z = c_path(path, loc);
    FILE *f = fopen(z, "wb");
    if (!f) panic_io("write", z, loc);
    setvbuf(f, NULL, _IONBF, 0);
    int bad = data->len && fwrite(data->ptr, 1, (size_t)data->len, f) != (size_t)data->len;
    if (fclose(f) != 0 || bad) panic_io("write", z, loc);
    free(z);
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
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (double)t.tv_sec + (double)t.tv_nsec * 1e-9;
}

// ---- parallel for ----
// The range is cut into min(256, n) chunks claimed from an atomic counter. Chunk boundaries do not
// depend on the thread count, and reductions are combined in chunk order, so results are
// deterministic, including for floating point.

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

static void *work(void *arg) {
    Job *j = arg;
    in_parallel = 1;
    for (;;) {
        int64_t c = atomic_fetch_add_explicit(&j->next, 1, memory_order_relaxed);
        if (c >= j->chunks) return NULL;
        uint64_t q = j->n / (uint64_t)j->chunks, r = j->n % (uint64_t)j->chunks, uc = (uint64_t)c;
        uint64_t lo = uc * q + (uc < r ? uc : r), hi = lo + q + (uc < r);
        j->body(j->env, c, (int64_t)((uint64_t)j->start + lo), (int64_t)((uint64_t)j->start + hi));
    }
}
static int64_t thread_count(void) {
    const char *e = getenv("WANGER_THREADS");
    long n = e ? strtol(e, NULL, 10) : 0;
    if (n <= 0) {
        cpu_set_t set;
        n = sched_getaffinity(0, sizeof set, &set) == 0 ? CPU_COUNT(&set) : 1;
    }
    return n > MAX_THREADS ? MAX_THREADS : n;
}
void wr_parallel(Body body, void *env, int64_t start, int64_t end) {
    if (end <= start) return;
    uint64_t n = (uint64_t)end - (uint64_t)start;
    Job j = {.body = body, .env = env, .start = start, .n = n, .chunks = n < MAX_CHUNKS ? (int64_t)n : MAX_CHUNKS};
    int nested = in_parallel;
    int64_t want = nested ? 1 : thread_count();
    if (want > j.chunks) want = j.chunks;
    pthread_t t[MAX_THREADS];
    int64_t started = 0;
    // If a thread cannot be created, the remaining ones pick up its chunks.
    while (started < want - 1 && pthread_create(&t[started], NULL, work, &j) == 0) started++;
    work(&j);
    for (int64_t i = 0; i < started; i++) pthread_join(t[i], NULL);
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
    wr_main();
    if (fflush(stdout) != 0) {
        perror("panic: cannot write to stdout");
        return 101;
    }
    return 0;
}
