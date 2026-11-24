/* An init-managed hosted service with a visible SIGTERM handler. */
#include <signal.h>
#include <unistd.h>

static void stop(int sig) {
    static const char message[] = "hosted service: received SIGTERM\n";
    if (sig != SIGTERM || write(STDOUT_FILENO, message, sizeof(message) - 1) < 0)
        _exit(1);
    _exit(0);
}

int main(void) {
    struct sigaction action = { .sa_handler = stop };
    if (sigemptyset(&action.sa_mask) || sigaction(SIGTERM, &action, 0))
        return 1;
    static const char ready[] = "hosted service: ready\n";
    if (write(STDOUT_FILENO, ready, sizeof(ready) - 1) < 0)
        return 1;
    for (;;)
        pause();
}
