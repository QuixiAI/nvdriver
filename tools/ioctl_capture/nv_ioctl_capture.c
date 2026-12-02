// LD_PRELOAD shim: records every ioctl a userspace process sends to /dev/nvidia* as JSON lines.
// It only reads the caller's memory (before and after the real ioctl); it changes nothing.
//
//   gcc -shared -fPIC -O1 -o nv_ioctl_capture.so nv_ioctl_capture.c -ldl
//   NV_CAPTURE_OUT=/path/capture.jsonl LD_PRELOAD=./nv_ioctl_capture.so <workload>
//
// Per record: seq, tid, dev, request, nr, rc, errno, "in" (top-level struct before), "out" (after),
// and for RM_CONTROL (0x2a) / RM_ALLOC (0x2b) the nested parameter buffer "pin"/"pout".
// Nested pointers inside a parameter buffer are not followed. UVM requests carry no size in the
// request number, so up to 512 readable bytes are dumped.
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/uio.h>
#include <unistd.h>
#ifdef NV_CAPTURE_IO_URING
#include <liburing.h>
#endif

enum {
    TOP_BYTES = 1024,
    NESTED_BYTES = 1 << 16,
    DEVICE_BYTES = 128,
    /* Two hex snapshots of each buffer, the escaped path, and JSON metadata. */
    RECORD_BYTES = 4 * (TOP_BYTES + NESTED_BYTES) + 6 * DEVICE_BYTES + 512,
};
static int capture_fd = -1;
static int regular_output;
static char record[RECORD_BYTES];
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_once_t resolve_once = PTHREAD_ONCE_INIT;
static pthread_once_t output_once = PTHREAD_ONCE_INIT;
static unsigned long seq;
static int (*real_ioctl)(int, unsigned long, ...);
static int output_failed;
static _Thread_local int saved_fork_errno;
static _Thread_local int saved_fork_cancel;

static void resolve_ioctl(void) {
    real_ioctl = dlsym(RTLD_NEXT, "ioctl");
}

static void report_output_error(int err) {
    if (!output_failed) {
        output_failed = 1;
        dprintf(STDERR_FILENO, "NV_CAPTURE_ERROR: writing trace: %s\n", strerror(err));
    }
}

static int append_bytes(const char *buf, size_t len) {
    while (len) {
        ssize_t count = write(capture_fd, buf, len);
        if (count < 0 && errno == EINTR) continue;
        if (count < 0) return errno;
        if (count == 0 || (regular_output && (size_t)count != len)) return EIO;
        buf += count;
        len -= (size_t)count;
    }
    return 0;
}

#ifdef NV_CAPTURE_IO_URING
enum { BATCH_BYTES = 1 << 16 };
/* Submit only complete records. Alternate buffers so the next batch can be
 * assembled while the kernel owns the previous one. */
static struct {
    struct io_uring ring;
    pid_t owner;
    unsigned active;
    size_t used;
    size_t pending;
    int error;
    char batches[2][BATCH_BYTES];
} capture_ring;

static int finish_append(void) {
    if (capture_ring.error || !capture_ring.pending) return capture_ring.error;

    struct io_uring_cqe *cqe;
    int rc;
    do rc = io_uring_wait_cqe(&capture_ring.ring, &cqe); while (rc == -EINTR);
    if (rc < 0) return capture_ring.error = -rc;

    rc = cqe->res;
    io_uring_cqe_seen(&capture_ring.ring, cqe);
    size_t pending = capture_ring.pending;
    capture_ring.pending = 0;
    if (rc == -EINTR || rc == -EOPNOTSUPP) {
        return capture_ring.error = append_bytes(capture_ring.batches[capture_ring.active ^ 1], pending);
    }
    if (rc < 0) return capture_ring.error = -rc;
    /* A suffix would be a separate append and could cross another writer's
     * record. Treat a short regular-file write as an incomplete trace. */
    return capture_ring.error = (size_t)rc == pending ? 0 : EIO;
}

static int submit_batch(void) {
    int err = finish_append();
    if (err || !capture_ring.used) return err;

    struct io_uring_sqe *sqe = io_uring_get_sqe(&capture_ring.ring);
    if (!sqe) return capture_ring.error = EIO;
    io_uring_prep_write(sqe, capture_fd, capture_ring.batches[capture_ring.active],
                        capture_ring.used, (uint64_t)-1);
    sqe->flags |= IOSQE_ASYNC;
    int rc;
    do rc = io_uring_submit(&capture_ring.ring); while (rc == -EINTR);
    if (rc != 1) return capture_ring.error = rc < 0 ? -rc : EIO;
    capture_ring.pending = capture_ring.used;
    capture_ring.used = 0;
    capture_ring.active ^= 1;
    return 0;
}

