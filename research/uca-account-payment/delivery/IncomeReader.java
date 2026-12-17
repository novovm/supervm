// Test-only Android reader for fresh qualification keys. No intent or signing API.
import java.io.*;
import java.math.BigInteger;
import java.security.MessageDigest;
import android.util.Base64;

public final class IncomeReader {
    static BigInteger read(DataInputStream s,int size) throws IOException {
        byte[] b=new byte[size];
        s.readFully(b);
        return new BigInteger(1,b);
    }
    public static void main(String[] args) throws Exception {
        DataInputStream s=new DataInputStream(new ByteArrayInputStream(
            Base64.decode(new BufferedReader(new InputStreamReader(System.in)).readLine(),0)));
        BigInteger n=read(s,384),lambda=read(s,384);
        int count=s.readInt();
        if(n.bitLength()!=3072 || count<=0) throw new IOException();
        BigInteger m=n.multiply(n), mu=lambda.modInverse(n);
        MessageDigest digest=MessageDigest.getInstance("SHA-256");
        for(int i=0;i<count;i++){
            BigInteger c=read(s,768);
            if(c.signum()!=1||c.compareTo(m)>=0||!c.gcd(n).equals(BigInteger.ONE)) throw new IOException();
            long start=System.nanoTime();
            BigInteger[] pair=c.modPow(lambda,m).subtract(BigInteger.ONE).divideAndRemainder(n);
            BigInteger v=pair[0].multiply(mu).mod(n);
            if(pair[1].signum()!=0||v.bitLength()>128)throw new IOException();
            System.out.println((System.nanoTime()-start)/1000);
            byte[] b=v.toByteArray();
            for(int k=16;k>b.length;k--)digest.update((byte)0);
            digest.update(b,Math.max(0,b.length-16),Math.min(16,b.length));
        }
        if(s.read()!=-1)throw new IOException();
        System.out.println(Base64.encodeToString(digest.digest(),Base64.NO_WRAP));
    }
}
