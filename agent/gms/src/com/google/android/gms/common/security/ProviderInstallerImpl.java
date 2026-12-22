package com.google.android.gms.common.security;

import android.content.Context;

/**
 * Loaded into games by ProviderInstaller.installIfNeeded(), which wants newer TLS code from Play
 * services than an old phone has. Android 13's own is new enough: nothing to do, and no error.
 */
public class ProviderInstallerImpl {
    public static void insertProvider(Context context) {
    }

    public static void reportRequestStats(Context context, long before, long after) {
    }
}
