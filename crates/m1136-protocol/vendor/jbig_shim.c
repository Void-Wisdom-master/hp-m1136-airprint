#include "jbigkit/jbig.h"
#include <stddef.h>
#include <stdlib.h>

typedef void (*m1136_jbig_out_cb)(const unsigned char *data, size_t len, void *ctx);

struct shim_ctx {
    m1136_jbig_out_cb cb;
    void *user;
};

static void shim_data_out(unsigned char *start, size_t len, void *file) {
    struct shim_ctx *c = (struct shim_ctx *)file;
    if (c && c->cb && start && len > 0) {
        c->cb(start, len, c->user);
    }
}

/*
 * Encodes a single 1-bit MSB-first monochrome plane into a JBIG1 BIE stream
 * (20-byte BIH followed by compressed BID data).
 * Returns 0 on success, non-zero on error.
 */
int m1136_jbig_encode_mono(
    const unsigned char *bitmap,
    unsigned long width,
    unsigned long height,
    unsigned long stripe_lines,
    m1136_jbig_out_cb cb,
    void *user_ctx
) {
    if (!bitmap || width == 0 || height == 0 || width > 65536 || height > 65536 || !cb) {
        return -1;
    }

    struct jbg_enc_state state;
    struct shim_ctx ctx = { cb, user_ctx };
    unsigned char *planes[1] = { (unsigned char *)bitmap };

    jbg_enc_init(&state, width, height, 1, planes, shim_data_out, &ctx);
    jbg_enc_layers(&state, 0);
    /* Match real HP LaserJet M1136P sample.bin options: 0x5c = LRLTWO | TPDON | TPBON | DPON */
    jbg_enc_options(&state, JBG_ILEAVE | JBG_SMID, JBG_LRLTWO | JBG_TPDON | JBG_TPBON | JBG_DPON, stripe_lines, 16, 0);
    jbg_enc_out(&state);
    jbg_enc_free(&state);
    return 0;
}
