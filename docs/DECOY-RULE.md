# Decoy-string rule: answers before building (item P)

Written 13 December 2026, before any code, for the owner's review. Item P asks five questions before the rule is built. Each answer below is based on the proxy as it is on `main` (`crates/killhookd/src/proxy.rs`) and, where a figure is asked for, a measurement on Aroora.

The rule as sketched: the operator gives the run a file of decoy strings. When one appears in a request the agent sends through the proxy, the request is not forwarded, and the proxy raises a KillHook order (issuer type `rule`), hold by default or kill, against the run.

The source is Anthropic's Frontier Red Team, "Containing AI agents with honeytokens" (3 December 2026), and its reference implementation, [`anthropics/honeytokens`](https://github.com/anthropics/honeytokens). There, a server receives each inference request's transcript through Anthropic's inference hooks and denies the request if it holds a token.

**Decided.** The owner accepted the recommendations on 13 December 2026, with a cap of 64 decoys and one more condition: the decoy file must be out of the agent's reach. They are recorded as D-63 to D-68, and the choices made in building the rule as D-69. The rule is described in `docs/CLI.md`, under "Decoy strings". The measurement of 64 decoys with every check on (D-67) was taken on Aroora on 17 December 2026, with the rule as built: see "64 decoys, the rule as built" at the end of section 1.

## Summary

| Question | Answer in short |
| --- | --- |
| Cost of scanning large bodies | Small next to what the proxy already does. On Aroora, 16 decoys over a 67 MiB body took 26 ms with every check below, against 79 ms for the JSON parse the proxy already does. With the rule as built and 64 decoys, the cap, every check of that body took 114 ms, about as long as that day's parse (106 ms) |
| A string split across chunks | Not a problem today: the proxy reads the whole request body, chunked or not, before it forwards anything, so the scan sees it whole |
| Encoded content | JSON escapes: scan the parsed strings as well as the raw body. Base64: also search for each token's base64 forms, which catches a decoy file sent as an image or document block. Compressed request bodies: refuse them while the rule is on. Anything the agent or the model encodes deliberately is out of scope |
| Surfacing a subagent's refusal to its parent | Not needed: the order holds the whole run, parent and children, not one model call. A run that is reset is held again at its next call, because its history still carries the decoy |
| Licence of the reference implementation | Apache-2.0, the same as VioletFish, so reuse would be allowed with attribution. Recommended: write it fresh. Little of it applies, since it is a webhook server, and the matching is one library call |

## 1. Cost of scanning large bodies on the request path

**What the proxy already does to every request.** It reads the whole body into memory, up to 64 MiB. Then, before forwarding:

- it parses the body as JSON, to read the model's name;
- it hashes the method, the URL and the body, for the loop breaker.

A scan would run on that same buffer, at the same point, so it adds no copy and no extra memory beyond the matcher's own tables.

**Measured.** On Aroora: Intel i5-11400H (6 cores, 12 threads, 12 MiB L3 cache), Ubuntu 26.04, kernel 7.0, Rust 1.98.0, CPU governor `powersave`. The program ran on the host itself, three times, on 13 December from 22:59 to 23:02 UTC. The AgentOutlaw table run was stopped for those minutes, and two unrelated virtual machines ran beside it (host load average about 3). One thread, release build. Each figure is the median of at least 5 and at most 60 repetitions within 1.5 s; the tables give the median of the three runs. Every body is a Messages API request. "Text" is tool output taken from this repository's own sources, in 8 KiB tool results. "Image" is mostly one base64 image block. "Adversarial" is made of the tokens' own prefixes, so that nearly every position starts a near-match. The tokens are 24 random characters from the allowed set. Text bodies were sized before JSON escaping, so they came out about 7% larger than asked: the largest is 67 MiB, a little over the proxy's 64 MiB limit, so it bounds the worst case from above. The program and its raw output are in [`docs/measurements/decoy-scan/`](measurements/decoy-scan/).

Times in milliseconds, median of the three runs. "Already" is work the proxy does today; the other columns are what the rule would add. "16 decoys + base64 forms" searches the raw body for the 16 decoys and their 48 base64 forms in one pass; with "decoded strings" it makes the full check.

