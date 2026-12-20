/* A C program on MetalliumOS: picolibc's C library over the POSIX layer (libc/shim). Run by the kernel's program tests (needs file access). */
#include <ctype.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <math.h>
#include <setjmp.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>
#include <dirent.h>
#include <pthread.h>
#include <semaphore.h>

#define CHECK(n, c) do { if (!(c)) { fprintf(stderr, "ccheck: check %d failed: %s\n", n, #c); return n; } } while (0)

static int cmp(const void *a, const void *b) { return *(const int *)a - *(const int *)b; }
static int order[4], norder;
static void at1(void) { order[norder++] = 1; }
static void at2(void) { order[norder++] = 2; }

static int formatting(void) {
    char b[128];
    snprintf(b, sizeof b, "%5d|%-5d|%05d|%x|%X|%o|%c|%s|%5.2f|%e|%g", 42, 42, 42, 255, 255, 8, 'z', "str", 3.14159, 1234.5, 0.0001);
    CHECK(1, strcmp(b, "   42|42   |00042|ff|FF|10|z|str| 3.14|1.234500e+03|0.0001") == 0);
    snprintf(b, sizeof b, "%lld %llu %zd %td %jd", -9000000000LL, 18000000000000000000ULL, (ssize_t)-5, (ptrdiff_t)7, (intmax_t)-1);
    CHECK(2, strcmp(b, "-9000000000 18000000000000000000 -5 7 -1") == 0);
    CHECK(3, snprintf(b, 8, "%s", "truncated string") == 16 && strcmp(b, "truncat") == 0);
    snprintf(b, sizeof b, "%.0f %.1f %10.3e %G", 2.5, 0.05, 123456.789, 1e-10);
    CHECK(4, strcmp(b, "2 0.1  1.235e+05 1E-10") == 0 || strcmp(b, "3 0.1  1.235e+05 1E-10") == 0);
    int a, c; char w[16]; double d;
    CHECK(5, sscanf("12 abc 3.5 0x1f", "%d %15s %lf %i", &a, w, &d, &c) == 4 && a == 12 && !strcmp(w, "abc") && d == 3.5 && c == 31);
    return 0;
}

static int strings(void) {
    char b[64];
    strcpy(b, "hello"); strcat(b, ", world");
    CHECK(10, strlen(b) == 12 && strchr(b, 'w') == b + 7 && strstr(b, "lo,") == b + 3 && strrchr(b, 'o') == b + 8);
    CHECK(11, memcmp("abc", "abd", 3) < 0 && strncmp("abcd", "abce", 3) == 0 && strcasecmp("HeLLo", "hello") == 0);
    char *d = strdup(b); CHECK(12, d && !strcmp(d, b)); free(d);
    char t[] = "a,b;c"; char *save, *tok = strtok_r(t, ",;", &save), *last = 0; int n = 0;
    while (tok) { last = tok; n++; tok = strtok_r(NULL, ",;", &save); }
    CHECK(13, n == 3 && !strcmp(last, "c"));
    CHECK(14, toupper('q') == 'Q' && isdigit('7') && !isalpha('7') && isspace('\t'));
    CHECK(15, strtol("-1234xyz", &save, 10) == -1234 && *save == 'x' && strtoul("ff", 0, 16) == 255 && strtoll("9000000000", 0, 10) == 9000000000LL);
    CHECK(16, fabs(strtod("2.5e3", 0) - 2500.0) < 1e-9 && atoi("77") == 77 && fabs(atof("0.125") - 0.125) < 1e-12);
    char big[1000]; memset(big, 'x', sizeof big); memmove(big + 1, big, 500); CHECK(17, big[999] == 'x' && big[500] == 'x');
    return 0;
}

static int numbers(void) {
    CHECK(20, fabs(sin(1.0) - 0.8414709848) < 1e-9 && fabs(cos(0.0) - 1) < 1e-12 && fabs(sqrt(2.0) - 1.414213562) < 1e-8);
    CHECK(21, fabs(pow(2.0, 0.5) - 1.41421356) < 1e-7 && fabs(exp(1.0) - 2.718281828) < 1e-8 && fabs(log(10.0) - 2.302585093) < 1e-8);
    CHECK(22, floor(-1.5) == -2 && ceil(1.2) == 2 && fmod(7.5, 2) == 1.5 && round(2.5) == 3 && trunc(-2.7) == -2);
    CHECK(23, isnan(NAN) && isinf(INFINITY) && !isnan(1.0) && fabsf(sinf(1.0f) - 0.84147098f) < 1e-6);
    long double x = 1.0L / 3.0L; CHECK(24, x * 3.0L == 1.0L || fabsl(x * 3.0L - 1.0L) < 1e-18L);
    __int128 big = (__int128)1 << 100; CHECK(25, (big >> 90) == 1024);
    CHECK(26, abs(-4) == 4 && labs(-5L) == 5 && llabs(-6LL) == 6 && div(17, 5).rem == 2);
    int v[] = {5, 3, 9, 1, 7, 2}; qsort(v, 6, sizeof v[0], cmp);
    int key = 7; CHECK(27, v[0] == 1 && v[5] == 9 && bsearch(&key, v, 6, sizeof v[0], cmp) == &v[4]);
    srand(7); int r1 = rand(); srand(7); CHECK(28, r1 == rand());
    return 0;
}

