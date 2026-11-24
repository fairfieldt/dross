/* Native directory iteration for OpenSSL configuration include directories. */
#include <dross/native_file.h>
#include <openssl/crypto.h>

struct LP_dir_context_st {
    void *directory;
};

const char *LP_find_file(LP_DIR_CTX **context, const char *path)
{
    if (context == NULL || path == NULL) {
        errno = EINVAL;
        return NULL;
    }
    if (*context == NULL) {
        void *directory = dross_directory_open(path);
        if (directory == NULL) return NULL;
        *context = OPENSSL_malloc(sizeof(**context));
        if (*context == NULL) {
            dross_directory_close(directory);
            errno = ENOMEM;
            return NULL;
        }
        (*context)->directory = directory;
    }
    const char *name = NULL;
    errno = 0;
    if (dross_directory_next((*context)->directory, &name) != 1) return NULL;
    return name;
}

int LP_find_file_end(LP_DIR_CTX **context)
{
    if (context == NULL || *context == NULL) {
        errno = EINVAL;
        return 0;
    }
    dross_directory_close((*context)->directory);
    OPENSSL_free(*context);
    *context = NULL;
    return 1;
}
