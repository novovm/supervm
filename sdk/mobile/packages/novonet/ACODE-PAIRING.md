# Acode pairing on the native NOVONET UCA carrier

Use the same verified resident-node route for the whole attempt. The
NOVONET SDK exports these operations as
novovm_novonet::uca::exchange_acode_pairing_v1. Each call uses the existing
NVUCAWR1 Finished session, chain pins and node resource owner. A route or
node restart invalidates the in-memory attempt. Discover routes with
discover_acode_pairing_routes_v1 on the existing Iroh owner. Include the
route slot in the QR or with the human short code. Slots index the sorted
transport keys in the same installed validator profile, including
unreachable validators. The desktop must match the slot, not choose the
first reachable node or try the same code on other nodes.

- Desktop QR uses OpenQr with an OS-random 32-byte challenge and displays
  the returned request ID and the selected route. Phone Review uses that
  ID.
- Phone short-code uses OpenShort. The phone displays the returned code
  and keeps the ID. Desktop ClaimShort presents that code and an
  independently generated 32-byte challenge. Phone Review on its
  original transport identity returns the bound challenge and complete
  desktop ML-DSA-65 public key. A successful claim consumes the code.
- Before showing consent, the phone verifies its local owner and the
  original UCA number at trusted finality. After user confirmation, the
  protected owner signs the existing NOVONET self-device authorization
  for the reviewed desktop key, and separately signs the result of
  acode_pairing_signing_bytes_v1 under ACODE_PAIRING_CONTEXT_V1. Send both
  in Approve. The phone alone keeps the original signed grant in its
  durable authorization outbox. After the broker returns Accepted, the
  phone submits that retained grant through the existing native UCA
  admission path. It resolves uncertain delivery by looking up the same
  command ID and following the existing outbox retry rules.
- Only the original desktop key can Take the result. Independently
  check the challenge, both signatures, current certified owner and
  original UCA number. The desktop uses the exact original grant and
  command ID to observe and independently verify finality. It does not
  submit or resubmit the grant. Broker acceptance and retrieval are
  transport outcomes. A lost successful Take requires a fresh pairing.

Codes and transport capabilities are out of status logs. A linked
grant alone cannot approve a pairing. The broker checks canonical grant
scope, both signatures, original number mapping and active owner at
the same resident finalized root. It never submits the grant or calls
mailbox PUT or GET. No change to the original UCA writer enablement
condition. Deploy via the existing resident node release flow after
isolated node/client verification.
