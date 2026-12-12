extern int dual_host_fn(int);
extern int dual_host_var;
int (*dual_plugin_table[2])(int) = { dual_host_fn, dual_host_fn };
int *dual_plugin_pvar = &dual_host_var;
int plugin_entry(void) { return dual_host_fn(1) + dual_plugin_table[0](2) + dual_host_var + *dual_plugin_pvar; }
