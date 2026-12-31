/* A C program against the installed libonii-net: opens a local folder share, writes, lists and reads a file. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <onii-net.h>

static int collect(void *ctx, const uint8_t *data, size_t len) {
    strncat((char *)ctx, (const char *)data, len);
    return 0;
}

static int64_t give(void *ctx, uint8_t *buf, size_t cap) {
    const char **left = (const char **)ctx;
    size_t n = strlen(*left);
    if (n > cap) n = cap;
    memcpy(buf, *left, n);
    *left += n;
    return (int64_t)n;
}

int main(void) {
    char dir[] = "/tmp/onii-net-smoke-XXXXXX";
    if (!mkdtemp(dir)) return 1;
    char config[256];
    snprintf(config, sizeof config, "{\"kind\": \"local\", \"root\": \"%s\"}", dir);
    OniiNetRemote *remote = NULL;
    char error[256] = {0};
    if (onii_net_remote_open(config, &remote, (uint8_t *)error, sizeof error - 1) != ONII_NET_OK) {
        fprintf(stderr, "open: %s\n", error);
        return 1;
    }
    const char *text = "hello from C";
    if (onii_net_remote_write_from(remote, "note.txt", give, &text) != 12) return 2;
    char listing[256] = {0};
    int64_t n = onii_net_remote_list(remote, "", (uint8_t *)listing, sizeof listing - 1);
    if (n <= 0 || !strstr(listing, "note.txt")) return 3;
    char got[64] = {0};
    if (onii_net_remote_read_into(remote, "note.txt", collect, got) != 12 || strcmp(got, "hello from C") != 0) return 4;
    if (onii_net_remote_remove(remote, "note.txt") != ONII_NET_OK) return 5;
    onii_net_remote_free(remote);
    uint32_t v = onii_net_version();
    printf("libonii-net %u.%u.%u: smoke test passed\n", v >> 16, (v >> 8) & 0xff, v & 0xff);
    return 0;
}