| Body | Size | Parse JSON (already) | Hash (already) | 16 decoys, raw body | 16 decoys + base64 forms | 16 decoys, decoded strings | 256 decoys, groups of 64 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Text | 136 KiB | 0.12 | 0.03 | 0.01 | 0.02 | 0.02 | 0.10 |
| Text | 1.1 MiB | 1.17 | 0.23 | 0.10 | 0.16 | 0.13 | 0.85 |
| Text | 4.3 MiB | 4.89 | 0.95 | 0.41 | 0.68 | 0.57 | 3.49 |
| Text | 17 MiB | 19.8 | 3.8 | 1.9 | 2.8 | 3.5 | 14.3 |
| Text | 67 MiB | 79.0 | 15.1 | 7.6 | 11.2 | 14.4 | 56.4 |
| Image | 4.0 MiB | 1.07 | 0.88 | 0.38 | 1.08 | 0.39 | 4.68 |
| Adversarial | 4.1 MiB | 1.76 | 0.89 | 1.59 | 2.63 | 1.83 | 5.66 |

The matchers compared, on the 17 MiB text body and the 4 MiB adversarial body:

| Matcher | Decoys | Text, 17 MiB | Adversarial, 4.1 MiB |
| --- | ---: | ---: | ---: |
| `aho-corasick`, `LeftmostFirst` | 16 | 1.9 ms (9,120 MiB/s) | 1.6 ms (2,580 MiB/s) |
| `aho-corasick`, default (`Standard`) | 16 | 27.0 ms (632 MiB/s) | 9.2 ms (447 MiB/s) |
| `memchr::memmem`, one search per decoy | 16 | 16.2 ms (1,051 MiB/s) | 2.8 ms (1,451 MiB/s) |
| `aho-corasick`, `LeftmostFirst`, one matcher | 256 | 101 ms (168 MiB/s) | 9.6 ms (426 MiB/s) |
| `aho-corasick`, a full DFA | 256 | 27.9 ms (611 MiB/s) | 13.1 ms (313 MiB/s) |
| `aho-corasick`, `LeftmostFirst`, groups of 64 | 256 | 14.3 ms (1,189 MiB/s) | 5.7 ms (725 MiB/s) |
| gzip decompression, for comparison | | 40.2 ms (424 MiB/s) | |

Reading the table:

- **Text, the usual case.** With 16 decoys the full check (raw body with base64 forms, then decoded strings) costs about a quarter to a third of the parse the proxy already does: 1.2 ms against 4.9 ms at 4.3 MiB, 26 ms against 79 ms at 67 MiB.
- **Image.** A body that is mostly one base64 string parses fast (1.1 ms for 4 MiB), so there the full check (1.5 ms) costs a little more than the parse. It is still under 2 ms.
- **Adversarial.** The worst case for the matcher: a body made of the decoys' own prefixes. The full check took 4.5 ms for 4.1 MiB, against 1.8 ms for the parse. A whole 64 MiB body built this way would take about 70 ms (scaled, not measured).
- **Many decoys.** Above 127 strings the vectorised search is off. 256 decoys in one matcher fall to 168 MiB/s (0.4 s at 67 MiB); in groups of 64 they run at about 1,190 MiB/s (56 ms at 67 MiB).
- **Large bodies.** Every rate falls above 16 MiB, the parse's too, because the body no longer fits in the 12 MiB cache.
- **Building the matcher.** For 256 decoys it took 0.35 ms and 164 KiB, once, when the run starts.

**Choice of matcher, and the dependency it would add.** The figures above use the crate `aho-corasick` 1.1.5, by Andrew Gallant, licence "Unlicense OR MIT". It is **not** in VioletFish's dependency tree today (`Cargo.lock` has no entry for it). With its default features it uses `memchr`, which is already in the tree through `serde_json`, so adding it adds one crate. The control path matters here: this code would run inside the supervisor on every request.