static int memory(void) {
    void *p[200];
    for (int i = 0; i < 200; i++) { p[i] = malloc(1 + i * 37); CHECK(30, p[i]); memset(p[i], i, 1 + i * 37); }
    for (int i = 0; i < 200; i++) { unsigned char *c = p[i]; CHECK(31, c[0] == (unsigned char)i && c[i * 37] == (unsigned char)i); }
    for (int i = 0; i < 200; i += 2) free(p[i]);
    char *g = realloc(p[1], 5000); CHECK(32, g && g[0] == 1 && g[37] == 1);
    char *z = calloc(1000, 4); CHECK(33, z && z[3999] == 0 && z[0] == 0);
    void *al; CHECK(34, posix_memalign(&al, 256, 100) == 0 && ((uintptr_t)al & 255) == 0); free(al);
    CHECK(35, malloc(1u << 31) == NULL && errno == ENOMEM);
    char *huge = malloc(3 << 20); CHECK(36, huge); memset(huge, 1, 3 << 20); free(huge);
    free(g); free(z);
    for (int i = 1; i < 200; i += 2) if (i != 1) free(p[i]);
    return 0;
}

static int files(void) {
    errno = 0; FILE *f = fopen("/data/ccheck.txt", "w"); CHECK(40, f);
    for (int i = 0; i < 1000; i++) fprintf(f, "line %d of the C file\n", i);
    CHECK(41, fclose(f) == 0);
    struct stat st; CHECK(42, stat("/data/ccheck.txt", &st) == 0 && st.st_size > 20000 && S_ISREG(st.st_mode));
    f = fopen("/data/ccheck.txt", "r"); CHECK(43, f);
    char line[100]; int n = 0, a = 0;
    while (fgets(line, sizeof line, f)) { if (sscanf(line, "line %d", &a) == 1 && a == n) n++; }
    CHECK(44, n == 1000);
    CHECK(45, fseek(f, 0, SEEK_SET) == 0 && fgets(line, sizeof line, f) && !strcmp(line, "line 0 of the C file\n"));
    CHECK(46, fseek(f, -23, SEEK_END) == 0 && ftell(f) == st.st_size - 23 && fgets(line, sizeof line, f) && !strncmp(line, "line 999", 8));
    fclose(f);
    f = fopen("/data/ccheck.txt", "a"); fputs("appended\n", f); fclose(f);
    f = fopen("/data/ccheck.txt", "rb"); fseek(f, -9, SEEK_END); fread(line, 1, 9, f); fclose(f);
    CHECK(47, !strncmp(line, "appended\n", 9));
    int fd = open("/data/ccheck.bin", O_WRONLY | O_CREAT | O_TRUNC, 0644); CHECK(48, fd >= 3);
    CHECK(49, write(fd, "0123456789", 10) == 10 && lseek(fd, 3, SEEK_SET) == 3 && write(fd, "ab", 2) == 2 && close(fd) == 0);
    fd = open("/data/ccheck.bin", O_RDONLY); char rb[16] = {0}; CHECK(50, read(fd, rb, 15) == 10 && !strcmp(rb, "012ab56789")); close(fd);
    CHECK(51, fopen("/data/nothing-here", "r") == NULL && errno == ENOENT);
    CHECK(52, mkdir("/data/cdir", 0755) == 0 && access("/data/cdir", 0) == 0 && rename("/data/ccheck.bin", "/data/cdir/x.bin") == 0 && stat("/data/cdir/x.bin", &st) == 0 && st.st_size == 10);
    CHECK(53, unlink("/data/cdir/x.bin") == 0 && rmdir("/data/cdir") == 0 && unlink("/data/ccheck.txt") == 0);
    CHECK(54, open("/data/ccheck.txt", O_RDONLY) < 0 && errno == ENOENT);
    return 0;
}

