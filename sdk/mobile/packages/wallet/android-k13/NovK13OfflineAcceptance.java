package org.novovm.wallet;

import android.content.Context;
import android.os.Looper;
import java.io.*;
import java.security.MessageDigest;
import java.util.Locale;

/** NOVOCHAT isolated QA source set only. Never pass this output to submission. */
public final class NovK13OfflineAcceptance {
    private NovK13OfflineAcceptance() {}

    public static synchronized File run(Context context, long amount) throws Exception {
        if (Looper.myLooper() == Looper.getMainLooper()) throw new IllegalStateException("Worker thread required");
        File root = new File(context.getCodeCacheDir(), "nov-k13-9c396230");
        File params = new File(root, "params");
        if (!params.isDirectory() && !params.mkdirs()) throw new IOException("Private runtime unavailable");
        install(context, root, "libaoem_ffi.so", "d76500ec128fd752837b2b6ab1866c4feac435c0567e36414f40f58441f206ce");
        install(context, root, "params/pasta-ipa-k13.params", "76ebe6b75b5281cb1dcc2eb04888968573758672b521522f62abedf6366bb876");
        String path = root.getCanonicalPath();
        byte[][] pair = WalletSdk.exportK13OfflineCheck(path, amount);
        if (!WalletSdk.verifyK13OfflineProof(path, pair[0], pair[1])) throw new IOException("Proof rejected");
        byte[] bad = pair[0].clone();
        bad[bad.length - 1] ^= 1;
        if (WalletSdk.verifyK13OfflineProof(path, bad, pair[1])) throw new IOException("Mutation accepted");
        File result = new File(context.getNoBackupFilesDir(), "k13-" + java.util.UUID.randomUUID());
        if (!result.mkdir()) throw new IOException("No output directory");
        write(new File(result, "policy.bin"), pair[1]);
        write(new File(result, "halo2-k13.nvnpay"), pair[0]);
        return result;
    }

    private static void write(File file, byte[] data) throws IOException {
        try (FileOutputStream output = new FileOutputStream(file)) {
            output.write(data);
            output.getFD().sync();
        }
    }

    private static void install(Context c, File root, String name, String pin) throws Exception {
        File target = new File(root, name);
        if (target.isFile() && digest(target).equals(pin)) return;
        File tmp = File.createTempFile("k13", ".tmp", target.getParentFile());
        try {
            try (InputStream in = c.getAssets().open("nov-k13-offline/" + name);
                 FileOutputStream out = new FileOutputStream(tmp)) {
                if (!tmp.setReadOnly()) throw new IOException("Cannot protect runtime");
                byte[] buffer = new byte[32768];
                for (int n; (n = in.read(buffer)) != -1;) out.write(buffer, 0, n);
                out.getFD().sync();
            }
            if (!digest(tmp).equals(pin) || !tmp.renameTo(target)) throw new IOException("Invalid runtime");
        } finally {
            if (tmp.exists()) tmp.delete();
        }
    }

    private static String digest(File file) throws Exception {
        MessageDigest sha = MessageDigest.getInstance("SHA-256");
        try (InputStream in = new FileInputStream(file)) {
            byte[] buffer = new byte[32768];
            for (int n; (n = in.read(buffer)) != -1;) sha.update(buffer, 0, n);
        }
        StringBuilder out = new StringBuilder();
        for (byte b : sha.digest()) out.append(String.format(Locale.ROOT, "%02x", b & 255));
        return out.toString();
    }
}