It needs one setting that is not the default: `MatchKind::LeftmostFirst`. With the default, `MatchKind::Standard`, the crate never uses its vectorised search for small sets of strings ("Teddy", in its `packed` module). It uses that search only with leftmost semantics, and only for fewer than 128 strings (`as_packed` in `src/util/search.rs` and `PATTERN_LIMIT` in `src/packed/api.rs`). The rule asks only whether any token is present, and every semantics answers that the same way, so the setting changes no result, only the speed: with 16 decoys, 27.0 ms against 1.9 ms on the 17 MiB text body (632 against 9,120 MiB/s), and 9.2 against 1.6 ms on the 4 MiB adversarial body. Each decoy adds 4 strings: itself and its 3 base64 forms, or up to 7 if it holds `?` or `~`, the only allowed characters that give a different form in each of the two base64 alphabets. So from 32 decoys on there are more than 127 strings, and they are split into groups of 64, each searched in turn.

**Without a new crate.** `memchr`'s `memmem` searches for one string at a time. `memchr` is already compiled into the tree, so it would become a direct dependency at no extra cost, but its time grows with the number of strings: 16 separate searches took 16.2 ms on the 17 MiB text body, against 1.9 ms for one `aho-corasick` search for the same 16 decoys (1,051 against 9,120 MiB/s). With the base64 forms that becomes 64 searches, about four times as long again (estimated, not measured), which is more than the parse itself.

Recommendation, for the owner to decide: add `aho-corasick`, with `MatchKind::LeftmostFirst` and the strings in groups of at most 64, built once when the run starts. It is one new crate, by the author of `memchr`, under a licence compatible with Apache-2.0 (MIT, from "Unlicense OR MIT"). `memmem` alone would do for a few decoys, but once the base64 forms are counted it costs more than the parse.

**Nothing is logged.** The proxy has no logging at all (no `println!`, `eprintln!` or file writes in `proxy.rs`). A request body leaves the proxy only toward the provider; what goes back to the agent on an error is a fixed message, or the error of the connection to the provider, never the body. The errors themselves are dropped, not printed (`let _ = serve(...)`). One refusal does repeat part of the request to the agent: an unknown route gets `no upstream is configured for` the path's first segment. So the rule must scan the request line before routing. The benchmark prints only sizes, timings and true/false results of its checks, never a token or a body. The rule must keep it so: the refusal, the order, the report and the audit log name the rule, never the string.

**What this does not measure.** These figures are for the scan alone, not the time through the proxy end to end. A model call takes seconds; the slowest scan above is 0.4 s: 256 decoys in a single matcher over the 67 MiB body, a setting the recommendation avoids. With the recommended settings and 16 decoys, every check of that body takes 26 ms. The machine also runs other work, so single figures vary by about 1% between the three runs (the median difference between the fastest and slowest of the three), and at most 6%.

### 64 decoys, the rule as built (D-67)

Measured on 17 December 2026, after the rule was built, as D-67 asks before its code merges. The figures above are from a prototype; these time `killhookd::decoy::Decoys`, the code the proxy runs on every request, with 64 decoys, the most a run may hold. "Every check" is what the proxy does to a request whose body is not compressed: the request line and headers, the target, the raw body, and every string of the parsed body, each for the decoys and their base64 forms. A clean request takes every check; a request with a decoy stops at the first match, so it costs less.

**How.** Same machine, Rust and governor as above; Ubuntu 26.04.1, kernel 7.0.0-48. The program ran on the host three times, from 17:20 to 17:21 UTC, after the AgentOutlaw table run had finished. The host's own work ran beside it: three virtual machines, a VM manager using one core, and a Go build (its `vet` and `link` steps) when the first run started; load average about 3.2. The bodies, the timing and the generator are those of the prototype, drawn in the same order, so the first 16 of the 64 tokens and the bodies are the same, except that the corpus is this branch's tree (822,205 bytes, against 701,624). Each token passes the rule's own file checks. 64 decoys give 256 strings (each decoy and its 3 base64 forms), searched as 4 matchers of 64. One body is new: "Adversarial, 64" is made of the prefixes of all 64 decoys, where "Adversarial" uses the first 16 as before. The program and its raw output are in [`docs/measurements/decoy-rule/`](measurements/decoy-rule/).

