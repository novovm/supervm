package org.novovm.uca;

import java.nio.charset.StandardCharsets;
import java.util.Objects;

/** UCA command preparation for a host that owns the signing keys and NOVONET. */
public final class UcaSdk {
    static {
        System.loadLibrary("novovm_uca_sdk");
        if (nativeAbiVersion() != 1) {
            throw new UnsatisfiedLinkError("Unsupported NOVOVM UCA SDK ABI");
        }
    }

    private UcaSdk() {}

    public static int abiVersion() {
        return nativeAbiVersion();
    }

    /** Takes the version 1 request as JSON. Returns the version 1 JSON result. */
    public static String command(String request) {
        byte[] input = Objects.requireNonNull(request, "request").getBytes(StandardCharsets.UTF_8);
        return new String(nativeCommandV1(input), StandardCharsets.UTF_8);
    }

    private static native int nativeAbiVersion();
    private static native byte[] nativeCommandV1(byte[] request);
}
