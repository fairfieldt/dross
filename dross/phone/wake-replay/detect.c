/* Awake application-processor comparison only. Decoder receives a bounded buffer
 * from the replay harness; it has no microphone, capture, or device API. */
#include <pocketsphinx.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

/* One decoder per bounded listening window. It never takes ownership of input
 * and never exposes text, audio or an application name to a command launcher. */
struct detector { ps_decoder_t *ps; int browser; size_t count; int ended; };
void *oscar_begin(int browser) {
    ps_config_t *cfg = ps_config_init(NULL);
    ps_decoder_t *ps = NULL;
    struct detector *d = NULL;
    if (!cfg || !ps_config_set_str(cfg, "hmm", "en-us") ||
        !ps_config_set_str(cfg, "dict", "oscar.dict") ||
        !(browser ? ps_config_set_str(cfg, "kws", "browser.kws") :
                    ps_config_set_str(cfg, "keyphrase", "hey oscar")) ||
        !ps_config_set_int(cfg, "frate", 100) ||
        !ps_config_set_float(cfg, "kws_threshold", 1e-20) ||
        !ps_config_set_bool(cfg, "mmap", 0) ||
        !ps_config_set_str(cfg, "loglevel", "ERROR")) goto done;
    ps = ps_init(cfg);
    if (!ps || ps_start_utt(ps) < 0) goto done;
    d = calloc(1,sizeof(*d));
    if (d) { d->ps = ps; d->browser = browser; ps=NULL; }
done:
    if (ps) ps_free(ps);
    if (cfg) ps_config_free(cfg);
    return d;
}
int oscar_period(struct detector *d, const int16_t *s, size_t n) {
    if (!d || d->ended || !s || !n || n>320 || d->count+n>16000*8) { if(d)d->ended=1; return -1; }
    if (ps_process_raw(d->ps,s,n,0,0)<0) { d->ended=1; return -1; }
    d->count+=n; return 0;
}
int oscar_end(struct detector *d) {
    if (!d || d->ended || d->count<1600) return -1;
    d->ended=1;
    if (ps_end_utt(d->ps)<0) return -1;
    int result=0, browser=d->browser;
    ps_decoder_t *ps=d->ps;
    /* Require one complete acoustic segment. Joining independently detected
     * keywords across a time gap also joins them across “don't” or “do not”.
     * The pause variant permits SIL, not arbitrary intervening phones. */
    for (ps_seg_t *s = ps_seg_iter(ps); s; s = ps_seg_next(s)) {
        const char *word = ps_seg_word(s);
        /* At 100 frames/s the command must fit in a single 2.5 s span. SIL
         * is useful at the comma, but cannot bridge two distant utterances. */
        int first, last;
        ps_seg_frames(s, &first, &last);
        if (browser && (first < 0 || last < first || last - first >= 250)) continue;
        if (browser ? (strcmp(word, "hey oscar open browser") == 0 ||
                       strcmp(word, "hey oscar pause open browser") == 0) :
                      strcmp(word, "hey oscar") == 0) result = 1;
    }
    return result;
}
void oscar_destroy(struct detector *d) { if(d) {ps_free(d->ps);free(d);} }