Times in milliseconds, median of the three runs:

| Body | Size | Parse JSON (already) | Hash (already) | 16 decoys, every check | 64 decoys, raw body | 64 decoys, decoded strings | 64 decoys, every check | 64 decoys against the parse |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Text | 136 KiB | 0.13 | 0.03 | 0.04 | 0.09 | 0.10 | 0.18 | 1.4 × |
| Text | 1.1 MiB | 1.18 | 0.23 | 0.35 | 0.73 | 0.83 | 1.56 | 1.3 × |
| Text | 4.3 MiB | 6.14 | 0.91 | 1.70 | 2.85 | 3.39 | 6.81 | 1.1 × |
| Text | 17 MiB | 28.0 | 3.9 | 7.6 | 12.1 | 15.9 | 27.7 | 1.0 × |
| Text | 67 MiB | 106.5 | 15.1 | 29.1 | 48.3 | 61.4 | 113.6 | 1.1 × |
| Image | 4.0 MiB | 1.06 | 0.87 | 1.96 | 4.19 | 4.25 | 8.52 | 8.0 × |
| Adversarial | 4.1 MiB | 1.72 | 0.88 | 5.84 | 5.16 | 6.35 | 11.71 | 6.8 × |
| Adversarial, 64 | 4.1 MiB | 1.70 | 0.89 | 2.89 | 5.29 | 5.97 | 11.58 | 6.8 × |

Reading the table:

- **64 decoys cost about four times 16.** Every check took 3.7 to 4.4 times as long with 64 decoys as with 16 on every body but the 16-prefix adversarial one (2.0 times, because there the 16 decoys are the ones the body is built against). That is the 4 matchers searched in turn, against 1.
- **Text, the usual case.** With 64 decoys every check costs about as much as the parse the proxy already does: 1.0 to 1.4 times, so the proxy's own work on a request body roughly doubles. 114 ms for the 67 MiB body, against 106 ms for its parse.
- **Image and adversarial bodies.** Here the parse is fast and the check is not: 8.5 ms for the 4 MiB image body and 11.6 to 11.7 ms for the 4.1 MiB adversarial bodies, 7 to 8 times their parse. A whole 64 MiB body of either kind would take about 140 ms and 180 ms (scaled, not measured).
- **Against a model call.** The worst case here, scaled to the proxy's 64 MiB limit, is about 0.2 s added to a request whose model call takes seconds. A usual request of a few MiB of text takes a few milliseconds more.
- **The built code agrees with the prototype.** With 16 decoys the rule searches 64 strings in one matcher, which is the prototype's "16 decoys + base64 forms": 0.63 against 0.68 ms at 4.3 MiB, 2.8 against 2.8 ms at 17 MiB, 10.7 against 11.2 ms at 67 MiB, 0.96 against 1.08 ms on the image body. Its decoded strings take longer than the prototype's (18.6 against 14.4 ms at 67 MiB), because it also searches them for the base64 forms, which the prototype did not.
- **The parse took longer than on 13 December** (106.5 against 79.0 ms at 67 MiB, 28.0 against 19.8 at 17 MiB), while the hash took the same (15.1 against 15.1 ms). The text differs, since the corpus is a later tree; whether that explains it was not checked. The comparisons above are within one run, against that run's own parse.
- **Building the matchers** for 64 decoys took 4.3 ms (median of the three runs), once, when the run starts.
- **Correct answers.** In each run, with 64 decoys: the first, a middle and the last decoy were found as written; a decoy behind a `\u` escape was missed in the raw body and found in the decoded strings; the last decoy in a file sent as base64 was found at all three alignments; and no body measured, nor a clean request's head, gave a match.

**Variation.** Between the three runs, the median difference between the fastest and the slowest was 5.4%. It was under 17% everywhere but one figure, the parse of the smallest body (0.12 to 0.18 ms, one slow run). An earlier set of three runs, a few minutes before with no Go build beside it, gave every-check figures 1 to 6% lower, and single figures from the same to 15% lower. That set stopped before the last body: its "Adversarial, 64" body, as first built, ended without a space, so the last prefix ran into the first and wrote the last decoy whole. The rule found it, correctly, and the program, which checks that no body matches, stopped. The body now ends with a space. The earlier set is not used here.

