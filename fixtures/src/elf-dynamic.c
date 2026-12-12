/*
 * Sample for the ELF64 fixtures elf-x86_64-dynamic (a dynamically linked
 * PIE that needs libc and libm, with a build id, a runpath, an interpreter,
 * a symbol table and one exported function), elf-x86_64-dynamic-stripped
 * (the same, `strip`ped) and elf-x86_64-shared (a shared object of it, with
 * no interpreter). Built by hand with:
 *   cc -O1 -fPIE -pie -Wl,--build-id=sha1 -Wl,--enable-new-dtags \
 *      -Wl,-rpath,/opt/damsel/lib -o elf-x86_64-dynamic elf-dynamic.c -lm
 *   strip -o elf-x86_64-dynamic-stripped elf-x86_64-dynamic
 *   cc -O1 -fPIC -shared -Wl,--build-id=sha1 -Wl,-soname,libdamselroot.so.1 \
 *      -o elf-x86_64-shared elf-dynamic.c -lm
 */
#include <math.h>
#include <stdio.h>

__attribute__((visibility("default"), noinline)) double exported_root(double value) {
    return sqrt(value);
}

int main(int argc, char **argv) {
    (void)argv;
    printf("%f\n", exported_root((double)argc));
    return 0;
}