static int drain_output(void) {
    int err = submit_batch();
    return err ? err : finish_append();
}
#endif

static int append_record(size_t len, pid_t pid) {
#ifdef NV_CAPTURE_IO_URING
    if (capture_ring.owner == pid) {
        if (len > BATCH_BYTES) {
            int err = drain_output();
            return err ? err : append_bytes(record, len);
        }
        if (len > BATCH_BYTES - capture_ring.used) {
            int err = submit_batch();
            if (err) return err;
        }
        memcpy(capture_ring.batches[capture_ring.active] + capture_ring.used, record, len);
        capture_ring.used += len;
        return 0;
    }
#else
    (void)pid;
#endif
    return append_bytes(record, len);
}

#ifdef NV_CAPTURE_IO_URING
static void finish_async_output(void) {
    int cancel_state;
    pthread_setcancelstate(PTHREAD_CANCEL_DISABLE, &cancel_state);
    pthread_mutex_lock(&lock);
    if (capture_ring.owner == getpid()) {
        int err = drain_output();
        if (err) report_output_error(err);
        io_uring_queue_exit(&capture_ring.ring);
        capture_ring.owner = 0;
    }
    /* Earlier atexit handlers can still issue ioctls. Keep the close-on-exec
     * descriptor available for synchronous appends until process teardown. */
    pthread_mutex_unlock(&lock);
    pthread_setcancelstate(cancel_state, NULL);
}
#endif

static void before_fork(void) {
    saved_fork_errno = errno;
    pthread_setcancelstate(PTHREAD_CANCEL_DISABLE, &saved_fork_cancel);
    pthread_mutex_lock(&lock);
#ifdef NV_CAPTURE_IO_URING
    if (capture_ring.owner == getpid()) {
        int err = drain_output();
        if (err) report_output_error(err);
    }
#endif
}

static void after_fork(void) {
    pthread_mutex_unlock(&lock);
    pthread_setcancelstate(saved_fork_cancel, NULL);
    errno = saved_fork_errno;
}

static void open_output(void) {
    const char *path = getenv("NV_CAPTURE_OUT");
    int fd = path ? open(path, O_WRONLY | O_APPEND | O_CLOEXEC | O_CREAT | O_NOFOLLOW | O_NONBLOCK, 0600)
                  : fcntl(STDERR_FILENO, F_DUPFD_CLOEXEC, 3);
    if (fd < 0) {
        report_output_error(errno);
        return;
    }
    struct stat st;
    if (fstat(fd, &st) < 0) {
        report_output_error(errno);
        close(fd);
        return;
    }
    regular_output = S_ISREG(st.st_mode);
    if (path && !regular_output) {
        report_output_error(EINVAL);
        close(fd);
        return;
    }
    int err = pthread_atfork(before_fork, after_fork, after_fork);
    if (err) {
        report_output_error(err);
        close(fd);
        return;
    }
    capture_fd = fd;
#ifdef NV_CAPTURE_IO_URING
    if (path) {
        int rc = io_uring_queue_init(2, &capture_ring.ring, 0);
        if (rc < 0) {
            dprintf(STDERR_FILENO, "NV_CAPTURE: io_uring unavailable: %s\n", strerror(-rc));
        } else if (atexit(finish_async_output)) {
            io_uring_queue_exit(&capture_ring.ring);
        } else {
            capture_ring.owner = getpid();
        }
    }
#endif
}

static size_t safe_read(pid_t pid, const void *p, void *dst, size_t n) {
    enum { PAGE = 4096, MAX_IOV = 17 };
    struct iovec remote[MAX_IOV], local = {dst, n};
    size_t done = 0;
    int count = 0;
    uintptr_t address = (uintptr_t)p;
    if (!address || !n || n > UINTPTR_MAX - address || n > (MAX_IOV - 1) * PAGE) return 0;
    while (done < n) {
        size_t step = PAGE - ((address + done) % PAGE);
        if (step > n - done) step = n - done;
        remote[count++] = (struct iovec){(void *)(address + done), step};
        done += step;
    }
    ssize_t copied = process_vm_readv(pid, &local, 1, remote, count, 0);
    return copied < 0 ? 0 : (size_t)copied;
}

