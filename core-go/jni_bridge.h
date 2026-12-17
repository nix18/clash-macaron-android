#ifndef CLASH_MACARON_JNI_BRIDGE_H
#define CLASH_MACARON_JNI_BRIDGE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// Callbacks from Go into ClashVpnService via cached JavaVM + GlobalRef.
int jni_protect_socket(void *handle, int fd);
char *jni_resolve_process_name(
    void *handle,
    int protocol,
    const char *src_ip,
    int src_port,
    const char *dst_ip,
    int dst_port
);
void jni_delete_global_ref(void *handle);

#endif // CLASH_MACARON_JNI_BRIDGE_H
