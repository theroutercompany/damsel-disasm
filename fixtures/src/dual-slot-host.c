int dual_host_var = 5;
int dual_host_fn(int x) { return x + 1; }
int main(void) { return dual_host_fn(0) + dual_host_var; }
