/* For tests/update.py: a file system on which two folders can't change places in one step. FAIL_AT: that rename fails too. */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <stdlib.h>
#include <sys/syscall.h>

long syscall(long number, ...)
{
    errno = number == SYS_renameat2 ? EINVAL : ENOSYS;
    return -1;
}

int rename(const char *from, const char *to)
{
    static int count;
    const char *at = getenv("FAIL_AT");
    if (at && ++count == atoi(at)) return errno = EIO, -1;
    return ((int (*)(const char *, const char *))dlsym(RTLD_NEXT, "rename"))(from, to);
}
