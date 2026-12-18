/* Calls all three names of same-lib-fold-lib.c. */
extern int exit_like(void);
extern int _exit_like(void);
extern int Exit_like(void);
int main(void) { return exit_like() + _exit_like() + Exit_like(); }
