import org.novovm.wallet.WalletSdk;
import java.nio.file.*;
class Check {
 public static void main(String[] args) throws Exception {
   long t=System.nanoTime();
   Path tx=Paths.get("halo2-k13.nvnpay"), fee=Paths.get("policy.bin");
   if(args[1].equals("export")){
    byte[][] out=WalletSdk.exportK13OfflineCheck(args[0],100);
    Files.write(tx,out[0]);Files.write(fee,out[1]);
    System.out.println("export_bytes="+out[0].length+" elapsed_ms="+(System.nanoTime()-t)/1000000);
   } else {
    byte[] bytes=Files.readAllBytes(tx),policy=Files.readAllBytes(fee);
    if(!WalletSdk.verifyK13OfflineProof(args[0],bytes,policy))throw new AssertionError();
    System.out.println("proof_verified_ms="+(System.nanoTime()-t)/1000000);
    bytes[bytes.length-1]^=1;
    if(WalletSdk.verifyK13OfflineProof(args[0],bytes,policy))throw new AssertionError();
    System.out.println("tamper_rejected=true");
   }
 }
}