static char *hex(char *dst, const unsigned char *bytes, size_t len) {
    static const char digits[] = "0123456789abcdef";
    for (size_t i = 0; i < len; i++) {
        dst[i * 2] = digits[bytes[i] >> 4];
        dst[i * 2 + 1] = digits[bytes[i] & 15];
    }
    return dst + len * 2;
}

static char *literal(char *dst, const char *s) {
    size_t len = strlen(s);
    memcpy(dst, s, len);
    return dst + len;
}

static char *json_path(char *dst, const unsigned char *path) {
    for (; *path; path++) {
        if (*path < 0x20 || *path >= 0x7f) {
            dst = hex(literal(dst, "\\u00"), path, 1);
        } else {
            if (*path == '\\' || *path == '"') *dst++ = '\\';
            *dst++ = *path;
        }
    }
    return dst;
}

int ioctl(int fd, unsigned long req, ...) {
    int entry_errno = errno;
    va_list ap;
    va_start(ap, req);
    void *arg = va_arg(ap, void *);
    va_end(ap);
    pthread_once(&resolve_once, resolve_ioctl);

    char link[64], dev[DEVICE_BYTES];
    snprintf(link, sizeof link, "/proc/self/fd/%d", fd);
    ssize_t dn = readlink(link, dev, sizeof dev - 1);
    int nv = 0;
    if (dn > 0) {
        dev[dn] = 0;
        nv = strncmp(dev, "/dev/nvidia", 11) == 0;
    }
    if (nv) pthread_once(&output_once, open_output);
    if (!nv || capture_fd < 0) {
        errno = entry_errno;
        return real_ioctl ? real_ioctl(fd, req, arg) : syscall(SYS_ioctl, fd, req, arg);
    }

    unsigned type = (req >> 8) & 0xff, nr = req & 0xff;
    size_t size = (req >> 16) & 0x3fff;
    int is_rm = type == 'F';
    size_t cap = is_rm ? size : 512;
    if (cap > TOP_BYTES) cap = TOP_BYTES;

    static __thread unsigned char top_in[TOP_BYTES], top_out[TOP_BYTES], pin[NESTED_BYTES], pout[NESTED_BYTES];
    size_t top_in_n = 0, plen = 0;
    uint64_t pptr = 0;
    pid_t pid = getpid();
    top_in_n = safe_read(pid, arg, top_in, cap);
    size_t len_offset = nr == 0x2b && size >= 48 ? 32 : 24;
    if (is_rm && (nr == 0x2a || nr == 0x2b) && top_in_n >= len_offset + 4) {
        uint32_t l = 0;
        memcpy(&pptr, top_in + 16, 8);
        memcpy(&l, top_in + len_offset, 4);
        plen = l > sizeof pin ? sizeof pin : l;
    }
    size_t pin_n = plen ? safe_read(pid, (void *)(uintptr_t)pptr, pin, plen) : 0;

    errno = entry_errno;
    int rc = real_ioctl ? real_ioctl(fd, req, arg) : syscall(SYS_ioctl, fd, req, arg);
    int err = errno;

    size_t top_out_n = safe_read(pid, arg, top_out, cap);
    size_t pout_n = plen ? safe_read(pid, (void *)(uintptr_t)pptr, pout, plen) : 0;
    int cancel_state;
    pthread_setcancelstate(PTHREAD_CANCEL_DISABLE, &cancel_state);
    pthread_mutex_lock(&lock);
    if (!output_failed) {
        /* Fixed-width numeric fields fit the 512-byte metadata budget. */
        char *dst = record + sprintf(record, "{\"seq\":%lu,\"tid\":%ld,\"dev\":\"",
                                     seq++, (long)syscall(SYS_gettid));
        dst = json_path(dst, (const unsigned char *)dev);
        dst += sprintf(dst, "\",\"request\":\"0x%lx\",\"nr\":\"0x%x\",\"rc\":%d,\"errno\":%d,\"in\":\"",
                       req, nr, rc, rc < 0 ? err : 0);
        dst = hex(dst, top_in, top_in_n);
        dst = hex(literal(dst, "\",\"out\":\""), top_out, top_out_n);
        if (plen) {
            dst = hex(literal(dst, "\",\"pin\":\""), pin, pin_n);
            dst = hex(literal(dst, "\",\"pout\":\""), pout, pout_n);
        }
        dst = literal(dst, "\"}\n");
        int write_err = append_record((size_t)(dst - record), pid);
        if (write_err) report_output_error(write_err);
    }
    pthread_mutex_unlock(&lock);
    pthread_setcancelstate(cancel_state, NULL);
    errno = err;
    return rc;
}
