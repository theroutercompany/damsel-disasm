/* `ml_F7` is looked up dynamically; `ml_f7` is library 7's function. The
   two names differ only in case. */
extern int ml_F7(void);
extern int ml_f7(void);
int main(void) { return ml_F7() + ml_f7(); }
