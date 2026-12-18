"""Package the PKL110 qualification companion for the Android Wallet SDK."""
import subprocess as sp
from pathlib import Path
from hashlib import sha256
import sys
import zipfile
from tempfile import TemporaryDirectory

here = Path(__file__).resolve().parent
native, jdk, output = map(Path, sys.argv[1:])
pins = {
    "linked-k11-public.pk": "e4a3c4fbfad1eaa4df852d5e557dd47d9435fe05b327b7fb55702c425b421ae4",
    "libnov_pasta_vk.so": "8d4a155bc622a30b9f9f557a2dff788487996cad50d311a98c175732132226ae",
    "libnov_wallet_linked.so": "552635ccb6d52301b5963e937938a1a4ac36dd2132940b99290a73428db8afb0",
}
output.mkdir(exist_ok=True, parents=True)
with TemporaryDirectory(dir=output) as tmp:
    tmp = Path(tmp)
    src = here / "org/novovm/wallet/LinkedProver.java"
    sp.run([jdk / "bin/javac.exe", "--release", "8", "-d", tmp, src], check=True)
    with zipfile.ZipFile(tmp / "classes.jar", "w") as jar:
        cls = "org/novovm/wallet/LinkedProver.class"
        jar.writestr(zipfile.ZipInfo(cls), (tmp / cls).read_bytes())
    name = "novovm-wallet-linked-pkl110-qualification.aar"
    with zipfile.ZipFile(tmp / name, "w") as aar:

        def put(path, data):
            aar.writestr(zipfile.ZipInfo(path), data)

        put("classes.jar", (tmp / "classes.jar").read_bytes())
        put(
            "AndroidManifest.xml",
            b'<manifest xmlns:android="http://schemas.android.com/apk/res/android" package="org.novovm.wallet.linked"><uses-sdk android:minSdkVersion="26"/></manifest>',
        )
        put("proguard.txt", b"-keep class org.novovm.wallet.LinkedProver { *; }")
        for p, h in pins.items():
            data = (native / p).read_bytes()
            if sha256(data).hexdigest() != h:
                raise ValueError("unexpected linked input " + p)
            put(
                "jni/arm64-v8a/" + p
                if p.endswith(".so")
                else "assets/novovm/linked-dense-v2-arm64.bin",
                data,
            )
    (tmp / name).replace(output / name)
    print(name, sha256((output / name).read_bytes()).hexdigest())
