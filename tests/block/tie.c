// Ties a socket that a service of Android's gave the app to a network interface.
#include <jni.h>
#include <string.h>
#include <sys/socket.h>

JNIEXPORT jint JNICALL Java_io_pogue_blocktest_MainActivity_tie(JNIEnv *env, jclass c, jint fd, jstring device)
{
    const char *name = (*env)->GetStringUTFChars(env, device, 0);
    int r = setsockopt(fd, SOL_SOCKET, SO_BINDTODEVICE, name, strlen(name) + 1);
    (*env)->ReleaseStringUTFChars(env, device, name);
    return r;
}
