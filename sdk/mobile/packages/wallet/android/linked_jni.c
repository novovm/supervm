#include <jni.h>
#include <stddef.h>

// No pinned Java heap, cached JNIEnv or private key handles across proving.
int nv_wallet_copy(JNIEnv *env, jbyteArray src, void *out, int len) {
    if (!src || (*env)->GetArrayLength(env, src) != len) return 0;
    (*env)->GetByteArrayRegion(env, src, 0, len, out);
    return !(*env)->ExceptionCheck(env);
}

jbyteArray nv_wallet_result(JNIEnv *env, const void *frame, int len) {
    jbyteArray a = (*env)->NewByteArray(env, len);
    if (!a) return NULL;
    (*env)->SetByteArrayRegion(env, a, 0, len, frame);
    return (*env)->ExceptionCheck(env) ? NULL : a;
}

// Bound Java heap usage even for compressed APK assets. Reject non-progress
// and overlong reads, and preserve any pending Java exception.
int nv_wallet_read(JNIEnv *env, jobject src, jbyte *out, jint len) {
    if (!src) return 0;
    jclass cls = (*env)->GetObjectClass(env, src);
    if (!cls) return 0;
    jmethodID read = (*env)->GetMethodID(env, cls, "read", "([BII)I");
    if (!read) return 0;
    const jint size = 65536;
    jbyteArray buf = (*env)->NewByteArray(env, size);
    if (!buf) return 0;
    while (len > 0) {
        jint ask = len < size ? len : size;
        jint n = (*env)->CallIntMethod(env, src, read, buf, 0, ask);
        if ((*env)->ExceptionCheck(env) || n <= 0 || n > ask) return 0;
        (*env)->GetByteArrayRegion(env, buf, 0, n, out);
        if ((*env)->ExceptionCheck(env)) return 0;
        out += n;
        len -= n;
    }
    jint last = (*env)->CallIntMethod(env, src, read, buf, 0, 1);
    return !(*env)->ExceptionCheck(env) && last == -1;
}
