/* An ELF relocatable object (`gcc -c`, never linked): `h` calls `f`,
 * defined here, and `ext`, defined elsewhere; `f` reads the global `g`. */
int g = 3;
int ext(int);

__attribute__((noinline)) int f(int x) { return x + g; }

int h(int y) { return f(y) * 2 + ext(y); }
