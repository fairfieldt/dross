/* The hosted target must use the same float ABI as native C libraries. */
double dross_abi_float(double a, int b, double c) { return a * b + c; }
