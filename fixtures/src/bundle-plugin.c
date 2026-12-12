extern int host_symbol(void);
int plugin_entry(void) { return host_symbol() + 1; }
