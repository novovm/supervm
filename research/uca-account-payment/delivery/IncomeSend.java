// Time only fresh public-key encryption. No secret key or transaction acceptance.
import android.util.Base64;
import java.io.*;
import java.util.concurrent.CompletableFuture;
import java.math.BigInteger;
import java.security.SecureRandom;

public final class IncomeSend {
    static BigInteger read(DataInputStream input, int len) throws Exception {
        byte[] buf=new byte[len];
        input.readFully(buf);
        return new BigInteger(1,buf);
    }
    static byte[] encrypt(BigInteger n, BigInteger amount, SecureRandom rng) {
        if(n.bitLength()!=3072 || !n.testBit(0) || amount.bitLength()>128)
            throw new IllegalArgumentException();
        BigInteger r;
        do {
            r=new BigInteger(n.bitLength(),rng);
        } while(r.signum()==0 || r.compareTo(n)>=0 || !r.gcd(n).equals(BigInteger.ONE));
        BigInteger mod=n.multiply(n);
        byte[] raw=r.modPow(n,mod).multiply(BigInteger.ONE.add(n.multiply(amount))).mod(mod).toByteArray();
        byte[] out=new byte[768];
        int len=Math.min(raw.length,out.length);
        System.arraycopy(raw,raw.length-len,out,out.length-len,len);
        return out;
    }
    public static void main(String[] args) throws Exception {
        String line=new BufferedReader(new InputStreamReader(System.in)).readLine();
        DataInputStream input=new DataInputStream(new ByteArrayInputStream(Base64.decode(line,0)));
        BigInteger a=read(input,384),b=read(input,384);
        BigInteger amount=read(input,16),fee=read(input,16);
        if(input.read()!=-1 || a.equals(b))throw new IOException();
        long start=System.nanoTime();
        SecureRandom rng=new SecureRandom();
        for(int i=0;i<2;i++){
            byte[] recipient, treasury;
            if (args.length==1 && "parallel".equals(args[0])) {
                CompletableFuture<byte[]> transfer=CompletableFuture.supplyAsync(
                    () -> encrypt(a,amount,rng));
                treasury=encrypt(b,fee,rng);
                recipient=transfer.join();
            } else {
                recipient=encrypt(a,amount,rng);
                treasury=encrypt(b,fee,rng);
            }
            System.out.println((System.nanoTime()-start)/1000);
            System.out.println(Base64.encodeToString(recipient,Base64.NO_WRAP));
            System.out.println(Base64.encodeToString(treasury,Base64.NO_WRAP));
            start=System.nanoTime();
        }
    }
}
