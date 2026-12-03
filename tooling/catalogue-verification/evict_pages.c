/* Evict the stopped test database's files on macOS, verifying residency with
 * mincore after each invalidation. An empty shared buffer pool alone does
 * not establish a cold read. Compile with cc -O2 -Wall -o evict_pages. */
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>

int main(int argc, char **argv) {
    size_t before = 0, after = 0, total = 0;
    const size_t page = (size_t)getpagesize();
    for (int i = 1; i < argc; ++i) {
        struct stat st;
        int fd = open(argv[i], O_RDONLY);
        if (fd < 0 || fstat(fd, &st) < 0) { perror(argv[i]); return 1; }
        if (!st.st_size) { close(fd); continue; }
        const size_t bytes = (size_t)st.st_size, pages = (bytes + page - 1) / page;
        char *resident = calloc(pages, 1);
        void *map = mmap(NULL, bytes, PROT_READ, MAP_SHARED, fd, 0);
        if (!resident || map == MAP_FAILED || mincore(map, bytes, resident) < 0) {
            perror(argv[i]); return 1;
        }
        for (size_t j = 0; j < pages; ++j) before += !!(resident[j] & MINCORE_INCORE);
        if (msync(map, bytes, MS_SYNC | MS_INVALIDATE) < 0 || mincore(map, bytes, resident) < 0) {
            perror(argv[i]); return 1;
        }
        for (size_t j = 0; j < pages; ++j) after += !!(resident[j] & MINCORE_INCORE);
        total += pages;
        free(resident);
        munmap(map, bytes);
        close(fd);
    }
    printf("OS cache pages %zu resident before, %zu after, %zu total, %zu bytes/page\n", before, after, total, page);
    return after != 0;
}
