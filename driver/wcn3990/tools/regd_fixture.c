/* The actual ath regulatory tables from regd_common.h: regDomainPairs as
 * (reg_domain, reg_5ghz_ctl, reg_2ghz_ctl) u16 triples, and allCountries as
 * (countryCode, regDmnEnum, isoName[2]) records. */
#include <stdio.h>
#include "regd-source.h"
#define ARRAY_SIZE(a) (sizeof(a)/sizeof((a)[0]))
static void u16le(unsigned v) { printf("%02x%02x", v & 0xff, (v >> 8) & 0xff); }
void regd_vectors(void) {
    printf("ath-regpairs ");
    for (size_t i = 0; i < ARRAY_SIZE(regDomainPairs); i++) {
        u16le(regDomainPairs[i].reg_domain);
        u16le(regDomainPairs[i].reg_5ghz_ctl);
        u16le(regDomainPairs[i].reg_2ghz_ctl);
    }
    puts("");
    printf("ath-countries ");
    for (size_t i = 0; i < ARRAY_SIZE(allCountries); i++) {
        u16le(allCountries[i].countryCode);
        u16le(allCountries[i].regDmnEnum);
        printf("%02x%02x", (unsigned char)allCountries[i].isoName[0], (unsigned char)allCountries[i].isoName[1]);
    }
    puts("");
}
