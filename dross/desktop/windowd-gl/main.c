/* Links Rust's compositor against Mesa's C libraries. */
int oscar_windowd_gl_main(void);
int main(void) { return oscar_windowd_gl_main(); }
