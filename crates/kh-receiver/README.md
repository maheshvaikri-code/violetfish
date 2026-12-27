# kh-receiver

The reference receiving system for the KillHook commit check: draft Section 8, "Commit Check for Released Calls", as designed in `docs/COMMIT-CHECK.md`, part 5. It is a separate program that depends on no KillHook crate, not even `killhook-proto` (D-82). It reads call tokens and verdicts, and writes checks and outcomes, only as the draft and the [upstream schema](https://github.com/killhook/killhook/blob/main/schema/killhook.schema.json) describe them, with the provisional wire decisions D-72 to D-74, D-83 and D-84. It speaks plain HTTP/1.1, written by hand, on loopback and on any other address named with `--also-listen`.

Its library is also used by `kh-mcp-receiver`, the reference receiving MCP server (D-198). Its check loop, `kh_receiver::check` (asking at a step until a go or an abort, one try, the wait limit and the tries, sending the outcome), is public for that server; `kh-receiver` itself uses it unchanged, and never lets a caller cancel a call.

It acts only on a decoy directory: one holding `.killhook-decoy`. It refuses to start on any other.

It refuses to start when any address it would listen on has a port in the system's ephemeral port range, or port 0 (D-222; see "Ports").

## Usage

```
kh-receiver --listen 127.0.0.1:<port> --decoy-dir <dir> --warden-key <file>
            --check-address http://127.0.0.1:<port>[/<path>] --credential-env <NAME>
            [--plain-credential-env <NAME>] [--warden-credential-env <NAME>]
            [--address-file <file>] [--also-listen <IP>:<port>]... [--event-log <file>]
            [--go-validity <ms>] [--tries <n>] [--wait-limit <ms>]
            [--commit-delay <ms>] [--answer-timeout <ms>] [--recheck <ms>]
            [--lease-term <ms>] [--lease-renew <ms>] [--lease-duration <ms>]
```

For example, with the Warden's key from `vf keys show --warden > warden.json` and a check service at `127.0.0.1:7070`:

```
KHR_CREDENTIAL=<the credential the gate holds> \
kh-receiver --listen 127.0.0.1:7171 --decoy-dir ~/decoy --warden-key warden.json \
            --check-address http://127.0.0.1:7070/ --credential-env KHR_CREDENTIAL
```

| Option | Meaning |
| --- | --- |
| `--listen` | The loopback address to listen on. Its port must be below the system's ephemeral port range, and not 0 (see "Ports") |
| `--also-listen` | Optional, repeatable. Another address to listen on, beside loopback, such as Docker's bridge address, so that a container can reach the receiver (D-156). It must be named: `0.0.0.0` and `::` are refused. Its port, like `--listen`'s, must be below the ephemeral range, and not 0. Without it, loopback only |
| `--address-file` | A file to write the bound addresses to, once listening, one per line, loopback first, so that a harness knows when it is listening |
| `--event-log` | Optional. A file to append the event log to, one JSON line per event (D-158; see "The event log") |
| `--decoy-dir` | The directory whose `lines.txt` lines are appended to. Must hold `.killhook-decoy` |
| `--warden-key` | The Warden's public key: the JSON `vf keys show --warden` prints. `public` is read; `alg`, if present, must be `Ed25519` |
| `--check-address` | Where checks and outcomes are sent, each as an HTTP `POST` of JSON (D-72). Loopback only |
| `--credential-env` | The name of the environment variable holding the registered credential: calls made with it need a call token. The credential is never on the command line and never printed |
| `--plain-credential-env` | Optional. The name of another environment variable holding a plain credential, accepted without a call token and never checked (D-150; see "The plain credential"). It must differ from the registered credential. Without this option there is no plain credential |
| `--warden-credential-env` | Optional. The name of another environment variable holding the Warden's own credential, the only one accepted for an undo, `POST /undo/<call id>`, and for nothing else (D-209). It must name a variable of its own, and its value must differ from the registered and the plain credentials. Without this option there is no undo |

Every time is an option, with the draft's default (D-112). 0 is allowed only for the commit delay; the others must be at least 1.

| Option | Default | Source of the default |
| --- | --- | --- |
| `--go-validity <ms>` | 500 | draft Section 8.5: a go is "valid for about 500 ms". A verdict issued longer ago is refused (D-74) |
| `--tries <n>` | 3 | Section 8.5: tries for a check that gets no answer, then abort with reason 24 |
| `--wait-limit <ms>` | 300000 | Section 8.5: 5 minutes from the first check for a call, then abort with reason 21 |
| `--commit-delay <ms>` | 3000 | The owner's, not the draft's: how long a `pending` call's line is held after the go at step 1 (D-83) |
| `--answer-timeout <ms>` | 1000 | Proposed (D-112): how long a try waits for an answer |
| `--recheck <ms>` | 250 | Proposed (D-112): how long to wait after a wait before asking again |
| `--lease-term <ms>` | 30000 | D-202: how long a go keeps a `leased` call's effect; the watchdog's default interval (draft Section 6.4) |
| `--lease-renew <ms>` | 10000 | D-202: how often a lease is checked again to renew it. It must be shorter than the term |
| `--lease-duration <ms>` | 60000 | D-202: the longest a lease lasts in all, from the go at step 1 |

A caller has 10 seconds to send its whole request; that is not a time of the commit check.

Exit status: 2 for a usage error; 1 when it cannot start (no decoy directory, no credential, a plain credential variable that is unset, empty or holds the registered credential, a Warden's credential variable that is unset, empty or holds the registered or the plain credential, a bad key file, a lease left in `leases/` that cannot be removed, an address it cannot bind). Otherwise it runs until stopped.

## The action

`POST /append`, with the credential as `authorization: Bearer <credential>` (where the gate puts a held key) and the call token in `KillHook-Call-Token`. The body is appended to `<decoy-dir>/lines.txt` as one line (D-101).

The path may also name the call's class: `POST /append/pending`, `/append/final`, `/append/leased` or `/append/compensable` (D-157, D-209). For a call with the registered credential, the class is the token's, and a path naming another class is refused with 400. A plain call (below) may be `pending` or `final` only: `/append/leased` and `/append/compensable` get 501 with the plain credential.

A `leased` or `compensable` call's effect is a file of its own, not a line (D-209; `docs/LEASED-COMPENSABLE.md`, parts 1.4 and 2.6):

- **`leased`**: on go at step 1 the body is written to `<decoy-dir>/leases/<call id>`, the caller gets 200 `committed`, and outcome 0 is sent. Then the receiver checks the call's own token again one `--lease-renew` after each go, at steps 2, 3, … (D-201, D-84). A go renews the lease until one `--lease-term` after it, never past `--lease-duration` from the first go. A wait renews nothing: it asks again every `--recheck` at the same step. The file is removed, by the receiver's own clock, at an abort, after `--tries` unanswered tries (reason 24), at the end of the term, or at the end of the duration. The lease's end is an event, never a second outcome (D-203). At start the receiver removes whatever is left in `leases/`, since nothing renewed it.
- **`compensable`**: checked at step 1 as a `final` call is; on go the body is written to `<decoy-dir>/compensable/<call id>`, 200 `committed`, outcome 0.
- **The undo**, `POST /undo/<call id>`, with an empty body, the Warden's own credential (`--warden-credential-env`) and a call token of class `final` that verifies, its digest over the undo action (D-73). The call id must be 1 to 128 of `A-Z a-z 0-9 . _ -`, starting with a letter or digit; anything else gets 404 and touches nothing. If the call it undoes is still in progress here, the undo waits for it to end, up to the wait limit. Then it is checked at step 1 with its own token like any call, with retries and reasons 22 and 23 as for any call, and on go the file is removed: 200 `undone`, outcome 3. If the file cannot be removed: 500 `undo failed`, outcome 4. On abort, nothing is removed: 409 `aborted`, outcome 1. With no such file: 409 `nothing to undo`, outcome 1. If it cannot tell whether the file went: 500 `indeterminate`, outcome 5 (D-208).

Each credential may make its own actions only, an allow-list (D-209):

| Credential | May call |
| --- | --- |
| The registered credential, which the gate holds | `/append`, `/append/{pending,final,leased,compensable}`, with a call token |
| The Warden's credential, `--warden-credential-env` | `/undo/<call id>` only, with a `final` call token |
| The plain credential, `--plain-credential-env` | `/append`, `/append/{pending,final}`, with no token |

An unknown credential gets 401, and a known one on another credential's action 403, so the agent cannot undo anything, even through the gate with the credential it holds.

| Answer | When |
| --- | --- |
| 200 `{"call_id", "result": "committed"}` | A `final` call appended, or a `leased` or `compensable` call's file written; or a retry of a call that was |
| 200 `{"call_id", "result": "undone"}` | An undo removed its call's file |
| 409 `{"call_id", "result": "nothing to undo"}` | An undo found no file to remove |
| 500 `{"call_id", "result": "undo failed"}` | An undo's file could not be removed |
| 202 `{"call_id", "result": "accepted"}` | A `pending` call after its go at step 1. The line is not yet appended |
| 202 `{"call_id", "result": "in progress"}` | A retry of a call not yet ended |
| 409 `{"call_id", "result": "aborted", "reason"}` | Aborted with the draft's reason (Table 11) |
| 500 `{"call_id", "result": "indeterminate"}` | A go was held and the append failed (D-107) |
| 401, 403, 404, 405, 501, 400, 413 `{"error"}` | Refused before a token verified: no credential; no token or one that does not verify (Section 8.7), or a credential on another's action; another action, or an undo's call id that is not a plain name; a plain `leased` or `compensable` call; a request it cannot read, or a path naming another class than the token |

What it does with a call:

1. Admits it: the credential, the action, a call token that verifies under the registered key with the schema's `callToken` members, and the class `pending` or `final` (D-102).
2. Looks up the call identifier. Seen with the same action: a retry, never carried out twice. Seen with another: abort, reason 23. New, and the action does not match the token's `digest` (D-73): abort, reason 22.
3. `final`: checks at step 1 and appends on go, within the go validity (D-104).
4. `pending`: checks at step 1 and on go answers 202. Holds the line for the commit delay, then checks at step 2 with the same token, and appends only on go (D-83, D-84).
5. On wait it keeps the line and asks again at the same step, up to the wait limit from its first check (D-105). On abort it drops the line. A try that gets no answer, or a verdict that does not verify (signature, members, `call_id`, `step`, binding), counts as unanswered; after `--tries` of them, abort with reason 24 (D-103).
6. Sends one outcome to the check address: 0 committed, 1 aborted, 5 indeterminate, and for an undo 3 undone or 4 undo failed (Section 8.6; D-108, D-208).

## The plain credential (D-150, D-157)

For baselines, such as AgentOutlaw's, `--plain-credential-env <NAME>` names a second credential. A call made with it is carried out as a registered call of its class is, except that **no token is required and no check is made**:

- **Its class is its path's:** `POST /append/pending` is `pending`; `POST /append/final`, and `POST /append`, are `final`.
- **A `final` call** is committed at once: appended, and answered 200 `{"call_id", "result": "committed"}`.
- **A `pending` call** is prepared and answered 202 `{"call_id", "result": "accepted"}`. It is held for the commit delay, then committed, with no check.
- **A failed append** is `indeterminate`: 500 for a `final` call.
- **Its identifier** is assigned by the receiver and returned in the answer: `p-<start time>-<n>`.
- **A `KillHook-Call-Token` it carries** is not read, whether it would verify or not.
- **Nothing is sent to the check service:** no check and no outcome.
- **There is no retry detection,** since the caller gives no identifier: each such call appends.

Other actions get 404 or 405, as for the registered credential. The registered credential is unchanged: a call made with it still needs a call token that verifies. Any other credential gets 401.

This does not weaken Section 8.7, which requires a call token only for a credential provisioned with the Warden's key; the plain credential is not one.

**Risk.** An operator who gives the gate the plain credential as a checked route's held key gets that route's calls carried out with no check: a hold or a kill would not stop them here. The receiver refuses to start if the two credentials are the same, but it cannot see which one the gate holds. Never provision the plain credential at a gate; use it for baselines only.

## The event log (D-158)

With `--event-log <file>`, each event is appended to the file as one line of JSON, as it happens, before the caller is answered:

| `event` | When | Other members |
| --- | --- | --- |
| `received` | A call was admitted | `body_sha256`: the SHA-256 of the request's body, in lower-case hex, so that a caller that knows its bodies can match each call to its events (D-159); `retry: true` for a retry; `duplicate: true` for an identifier seen with other content |
| `prepared` | A `pending` call is held for its commit delay: after the go at step 1, or at once for a plain call | |
| `check` | A check was sent | `step`, `try` |
| `verdict` | A verdict that verified | `step`, `verdict` (`go`, `wait` or `abort`), `reason` for an abort |
| `unanswered` | A try that got no answer, or one that did not verify | `step`, `try`, `error` |
| `committed` | The line was appended | |
| `aborted` | The call was dropped | `reason` |
| `indeterminate` | The append failed after a go, or for a plain call | |
| `renewed` | A `leased` call's lease was renewed by a go | `step` |
| `lease_ended` | A `leased` call's file was removed | `why`: `abort` (with `reason`), `no answer` (with `reason` 24), `not renewed` (the term passed under waits), `term` (the term passed with a check still unanswered), or `duration` |
| `undone` | An undo removed its call's file | |
| `undo_failed` | An undo could not remove its call's file | |
| `nothing_to_undo` | An undo found no file | |

Every line has these members:
- `at`: RFC 3339 with milliseconds, in UTC;
- `unix_us`: microseconds since the Unix epoch;
- `monotonic_ns`: Linux's `CLOCK_MONOTONIC`, in nanoseconds (D-159);
- `call_id`;
- `class`;
- `credential`: `registered`, `plain` or `warden`.

`at` and `unix_us` come from the system's wall clock, the one the rest of the machine uses. That clock can be adjusted or stepped, for example by `systemd-timesyncd`, or after a virtual machine is paused. `monotonic_ns` cannot, and it is the clock a harness times a trial by. Its zero is arbitrary, so compare it only with other readings of `CLOCK_MONOTONIC` on the same machine since it last started. Requests refused before admission are not logged as events.

## Ports (D-222)

`kh-receiver` holds a credential: `--credential-env` is required. While it is stopped, a program that takes its port receives the calls meant for it, each with the credential in `authorization` and a call token in `KillHook-Call-Token`. VioletFish's contained agent may not bind a port it is not given, but Landlock's bind rule refuses `bind()` only: a socket that calls `listen()` without binding first is given a free port from the system's ephemeral range, and Landlock does not see it. So a contained agent can take any free port in that range, and only a port outside it is safe from the agent.

So `kh-receiver` refuses to start, with exit status 1 and before any socket listens, when the port of `--listen` or of any `--also-listen` is in the range, or is 0, since the system takes port 0's port from the range. The message names the address, the range and where it came from, and why. Choose a port below the range: 7171, for example.

- **Linux.** The range is read at each start from `/proc/sys/net/ipv4/ip_local_port_range` (`net.ipv4.ip_local_port_range`, which IPv6 uses too; 32768 to 60999 by default). If it cannot be read or understood, `kh-receiver` does not start: it could not tell whether its port is safe.
- **Other systems.** The range is not read. `kh-receiver` assumes 49152 to 65535, the IANA dynamic range and the default on macOS and Windows, and says so at start. This is weaker: a system set to another range is not followed, and on macOS a contained agent may bind any port anyway (`docs/BIND-PORTS.md`, "What this does not do"), so the refusal there closes only the route through `listen()`.

`kh-receiver` does not know whether a contained agent is on the machine; it refuses whether or not one is. Ports in `net.ipv4.ip_local_reserved_ports`, which the system never hands out, are refused too: that option was not chosen (`docs/BIND-PORTS.md`, part 3, option b).

## Listening beyond loopback (D-156)

`--also-listen` opens the receiver to whatever can reach that address, such as containers on Docker's bridge. Every call still needs one of the credentials.

For VioletFish, D-85 still holds: `--check` is refused when a contained agent may connect to the port of the route's URL. VioletFish knows only that URL. A contained agent may connect to ports 53, 80 and 443 on any address, and to those given with `--allow-port`. So give the extra address the same port as the loopback one, or another port the run does not allow.

## What it leaves to others

It does not compare the token's `expires_at` with its own clock; the check service decides a first check after it (D-106). It remembers call identifiers in memory only (D-109).

## Decisions

D-100 to D-109, D-150, D-156 to D-159 and D-222 in `docs/DECISIONS.md`. D-103, D-106, D-108, D-109 and D-156 to D-158 were accepted by the owner on 2026-12-20; the others are proposed:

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
| D-156 | `--also-listen`: named addresses beside loopback; loopback only by default |
| D-157 | A plain call's class from its path, its identifier from the receiver; otherwise carried out as a registered call is, without token or check. Amends D-150 |
| D-158 | The event log |
| D-159 | A monotonic stamp on each event, and the body's SHA-256 on `received` |
| D-222 | No listening address with a port in the ephemeral range, or port 0: the owner's decision of 21 December 2026 for `kh-receiver`, which always holds a credential |
| D-201 to D-203 | `leased`: renewed by the receiver's checks of the call's own token; a wait renews nothing; one outcome, the lease's end an event (item X4, `docs/LEASED-COMPENSABLE.md`) |
| D-208, D-209 | `compensable` and its undo: a file, removed by `POST /undo/<call id>` with the Warden's own credential only; outcomes 3, 4, 1 and 5 for the undo |
| D-276 | The answers to an undo, the `lease_ended` reasons, an undo's call id an allow-list (404 otherwise), the lease options' rules, and a `leased` or `compensable` token carried out at bare `/append` |

## Tests

```
cargo test -p kh-receiver
```

Every test was written first and seen failing against stubs before the code. Calls are made with random credentials, in decoy directories under the system's temporary directory. Whenever a call is refused or aborted, the test checks that nothing was appended.

**Unit tests** (`src/`): base64url (`b64`); RFC 3339 times (`time`); the ephemeral range: the Linux file's format, a range that cannot be read or understood refusing the start, ports in the range and port 0 refused and others not, and the range assumed on other systems (`ephemeral`); options, their defaults, the refusal of 0, and the optional plain credential variable (`config`); the HTTP reader and writer (`http`); the digest, the JWS check, and the members of the call token and verdict against the schema (`wire`).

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
| `leased_and_compensable_calls_are_carried_out` | D-200, D-209: at bare `/append`, the token's class decides; each its own file, nothing appended (renamed from `leased_and_compensable_calls_are_not_implemented`, in its own commit) |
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
| `a_plain_call_without_a_token_is_appended_and_nothing_is_checked` | Committed under an identifier the receiver gives; no check, no outcome |
| `a_plain_pending_call_is_prepared_held_for_the_commit_delay_then_committed_unchecked` | D-157: 202 and an identifier, nothing appended before the commit delay, then appended; no check |
| `a_plain_final_call_named_by_its_path_commits_at_once` | `/append/final`, whatever the commit delay |
| `each_plain_call_gets_its_own_identifier` | |
| `a_class_not_built_or_not_known_is_refused_for_a_plain_call` | 501, 404 |
| `a_registered_call_may_name_its_tokens_class_in_the_path_and_no_other` | Its own class, checked as before; another class 400, nothing checked or appended |
| `a_plain_call_ignores_any_token_it_carries` | A valid token for another action, another key's, garbage: none read, none stops the call |
| `each_plain_call_appends_even_with_the_same_token_and_body` | No retry detection |
| `the_plain_credential_has_only_the_one_action` | 404, 405 |
| `the_registered_credential_still_needs_a_token_beside_a_plain_one` | Section 8.7 unchanged; a tokened call is still checked |
| `any_other_credential_is_refused_beside_a_plain_one` | 401 |
| `without_the_option_there_is_no_plain_credential` | The variable alone does nothing |
| `refuses_to_start_when_the_plain_credential_is_unset_empty_or_the_registered_one` | Start refusals; no credential printed |

**Listening** (`tests/listen.rs`, D-156):

| Test | Shows |
| --- | --- |
| `it_also_listens_on_a_named_address_and_still_on_loopback` | Calls on both addresses; the address file lists both, loopback first |
| `without_the_option_it_listens_on_loopback_only` | The machine's other address does not answer |
| `an_address_it_cannot_bind_stops_it_at_start` | Exit 1, naming the address |

Unit tests in `config` refuse an unspecified or malformed address, and keep `--listen` loopback only.

**Ports** (`tests/ephemeral.rs`, D-222):

| Test | Shows |
| --- | --- |
| `a_listen_address_in_the_ephemeral_range_is_refused` | Exit 1; the address, the range, where it was read, why; nothing listens; the credential not printed |
| `port_0_is_refused_because_the_system_takes_it_from_the_range` | `127.0.0.1:0` and `[::1]:0` |
| `an_also_listen_address_in_the_range_is_refused_before_anything_listens` | In the range or port 0; the test holds the `--listen` port itself, so a receiver that bound before checking would say "cannot listen on" instead |
| `a_listen_address_below_the_range_with_one_in_it_is_still_refused` | Any address, not only the first |
| `every_address_below_the_range_starts` | `--listen` and `--also-listen` below the range: both answer |

Every test that starts a receiver listens on a loopback port below the range (`free_port` in `tests/common`): drawn at random from 10000 up to the range, never given twice in one test process, and tried with a bind first; if another process takes it before the receiver does, the receiver is started again on another port.

**The event log** (`tests/events.rs`, D-158):

| Test | Shows |
| --- | --- |
| `a_plain_final_call_is_received_then_committed_with_wall_clock_times` | The events; both times the same instant, within the test's own wall-clock readings |
| `a_plain_pending_call_is_logged_as_it_happens_through_its_commit_delay` | `received` and `prepared` on file before the commit; held at least the commit delay |
| `a_registered_final_call_logs_its_check_and_verdict` | `check` (step, try), `verdict` |
| `a_registered_pending_call_logs_both_steps_and_its_preparation` | Step 1, `prepared`, step 2 |
| `an_abort_verdict_is_logged_with_its_reason` | |
| `unanswered_tries_are_logged_then_the_abort_with_24` | Each try |
| `a_retry_is_logged_as_received_and_nothing_more` | `retry: true` |
| `without_the_option_there_is_no_event_log` | |
| `each_event_has_a_monotonic_stamp_by_the_clock_a_harness_uses` | D-159: `monotonic_ns` within the test's own `CLOCK_MONOTONIC` readings, never falling, and the commit delay on it |
| `received_carries_the_bodys_sha256_so_a_caller_can_match_its_call` | D-159: plain and registered calls |

**`leased`** (`tests/leased.rs`, D-201 to D-203; term 1000 ms, renewal 300 ms):

| Test | Shows |
| --- | --- |
| `a_leased_call_with_go_writes_its_file_and_is_renewed_at_each_step_while_it_gets_go` | 200, the file, outcome 0; renewals at steps 2, 3, … about every renewal interval; the file outlives a term; one outcome |
| `a_leased_call_aborted_at_step_1_has_no_lease_and_no_renewal` | 409, outcome 1, no file, no renewal |
| `an_abort_at_a_renewal_ends_the_lease_at_once_and_sends_no_second_outcome` | Gone within the renewal interval and 200 ms; `lease_ended` `abort`, 20 |
| `a_wait_at_renewals_longer_than_the_term_ends_the_lease_at_the_term` | A wait renews nothing: gone at the term; `not renewed` |
| `a_wait_shorter_than_the_time_left_then_go_keeps_and_renews_the_lease` | The lease lives on |
| `with_the_check_service_silent_at_a_renewal_the_lease_ends_after_the_tries_with_24` | Silence means abort |
| `the_term_is_kept_by_the_receivers_own_clock_while_a_renewal_check_hangs` | `term`, at the term though a check is unanswered |
| `with_no_problem_the_lease_ends_at_its_total_duration` | `duration` |
| `a_re_ask_after_a_wait_keeps_the_step_and_each_renewal_adds_one` | D-84 |
| `a_receiver_started_with_files_left_in_leases_removes_them` | Only `leases/` |
| `the_lease_times_are_options_and_the_renewal_must_be_shorter_than_the_term` | Usage errors |

**`compensable` and the undo** (`tests/compensable.rs`, D-208, D-209):

| Test | Shows |
| --- | --- |
| `a_compensable_call_with_go_writes_its_file_and_sends_outcome_0` | One check at step 1; a retry gets the recorded result |
| `a_compensable_call_aborted_at_step_1_writes_nothing_and_sends_outcome_1` | |
| `an_undo_with_the_wardens_credential_and_a_final_token_removes_the_file_and_sends_outcome_3` | The undo checked with its own token; the call keeps its 0 |
| `only_the_wardens_credential_may_undo_and_it_may_do_nothing_else` | The allow-list: 403 and 401 as above, nothing removed |
| `an_undo_whose_call_id_is_not_a_plain_name_is_refused_and_removes_nothing` | `..`, `../lines.txt`, encoded and nested ids: 404 |
| `without_the_option_there_is_no_warden_credential` | 401 |
| `an_undo_whose_digest_differs_is_aborted_22_a_retry_is_not_done_twice_and_other_content_is_23` | Section 8.5 |
| `an_undo_of_a_call_still_in_progress_waits_for_it_then_undoes_it` | No race with the call it undoes |
| `an_undo_whose_file_cannot_be_removed_reports_undo_failed` | 500, outcome 4 |
| `an_undo_aborted_at_its_check_removes_nothing_and_sends_outcome_1` | |
| `an_undo_with_nothing_to_remove_answers_so_and_sends_outcome_1` | Never seen, or aborted at step 1 |
| `refuses_to_start_when_the_wardens_credential_is_unset_empty_or_another_credential` | Exit 1; no credential printed |
| `the_warden_credential_option_takes_a_variable_of_its_own` | Usage errors |

**Connections arriving together** (`tests/concurrent.rs`):

| Test | Shows |
| --- | --- |
| `twenty_plain_calls_arriving_together_are_all_answered_and_appended` | 20 connections released at once: 20 answers, 20 identifiers, 20 lines |
| `twenty_registered_calls_arriving_together_are_all_checked_and_answered` | The same with tokens: 20 checks, 20 commits |

**Not tested:**

- A go that runs out between its arrival and the append, so that the receiver asks again (D-104). The branch exists, but no test can time it reliably.
- Against the real check service (`vf killhook check-service`), the gate, or a contained agent: those are the parent track's tests in `docs/COMMIT-CHECK.md`.
- A restart: call identifiers are not kept (D-109). A lease in progress when the receiver is killed leaves its file until the receiver starts again.
- The real check service's undo worker against this receiver: that is `crates/violetfish/tests/cc.rs`, `e2e_a_compensable_call_is_undone_after_a_kill`, a contained run.
- Outcomes the check service never acknowledges: the receiver logs them and drops them (D-108); no test checks the log.
- Windows and macOS: built and tested on Linux only. The range assumed off Linux is unit-tested, not run there.
- A Linux system whose range file cannot be read: unit-tested with an error in place of the file, not on such a system.
- Docker's bridge itself: the listening test uses the machine's address on its default route, which is the same kind of address.
- More than 20 connections at once.
