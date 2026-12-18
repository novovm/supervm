package org.novovm.wallet;

import java.util.Objects;
import java.io.IOException;
import java.io.InputStream;
import java.util.Arrays;

/** PKL110 qualification only. No payment key access. */
public final class LinkedProver {
    public static final String ASSET = "novovm/linked-dense-v2-arm64.bin";
    static {
        System.loadLibrary("nov_pasta_vk");
        System.loadLibrary("nov_wallet_linked");
    }
    private LinkedProver() {}

    /** Call off the UI thread. Consumes the witness. Never sign this qualification frame. */
    public static synchronized byte[] proveUnsigned(byte[] witness, InputStream pack)
            throws IOException {
        try {
            if (witness.length != 2723) throw new IllegalArgumentException("Invalid witness size");
            byte[] result = nativeProve(witness, Objects.requireNonNull(pack));
            if (result == null || result.length != 10070)
                throw new IOException("Rejected proving material");
            return result;
        } finally {
            Arrays.fill(witness, (byte)0);
        }
    }

    private static native byte[] nativeProve(byte[] witness, InputStream asset) throws IOException;
}
