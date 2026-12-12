extern int dual_fn(int);
extern int dual_var;
int (*dual_table[2])(int) = { dual_fn, dual_fn };
int *dual_pvar = &dual_var;
int main(void) { return dual_fn(1) + dual_table[0](2) + dual_var + *dual_pvar; }
