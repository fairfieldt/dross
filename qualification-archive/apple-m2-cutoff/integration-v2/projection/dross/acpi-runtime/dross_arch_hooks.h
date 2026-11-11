// uACPI's default architecture cache hook is a no-op. The privileged host must
// provide the real flush before final S-state entry; a user host rejects it.
void dross_acpi_flush_cpu_cache(void);
#define UACPI_ARCH_FLUSH_CPU_CACHE() dross_acpi_flush_cpu_cache()