static jmp_buf jb;
static int deep(int n) { if (n == 0) longjmp(jb, 42); return deep(n - 1) + (n > 1000000); }

static int misc(void) {
    CHECK(60, getenv("K") && !strcmp(getenv("K"), "V") && getenv("NOT_SET") == NULL);
    setenv("MADE", "here", 1); CHECK(61, !strcmp(getenv("MADE"), "here"));
    int r = setjmp(jb); if (r == 0) deep(50); CHECK(62, r == 42);
    time_t t0 = time(NULL); CHECK(63, t0 > 1000000000);
    struct tm *tm = gmtime(&(time_t){86400 * 365}); CHECK(64, tm && tm->tm_year == 71 && tm->tm_mon == 0 && tm->tm_mday == 1);
    char tb[64]; strftime(tb, sizeof tb, "%Y-%m-%d %H:%M:%S", gmtime(&(time_t){1700000000})); CHECK(65, !strcmp(tb, "2023-11-14 22:13:20"));
    struct timespec a, b; clock_gettime(CLOCK_MONOTONIC, &a); usleep(30000); clock_gettime(CLOCK_MONOTONIC, &b);
    long ms = (b.tv_sec - a.tv_sec) * 1000 + (b.tv_nsec - a.tv_nsec) / 1000000; CHECK(66, ms >= 29 && ms < 2000);
    CHECK(67, atexit(at1) == 0 && atexit(at2) == 0);
    CHECK(68, strerror(ENOENT) && strlen(strerror(ENOENT)) > 3);
    CHECK(69, getpid() > 0);
    return 0;
}

/* ---- threads ---- */
static pthread_mutex_t mu = PTHREAD_MUTEX_INITIALIZER;
static long counter;
static void *incr(void *arg) { for (int i = 0; i < 5000; i++) { pthread_mutex_lock(&mu); counter++; pthread_mutex_unlock(&mu); } return arg; }

static pthread_cond_t cv = PTHREAD_COND_INITIALIZER;
static int slot = -1, produced_all;
static void *producer(void *arg) {
    (void)arg;
    for (int i = 0; i < 50; i++) {
        pthread_mutex_lock(&mu);
        while (slot != -1) pthread_cond_wait(&cv, &mu);
        slot = i;
        pthread_cond_broadcast(&cv);
        pthread_mutex_unlock(&mu);
    }
    return NULL;
}

static pthread_once_t once = PTHREAD_ONCE_INIT;
static int once_runs;
static void once_fn(void) { once_runs++; }
static pthread_key_t key;
static int dtor_runs;
static void dtor(void *v) { if (v) __atomic_fetch_add(&dtor_runs, 1, __ATOMIC_SEQ_CST); }
static void *keyed(void *arg) {
    pthread_once(&once, once_fn);
    pthread_setspecific(key, arg);
    usleep(10000);
    return pthread_getspecific(key) == arg ? arg : NULL;
}

static pthread_rwlock_t rw = PTHREAD_RWLOCK_INITIALIZER;
static int shared_value;
static void *reader(void *arg) { int seen = 0; for (int i = 0; i < 200; i++) { pthread_rwlock_rdlock(&rw); seen += shared_value >= 0; pthread_rwlock_unlock(&rw); } return (void *)(long)seen; }
static void *writer(void *arg) { (void)arg; for (int i = 0; i < 50; i++) { pthread_rwlock_wrlock(&rw); shared_value++; pthread_rwlock_unlock(&rw); } return NULL; }

static sem_t sem;
static void *poster(void *arg) { (void)arg; usleep(30000); sem_post(&sem); return NULL; }

