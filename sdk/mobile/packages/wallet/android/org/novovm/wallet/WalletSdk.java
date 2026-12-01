package org.novovm.wallet;

import java.nio.charset.StandardCharsets;
import java.util.Objects;

public final class WalletSdk {
    static { System.loadLibrary("novovm_wallet"); }
    private WalletSdk() {}

    /** Calls the version 1 UTF-8 JSON interface of this SDK. */
    public static String call(String request) {
        byte[] input = Objects.requireNonNull(request, "request").getBytes(StandardCharsets.UTF_8);
        return new String(nativeCall(input), StandardCharsets.UTF_8);
    }

    private static native byte[] nativeCall(byte[] input);
}