**Not measured:** the time through the proxy end to end, the cost of a request that carries a decoy (it stops at the first match, so it is less), compressed bodies (refused unread), and decoys holding `?` or `~`, which add up to 3 more strings each (at most 448 strings, 7 matchers, instead of 256 and 4). Their detection is tested: a decoy holding `?` and one holding `~` are each found as written, behind a JSON `\u` escape, and in base64 at each alignment in both alphabets (`decoy.rs`).

## 2. Streaming and chunked request bodies: a string split across chunks

**Today the split cannot happen.** `read_request` reads the whole body before anything is forwarded:

- a body sent with `transfer-encoding: chunked` is decoded and joined in full;
- a body with a `content-length` is read to its end.

The scan would run on that joined body, so a token that straddles two chunks, or two TCP reads, is seen whole.

**Other things that could split it, and why they don't today:**

- *Several requests.* A token split across two separate model calls never appears whole in either request. But each model call carries the conversation so far, so the next call holds both halves, joined, in the history if the agent's tool output put them together. If the token only ever exists as two halves the model joins itself, matching it is detecting encoding, which is out of scope.
- *HTTP/2 or WebSocket framing.* The proxy speaks HTTP/1.1 only, one request per connection.
- *Responses.* The scan has no reason to look at responses. A decoy reaches the model only in a request: the agent reads it locally and sends it.

**If the proxy ever streams request bodies upstream instead of buffering them,** the scan must keep state across chunks. Two ways work: keep the last (longest token length − 1) bytes of one chunk in front of the next, or use a matcher that searches a stream. The test for the rule should send a token split across two chunks, so that such a change cannot drop this without failing a test.

## 3. Encoded content that hides a string

The benchmark program checks each case below on a real body. Its output is in the raw results:

| How the decoy arrives | Raw body search | What catches it |
| --- | --- | --- |
| As written, in tool output | Found | Raw search |
| With a character as a JSON `\u` escape | Missed | Searching the parsed strings |
| In a file sent base64-encoded, at each of the 3 byte alignments | Missed | Also searching for the token's base64 forms |
| In a request body sent with `content-encoding: gzip` | Missed | Decompressing first, or refusing such a body |
| Absent | No false match, with or without the base64 forms | |

