import org.novovm.novonet.NovonetSdk;

/** Run the packaged JNI bridge in ART without installing or opening a chat app. */
public final class NovonetBridgeCheck {
    public static void main(String[] args) {
        int[][] vectors = {{0, 0}, {1, 1}, {2, 2}, {4, 3}, {8, 4}, {9, 4}, {10, 4}, {16, 5}, {32, 0}};
        for (int[] v : vectors) {
            if (NovonetSdk.networkKind(v[0]) != v[1]) throw new AssertionError("kind " + v[0]);
        }
        if (NovonetSdk.retryDelayMs(-1) != -1 || NovonetSdk.retryDelayMs(0) != 2000
                || NovonetSdk.retryDelayMs(Integer.MAX_VALUE) != 60000) throw new AssertionError("retry");
        long timeout = 1L << 34;
        if (!NovonetSdk.pulseFresh(true, timeout, timeout - 1)
                || NovonetSdk.pulseFresh(true, timeout, timeout)
                || NovonetSdk.pulseFresh(false, timeout, 0)
                || NovonetSdk.pulseFresh(true, 1, -1)) throw new AssertionError("freshness");
        System.out.println("NOVONET JNI verified");
    }
}
