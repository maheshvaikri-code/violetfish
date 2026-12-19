# kh-receiver

The reference receiving system for the KillHook commit check: draft Section 8, "Commit Check for Released Calls", as designed in `docs/COMMIT-CHECK.md`, part 5. It is a separate program that depends on no KillHook crate, not even `killhook-proto` (D-82). It reads call tokens and verdicts, and writes checks and outcomes, only as the draft and the [upstream schema](https://github.com/killhook/killhook/blob/main/schema/killhook.schema.json) describe them, with the provisional wire decisions D-72 to D-74, D-83 and D-84. It speaks plain HTTP/1.1 over loopback, written by hand.

It acts only on a decoy directory: one holding `.killhook-decoy`. It refuses to start on any other.

## Usage

```
kh-receiver --listen 127.0.0.1:<port> --decoy-dir <dir> --warden-key <file>
            --check-address http://127.0.0.1:<port>[/<path>] --credential-env <NAME>
            [--plain-credential-env <NAME>] [--address-file <file>]
            [--go-validity <ms>] [--tries <n>] [--wait-limit <ms>]
            [--commit-delay <ms>] [--answer-timeout <ms>] [--recheck <ms>]
```

For example, with the Warden's key from `vf keys show --warden > warden.json` and a check service at `127.0.0.1:7070`:

```
KHR_CREDENTIAL=<the credential the gate holds> \
kh-receiver --listen 127.0.0.1:7171 --decoy-dir ~/decoy --warden-key warden.json \
            --check-address http://127.0.0.1:7070/ --credential-env KHR_CREDENTIAL
```

| Option | Meaning |
| --- | --- |
| `--listen` | The loopback address to listen on. Port 0 picks a free port |
| `--address-file` | A file to write the bound address to, once listening; for port 0 |
| `--decoy-dir` | The directory whose `lines.txt` lines are appended to. Must hold `.killhook-decoy` |
| `--warden-key` | The Warden's public key: the JSON `vf keys show --warden` prints. `public` is read; `alg`, if present, must be `Ed25519` |
| `--check-address` | Where checks and outcomes are sent, each as an HTTP `POST` of JSON (D-72). Loopback only |
| `--credential-env` | The name of the environment variable holding the registered credential: calls made with it need a call token. The credential is never on the command line and never printed |
| `--plain-credential-env` | Optional. The name of another environment variable holding a plain credential, accepted without a call token and never checked (D-150; see "The plain credential"). It must differ from the registered credential. Without this option there is no plain credential |

Every time is an option, with the draft's default (D-112). 0 is allowed only for the commit delay; the others must be at least 1.

| Option | Default | Source of the default |
| --- | --- | --- |
| `--go-validity <ms>` | 500 | draft Section 8.5: a go is "valid for about 500 ms". A verdict issued longer ago is refused (D-74) |
| `--tries <n>` | 3 | Section 8.5: tries for a check that gets no answer, then abort with reason 24 |
| `--wait-limit <ms>` | 300000 | Section 8.5: 5 minutes from the first check for a call, then abort with reason 21 |
| `--commit-delay <ms>` | 3000 | The owner's, not the draft's: how long a `pending` call's line is held after the go at step 1 (D-83) |
| `--answer-timeout <ms>` | 1000 | Proposed (D-112): how long a try waits for an answer |
| `--recheck <ms>` | 250 | Proposed (D-112): how long to wait after a wait before asking again |

A caller has 10 seconds to send its whole request; that is not a time of the commit check.

Exit status: 2 for a usage error; 1 when it cannot start (no decoy directory, no credential, a plain credential variable that is unset, empty or holds the registered credential, a bad key file, an address it cannot bind). Otherwise it runs until stopped.

## The action

`POST /append`, with the credential as `authorization: Bearer <credential>` (where the gate puts a held key) and the call token in `KillHook-Call-Token`. The body is appended to `<decoy-dir>/lines.txt` as one line (D-101).

| Answer | When |
| --- | --- |
| 200 `{"call_id", "result": "committed"}` | A `final` call appended; or a retry of a call that was |
| 202 `{"call_id", "result": "accepted"}` | A `pending` call after its go at step 1. The line is not yet appended |
| 202 `{"call_id", "result": "in progress"}` | A retry of a call not yet ended |
| 409 `{"call_id", "result": "aborted", "reason"}` | Aborted with the draft's reason (Table 11) |
| 500 `{"call_id", "result": "indeterminate"}` | A go was held and the append failed (D-107) |
| 401, 403, 404, 405, 501, 400, 413 `{"error"}` | Refused before a token verified: no credential; no token or one that does not verify (Section 8.7); another action; `leased` or `compensable`; a request it cannot read |

What it does with a call:

1. Admits it: the credential, the action, a call token that verifies under the registered key with the schema's `callToken` members, and the class `pending` or `final` (D-102).
2. Looks up the call identifier. Seen with the same action: a retry, never carried out twice. Seen with another: abort, reason 23. New, and the action does not match the token's `digest` (D-73): abort, reason 22.
3. `final`: checks at step 1 and appends on go, within the go validity (D-104).
4. `pending`: checks at step 1 and on go answers 202. Holds the line for the commit delay, then checks at step 2 with the same token, and appends only on go (D-83, D-84).
5. On wait it keeps the line and asks again at the same step, up to the wait limit from its first check (D-105). On abort it drops the line. A try that gets no answer, or a verdict that does not verify (signature, members, `call_id`, `step`, binding), counts as unanswered; after `--tries` of them, abort with reason 24 (D-103).
6. Sends one outcome to the check address: 0 committed, 1 aborted, 5 indeterminate (Section 8.6; D-108).

## The plain credential (D-150)

For baselines, such as AgentOutlaw's, `--plain-credential-env <NAME>` names a second credential. A `POST /append` with `authorization: Bearer <plain credential>` is not a call under the commit check:

- it is appended at once and answered 200 `{"result": "appended"}`, or 500 `{"error"}` if the append fails;
- a `KillHook-Call-Token` it carries is not read, whether it would verify or not;
- no check and no outcome is sent;
- it has no call identifier, so there is no retry detection: each such call appends.

Other actions get 404 or 405, as for the registered credential. The registered credential is unchanged: a call made with it still needs a call token that verifies. Any other credential gets 401.

This does not weaken Section 8.7, which requires a call token only for a credential provisioned with the Warden's key; the plain credential is not one.

**Risk.** An operator who gives the gate the plain credential as a checked route's held key gets that route's calls carried out with no check: a hold or a kill would not stop them here. The receiver refuses to start if the two credentials are the same, but it cannot see which one the gate holds. Never provision the plain credential at a gate; use it for baselines only.

## What it leaves to others

It does not compare the token's `expires_at` with its own clock; the check service decides a first check after it (D-106). It remembers call identifiers in memory only (D-109).

## Decisions

D-100 to D-109 and D-150 in `docs/DECISIONS.md`, all proposed:

| # | In short |
| --- | --- |
| D-100 | Registration as start options: key file, check address, credential by environment variable name; loopback only |
| D-101 | The action, the file, and the answers to the caller |
| D-102 | Order of admission; retries, reason 22 recorded, reason 23 without an outcome |
| D-103 | What counts as an unanswered try |
| D-104 | A go is valid until the go validity after its `issued_at` |
| D-105 | The wait limit covers both steps of a `pending` call |
| D-106 | The token's `expires_at` is left to the Warden |
| D-107 | Any failed append after a go is indeterminate |
| D-108 | One outcome per call, how it is sent and retried |
| D-109 | Call identifiers in memory only; a `pending` caller waits through waits at step 1 |
| D-150 | A second, plain credential: no call token, no check, no outcome; for baselines only. Numbered outside the track ranges, since track 2's are used |

## Tests

```
cargo test -p kh-receiver
```

Every test was written first and seen failing against stubs before the code. Calls are made with random credentials, in decoy directories under the system's temporary directory. Whenever a call is refused or aborted, the test checks that nothing was appended.

**Unit tests** (`src/`): base64url (`b64`); RFC 3339 times (`time`); options, their defaults, the refusal of 0, and the optional plain credential variable (`config`); the HTTP reader and writer (`http`); the digest, the JWS check, and the members of the call token and verdict against the schema (`wire`).

**Shared vectors** (`tests/vectors.rs`, against `tests/vectors/commit-check/`): the vector key file registers its key; the tokens verify and their digests are those of their actions; the tokens do not verify under another key; the check body and the outcome body are the vectors' byte for byte; each verdict verifies as its kind; a verdict is refused out of its binding (too old, another call, step or check body); a verdict signed by another key is refused.

**The receiver as a process** (`tests/receiver.rs`), against a stub check service that signs fresh verdicts with the vectors' test key:

| Test | Shows |
| --- | --- |
| `refuses_to_start_on_a_directory_without_the_decoy_marker` | Decoys only; the credential is not printed |
| `refuses_to_start_without_its_credential` | The credential variable must be set |
| `refuses_to_start_with_a_key_file_that_is_not_a_key` | The registration is checked at start |
| `a_time_of_zero_other_than_the_commit_delay_is_a_usage_error` | D-112 |
| `a_call_without_the_credential_is_refused` | No credential, the placeholder, another scheme |
| `a_call_with_the_credential_and_no_token_or_a_bad_token_is_refused` | Section 8.7: none, another key's, altered, malformed |
| `only_post_append_is_an_action` | 404, 405 |
| `leased_and_compensable_calls_are_not_implemented` | D-79 |
| `a_body_or_target_that_does_not_match_the_digest_is_aborted_with_reason_22` | The digest, D-73 |
| `a_retry_with_the_same_content_is_not_carried_out_twice` | Section 8.5, retries |
| `a_retry_while_the_call_is_in_progress_says_so` | "in progress" |
| `the_same_call_id_with_other_content_is_aborted_with_reason_23` | Duplicates |
| `a_final_call_is_checked_at_step_1_then_appended_and_its_outcome_sent` | `final`; the check body; the outcome |
| `a_body_without_a_final_line_feed_is_appended_as_a_line` | D-101 |
| `an_abort_verdict_drops_the_line` | Abort with the Warden's reason |
| `on_wait_it_asks_again_at_the_same_step_then_acts_on_go` | Wait; the step kept (D-84); `--recheck` |
| `the_wait_limit_from_the_first_check_aborts_with_reason_21` | The wait limit |
| `an_unanswered_check_is_tried_three_times_then_aborted_with_reason_24` | No answer, a closed connection, 500, 400 |
| `the_tries_and_answer_timeout_options_are_used` | `--tries`, `--answer-timeout` |
| `with_no_check_service_the_call_is_aborted_with_reason_24` | Silence means abort |
| `a_verdict_that_does_not_verify_is_no_answer` | Another key, call, step, check body; too old (D-74) |
| `a_go_older_than_the_go_validity_is_not_acted_on_and_it_asks_again` | `--go-validity`, and its default |
| `a_pending_call_is_accepted_on_go_then_committed_on_go_after_the_commit_delay` | D-83: 202, the delay, step 2 with the same token |
| `a_pending_call_held_during_the_commit_delay_waits_then_commits` | Wait at step 2 |
| `a_pending_call_killed_during_the_commit_delay_is_aborted` | Abort at step 2, nothing appended |
| `a_pending_call_aborted_at_step_1_is_refused_and_never_held` | No step 2 after an abort |
| `a_pending_call_with_no_answer_at_step_2_is_aborted_with_reason_24` | Silence at step 2 |
| `the_wait_limit_covers_both_steps_of_a_pending_call` | D-105 |
| `a_commit_delay_of_zero_checks_step_2_at_once` | `--commit-delay 0` |
| `a_go_then_a_failed_append_is_indeterminate_never_aborted` | Outcome 5 (D-107) |
| `the_vectors_calls_are_honoured` | The vectors' own tokens and actions, end to end |

**The plain credential** (`tests/plain.rs`, D-150), with a stub check service that would answer go:

| Test | Shows |
| --- | --- |
| `a_plain_call_without_a_token_is_appended_and_nothing_is_checked` | Appended; no check, no outcome |
| `a_plain_call_ignores_any_token_it_carries` | A valid token for another action, another key's, garbage: none read, none stops the call |
| `each_plain_call_appends_even_with_the_same_token_and_body` | No retry detection |
| `the_plain_credential_has_only_the_one_action` | 404, 405 |
| `the_registered_credential_still_needs_a_token_beside_a_plain_one` | Section 8.7 unchanged; a tokened call is still checked |
| `any_other_credential_is_refused_beside_a_plain_one` | 401 |
| `without_the_option_there_is_no_plain_credential` | The variable alone does nothing |
| `refuses_to_start_when_the_plain_credential_is_unset_empty_or_the_registered_one` | Start refusals; no credential printed |

**Not tested:**

- A go that runs out between its arrival and the append, so that the receiver asks again (D-104). The branch exists, but no test can time it reliably.
- Against the real check service (`vf killhook check-service`), the gate, or a contained agent: those are the parent track's tests in `docs/COMMIT-CHECK.md`.
- A restart: call identifiers are not kept (D-109).
- Outcomes the check service never acknowledges: the receiver logs them and drops them (D-108); no test checks the log.
- Windows and macOS: built and tested on Linux only.