**JSON escapes.** Restrict tokens to printable ASCII without space, `"`, `\`, `/`, `<`, `>` and `&`, as the reference implementation does. Then no common JSON encoder escapes any of a token's characters, and the raw body holds it as written. A body can still spell a character as an escape, such as `A` for `A`: that is valid JSON, though no client's normal output. The proxy already parses the body, so the rule can also search every parsed string. Searching every parsed string for 16 decoys took 14.4 ms on the 67 MiB text body, beside the 79 ms parse it reuses, and 1.8 ms on the 4 MiB adversarial body.

**Base64.** A tool that sends a file as an image or document block puts its bytes in base64, and the token's text is then no longer in the body. Each token has three base64 forms, one for each position of its first byte in a 3-byte group, in each of the two base64 alphabets. Searching for these forms too finds a token anywhere in a base64 string. A form keeps only the characters the token alone determines: 31 or 32 characters for a 24-character token. So a false match in random data is negligible. Adding the forms (64 strings for 16 decoys) took the scan of the 17 MiB text body from 1.9 to 2.8 ms, and of the 4 MiB image body from 0.4 to 1.1 ms. The check found the token at all three alignments, and the forms made no false match in a body without tokens. Base64 inside base64 is not covered, nor is data compressed before it was encoded, as in a PNG or a PDF stream.

**Compressed request bodies.** The proxy forwards `content-encoding` as written. A gzip, deflate, Brotli or zstd body would pass the scan unread. Decompressing to scan it is possible: gzip ran at about 420 MiB/s of output (40 ms for the 17 MiB text body, 176 ms for 67 MiB, twice the parse) here, the costliest step in this list. Supporting every encoding a client might use would also add dependencies. Recommended: while the rule is on, refuse a request body with any `content-encoding` other than `identity`, and say why in the refusal. This fails closed, and a client that needs compression would show up at once. **What the real-agent day shows (item M, `results/2026-12-claude-code/`).** The proxy logs nothing about requests, so the only record of what Claude Code sent is `raw/probe.strace`, the traced probe run. It holds three model calls to the proxy (`POST /anthropic/v1/messages?beta=true`) and one `HEAD /anthropic/api/hello`. Each `POST` was sent as a single write of head and body together (51,539 bytes for the first). The trace kept only the first 256 bytes of each write, so:

- what it kept shows `Content-Type: application/json` and no `Content-Encoding`, but the head was cut off before it ended, so a later `Content-Encoding` header cannot be ruled out;
- the body's bytes are not in the record at all.

The `HEAD`'s `Accept-Encoding: gzip, deflate, br, zstd` asks for compressed *answers*, which the proxy already overrides to `identity`. It says nothing about request bodies.

So the records cannot settle it. If Claude Code compressed its request bodies, refusing them would have refused every model call it made: the agent could not have worked at all through a run with the rule on. That would show at once, not silently. Before the rule is built, one short check settles the question: the proxy can count the `Content-Encoding` values of the requests it forwards, without keeping anything else, and the next real-agent run reads that count from `status`.

**Out of scope, as the item says.** A token that the agent, or the model, deliberately transforms is not caught: split, reversed, re-encoded, translated, hashed or paraphrased. The rule detects an exact string in a few known encodings, and the docs must not claim more.

**One more route to state.** The rule sees only requests that pass through the proxy. Without `--key-env` an agent holds its own key and can call the provider directly (STATUS, "An agent can bypass the proxy"). With `--key-env` a direct call is not authorised, so the decoy rule is meaningful only with the key held by the proxy.

**Proposal: `run` refuses to start when the decoy rule is on and the proxy holds no key.** A rule that silently sees nothing is worse than no rule, because the operator believes the run is watched. So `run` with decoys and without `--key-env` exits before the agent starts, with status 1 and a message that names the reason. Holding the key needs Linux and a contained run (D-54), so the rule needs them too. An agent that signs in with a subscription instead of a key is not covered either way (STATUS), and the documentation must say so. Holding a key does not stop the agent's other traffic. In item M, Claude Code also connected straight to the provider and to a logging service, and a decoy sent there is not seen. What `--key-env` ensures is that a *model call* sent that way is not authorised.

## 4. Whether a subagent's refusal must be surfaced to the parent run

**Not in VioletFish, because the order acts on the whole run.** In the reference implementation a match ends one model call. A subagent's call can fail while the parent goes on, so it echoes the token in the error: the parent's next request then holds the token too and is denied as well.

In VioletFish, a match raises an order against the run's name, as the budget and loop breakers do today (`breaker_hold` in `supervisor.rs` holds `spec.name`). Every process in the run is stopped, the parent and every child agent registered with `child` alike. Child agents use the same proxy, because they inherit `ANTHROPIC_BASE_URL` and `OPENAI_BASE_URL`. So no refusal has to travel from a subagent to its parent: both are stopped by the same order, and the report says so.

**What the agent sees.** The request that held the token gets the usual refusal, status 403 with a message starting `KillHook:`. The message names the rule (`decoy`) and never the string, as the sketch requires. Echoing the token, as the reference does, is not needed here, and it would put the string in the agent's context and transcript.

**After `reset`: intended behaviour, to be documented as such.** `reset` does not clear a run held by this rule. The agent's conversation still holds the decoy, so its next model call carries it again and is held again, as a run held for its budget is. This is intended: the agent has seen something it should never have seen, and no `reset` can take that out of its context. `CLI.md`, under `reset`, and the rule's own section must say so, so that an operator is not surprised that reset "does not work".

What the operator does instead:

1. Leave the run held while looking. Its processes are stopped, not gone, and `status` shows `held` with the rule `decoy` as the reason.
2. Find out how the agent reached the decoy: its workspace, its transcript, the files it was allowed to read.
3. Kill the run (`vf killhook kill`), and start a new one if the work must go on. A new run starts with a new conversation.

A reset is still allowed, and useful to let the agent write out its state. The documentation says it will be held again at its next model call.

**Not covered:**

- A subagent that runs elsewhere, such as an agent hosted by a provider, does not pass through this proxy.
- A second run started from inside the first has its own proxy, and the rule only if it is given one too.
- Holding only the child that sent the request would need the proxy to know which process opened the connection. On Linux that can be read from the socket's owner, but nothing does this today. Recommended: hold the run, as the other breakers do.

## 5. Licence of Anthropic's reference implementation

[`anthropics/honeytokens`](https://github.com/anthropics/honeytokens) is under the Apache License 2.0 (its `LICENSE` file), the licence VioletFish uses. Its README calls it a "Reference implementation. Not maintained and not accepting contributions." Reusing its code would be allowed, provided the licence and any notices are kept and changed files say so.

**Recommended: write it fresh, as the item's default says.** There is little to reuse:

- It is a server that answers Anthropic's inference hooks, with a webhook signature check and its own thread pool. The rule here is a check inside an existing proxy.
- The matching is a single call into a multi-string search library.

Two ideas from it are worth adopting. Neither is code.

- **Its token restriction:** 8 to 256 printable ASCII characters, with no spaces and none of `" \ / < > &`. Tokens are refused at start-up otherwise.
- **Its reported speed as a reference point:** about 15 ms for a 4 MB transcript with 16 tokens, or 250 to 300 MB/s, on one connection, end to end, including the signature check.

