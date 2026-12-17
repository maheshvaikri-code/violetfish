# For the owner

Things that need your accounts, your machines or your decision. In the order that unblocks the most.

## 1. Put the code on GitHub and let CI run

1. Create the repository (suggested: `violetfish`), add `LICENSE` with the Apache-2.0 text, push the dev pack.
2. Watch the three CI jobs.
   - `ubuntu-latest`: expected to pass, **unless** the runner's kernel is older than 6.12. The job prints the kernel. If it is older, the contained tests fail because the sandbox refuses to run weaker than asked. Tell me the kernel version and I will decide between a self-hosted runner and marking those tests.
   - `ubuntu-latest` with `observed`: expected to pass, same caveat.
   - `macos-latest`: **this is the first time the macOS code is compiled.** Expect failures. Send me the log.
3. Closes IN-02.

## 2. Run it on your Mac (if you have one)

```
cargo test --workspace 2>&1 | tee mac-test.log
```

Send me `mac-test.log`. The parts most likely to fail are the sandbox profile and the `ps` parsing.

## 3. Try real agents (IN-23, IN-24, IN-30)

On Linux with kernel 6.12 or later, or on a Mac once step 2 passes. For each of Claude Code, Codex and Cursor's CLI:

1. A normal session, contained:
   `vf killhook run --name claude --env ANTHROPIC_API_KEY -- claude`
   Note anything that fails for lack of file access, and which paths it wanted. Add them with `--allow-ro` or `--allow-rw` and tell me, so the defaults can be fixed.
2. The same with the agent's auto-approve flag. It should still be contained.
3. With the proxy and a small budget:
   `vf killhook run --name claude --env ANTHROPIC_API_KEY --budget 5calls -- claude`
   Check with `vf killhook status` that calls and tokens are counted, and that the run is held at the sixth call.
4. From another terminal while it works: `vf killhook hold`, `reset`, `kill`. Note the reported time to halt.
5. Tell me, per agent: did it honour the base-URL variable with an API key, and with a subscription sign-in?

This is the first contact with a real provider over TLS, and with real agents.

## 4. Names and registrations (IN-01, IN-03)

1. Trademark search for VioletFish and KillHook (USPTO TESS, EUIPO), and a domain.
2. Check that `vf` does not clash with a tool you or your users have installed (VirtualFish uses `vf` in the fish shell).
3. Reserve `violetfish` and `killhook` on crates.io, PyPI and npm. I can prepare the placeholder packages; publishing needs your accounts.

## 5. Decisions waiting for you

`docs/DECISIONS.md`, D-16 to D-40, are marked Proposed. The ones that change behaviour most:

| Decision | Question |
| --- | --- |
| D-16 | A kill with anything left over is reported as `severed`, not `killed`. The spec document still has the older wording |
| D-33 | The model proxy is off unless asked for |
| D-34 | Token and dollar budgets let the call that crosses the cap finish |
| D-35 | The loop breaker counts only repeats of a call that succeeded; default 3 |
| D-39 | On macOS reading is denied by location, not allowed by list as on Linux |

Say "accept all" or name the ones to change.

## 6. IETF draft

1. Give me the author email to put in the draft.
2. Run idnits on [`draft/draft-krishnamoorthy-killhook-00.xml`](https://github.com/killhook/killhook/blob/main/draft/draft-krishnamoorthy-killhook-00.xml) at killhook/killhook at author-tools.ietf.org, and send me what it reports.
3. Create a Datatracker account and submit when you are satisfied. Decide: individual draft sent to the agentproto list for comment, or held until the running code is public.

## 7. Later, after the above

- Publish 0.1 (IN-40) and the incident-replay benchmark (IN-41, IN-42).
- Demos on MAPLE-OSS and LangGraph.
