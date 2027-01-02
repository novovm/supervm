package org.novovm.novonet;

/** Observations for the application's existing authenticated NOVONET owner. */
public final class NovonetSdk {
    static { System.loadLibrary("novovm_novonet"); }
    private NovonetSdk() {}

    public static final int UNKNOWN = 0, WIFI = 1, CELLULAR = 2, ETHERNET = 3, TUNNEL = 4, OTHER = 5;
    /** Input mask bits are Wi-Fi 1, cellular 2, Ethernet 4, VPN 8 and other 16. */
    public static native int networkKind(int mask);
    /** Returns -1 for a negative failure count. */
    public static native long retryDelayMs(int failures);
    /** Only for a live authenticated route. Never a grant or a delivery receipt. */
    public static native boolean pulseFresh(boolean current, long timeoutMs, long pulseAgeMs);
}
