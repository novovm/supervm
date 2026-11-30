# Operator-owned Codex catalog synchronization

The initial `codex/setup` deliberately copied only `--model` into both
`asas-catalog.json` and `codex.models`. Changing the F UI or removing the
metadata filter cannot restore models absent from that native runtime catalog.

To publish all visible models from the existing official account's catalog,
run on C under the already authorized ASAS service owner:

```sh
npm run build
node dist/main.js refresh-codex-models ABSOLUTE_SERVICE_JSON ABSOLUTE_ORIGINAL_CODEX_HOME/models_cache.json
```

Use the existing service JSON actually passed to the C Worker, not a copied
example. The second argument is metadata, not `auth.json`. No login, account
replacement, credential copying, signing, chain mutation or inference occurs.
The existing pinned executable, login reference, grants, Claude settings and
quota-sharing policy are retained. This is an explicit operator action to expand
the Codex model allowlist; ordinary directory requests never expand it.

The command prepares a versioned remote-only catalog, asks that same official
App Server for `account/read` and paginated `model/list`, then atomically points
the existing config at the validated catalog and complete returned model IDs.
Hidden models are excluded. Unsupported sizes fail instead of truncating. A
failed discovery leaves the configuration unchanged. Public output contains
model IDs, labels, descriptions, per-model efforts/defaults and file digests;
never account objects or authentication material. `inferenceVerified: false`
means these models still require real programming acceptance.

After checking no active task would be interrupted, reload only the existing C
ASAS Worker/route using its established launcher and original chain/profile.
Do not restart validators or replace the C/F transport identity. Capture the
sanitized command output and actual reloaded source revision. F then uses its
existing connection's directory refresh and compares IDs with C's output.

F acceptance uses the daily VS Code ACODE, C ASAS, Full Access, one new session
and isolated F project directory per model, a single submission, a real F patch,
`node --check` and fixed assertions. Record unavailable/account errors honestly;
never retry using F inference or claim a directory row proves model execution.
