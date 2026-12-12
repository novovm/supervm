# NOVOCHAT arm64 QA only

Use the offline AAR in the isolated NOVOCHAT variant in place of the corresponding org.novovm.wallet component. Never package two copies of WalletSdk or libnovovm_wallet.so. Leave UCA, L4 and their runtime untouched. Keep libnovovm_wallet.so unstripped for artifact matching. Keep the entire nov-k13-offline assets directory. Do not register this candidate for submission.

Place NovK13OfflineAcceptance.java in the QA source set. Call org.novovm.wallet.NovK13OfflineAcceptance.run(applicationContext, 100L) from a background worker while offline, preferably in a separate private QA process. It checks the runtime and parameters and exports to a new private no-backup directory. Only the transaction and local fee policy are returned on disk. Do not log keys, passphrases or payment contents. The local fee policy is for test replay only.

WalletSdk.exportK13OfflineCheck uses disposable native keys and a local test parent, one input, recipient, change and fee. Test amount range 50..50000 in integer units. No user balance, recipient selection or native asset admission. WalletSdk.verifyK13OfflineProof checks proof and signature only. This build has no activation or broadcast step.

Check.java is a command line ART regression caller, excluded from the app. Run export then verify in separate processes using the extracted classes.jar, native library and assets. Retain APK hash, both library hashes, parameter hash, transaction length, elapsed time, negative control and Windows replay results separately.
