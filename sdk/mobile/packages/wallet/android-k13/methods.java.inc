    /** QA only. Generates ephemeral keys and an isolated parent, never spends user funds.
     * Returns {canonical transaction, local test fee policy}. Call off the UI thread. */
    public static native byte[][] exportK13OfflineCheck(String runtimeDirectory, long amount);

    /** Checks signature and proof only. Fee policy must be independently trusted.
     * Never use as asset authorization or a submission decision. */
    public static native boolean verifyK13OfflineProof(String runtimeDirectory, byte[] transaction, byte[] policy);
