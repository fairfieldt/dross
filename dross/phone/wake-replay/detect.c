/* Awake application-processor comparison only. Decoder receives a bounded buffer
 * from the replay harness; it has no microphone, capture, or device API. */
#include <pocketsphinx.h>
#include <stdint.h>
#include <string.h>

/* One finite utterance per call. Only return a yes/no decision, not the text,
 * acoustic scores or samples. Never generate a detection on a decoder error. */
int detect_oscar(const int16_t *samples, size_t len, int browser) {
    if (!samples || len < 1600 || len > 16000 * 8) return -1;
    ps_config_t *cfg = ps_config_init(NULL);
    ps_decoder_t *ps = NULL;
    int result = -1;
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
    for (size_t i = 0; i < len; i += 320) {
        size_t n = len - i < 320 ? len - i : 320;
        if (ps_process_raw(ps, samples + i, n, 0, 0) < 0) goto done;
    }
    if (ps_end_utt(ps) < 0) goto done;
    result = 0;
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
done:
    if (ps) ps_free(ps);
    if (cfg) ps_config_free(cfg);
    return result;
}
