// libkrun ABI recorder, loaded by disk_tests only.
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

static FILE *logfile;
static int configured, disabled;
int krun_set_log_level(uint32_t level) { return level == 1 ? 0 : -1; }
int krun_create_ctx(void) { configured = disabled = 0; return 7; }
int krun_set_vm_config(uint32_t ctx, uint8_t n, uint32_t ram) {
    configured = (ctx == 7 && ((n == 2 && ram == 2048) || (n == 1 && ram == 256)));
    return configured ? 0 : -1;
}
int krun_disable_implicit_vsock(uint32_t ctx) { disabled = configured; return disabled ? 0 : -1; }
int krun_set_root(uint32_t ctx, const char *root) {
    if (!disabled) return -1;
    logfile = fopen(root,"w");
    return logfile ? 0 : -1;
}
int krun_add_virtiofs(uint32_t ctx, const char *tag, const char *path) {
    fprintf(logfile,"[\"mount\",\"%s\"]\n",tag);
    return 0;
}
int krun_add_disk(uint32_t ctx, const char *tag, const char *path, bool ro) {
    return !ro && strcmp(tag,"alandisk")==0 ? 0 : -1;
}
int krun_add_vsock(uint32_t ctx, uint32_t flags) {
    fprintf(logfile,"[\"krun_add_vsock\",[%u,%u]]\n",ctx,flags);
    return 0;
}
int krun_add_vsock_port(uint32_t ctx, uint32_t port, const char *sock) {
    fprintf(logfile,"[\"krun_add_vsock_port\",[%u,%u]]\n",ctx,port);
    return strcmp(sock,"/rt/ap.sock")==0 ? 0 : -1;
}
int krun_set_exec(uint32_t ctx, const char *exe, const char *const argv[], const char *const env[]) {
    if (argv[3] || env[1] || strcmp(argv[0],"sh") || strncmp(env[0],"PATH=",5)) return -1;
    fprintf(logfile,"[\"krun_set_exec\",[%u,\"%s\",[\"sh\",\"%s\",\"%s\"]]]\n",ctx,exe,argv[1],argv[2]);
    return 0;
}
int krun_start_enter(uint32_t ctx) { return fclose(logfile); }
