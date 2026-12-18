//go:build android

#include <jni.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#include "jni_bridge.h"
#include "_cgo_export.h"

typedef struct {
    jobject serviceRef;
    jmethodID protectSocketMid;
    jmethodID resolveProcessNameMid;
} VpnCallbackHandle;

static JavaVM *g_jvm = NULL;

JNIEXPORT jint JNICALL JNI_OnLoad(JavaVM *vm, void *reserved) {
    (void)reserved;
    g_jvm = vm;
    return JNI_VERSION_1_6;
}

static JNIEnv *attach_env(int *did_attach) {
    *did_attach = 0;
    if (g_jvm == NULL) {
        return NULL;
    }
    JNIEnv *env = NULL;
    jint rc = (*g_jvm)->GetEnv(g_jvm, (void **)&env, JNI_VERSION_1_6);
    if (rc == JNI_OK) {
        return env;
    }
    if (rc == JNI_EDETACHED) {
#ifdef __ANDROID__
        if ((*g_jvm)->AttachCurrentThread(g_jvm, &env, NULL) == JNI_OK) {
#else
        if ((*g_jvm)->AttachCurrentThread(g_jvm, (void **)&env, NULL) == JNI_OK) {
#endif
            *did_attach = 1;
            return env;
        }
    }
    return NULL;
}

static void detach_env(int did_attach) {
    if (did_attach && g_jvm != NULL) {
        (*g_jvm)->DetachCurrentThread(g_jvm);
    }
}

// Convert standard RFC 3629 UTF-8 to UTF-16 and build a jstring via NewString().
// Never calls NewStringUTF(), avoiding ART CheckJNI SIGABRT on 4-byte Unicode
// (such as emoji node names) or malformed UTF-8 sequences.
static jstring utf8_to_jstring(JNIEnv *env, const char *str) {
    jchar empty = 0;
    if (str == NULL || str[0] == '\0') {
        return (*env)->NewString(env, &empty, 0);
    }

    const unsigned char *s = (const unsigned char *)str;
    size_t len = strlen(str);
    if (len > (size_t)INT32_MAX || len > (SIZE_MAX / sizeof(jchar))) {
        return (*env)->NewString(env, &empty, 0);
    }

    // Any byte sequence of length `len` decodes into at most `len` UTF-16 code units:
    // 1-byte -> 1, 2-byte -> 1, 3-byte -> 1, 4-byte -> 2 (surrogate pair), invalid -> 1.
    jchar *utf16 = (jchar *)malloc(len * sizeof(jchar));
    if (utf16 == NULL) {
        return (*env)->NewString(env, &empty, 0);
    }

    size_t out_len = 0;
    size_t i = 0;
    while (i < len) {
        unsigned char b0 = s[i];
        if (b0 < 0x80u) {
            utf16[out_len++] = (jchar)b0;
            i += 1;
        } else if ((b0 & 0xE0u) == 0xC0u) {
            if (i + 1 < len && (s[i + 1] & 0xC0u) == 0x80u) {
                uint32_t cp = ((uint32_t)(b0 & 0x1Fu) << 6) | (uint32_t)(s[i + 1] & 0x3Fu);
                if (cp >= 0x80u) {
                    utf16[out_len++] = (jchar)cp;
                    i += 2;
                    continue;
                }
            }
            utf16[out_len++] = (jchar)0xFFFDu;
            i += 1;
        } else if ((b0 & 0xF0u) == 0xE0u) {
            if (i + 2 < len && (s[i + 1] & 0xC0u) == 0x80u && (s[i + 2] & 0xC0u) == 0x80u) {
                uint32_t cp = ((uint32_t)(b0 & 0x0Fu) << 12) |
                              ((uint32_t)(s[i + 1] & 0x3Fu) << 6) |
                              (uint32_t)(s[i + 2] & 0x3Fu);
                if (cp >= 0x0800u && (cp < 0xD800u || cp > 0xDFFFu)) {
                    utf16[out_len++] = (jchar)cp;
                    i += 3;
                    continue;
                }
            }
            utf16[out_len++] = (jchar)0xFFFDu;
            i += 1;
        } else if ((b0 & 0xF8u) == 0xF0u) {
            if (i + 3 < len &&
                (s[i + 1] & 0xC0u) == 0x80u &&
                (s[i + 2] & 0xC0u) == 0x80u &&
                (s[i + 3] & 0xC0u) == 0x80u) {
                uint32_t cp = ((uint32_t)(b0 & 0x07u) << 18) |
                              ((uint32_t)(s[i + 1] & 0x3Fu) << 12) |
                              ((uint32_t)(s[i + 2] & 0x3Fu) << 6) |
                              (uint32_t)(s[i + 3] & 0x3Fu);
                if (cp >= 0x10000u && cp <= 0x10FFFFu) {
                    uint32_t v = cp - 0x10000u;
                    utf16[out_len++] = (jchar)(0xD800u | (v >> 10));
                    utf16[out_len++] = (jchar)(0xDC00u | (v & 0x3FFu));
                    i += 4;
                    continue;
                }
            }
            utf16[out_len++] = (jchar)0xFFFDu;
            i += 1;
        } else {
            utf16[out_len++] = (jchar)0xFFFDu;
            i += 1;
        }
    }

    jstring result = (*env)->NewString(env, utf16, (jsize)out_len);
    free(utf16);
    return result;
}

static jstring utf8_to_jstring_and_free(JNIEnv *env, char *str) {
    jstring result = utf8_to_jstring(env, str);
    if (str != NULL) {
        free(str);
    }
    return result;
}

// Convert a Java UTF-16 jstring to a newly-allocated standard UTF-8 C string.
// Never calls GetStringUTFChars(), avoiding JNI Modified UTF-8 / CESU-8 corruption.
static char *jstring_to_utf8_alloc(JNIEnv *env, jstring jstr, int empty_as_null) {
    if (jstr == NULL) {
        return empty_as_null ? NULL : strdup("");
    }
    jsize len = (*env)->GetStringLength(env, jstr);
    if (len <= 0) {
        return empty_as_null ? NULL : strdup("");
    }
    if ((size_t)len > (SIZE_MAX - 1u) / 3u) {
        return empty_as_null ? NULL : strdup("");
    }

    const jchar *chars = (*env)->GetStringChars(env, jstr, NULL);
    if (chars == NULL) {
        if ((*env)->ExceptionCheck(env)) {
            (*env)->ExceptionClear(env);
        }
        return empty_as_null ? NULL : strdup("");
    }

    // Worst-case expansion is 3 UTF-8 bytes per UTF-16 code unit (BMP 0x0800..0xFFFF
    // or lone surrogate -> U+FFFD); surrogate pairs take 4 bytes for 2 code units.
    char *out = (char *)malloc((size_t)len * 3u + 1u);
    if (out == NULL) {
        (*env)->ReleaseStringChars(env, jstr, chars);
        return empty_as_null ? NULL : strdup("");
    }

    size_t pos = 0;
    jsize i = 0;
    while (i < len) {
        uint32_t u1 = (uint32_t)chars[i];
        uint32_t cp;
        if (u1 >= 0xD800u && u1 <= 0xDBFFu) {
            if (i + 1 < len && chars[i + 1] >= 0xDC00u && chars[i + 1] <= 0xDFFFu) {
                uint32_t u2 = (uint32_t)chars[i + 1];
                cp = 0x10000u + (((u1 - 0xD800u) << 10) | (u2 - 0xDC00u));
                i += 2;
            } else {
                cp = 0xFFFDu;
                i += 1;
            }
        } else if (u1 >= 0xDC00u && u1 <= 0xDFFFu) {
            cp = 0xFFFDu;
            i += 1;
        } else {
            cp = u1;
            i += 1;
        }

        if (cp < 0x80u) {
            out[pos++] = (char)cp;
        } else if (cp < 0x800u) {
            out[pos++] = (char)(0xC0u | (cp >> 6));
            out[pos++] = (char)(0x80u | (cp & 0x3Fu));
        } else if (cp < 0x10000u) {
            out[pos++] = (char)(0xE0u | (cp >> 12));
            out[pos++] = (char)(0x80u | ((cp >> 6) & 0x3Fu));
            out[pos++] = (char)(0x80u | (cp & 0x3Fu));
        } else {
            out[pos++] = (char)(0xF0u | (cp >> 18));
            out[pos++] = (char)(0x80u | ((cp >> 12) & 0x3Fu));
            out[pos++] = (char)(0x80u | ((cp >> 6) & 0x3Fu));
            out[pos++] = (char)(0x80u | (cp & 0x3Fu));
        }
    }
    out[pos] = '\0';

    (*env)->ReleaseStringChars(env, jstr, chars);

    if (empty_as_null && pos == 0) {
        free(out);
        return NULL;
    }
    return out;
}

static char *cstr_or_empty(char *s) {
    return s != NULL ? s : (char *)"";
}

int jni_protect_socket(void *handle, int fd) {
    if (handle == NULL || fd < 0) {
        return 0;
    }
    VpnCallbackHandle *h = (VpnCallbackHandle *)handle;
    if (h->serviceRef == NULL || h->protectSocketMid == NULL) {
        return 0;
    }

    int did_attach = 0;
    JNIEnv *env = attach_env(&did_attach);
    if (env == NULL) {
        return 0;
    }

    jboolean ok = (*env)->CallBooleanMethod(env, h->serviceRef, h->protectSocketMid, (jint)fd);
    if ((*env)->ExceptionCheck(env)) {
        (*env)->ExceptionClear(env);
        ok = JNI_FALSE;
    }

    detach_env(did_attach);
    return ok == JNI_TRUE ? 1 : 0;
}

char *jni_resolve_process_name(
    void *handle,
    int protocol,
    const char *src_ip,
    int src_port,
    const char *dst_ip,
    int dst_port
) {
    if (handle == NULL || src_ip == NULL || dst_ip == NULL) {
        return NULL;
    }
    VpnCallbackHandle *h = (VpnCallbackHandle *)handle;
    if (h->serviceRef == NULL || h->resolveProcessNameMid == NULL) {
        return NULL;
    }

    int did_attach = 0;
    JNIEnv *env = attach_env(&did_attach);
    if (env == NULL) {
        return NULL;
    }

    char *out = NULL;
    jstring jSrc = utf8_to_jstring(env, src_ip);
    jstring jDst = NULL;
    if (jSrc != NULL && !(*env)->ExceptionCheck(env)) {
        jDst = utf8_to_jstring(env, dst_ip);
    }
    if (jSrc != NULL && jDst != NULL && !(*env)->ExceptionCheck(env)) {
        jstring jPkg = (jstring)(*env)->CallObjectMethod(
            env,
            h->serviceRef,
            h->resolveProcessNameMid,
            (jint)protocol,
            jSrc,
            (jint)src_port,
            jDst,
            (jint)dst_port
        );
        if ((*env)->ExceptionCheck(env)) {
            (*env)->ExceptionClear(env);
            if (jPkg != NULL) {
                (*env)->DeleteLocalRef(env, jPkg);
            }
            jPkg = NULL;
        }
        if (jPkg != NULL) {
            out = jstring_to_utf8_alloc(env, jPkg, 1);
            (*env)->DeleteLocalRef(env, jPkg);
        }
    }

    if (jSrc != NULL) {
        (*env)->DeleteLocalRef(env, jSrc);
    }
    if (jDst != NULL) {
        (*env)->DeleteLocalRef(env, jDst);
    }
    if ((*env)->ExceptionCheck(env)) {
        (*env)->ExceptionClear(env);
    }

    detach_env(did_attach);
    return out;
}

void jni_delete_global_ref(void *handle) {
    if (handle == NULL) {
        return;
    }
    VpnCallbackHandle *h = (VpnCallbackHandle *)handle;
    if (h->serviceRef != NULL) {
        int did_attach = 0;
        JNIEnv *env = attach_env(&did_attach);
        if (env != NULL) {
            (*env)->DeleteGlobalRef(env, h->serviceRef);
            detach_env(did_attach);
        }
        h->serviceRef = NULL;
    }
    free(h);
}

JNIEXPORT jstring JNICALL
Java_io_github_nix18_clashmacaron_vpn_ClashCoreBridge_nativeInit(
    JNIEnv *env,
    jclass cls,
    jstring homeDir
) {
    (void)cls;
    char *cHome = jstring_to_utf8_alloc(env, homeDir, 0);
    char *err = goInit(cstr_or_empty(cHome));
    free(cHome);
    return utf8_to_jstring_and_free(env, err);
}

JNIEXPORT jstring JNICALL
Java_io_github_nix18_clashmacaron_vpn_ClashCoreBridge_nativeStartCore(
    JNIEnv *env,
    jclass cls,
    jbyteArray configYamlUtf8,
    jstring unixSockPath,
    jstring secret
) {
    (void)cls;
    jbyte *yamlBytes = NULL;
    jsize yamlLen = 0;
    if (configYamlUtf8 != NULL) {
        yamlLen = (*env)->GetArrayLength(env, configYamlUtf8);
        if (yamlLen > 0) {
            yamlBytes = (*env)->GetByteArrayElements(env, configYamlUtf8, NULL);
            if (yamlBytes == NULL) {
                if ((*env)->ExceptionCheck(env)) {
                    (*env)->ExceptionClear(env);
                }
                return utf8_to_jstring(env, "failed to read configYamlUtf8 bytes");
            }
        }
    }

    char *cSock = jstring_to_utf8_alloc(env, unixSockPath, 0);
    char *cSecret = jstring_to_utf8_alloc(env, secret, 0);

    char *err = goStartCore(
        (void *)yamlBytes,
        (int)yamlLen,
        cstr_or_empty(cSock),
        cstr_or_empty(cSecret)
    );

    if (yamlBytes != NULL) {
        (*env)->ReleaseByteArrayElements(env, configYamlUtf8, yamlBytes, JNI_ABORT);
    }
    free(cSock);
    free(cSecret);
    return utf8_to_jstring_and_free(env, err);
}

JNIEXPORT jstring JNICALL
Java_io_github_nix18_clashmacaron_vpn_ClashCoreBridge_nativeStartTun(
    JNIEnv *env,
    jclass cls,
    jint tunFd,
    jstring stack,
    jstring gateway,
    jstring dns,
    jobject vpnServiceObj
) {
    (void)cls;
    if (vpnServiceObj == NULL) {
        if (tunFd > 0) {
            close((int)tunFd);
        }
        return utf8_to_jstring(env, "vpnServiceObj is null");
    }

    jclass svcCls = (*env)->GetObjectClass(env, vpnServiceObj);
    if (svcCls == NULL) {
        if ((*env)->ExceptionCheck(env)) {
            (*env)->ExceptionClear(env);
        }
        if (tunFd > 0) {
            close((int)tunFd);
        }
        return utf8_to_jstring(env, "failed to resolve ClashVpnService class");
    }

    jmethodID protectMid = (*env)->GetMethodID(env, svcCls, "protectSocket", "(I)Z");
    if (protectMid == NULL || (*env)->ExceptionCheck(env)) {
        (*env)->ExceptionClear(env);
        (*env)->DeleteLocalRef(env, svcCls);
        if (tunFd > 0) {
            close((int)tunFd);
        }
        return utf8_to_jstring(env, "missing ClashVpnService.protectSocket(I)Z");
    }

    jmethodID resolveMid = (*env)->GetMethodID(
        env,
        svcCls,
        "resolveProcessName",
        "(ILjava/lang/String;ILjava/lang/String;I)Ljava/lang/String;"
    );
    if (resolveMid == NULL || (*env)->ExceptionCheck(env)) {
        (*env)->ExceptionClear(env);
        (*env)->DeleteLocalRef(env, svcCls);
        if (tunFd > 0) {
            close((int)tunFd);
        }
        return utf8_to_jstring(env, "missing ClashVpnService.resolveProcessName");
    }

    (*env)->DeleteLocalRef(env, svcCls);

    VpnCallbackHandle *handle = (VpnCallbackHandle *)calloc(1, sizeof(VpnCallbackHandle));
    if (handle == NULL) {
        if (tunFd > 0) {
            close((int)tunFd);
        }
        return utf8_to_jstring(env, "out of memory allocating callback handle");
    }

    handle->serviceRef = (*env)->NewGlobalRef(env, vpnServiceObj);
    if (handle->serviceRef == NULL) {
        if ((*env)->ExceptionCheck(env)) {
            (*env)->ExceptionClear(env);
        }
        free(handle);
        if (tunFd > 0) {
            close((int)tunFd);
        }
        return utf8_to_jstring(env, "NewGlobalRef failed for ClashVpnService");
    }
    handle->protectSocketMid = protectMid;
    handle->resolveProcessNameMid = resolveMid;

    char *cStack = jstring_to_utf8_alloc(env, stack, 0);
    char *cGateway = jstring_to_utf8_alloc(env, gateway, 0);
    char *cDns = jstring_to_utf8_alloc(env, dns, 0);

    char *err = goStartTun(
        (int)tunFd,
        cstr_or_empty(cStack),
        cstr_or_empty(cGateway),
        cstr_or_empty(cDns),
        (void *)handle
    );

    free(cStack);
    free(cGateway);
    free(cDns);
    return utf8_to_jstring_and_free(env, err);
}

JNIEXPORT void JNICALL
Java_io_github_nix18_clashmacaron_vpn_ClashCoreBridge_nativeStopTun(
    JNIEnv *env,
    jclass cls
) {
    (void)env;
    (void)cls;
    goStopTun();
}

JNIEXPORT void JNICALL
Java_io_github_nix18_clashmacaron_vpn_ClashCoreBridge_nativeStopCore(
    JNIEnv *env,
    jclass cls
) {
    (void)env;
    (void)cls;
    goStopCore();
}

JNIEXPORT void JNICALL
Java_io_github_nix18_clashmacaron_vpn_ClashCoreBridge_nativeUpdateDns(
    JNIEnv *env,
    jclass cls,
    jstring dnsCsv
) {
    (void)cls;
    char *cDns = jstring_to_utf8_alloc(env, dnsCsv, 0);
    goUpdateDns(cstr_or_empty(cDns));
    free(cDns);
}

JNIEXPORT jlongArray JNICALL
Java_io_github_nix18_clashmacaron_vpn_ClashCoreBridge_nativeGetTrafficStats(
    JNIEnv *env,
    jclass cls
) {
    (void)cls;
    int64_t up_now = 0;
    int64_t down_now = 0;
    int64_t up_total = 0;
    int64_t down_total = 0;
    goGetTrafficStats(&up_now, &down_now, &up_total, &down_total);

    jlongArray arr = (*env)->NewLongArray(env, 4);
    if (arr == NULL) {
        if ((*env)->ExceptionCheck(env)) {
            (*env)->ExceptionClear(env);
        }
        return NULL;
    }
    jlong values[4] = {
        (jlong)up_now,
        (jlong)down_now,
        (jlong)up_total,
        (jlong)down_total
    };
    (*env)->SetLongArrayRegion(env, arr, 0, 4, values);
    return arr;
}

JNIEXPORT jstring JNICALL
Java_io_github_nix18_clashmacaron_vpn_ClashCoreBridge_nativeGetMode(
    JNIEnv *env,
    jclass cls
) {
    (void)cls;
    char *mode = goGetMode();
    return utf8_to_jstring_and_free(env, mode);
}

JNIEXPORT jstring JNICALL
Java_io_github_nix18_clashmacaron_vpn_ClashCoreBridge_nativeSetMode(
    JNIEnv *env,
    jclass cls,
    jstring mode
) {
    (void)cls;
    char *cMode = jstring_to_utf8_alloc(env, mode, 0);
    char *err = goSetMode(cstr_or_empty(cMode));
    free(cMode);
    return utf8_to_jstring_and_free(env, err);
}

JNIEXPORT void JNICALL
Java_io_github_nix18_clashmacaron_vpn_ClashCoreBridge_nativeForceGc(
    JNIEnv *env,
    jclass cls
) {
    (void)env;
    (void)cls;
    goForceGc();
}

JNIEXPORT jstring JNICALL
Java_io_github_nix18_clashmacaron_vpn_ClashCoreBridge_nativeVersion(
    JNIEnv *env,
    jclass cls
) {
    (void)cls;
    char *ver = goVersion();
    return utf8_to_jstring_and_free(env, ver);
}
