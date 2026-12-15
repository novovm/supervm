package org.novovm.wallet;

import java.math.BigInteger;

/**
 * Presentation only. Use one instance per visible account on the UI thread.
 * Never use this projection for spending. Lock on logout, revocation, view-key
 * lock or account change. Begin a fresh read when the authenticated head changes.
 * Only the native host can establish completeness at that head. A local
 * view_existing_inventory result by itself permits only partial().
 */
public final class AssetDisplay {
    public enum State { LOCKED, UNAVAILABLE, SYNCING, BALANCE, EMPTY }

    /** Local callback token. This confers no account or signing authority. */
    public static final class Read {
        Read() {}
    }

    private Read active;
    private State state = State.LOCKED;
    private String atoms;

    public State state() { return state; }

    /** Unsigned decimal atoms, or null when no amount may be displayed. */
    public String visibleAtoms() { return atoms; }

    public void lock() {
        active = null;
        atoms = null;
        state = State.LOCKED;
    }

    /** Call only after local view access is granted. Drops any prior amount. */
    public Read beginRead() {
        active = new Read();
        atoms = null;
        state = State.SYNCING;
        return active;
    }

    public void failed(Read read) {
        if (!current(read)) return;
        active = null;
        atoms = null;
        state = State.UNAVAILABLE;
    }

    /** A verified subtotal. No verified notes yet leaves just the syncing label. */
    public void partial(Read read, String verifiedAtoms) {
        if (!current(read)) return;
        if ("0".equals(verifiedAtoms)) {
            if (atoms != null) failed(read);
        } else if (positive(verifiedAtoms) && nondecreasing(verifiedAtoms)) {
            atoms = verifiedAtoms;
        } else {
            failed(read);
        }
    }

    /** Requires verified complete coverage in addition to verified notes. */
    public void complete(Read read, String verifiedAtoms) {
        if (!current(read)) return;
        if (!positive(verifiedAtoms) || !nondecreasing(verifiedAtoms)) {
            failed(read);
            return;
        }
        active = null;
        atoms = verifiedAtoms;
        state = State.BALANCE;
    }

    /** Only for independently confirmed absence at the authenticated head.
     * Never call for an empty local list, a timeout or failed decryption. */
    public void confirmedEmpty(Read read) {
        if (!current(read)) return;
        if (atoms != null) {
            failed(read);
            return;
        }
        active = null;
        atoms = "0";
        state = State.EMPTY;
    }

    private boolean current(Read read) {
        return read != null && active == read;
    }

    private boolean nondecreasing(String value) {
        return atoms == null || new BigInteger(value).compareTo(new BigInteger(atoms)) >= 0;
    }

    private static boolean positive(String value) {
        return value != null && value.length() <= 39 && value.matches("[1-9][0-9]*")
            && new BigInteger(value).bitLength() <= 128;
    }
}
