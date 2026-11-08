/* SPDX-License-Identifier: GPL-3.0-only */
#include <signal.h>
#include <stdatomic.h>
#include <stdio.h>
static _Atomic int stopping;
static _Atomic int restarting;
static void stop_signal(int signal) { (void)signal; atomic_store(&stopping,1); }
void oscar_server_request_stop(void) { atomic_store(&stopping,1); }
void oscar_server_request_restart(void) { atomic_store(&restarting,1); }
int oscar_server_take_restart(void) { int pending=1; return atomic_compare_exchange_strong(&restarting,&pending,2); }
int oscar_server_complete_restart(void) { return atomic_exchange(&restarting,0)==2; }
int oscar_server_stop_requested(void) { return atomic_load(&stopping); }
void oscar_server_prepare(void) {
    setvbuf(stdout,0,_IONBF,0);
    signal(SIGTERM,stop_signal);
    signal(SIGINT,stop_signal);
}
