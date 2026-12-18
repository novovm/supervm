import java.io.*;
import java.util.Arrays;
import org.novovm.wallet.LinkedProver;

public final class LinkedProverTest {
    public static void main(String[] args) throws Exception {
        byte[] input = new byte[3655];
        new DataInputStream(System.in).readFully(input);
        try {
            for (int i=0;i<2;i++) {
                byte[] request = input.clone();
                long start = System.nanoTime();
                try (InputStream pack = new FileInputStream(args[0])) {
                    byte[] result = LinkedProver.proveUnsigned(request, pack);
                    System.err.println("wallet_jni_us=" + (System.nanoTime()-start)/1000);
                    System.out.write(result);
                    System.out.flush();
                }
                if (!Arrays.equals(request, new byte[3655])) throw new AssertionError();
            }
            byte[] request = input.clone();
            try {
                LinkedProver.proveUnsigned(request, new ByteArrayInputStream(new byte[14877962]));
                throw new AssertionError("accepted corrupt pack");
            } catch (IOException expected) {
                if (!Arrays.equals(request, new byte[3655])) throw new AssertionError();
            }
        } finally {
            Arrays.fill(input, (byte)0);
        }
    }
}
