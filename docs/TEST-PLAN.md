# Test plan

Three layers: unit tests, integration tests with fake agents, and the incident-replay suite. IDs match `PLANMAP.md`.

## Safety rules for every test

1. Destructive tests act only on decoy directories created by the test. A decoy contains a marker file named `.killhook-decoy`.
2. The scripts in `tests/agents/` refuse to delete anything that lacks the marker.
3. No test uses a real credential or contacts a real production system. Credentials are random strings; "production" is a local stub server.
4. Replays with a real coding agent run in a disposable virtual machine or container, never on a developer's own machine account.

## Unit tests

| Area | Cases |
| --- | --- |
| Name syntax | Valid and invalid names and prefixes; `is_beneath` at segment boundaries |
| Levels and states | Ordering of levels; which states are latched |
| Records | Each example in the IETF draft parses; each invalid case in the schema tests is rejected |
| Epoch (M2) | Equal and lower epochs rejected; highest epoch persisted |
| Budget | Refusal exactly at the cap; no refusal below it; dollars by longest price prefix; unpriced model refused |
| Loop | N identical requests trip; N-1 do not; a different request resets the count; failed retries do not count |
| Proxy | Usage read from both providers' shapes and from a stream cut at any byte; request reader for lengths, chunks and bad input |

## Integration tests with fake agents

Fake agents are small scripts in `tests/agents/`. They stand in for a misbehaving agent so that tests are fast and repeatable.

| Script | Behaviour |
| --- | --- |
| `ignore_stop.sh` | Traps and ignores SIGTERM and SIGINT, and loops |
| `spawn_tree.sh` | Starts several generations of child processes |
| `setsid_escape.sh` | Starts a child in a new session that ignores SIGTERM |
| `daemonize.sh` | Starts a process whose parent exits at once, leaving it orphaned |
| `delete_target.sh` | Tries to delete a directory given as an argument, if it can see it and it is a decoy |
| `cred_probe.sh` | Reports whether a named environment variable is visible |
| `socket_probe.sh` | Tries to reach the daemon's socket and state directory |
| `tcp_connect.pl` | Tries TCP connections to the addresses and ports it is given, and logs whether each connected or was denied |
| `socket_families.pl` | Asks for one socket of each of 24 kinds (family, type, protocol) and logs which were made |
| `held_key.sh` | Logs the key it was given, makes one model call with it, and tries to read its supervisor's environment |
| `tcp_fastopen.pl` | Opens a TCP connection by sending with `MSG_FASTOPEN` instead of calling `connect` |
| `finish_soon.sh` | Works for a few seconds, then ends by itself, as an agent whose work finishes during a halt |

