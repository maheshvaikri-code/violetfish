# Commit check test vectors

The records the commit check's two sides are tested against: the check
service in `killhookd` and the reference receiving system `kh-receiver`, which
uses no KillHook crate. Their only contract is the wire format: the upstream
schema at [killhook/killhook](https://github.com/killhook/killhook) and the
provisional decisions D-72 to D-74, D-83 and D-84 in `docs/DECISIONS.md`. See
`docs/COMMIT-CHECK.md`.

| File | What it holds |
| --- | --- |
| `warden-test-key.json` | A Warden key pair for tests only: `seed` (the Ed25519 secret, base64url) and `public`. Never registered anywhere real |
| `call-token-pending.json`, `call-token-final.json` | A call token: the `action` it stands for (method, target, body), its `payload`, and the compact JWS (`jws`) signed with the test key |
| `check.json` | A check for the pending call at step 1: the `record`, and the exact `body` sent, whose SHA-256 the verdicts bind to |
| `verdict-go.json`, `verdict-wait.json`, `verdict-abort-20.json` | A verdict of each kind answering that check: `payload` and `jws` |
| `outcome.json` | An outcome for the pending call, committed: the `record` and the exact `body` |

How they are made:

- **JWS**: compact form, header `{"alg":"Ed25519","kid":...,"typ":"killhook+jws"}`, as VioletFish signs orders.
- **Digest (D-73)**: SHA-256 over the method, a line feed, the request target as the receiving system receives it, a line feed, then the body; base64url without padding.
- **Binding (D-74)**: each verdict's `ext` member `dev.violetfish.check-binding` holds `check_sha256`, the SHA-256 of the exact check body (base64url, no padding), and `issued_at`.
- **Times** are fixed (19 December 2026), so the token's `expires_at` and the binding's `issued_at` are in the past: a test using them for timing sets its own clock or makes fresh records with the test key.

Each payload is checked against the upstream schema in `crates/violetfish/tests/cc.rs`. The files are made by code with a fixed seed, so they are the same each time; `cargo test -p killhookd --lib -- --ignored write_commit_check_vectors` writes them again, and a test fails if the files differ from what the code makes.
