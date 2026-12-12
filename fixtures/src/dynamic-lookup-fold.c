/* `F9` and `_f9` (symbols `_F9` and `__f9`) are looked up dynamically, or
   by flat namespace. They differ only in case and in leading underscores. */
extern int F9(void);
extern int _f9(void);
int main(void) { return F9() + _f9(); }
