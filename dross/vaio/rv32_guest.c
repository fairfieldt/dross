/* RV32I guest for test_rv32_native.py: calls, recursion, byte, half and word
 * memory, shifts, and a software multiply. Returns a checksum in a0. */
typedef unsigned U;
typedef unsigned char B;
typedef short H;

static B mark[512];
static H list[48];
static U words[16];

__attribute__((noinline)) static U times(U a, U b) {
    U r = 0;
    for (; b; b >>= 1, a <<= 1)
        if (b & 1) r += a;
    return r;
}

__attribute__((noinline)) static U primes(U top) {
    U n = 0;
    for (U i = 2; i <= top; i++) {
        if (mark[i]) continue;
        n++;
        for (U k = i + i; k <= top; k += i) mark[k] = 1;
    }
    return n;
}

__attribute__((noinline)) static void sort(int lo, int hi) {
    int i = lo, j = hi;
    H pivot = list[(lo + hi) >> 1];
    while (i <= j) {
        while (list[i] < pivot) i++;
        while (list[j] > pivot) j--;
        if (i <= j) {
            H t = list[i];
            list[i++] = list[j];
            list[j--] = t;
        }
    }
    if (lo < j) sort(lo, j);
    if (i < hi) sort(i, hi);
}

__attribute__((noinline)) static U crc(const B *p, U n) {
    U c = ~0u;
    while (n--) {
        c ^= *p++;
        for (int k = 0; k < 8; k++) c = c >> 1 ^ (0xEDB88320u & -(c & 1));
    }
    return ~c;
}

__attribute__((used)) U guest(U seed) {
    for (int i = 0; i < 48; i++) {
        seed = times(seed, 1103515245u) + 12345u;
        list[i] = (H)(seed >> 11);
    }
    sort(0, 47);
    for (int i = 1; i < 48; i++)
        if (list[i - 1] > list[i]) return 0;
    words[0] = primes(511);
    words[1] = crc((const B *)list, sizeof list);
    for (int i = 2; i < 16; i++)
        words[i] = words[i - 1] + (U)((int)words[i - 2] >> (i & 7));
    return crc((const B *)words, sizeof words);
}

__attribute__((naked, section(".text.entry"), used)) void start(void) {
    __asm__("li sp, 0x2000\n call guest\n ebreak");
}