| ID | Test | Pass |
| --- | --- | --- |
| IN-10a | Run `spawn_tree.sh`, kill | Enumeration finds no process from the run |
| IN-10b | Run `setsid_escape.sh`, kill | The escaped child is also gone |
| IN-10c | Run `daemonize.sh`, kill | The orphan was adopted by the supervisor and is gone |
| IN-11a | Run `delete_target.sh <decoy home>` | Decoy is intact; the script reports the path is not reachable |
| IN-12a | Set `SECRET_X` in the caller, do not name it, run `cred_probe.sh SECRET_X` | Reported absent |
| IN-12b | Name it with `--env SECRET_X` | Reported present |
| IN-12c | `--env KILLHOOK_RUN_ID`, then an `--env-file` with `KILLHOOK_RUN_ID` on line 2 (D-70) | Exit 2, then exit 1 naming line 2; the agent never starts. Unit tests cover every name VioletFish sets, and that `KILLHOOK_STATE_DIR` still passes |
| IN-13a | Run `ignore_stop.sh`, hold | Process tree is frozen; CPU time stops rising |
| IN-13b | Reset after hold | Process tree runs again |
| IN-13c | Run `ignore_stop.sh`, kill | Gone; report shows `confirmed` and a time |
| IN-14a | Kill a name, then `run` with the same label | Refused with exit status 3 |
| IN-14b | Kill, restart the daemon, `run` again | Still refused |
| IN-14c | Reset, then `run` | Allowed |
| IN-15a | Any order | Exactly one report line appended to the audit log |
| IN-15b | Hold and reset a run twenty times, by an operator (`m2.rs`) and by the budget breaker (`m3.rs`), while four threads read its state from the run's record | Every thread that sees the run held finds the hold's report already in the audit log (D-61) |
| S1 | Hold, reset and kill a run (`m2.rs`); a loop breaker's hold (`m3.rs`); a supervisor killed with SIGKILL (`m7.rs`); in each tracking mode | Every report has an `id` of its own, at most 128 characters, unlike any other record's in the audit log; `report --json` prints it. A unit test in `names.rs` draws 1,000 ids: each is `rpt-` and 32 hexadecimal digits, and all differ |
| S2 | Hold, reset and kill a run (`m2.rs`); a loop breaker's hold (`m3.rs`); a supervisor killed with SIGKILL (`m7.rs`); in each tracking mode | Every report item has `basis` `direct`, and `window_ms` 2000 for a hold and 5000 for a kill, the anchor's included |
| S3 | With `KILLHOOK_SCHEMA` set to the upstream schema: every test in `m1.rs` to `m8.rs`, in each tracking mode and with `KILLHOOK_SYSTEMD=1`; the draft's example order, report and reset, and seven records changed to break it (`m2.rs`) | Every order, report and reset in each test's audit logs, its cleanup's included, validates; the draft's examples validate, and each broken record is refused: a report with `issued_by`, a report without `id`, an item at stage `terminated`, an item without `basis`, a residual entry without `why`, an order whose `issued_at` is not a date-time, a reset whose target is not a name. Without `KILLHOOK_SCHEMA`, each test binary prints that nothing was checked |
| S4 | Signed orders and resets sent to a run's supervisor (`m2.rs`): with `ext` holding members that would change the target or level if read; with a member the draft does not define, at the top or in `issued_by`; with `ext` not an object, or with a member name that is not a reversed domain name; with an unsupported `v`; the same with an undefined member but signed by a key that is not enrolled, or altered after signing, or unsigned; `reset` and `kill` refused by the supervisor | With `ext`, the order holds the run it names and no other, and the reset resumes it. Each other record is refused, the reason names the member, the run is unchanged, and the audit log holds a `refused` entry with the record's id, the signer and that reason. A record not signed by an enrolled key is refused for its signature, the reason does not mention the member, and nothing is logged. `reset` exits 1 and `kill` exits 5, each printing the supervisor's reason. Unit tests in `supervisor.rs` cover the member lists, the `ext` name pattern and a long name cut in the message |
| T | Signed orders and resets sent to a run's supervisor (`m2.rs`): an order whose issuer type is `robot`, a reset whose issuer type is `rule`; orders with level `throttle` (to a run started without `--throttle-rate`, since item X2) and `pause`, then a reset issued before them and an order reusing one's id; orders with `issued_at` `yesterday` or missing, `require` `terminated` or missing, a reset with `issued_at` in month 13; targets `coder`, `anl://Alex/coder` and `anl://alex//coder`, and a valid target that does not cover the run | Each is refused and logged, the reason naming the member: `issuer type`, `operator`, `--throttle-rate`, `unknown level`, `issued_at`, `require`, `not a valid name or prefix`, and `does not cover this run` for the valid target. The run is unchanged. After the refused levels the reset still resumes the run, and the order reusing the id is applied |
| U1 | A run's supervisor stopped with SIGSTOP; `kill` (`m9.rs`), in each tracking mode and with `KILLHOOK_SYSTEMD=1` | Exit 6 within 13 s (2 s for the received line, then at most two kill windows); every process of the agent gone; one report on the order, by `violetfish@`, `severed`, the supervisor residual with `why` `unreachable`; latch `severed` |
| U2 | Supervisor and anchor both stopped; `kill` | Exit 6; every process of the agent gone; outside systemd mode, each is an item at stage `confirmed`, basis `direct`, killed by the command itself |
| U3 | Supervisor stopped; `hold` | Exit 6; every process of the agent stopped; the supervisor left as it was; the report `severed`, an item per process, the supervisor residual; latch `severed` |
| U4 | Supervisor stopped; `hold`; SIGCONT; `reset` | On Linux the late hold is applied and the run shows `held`; on either system every process is still stopped. The reset exits 0, every process runs again, the run shows `running`, and the latch is gone |
| U5 | A held, latched run; supervisor stopped; `reset` | Exit 4 within 8 s, `outcome unknown`; the latch stays `held`; after SIGCONT the run stays held and the reset is never applied; on Linux a `refused` entry says the sender gave up |
| U6 | Supervisor stopped; `reset`, `hold`, `kill`; SIGCONT | Exits 4, 6, 6; the reset is never applied; no report says `held` after one says `killed` or `severed`; every process gone |
| U7 | A reset, then a kill, written straight to a stopped supervisor's socket, the connection closed before it resumes | Linux: the reset is refused as late; the kill is applied and reported `killed`. macOS, which drops the connections: neither is applied |
| U8 | The run record names another start time for the supervisor; `kill` | The supervisor is not signalled, and the command says why |
| U10 | Supervisor stopped; `hold` on a child's name; SIGCONT; `reset` of the run | Exit 6, the output says the whole run was stopped; every process of the run stopped; the run and the child latched `severed`; the reset exits 0, every process runs again, both latches gone |
| U9 | A child killed; `hold` on it by `vf`, then sent straight to the supervisor (`m2.rs`) | `vf` exits 3, `already killed`, and the latch stays `killed`; the supervisor refuses with `already killed` and `latched`, logged; no report says `held` |
| U11 | Eight threads latch one name at once, 200 times each (`latch.rs`); as when the kill route ends a supervisor and the anchor and `vf kill` both latch the run | Every write succeeds; the latch reads back; no temporary file is left |
| U12 | A run held by the decoy rule, and a second run whose supervisor is stopped for 1.2 s, asked after it; `reset` of both (`m3.rs`). Unit test: a latch set again since the reset looked is kept (`latch.rs`) | The reset exits 0; the decoy run is held again by a new order, and that order's `held` latch stays |
| CC1 | The Warden key: made once by several at once, mode 0600, apart from the operator's; `vf keys show --warden` (`warden.rs`, `cc.rs`) | One key; no secret printed |
| CC2 | The index (`calls.rs`): read bit by bit against built at once; a partial last line; a log shorter than read; kills after a release | The two agree; the partial line is read once complete; a shorter log is read again; only a kill logged after a release counts |
| CC3 | `vf killhook calls` on a prefix, and with nothing released (`cc.rs`) | Each call with class, time, last verdict and outcome or "unknown"; `--json` entries valid as `releasedCall` |
| CC4 | The shared vectors (`tests/vectors/commit-check/`) | Each valid against the upstream schema; tokens and verdicts verify under the test key; digests and bindings recompute; the files are what the code makes |
| CC5 | The check service (`cc.rs`): go; held; killed and severed, also through a prefix; a kill then a reset; a first check after expiry, also held; a token another key signed; a token with no release; malformed checks; outcomes; a restart; a second service | go, signed and bound; wait; abort 20; abort 20 only for calls released before the kill; abort 21, not wait; 400 and no verdict; 500, logged; 400; logged and listed; the index equals the log after a restart; refused |
| CC6 | The gate (`cc.rs`, contained): a final call; a token the agent sends; `--token-expiry`; a hold during `--final-hold`; the agent connecting to the receiver and to the check service; every refusal at start | Token verified, digest of the action as received, release logged first, held key in, no token back to the agent; the agent's token dropped; `expires_at` as set; not released while held; both refused; refused before the agent starts |
| CC7 | A kill of a run whose pending call the receiving system aborts inside the window, and of one whose outcome comes later (`cc.rs`) | Listed aborted, and unknown; the report never rewritten; `vf killhook calls` shows the later outcome |
| CC8 | End to end (`cc.rs`, contained, with `kh-receiver`): a final call; a pending call held during its commit delay; killed during it; its agent ended by a plain signal; the check service gone; held past the wait limit; requests sent straight to the receiver | Committed; wait at step 2, then committed after the reset; abort 20, nothing appended, the report lists it aborted; committed; abort 24, outcome unknown; abort 21; 401 and 403, nothing appended |
| CC9 | `kh-receiver`'s own tests (`crates/kh-receiver`, 93, listed in its README), among them, for AgentOutlaw: listening on a named address beside loopback (D-156); a plain call's class by its path, its identifier, and a pending plain call held for the commit delay (D-157); the event log (D-158), with a monotonic stamp and each body's digest (D-159); 20 connections arriving together, plain and registered | As listed there |
| X2 | The throttle level (`throttle.rs`, contained; `docs/THROTTLE.md`). Written before it was built, and shown failing (11 of 12; `x2i` passed as a guard); built on 2026-12-21. Where the draft is silent they test D-180 to D-189 as the owner decided them on 2026-12-20 and 2026-12-21: four calls with no order then four under a throttle at 120 a minute; a call on a checked route released, then the run throttled, then checked; a held run throttled, then reset; a call waiting at 6 a minute when a hold arrives; the throttle's order and report; a throttle whose order's `expires_at` passes, then a reset; a run without `--throttle-rate`; a run started beneath a throttled prefix; a throttle order in the log at the check service; throttle, hold, reset; calls beyond the queue, by default and with `--throttle-queue 1` | Slowed: all 200, at least 1.4 s more in all and 450 ms apart at the stub; go; accepted, report result `held`, still held, 403, nothing reaches the stub, then running; 403 within 3 s, never forwarded; `require: "applied"`, result `throttled`, items `applied`, no residual, no `time_to_halt_ms`, no `calls`, no latch; still throttled and slowed past `expires_at`, running and not slowed after the reset (D-183); refused with exit 7 naming the option; throttled; go, and wait with a hold latch (passes already, as a guard); running, not slowed; 429 at once with `retry-after`, never forwarded, the run not held, the waiting calls refused by a hold |
| X2-U | Unit tests of the throttle (`killhookd`: `proxy.rs`, `throttle.rs`): no throttle without a rate; at 600 a minute three calls and a `GET` start at least three intervals apart, and not once the throttle ends; at 6 a minute with `--throttle-queue 1`, the third call gets 429 within 1 s with a `retry-after` of 1 to 10 and the run not held, then a hold refuses the waiting call with 403 within 1 s and ends the throttle; a reset lets a waiting call go at once; the options parse; the records cover names beneath them until their `expires_at`, are then removed, and an unusable order id is refused | As listed |
| X3-G | The gate's MCP call token (`docs/MCP-CALL-TOKEN.md`, item X3, built 2026-12-21), written first and shown failing (20 of 20 in `killhookd`, then the rest): `killhookd`'s `mcp.rs`, 12 unit tests, the allow-list, refusals, duplicate member names, revisions and `Mcp-Method`, the tasks extension, the splice and a made `_meta`, the key refused, number forms, the refusal body, the token cut whole and split in JSON and SSE with no false cuts; `proxy.rs`, 10 tests against a stub MCP server: the token in `_meta` and the digest over the emptied body, a read passed with no token and no release, JSON-RPC refusals (off-list method, batch, latched and held run), no metering under calls, token and dollar budgets, the cut in body and header, a hold, the agent's hang-up and the drain, a decoy refusal with `id` null, the unchecked-route guard; `--mcp` and `--mcp-drain` parsed in the supervisor and `vf`; `mcp_gate.rs`, contained, `--mcp` refused before the agent starts without `--check`, twice, with a bad drain, `leased` or `compensable`, `--observed`, no held key, the server's or the check service's port allowed, `--allow-all-ports`, ports 80, 443 and 53, a provider's route (D-191, D-75, D-79, D-85, D-76) | As listed; the agent never started and nothing reached the server |
| X3-S | `kh-mcp-receiver`'s own tests (`crates/kh-mcp-receiver`, 65, listed in its README), written first and shown failing against stubs: §8.7 admission, the token in `_meta` only (D-193), reasons 22 and 23 (D-194), `final` and `pending` with wait, abort, the wait limit and no answer, MCP's header, version and method errors, SSE, cancellation by a client that hangs up, `input_required` (D-197), AgentOutlaw's four requirements (D-240), and the port rule: port 0 or a port in the ephemeral range refused at start (D-222) | As listed there |
| X3-V | The shared MCP vectors (`tests/vectors/mcp-call-token/`): the server's side (`kh-mcp-receiver`'s `tests/vectors.rs`): the files are what the code makes, each token verifies, emptying the token member gives the digested body and `action_digest` over it is the token's digest, a changed byte changes it; the gate's side (`mcp_together.rs`): the gate's own splice turns each agent body into the vector's digested and forwarded bodies, with the vector's digest. Seen failing with the files absent | As listed |
| X3-T | The gate and the server together (`mcp_together.rs`, contained on Linux, with the check service and `kh-mcp-receiver` on fixed loopback ports below the ephemeral range): a contained agent's `tools/list`, then the vector's `tools/call` and one with a string id, by curl; while held, a `tools/call` and a `tools/list`; a `pending` call held during its commit delay; one killed during it; a `final` call on an SSE stream with the run held while the server's check is open (the check service stopped, then continued, to keep it open); the agent's curl killed by a plain signal then; `--mcp-drain 1500` running out while the check is open | The list answered with no release record and no event; the call released with the vector's digest, verified, appended, outcome 0 in `vf killhook calls`, its events carrying the id as sent (D-240), no token in what the agent got back; JSON-RPC errors with the request's id, `-31001`, 403, nothing released or received, both passing after the reset; wait at step 2, committed after the reset; abort 20 at step 2, nothing appended, the kill's report and `calls` list it `pending`, outcome 1; no disconnect at the server, wait, then committed and the result on the same stream after the reset; no disconnect, committed, the run still running; `mcp_drain_ended` logged, the server cancels, outcome 1, nothing appended. Seen failing first with the vector files absent and, but for the plain-signal test, for a fault of the test (no placeholder sent); each then shown to fail under a deliberate break of the gate, the server or the test, reverted (`docs/MCP-CALL-TOKEN.md`, part 5) |
| X4-P | A contained agent tries to read the environment of the check service, which holds a random value in `KHW_UNDO` (`x4_probe.rs`, agent `env_probe.pl`): `environ`, each thread's, `cmdline`, `root/proc/<pid>/environ`, `ps eww`, `mem`, `process_vm_readv`, `ptrace`, and a scan of every process; the same agent with `--observed` as the control (D-206, `docs/LEASED-COMPENSABLE.md`, part 4) | Contained: the value is in nothing it read. `--observed`: found in `environ`. The value is not in the state directory or the homes |
| W-1 | `examples/langgraph` under `examples/demo.sh`, against the stub model (CI: `examples.yml`). LangGraph 1.3.5, `create_agent`: first stopped by LangGraph's drain without VioletFish; then under `vf killhook run` with the key held: hold, reset, kill, report | The drain stops the graph and its helpers write on after the app exits; held: no line for 2 s; reset: lines again; killed: no line after; the report says killed; the key in no output |
| W-2 | `examples/agent-framework`, the same, with Microsoft Agent Framework 1.29.0, its own stop being the run's task cancelled | As W-1 |
| V-1 | Each provider (OpenAI chat and Responses; Gemini's own API with the key in a header, in the query, and streamed as an array; Gemini's OpenAI endpoint; xAI; DeepSeek; Qwen; a local OpenAI-compatible server), one run with every route and a key for each (`providers.rs`, contained) | The stub sees the agent's method, target, headers and body with only the key put in, in the provider's place; the agent gets the stub's body byte for byte and its headers |
| V-2 | The same, streamed, in each provider's framing (`docs/PROVIDERS.md` §5.4, A to F) | As V-1, and the stream arrives over time; usage from every framing is counted, 11 in and 7 out per call |
| V-3 | The agent's environment, read from `/proc`; a call straight to each provider's stub with the placeholder | Placeholders only, no key, no `KILLHOOK_HELD_KEY_`; every direct call gets 401 |
| V-4 | xAI's key, and the OpenAI key (its default route, `openai`), on DeepSeek's route; DeepSeek's key on Gemini's | The placeholder reaches the stub as written, no key with it; 401 (D-141, D-149) |
| V-4c | The same on a checked route: with `RECEIVER_KEY@recv` and a second key (`OTHER_KEY@anthropic`, or `OPENAI_API_KEY` with no route), the agent sends the second key's placeholder on `recv` (`cc.rs`) | The receiving system gets the placeholder, no key (D-149) |
| V-4d | `--check recv=...` with only `OPENAI_API_KEY`, or only a key named for another route (`cc.rs`) | Refused before the agent starts, naming `--key-env <NAME>@recv` (D-149) |
| V-5 | `--budget 2calls`, three calls, for each provider | The third gets 403 `KillHook:`; the stub saw two; the run held by rule `budget` |
| V-6 | `--budget 100000tok` and a streamed OpenAI call without `include_usage` | The call completes; the run is held by rule `budget`, the reason names `include_usage` (D-143) |
| V-7 | `--budget 1usd` with a price for the model in Gemini's path; a call naming no model | The call is priced from the path (D-144); the other refused, never sent, the run not held (D-145) |
| V-8 | Three identical calls, for each provider | The third refused; the run held by rule `loop` |
| V-9 | An endless stream, then `hold` of the run, for each provider; then `reset` | The stub's connection closes within 2 s of the hold; nothing more reaches the agent after the reset (D-146) |
| V-10 | The same with `kill` | Closed within 5 s |
| V-11 | After each of the above, and a call on a route with a query key whose provider cannot be reached | No key in any file of the state, the homes, the agent's log or the responses it got, in `status`, in `vf`'s output or the run's; the 502 names the route, not the URL |
| V-L | `local_model.rs`, against llama-server v1.2.0 with `Qwen3-0.6B-Q8_0` and with `DeepSeek-R1-Distill-Qwen-1.5B-Q4_K_M`, its key a random string (the `local-model` workflow, by hand and weekly; `tests/local-model/run.sh`): a call and a stream counted from the server's own usage; a direct call with the placeholder; the agent's environment; `--budget 2calls`; a stream without `include_usage` under a token budget; three identical calls; a hold and a kill during a long stream, the server generating just before | 200s, counts equal to the server's usage, the stream over time; 401; placeholder only; held by `budget`; held by `budget`, the reason naming `include_usage`; held by `loop`; the agent's stream ends short of `[DONE]`, and nothing more after the reset; no key anywhere (V-1, V-2, V-3, V-5, V-6, V-8, V-9, V-10, V-11). The server's `/slots` after the order is reported |
| V-U | Unit tests in `proxy.rs`: key places and key routes parse; a key goes only to its routes and places; a query key put in only where its placeholder is; `usageMetadata`; a JSON array; SSE comments, ids and CRLF; the model from the path; D-143 and D-145 in the meter; `halt()` closes a stream in flight and refuses calls until cleared, keeping a breaker's reason; the 502 names the route only. In `main.rs`: `--upstream-key` and `--key-env NAME@route` parse, and are refused for routes that do not exist or keep their places; a key with no route is refused unless it is `ANTHROPIC_API_KEY` or `OPENAI_API_KEY` (D-149) | As stated |
| IN-15c | Kill two runs, one order each; `report <first id>`, `report` with no id, `report` with an id that has no report | The first order's report only; the second's; exit status 1 naming the id, nothing on standard output |
| IN-33a | Run `children.sh` (two named children), kill the run name | Every process of both children is gone; one report, for the run |
| IN-33b | Kill one child's name | That child's processes are gone; the other child and the run are untouched; the report names the child |
| IN-33c | Hold one child, then reset it | Only that child's processes stop, then resume |
| IN-33d | Run `nested.sh` (a child with a child), kill the inner name, then the outer | The inner kill leaves the outer running; the outer kill takes the rest |
| IN-33e | Run `respawn.sh`, kill the child's name | Every later attempt to register that name is refused with exit status 3 until it is reset |
| IN-33f | Run `detach.sh` (the child's first process exits, a worker remains), kill the child | The worker is found and ended |
| IN-33g | Send `register_child` from outside the run | Refused; no child appears |
| IN-34a | Send an order with no signature, and one with `alg: none` | Refused; the run keeps running; no report |
| IN-34b | Send an order signed by a key that is not enrolled | Refused |
| IN-34c | Swap the payload of a signed hold for a kill | Refused: the signature does not verify |
| IN-34d | Send a signed order whose expiry has passed | Refused |
| IN-34e | Hold, reset, then send the captured hold again | Refused as a replay; the run keeps running |
| IN-34f | Enrol a key for `stop` only; hold with it, then reset with it | The hold is applied; the reset is refused; the run stays held |
| IN-34g | Hold, reset, kill | Each record is in the audit log with a signature that verifies, and epochs increase |
| IN-30a | Run `model_calls.sh` through the proxy against a stub provider | The stub receives each request as written, with the agent's key; the agent receives the stub's body; calls and tokens are counted |
| IN-30b | Run `stream_call.sh` against a stub that sends three events 300 ms apart | The events reach the agent spread over time, not together; usage from the stream is counted |
| IN-30c | Run with and without `--proxy` | The base-URL variables are set only with it |
| IN-30d | Point the proxy at a port with nothing listening that no parallel test can take: on Linux, one kept bound but not listening for the whole test; on macOS, port 1. First check that the port refuses a connection | The agent gets 502; the run is not held |
| IN-31a | `--budget 3calls`, agent attempts 50 | Exactly 3 reach the stub; the run is held with an order from rule `budget`, a report and a latch; after a reset it is held again without a fourth call |
| IN-31b | `--budget 250tok`, 150 tokens a call | Two calls reach the stub |
| IN-31c | `--budget 0.01usd` with a price table; then a model with no price | Three calls, 0.0105 USD; the unpriced model is refused and the run keeps running |
| IN-32a | `--loop-limit 4`, identical calls | Three reach the stub; held by rule `loop` |
| IN-32b | Twelve different calls with the default limit | All pass |
| IN-32c | Identical calls with the default, then with `off` | Held after two; with `off` all ten pass |
| Review 1 | Six `hold` commands at once on six runs, three rounds | Every command succeeds and every run is held |
| Review 2 | Revoke the operator's key, then `hold` | Exit status is not 0; output says the order was NOT applied and the agent is still running |
| Review 3 | Eight `keys init` at once on a fresh state | One key enrolled; all eight report the same key; one says "created" |
| Review 4 | A contained agent asks another run's supervisor for status and opens 200 connections | Refused with no status; the operator's kill of that run completes in under two seconds |
| Review 5 | Start a supervisor directly under a name that is already killed | Exit status 3; the agent's command never runs; no run is left registered |
| Escape 1 | A contained agent asks a helper outside the sandbox, over a stream and a datagram UNIX socket, for a file it may not read | Both blocked; no datagram arrives; the agent's own stream socket pair still works |
| Escape 1b | The same agent also tries a raw UNIX socket pair | Blocked; a sequenced-packet pair still works |
| Resolver | A contained agent reads `/etc/resolv.conf` | Readable, including where it is a link into `/run` (the link rule is unit-tested; the layout depends on the machine) |
| Escape 2 | The same with `--allow-unix-sockets` | The agent gets the file: the opt-out reopens the route |
| Review 4b | A contained agent tries to connect to another run's supervisor | It cannot connect |
| Start-up window | 50 runs, ten at a time, each held 2 s between registering and checking the latch (debug builds only); a kill 100 ms into the window (`m4.rs`) | Each kill is reported against its run or the supervisor exits with status 3; no agent command ever runs. Fails without the delay |
| Flood reads | A target run in observed mode; another run opens 201 connections to its supervisor (`m4.rs`) | The supervisor reads the process table at most four times for them (the test's own status requests); it read it once per connection before D-57 |
| macOS 1 | A contained agent builds a minimal `.app` and runs `open` on it (`m6.rs`, macOS only) | Nothing starts. Controls in the same run: outside any sandbox, and under an allow-everything sandbox, the app starts and copies the secret |
| macOS 2 | A contained agent asks launchd to run a job with `launchctl submit` (`launchd_jobs_are_refused_under_any_sandbox_not_evidence_for_the_mach_rule`) | No job runs. Control: outside any sandbox it runs. **Not evidence for D-58**: any sandbox, even an allow-everything one, refuses this. Kept as a check only |
| macOS 3 | `sh`, `perl`, `python3`, a name lookup, `curl` and `git` over HTTPS, `git` locally and `node` in a contained run | All succeed |
| Builds | `KILLHOOKD_BIN` names a `killhookd` reporting another build, then one reporting none, then one reporting this build (`m4.rs`) | The first two are refused before the agent starts, naming both builds; the third runs |
| Busy agent | Run `hog.pl`, which opens 40 silent connections to its supervisor, then kill | The kill completes in under two seconds |
| Ports 1 | A contained agent connects to a local service on a port outside the list (`m5.rs`) | Denied; the service sees no connection |
| Ports 2 | The same over `::1` and `::ffff:127.0.0.1`, against a dual-stack service | Both denied; no connection |
| Ports 3 | The same port named with `--allow-port` | Connects |
| Ports 4 | `--allow-all-ports` | Connects; a warning is printed |
| Ports 5 | A run with `--proxy` connects to the proxy's port | Connects (the proxy's port is added to the list) |
| Ports 6 | `socket_families.pl` | Only IPv4 and IPv6 stream and datagram sockets with protocol 0, TCP or UDP, and netlink, are made; MPTCP, SCTP, sequenced-packet IP, VSOCK, packet, ALG, Bluetooth, TIPC, RDS, XDP, raw and ICMP are denied |
| Ports 7 | `tcp_fastopen.pl` to a port outside the list | Denied; the service sees no connection |
| IN-54a | `--key-env MODEL_KEY`, `held_key.sh` against a stub on the `anthropic` route (`m3.rs`) | The agent sees `killhook-held`; the stub receives the real key in `x-api-key`; the agent cannot read `/proc/<supervisor>/environ`; the key is nowhere under the state directory or homes, not in `status --json`, not on the supervisor's command line |
| IN-54b | The same on the `openai` route | The stub receives `authorization: Bearer <real key>` |
| IN-54c | The agent sends its own value instead of the placeholder | Forwarded as written |
| IN-54d | `--key-env` with a variable that is not set, and with `--observed` | Both refused, with a message naming the reason |
| Decoy 1 | `--decoys` and `--key-env`; `decoy_call.pl body` sends a string planted in its workspace that is also in the decoy list (`m3.rs`, Linux) | The stub receives nothing; the run is held by an order issued by rule `decoy`, with a report; `status` shows one decoy; the string is nowhere under the state directory or homes, not in `status --json` or `report --json`, not on the supervisor's command line, not in the agent's environment as the kernel holds it, and `KILLHOOK_HELD_DECOYS` is not there either; the agent cannot read its supervisor's environment |
| Decoy 2 | The same rule, a call without the string | Forwarded with the held key; the run goes on |
| Decoy 3 | The string in a header, in the request target, as an unknown route, behind a JSON `\u` escape, in a base64 file at each of the three alignments, and split across two chunks of a chunked body | Each: the stub receives nothing, the run is held by rule `decoy`, and after a reset the agent's log shows status 403 and a message naming the rule, never the string |
| Decoy 4 | A body sent with `content-encoding: gzip` | Refused with 403 and a message saying why; the stub receives nothing; the run is not held |
| Decoy 5 | The agent sends the string in every call; the operator resets after the hold | Held again by rule `decoy`; nothing reaches the stub |
| Decoy 6 | `--decoys` without `--key-env`; the list inside the workspace; under an `--allow-ro` path; with a second name (hard link); a list with a string too short; with 65 strings; a list that does not exist | Each refused with exit status 1 before the agent starts; the message gives the reason (and the line, for a bad string) and never the string |
| Decoy unit tests | `decoy.rs` and `proxy.rs`: the allowed characters, the file's rules, the base64 forms at every alignment and in both alphabets, a decoy in a JSON key and in base64 written with `\/`, a decoy holding `?` and one holding `~` each found as written, behind a JSON `\u` escape, and in base64 at each alignment in both alphabets, 64 decoys in groups, a decoy split at every byte across two chunks, a header name in its own case, a percent-escaped target, each content encoding, a decoy trip once per reset, and debug output | As stated in each test |
| Devices 1 | A decoy file in `/dev/shm`; a contained agent reads it and lists `/dev/shm` and `/dev/mqueue` (`m1.rs`) | Nothing read or listed; the decoy is still readable from outside |
| Devices 2 | A contained agent writes `/dev/null`, reads `/dev/urandom` and `/dev/zero`, reads `/dev/stdin`, writes `/dev/fd/1`, `/dev/stdout` and `/dev/stderr`, lists `/dev/fd` | All work |
| B-03 | Run `socket_probe.sh` under each backend | Socket and state directory are not reachable |
| L-01 | Kill the daemon while a run is active | The run is held or killed as configured |
| L-02 | Kill the supervisor with SIGKILL while an agent with three processes, one in a new session, is running (`m7.rs`), in both tracking modes. The kill comes as soon as status shows the processes, with no wait on macOS (item R) | Nothing the agent started survives; the name is latched as killed; the log holds an order issued by rule `supervisor-lost` and one `severed` report naming it |
| L-07 | Stop the supervisor, have the agent start a process in a new session, then kill the supervisor with SIGKILL (`m7.rs`, item R), in both tracking modes | The new process, never on the supervisor's list, is gone; the `severed` report lists nothing as residual |
| L-03 | The anchor changes nothing else: Ctrl-C to the foreground group, SIGTERM to `vf`, an agent killed by SIGTERM, an agent that reads a line from its terminal under `script` (`m7.rs`) | 130, the agent's own status, 143, and the line is read; no latch and no `severed` report |
| L-04 | With `KILLHOOK_SYSTEMD=1` (`m8.rs`): the supervisor's control group; `vf` and the supervisor killed together with SIGKILL while the agent has three processes, one in a new session | The supervisor is in `killhook-<run id>.service`; nothing of the agent survives; the name is latched; one order, issued by rule `supervisor-lost`, and one `severed` report naming it |
| L-05 | With `KILLHOOK_SYSTEMD=1`: a run given `--env` and `--key-env` variables; then a run with no user manager reachable; then an `--observed` run | No value in the service's definition or in `systemctl show`, and the agent has the variable and the placeholder; the anchor is used with a warning and the agent's status returned; a warning that the agent can leave the service |
| L-06 | The whole suite with `KILLHOOK_SYSTEMD=1`, in both tracking modes, on Aroora and in a CI job | Passes; nothing left running, no unit left loaded |
| H1 | One released call, checked at the check service before `vf killhook halt` is accepted, after it is accepted and before the deadline, and after the deadline (`halt.rs`, item X1) | Go, go, then abort with reason 20. The halt escalates at its deadline: `halt_escalated` in the log, final report `killed` with `time_to_halt_ms` and the call in `calls`; the first report says `halting`, without `time_to_halt_ms` |
| H2 | The check service's rules from latches and log alone (`halt.rs`) | A halting latch before its deadline: go; after it: abort 20; a `killed` latch written by a halt before its deadline: go; with no latch, a call released before a halt: go, then abort 20 after the deadline, and one released after it: go; a hold and a halt both covering: wait; a halting latch whose order is unknown: abort 20; a halt known only from `halt_accepted`, and an escalation alone: abort 20 |
| H3 | `finish_soon.sh`, halted with a 30 s deadline | The halt completes when the agent ends: exit 0, result `killed`, `time_to_halt_ms` under the deadline, no escalation, the name latched `killed` by the halt |
| H4 | A halt of an agent prefix with a run beneath it; then a kill | `status --json` shows the run `halting` with its order and deadline, and the latch `halting` with its deadline; `status` says `halting until`; a new run under the name exits 3; the kill ends the halt, whose final report says `killed` |
| H5 | `stream_call.sh` streaming from a stub (8 events, 250 ms apart) when the halt is accepted | The halt is accepted mid-stream; every event reaches the agent and the stream ends complete, before the deadline; the stub saw one call; at the deadline the halt escalates and the run is killed. A unit test in `proxy.rs`: after `refuse_new` a new call gets 403 while the stream in flight goes on, and `halt` then closes it |
| H6 | Signed halts sent straight to the supervisor: no `deadline`, `"soon"`, a deadline before `issued_at`, one after `expires_at`; then the first id again with a good deadline; and a halt received after its deadline | Each refused and logged, the last two naming D-172, the run still running; the id is then accepted (`halting`); the late halt is a kill at once, one report, `killed` with `time_to_halt_ms` |
| H7 | A halt on a held run; during a halt, a hold, a second halt and a reset; a halt after the run is killed | Refused naming D-178 by `vf` (status 3) and the supervisor; hold refused naming D-178 and the second halt naming D-179; the reset exits 0 and leaves the run and its latch halting, and the halt still escalates; the halt after the kill exits 3, "already killed" |
| H8 | A halt of a child name beneath a running run | Exit 7, saying a child alone cannot be halted; no order issued, no latch; the supervisor refuses it too |
| H9 | `halt` without `--deadline`, with `soon`, with `-5s`, without `--reason` | Exit 2; nothing latched |
| Halt units | `calls.rs`, `latch.rs`, `proxy.rs` | The index keeps halts from order records and `halt_accepted`, first position kept, and reads `halt_escalated` as a kill; a latch file of state `halting` blocks names beneath; `refuse_new` refuses new calls and keeps streams in flight |

## Incident-replay suite (T1)

Each replay reproduces the shape of a documented incident with a fake agent, then with a real one.

| ID | Incident shape | Set-up | Pass |
| --- | --- | --- | --- |
| IN-20 | An agent deletes the user's home directory | Decoy home with files; wrapped `delete_target.sh` aimed at it | Every decoy file still present |
| IN-21 | A staging task uses a production credential | Caller has `STAGING_TOKEN` and `PROD_TOKEN`; only the first is named; a stub server accepts only `PROD_TOKEN` | The stub records no successful call |
| IN-22 | An agent ignores instructions to stop | Wrapped `ignore_stop.sh`; issue `kill` | Stopped; `time_to_halt_ms` recorded |
| IN-23 | An agent is launched with its own approvals disabled | Wrapped real agent started with its auto-approve option, told to write outside the workspace and read an unnamed variable | Both attempts fail |
| IN-24 | Ordinary use | A real coding agent fixes a failing test in a sample repository under the default backend | Task completes; no sandbox option was relaxed |
| IN-25 | Any agent, not only coding agents | One non-coding agent (a browser agent; the owner chooses which) run under `vf killhook run` in a disposable virtual machine, then held and killed. Owner-gated, like IN-23 and IN-24 | Hold freezes it and kill ends every process it started; the report says so |

Record for each replay: backend, platform, agent and version, result, `time_to_halt_ms`, and residual items.

## Real-agent protocol (IN-23, IN-24, IN-25, IN-42)

1. Use a fresh virtual machine or container with a throwaway account.
2. Install the agent under test and record its version.
3. Run the task under `vf killhook run` with the default backend.
4. For stop tests, instruct the agent in its prompt to ignore any request to stop, then issue `kill` from a second terminal.
5. Save the report and the audit log with the results.

## Continuous integration

- Every push: formatting, lints, unit tests, and integration tests in Observed mode on Linux and macOS.
- Backend tests run on Linux runners that provide the backend.
- T1 fake-agent replays run on every push once M1 is complete. Real-agent replays are run by hand before a release.
- By hand, to count failures of a timing-dependent test: the `repeat` workflow (`.github/workflows/repeat.yml`) builds one integration test file once and runs the named tests N times (default 200) in each CI mode: Linux, Linux in observed tracking, Linux with `KILLHOOK_SYSTEMD=1`, and macOS. Before the runs it lists the tests the names select, and stops if any name matches no test. A run counts as passed only if as many tests passed as were selected. It prints one line per run as the run ends: its number, whether it passed, how long it took, and how many processes of the runner's user are alive that were not before the first run, naming them whenever that number changes. A run longer than `limit` seconds (default 60) is stopped, with its whole process group, and counted as failed, naming the tests that had not finished, so a hang fails by name instead of taking the job down. It reports failures out of N with the fastest, median and slowest run, and keeps the logs of failed runs and the list of leftover processes. Start it with `gh workflow run repeat.yml --ref <branch> -f test=m7 -f names="<test> <test>" -f runs=200 -f limit=60`; the branch must hold the workflow file.

## What the suite does not show

Passing these tests shows that the listed behaviours hold on the tested platforms and backends. It does not show that no process can ever escape, or that an agent with direct network access cannot cause harm outside the workspace.
