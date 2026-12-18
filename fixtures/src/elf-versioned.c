/*
 * Sample for the ELF64 fixture elf-x86_64-versioned: a shared object that
 * defines `foo` twice, as a library does when it changes an interface. The
 * linker version script (elf-versioned.map) names the versions. `foo@@V2`
 * is the default version, which new links bind to; `foo@V1` is kept for
 * old binaries and is hidden (`.gnu.version` bit 15). Freestanding.
 */
int foo_v1(void) { return 1; }
int foo_v2(void) { return 2; }
int plain(void) { return 3; }

__asm__(".symver foo_v1, foo@V1");
__asm__(".symver foo_v2, foo@@V2");
