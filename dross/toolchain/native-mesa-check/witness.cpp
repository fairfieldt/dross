static unsigned constructed, destroyed;
struct Witness {
  Witness() { ++constructed; }
  ~Witness() { ++destroyed; }
} witness;
extern "C" unsigned mesa_init_constructed() { return constructed; }
extern "C" unsigned mesa_init_destroyed() { return destroyed; }