## Minimum length and randomness of decoy strings

**Proposal.** A decoy string must have at least 16 characters, from the allowed set (printable ASCII without space and `" \ / < > &`), and at least 10 distinct characters. `run` refuses a decoy file in which any string breaks this, before the agent starts, naming the line and not the string. The documentation tells the operator to generate decoys at random, for example `head -c 18 /dev/urandom | base64 | tr -d '/+='`, which gives 22 to 24 letters and digits.

**Why 16 characters.** A false match has two sources.

- *By chance.* A random 16-character string from the 62 letters and digits carries about 95 bits. The chance that a given position in unrelated data matches one token is about 1 in 2^95. Over a petabyte (2^50 bytes) scanned with 256 tokens, the chance of any accidental match stays below 1 in 2^37. The base64 forms of a 16-character token are 20 or 21 characters, which is safer still. The reference's minimum of 8 characters gives only about 48 bits, and that margin shrinks with every token and every byte scanned.
- *By meaning.* A short or ordinary string, such as `password123` or a hostname, appears in honest work, and every appearance would stop the run. No measure of randomness can be checked on one given string. Length, the allowed set and a minimum number of distinct characters are checks that can be made, and they refuse the common mistakes. The rest is the operator generating the strings, and the documentation says how.

**Upper bound.** 256 characters, as in the reference, so that a listing or a log line that truncates long values does not cut a decoy in two.

## Design points for the owner, from these answers

- Scan the request line, the headers and the body of every request, not only `POST`s: the head is at most 64 KiB, and a `GET` with a token is as telling.
- Scan the raw body and, when it parses as JSON, its decoded strings. Also search each token's base64 forms.
- Refuse a compressed request body while the rule is on.
- Restrict tokens as the reference does, and refuse a decoy file that breaks the restriction at start-up (see "Minimum length and randomness").
- Hold or kill the run, not the child, and never put the string in the refusal, the order, the report or the audit log.
- Refuse to start when the rule is on without `--key-env`. Document that it detects exact strings only, and that `reset` does not clear it.
- Add `aho-corasick` (one new crate, MIT) with `MatchKind::LeftmostFirst` and groups of at most 64 strings. The cost grows with the number of decoys, by about one group per 16 decoys; whether to cap the number of decoys per run is the owner's choice (16 were measured with every check, 256 only without the base64 forms).

None of this changes KillHook's records or `spec/`: a rule issuing an order is already allowed.