static int threads(void) {
    pthread_t t[4]; void *r;
    for (int i = 0; i < 4; i++) CHECK(100, pthread_create(&t[i], NULL, incr, (void *)(long)(i + 1)) == 0);
    for (int i = 0; i < 4; i++) { CHECK(101, pthread_join(t[i], &r) == 0 && r == (void *)(long)(i + 1)); }
    CHECK(102, counter == 20000);
    pthread_t p; CHECK(103, pthread_create(&p, NULL, producer, NULL) == 0);
    int got = 0, sum = 0;
    while (got < 50) {
        pthread_mutex_lock(&mu);
        while (slot == -1) pthread_cond_wait(&cv, &mu);
        sum += slot; slot = -1; got++;
        pthread_cond_broadcast(&cv);
        pthread_mutex_unlock(&mu);
    }
    pthread_join(p, NULL);
    CHECK(104, sum == 49 * 50 / 2);
    CHECK(105, pthread_key_create(&key, dtor) == 0);
    for (long i = 0; i < 4; i++) CHECK(106, pthread_create(&t[i], NULL, keyed, (void *)(i + 100)) == 0);
    for (long i = 0; i < 4; i++) { CHECK(107, pthread_join(t[i], &r) == 0 && r == (void *)(i + 100)); }
    usleep(50000);
    CHECK(108, once_runs == 1 && dtor_runs == 4 && pthread_getspecific(key) == NULL);
    pthread_t rs[3], w; for (int i = 0; i < 3; i++) pthread_create(&rs[i], NULL, reader, NULL); pthread_create(&w, NULL, writer, NULL);
    long seen = 0; for (int i = 0; i < 3; i++) { pthread_join(rs[i], &r); seen += (long)r; } pthread_join(w, NULL);
    CHECK(109, seen == 600 && shared_value == 50);
    CHECK(110, sem_init(&sem, 0, 0) == 0 && sem_trywait(&sem) == -1 && errno == EAGAIN);
    pthread_t po; pthread_create(&po, NULL, poster, NULL);
    struct timespec t0, dl; clock_gettime(CLOCK_REALTIME, &dl); dl.tv_sec += 5;
    CHECK(111, sem_timedwait(&sem, &dl) == 0); pthread_join(po, NULL);
    clock_gettime(CLOCK_REALTIME, &dl); dl.tv_nsec += 60000000; if (dl.tv_nsec >= 1000000000) { dl.tv_sec++; dl.tv_nsec -= 1000000000; }
    clock_gettime(CLOCK_MONOTONIC, &t0);
    CHECK(112, sem_timedwait(&sem, &dl) == -1 && errno == ETIMEDOUT);
    pthread_mutex_lock(&mu); clock_gettime(CLOCK_REALTIME, &dl); dl.tv_nsec += 50000000; if (dl.tv_nsec >= 1000000000) { dl.tv_sec++; dl.tv_nsec -= 1000000000; }
    CHECK(113, pthread_cond_timedwait(&cv, &mu, &dl) == ETIMEDOUT); pthread_mutex_unlock(&mu);
    pthread_mutexattr_t ma; pthread_mutex_t rec; pthread_mutexattr_init(&ma); pthread_mutexattr_settype(&ma, PTHREAD_MUTEX_RECURSIVE); pthread_mutex_init(&rec, &ma);
    CHECK(114, pthread_mutex_lock(&rec) == 0 && pthread_mutex_lock(&rec) == 0 && pthread_mutex_unlock(&rec) == 0 && pthread_mutex_unlock(&rec) == 0 && pthread_mutex_trylock(&rec) == 0);
    pthread_mutex_unlock(&rec);
    CHECK(115, pthread_self() != 0 && pthread_equal(pthread_self(), pthread_self()));
    return 0;
}

static int directories(void) {
    CHECK(120, mkdir("/data/cdir2", 0755) == 0);
    for (int i = 0; i < 3; i++) { char n[64]; snprintf(n, sizeof n, "/data/cdir2/f%d.txt", i); FILE *f = fopen(n, "w"); CHECK(121, f); fputs("x", f); fclose(f); }
    mkdir("/data/cdir2/sub", 0755);
    DIR *d = opendir("/data/cdir2"); CHECK(122, d);
    int files = 0, dirs = 0, dots = 0; struct dirent *e;
    while ((e = readdir(d))) { if (!strcmp(e->d_name, ".") || !strcmp(e->d_name, "..")) dots++; else if (e->d_type == DT_DIR) dirs++; else if (e->d_type == DT_REG && e->d_name[0] == 'f') files++; }
    CHECK(123, files == 3 && dirs == 1 && dots == 2);
    rewinddir(d); CHECK(124, readdir(d) != NULL); closedir(d);
    CHECK(125, opendir("/data/not-a-dir") == NULL && errno == ENOENT);
    for (int i = 0; i < 3; i++) { char n[64]; snprintf(n, sizeof n, "/data/cdir2/f%d.txt", i); unlink(n); }
    CHECK(126, rmdir("/data/cdir2/sub") == 0 && rmdir("/data/cdir2") == 0);
    return 0;
}

int main(int argc, char **argv) {
    CHECK(80, argc == 3 && !strcmp(argv[1], "one") && !strcmp(argv[2], "two"));
    int (*sections[])(void) = { formatting, strings, numbers, memory, files, misc, threads, directories };
    for (unsigned i = 0; i < sizeof sections / sizeof *sections; i++) {
        int r = sections[i]();
        if (r) return r;
    }
    printf("ccheck: C library ok (%d arguments)\n", argc);
    fflush(stdout);
    return 0;   /* exit runs the atexit handlers: at2 then at1 */
}
