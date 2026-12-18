/* One library exporting three names that fold to the same name: they differ
   only in case and in leading underscores (`_exit_like`, `__exit_like`,
   `_Exit_like`), as `_exit` and `__exit` do in libSystem. */
int exit_like(void) { return 1; }
int _exit_like(void) { return 2; }
int Exit_like(void) { return 3; }
