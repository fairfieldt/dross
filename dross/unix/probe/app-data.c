/* Prepare a new external app-data directory. Existing paths are never adopted or changed. */
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

int main(int argc, char **argv) {
    char parent[PATH_MAX];
    if (argc != 2 || argv[1][0] != '/' || strlen(argv[1]) >= sizeof(parent)) return 2;
    strcpy(parent, argv[1]);
    char *slash = strrchr(parent, '/');
    if (!slash || !slash[1] || !strcmp(slash + 1, ".") || !strcmp(slash + 1, "..")) return 2;
    if (slash == parent) slash[1] = 0; else *slash = 0;
    int outer = open(parent, O_RDONLY | O_DIRECTORY | O_NOFOLLOW);
    if (outer < 0) { perror("app-data parent"); return 1; }
    if (mkdir(argv[1], 0700) != 0) { perror("new app-data directory"); close(outer); return 1; }
    int directory = open(argv[1], O_RDONLY | O_DIRECTORY | O_NOFOLLOW);
    int result = 1, home = 0;
    if (directory < 0) { perror("app-data directory"); goto done; }
    if (mkdirat(directory, "home", 0700) != 0) { perror("app-data home"); goto done; }
    home = 1;
    if (fsync(directory) != 0 || fsync(outer) != 0) { perror("app-data sync"); goto done; }
    puts("app-data: new private home directory ready");
    result = 0;
done:
    if (directory >= 0) {
        if (result && home) unlinkat(directory, "home", AT_REMOVEDIR);
        close(directory);
    }
    if (result) rmdir(argv[1]);
    close(outer);
    return result;
}
