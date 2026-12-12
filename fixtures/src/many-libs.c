extern int ml_f1(void);
extern int ml_f130(void);
extern int ml_f200(void);
extern int ml_missing(void);
int main(void) { return ml_f1() + ml_f130() + ml_f200() + ml_missing(); }
