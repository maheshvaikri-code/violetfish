# Runbook: real model providers through the proxy, on one disposable VM

Item V part 3. Everything about providers so far was checked against stubs and against a local model (`docs/STATUS.md`, "Model providers through the proxy"). This day checks the hosted services: **does each provider's real API pass through the proxy unchanged, with the key held, counted, and stopped by a hold or kill?** It also answers what the documentation left open (`docs/PROVIDERS.md` §3 and §8).

The owner runs it by hand. A broken step is a result: record it, and go on.

## 0. Rules for the day

- **The VM is disposable.** It holds no personal account, no SSH key, no Git credential and no cloud login. It is destroyed at the end (section 7).
- **One key per provider, made for today only.** Before it is used, set a spending stop on it in the provider's console (section 2). Revoke every key at the end.
- **Keys live only in the VM, in files.** Each goes in `~/.config/vf-providers/<provider>`, mode 600, written as section 2 shows. A key is never printed, never put on a command line, in a log, a commit or a report, and never copied off the VM. The check reads it from its file and gives it to `vf` in its environment.
- **No real key is ever used in CI or in a test.**
- **Every run holds the key with `--key-env NAME@<route>` and has a `--budget`.** The check does both.
- **Before anything leaves the VM,** the check's leak check must say the key is in none of its files (section 6), and `grep -rlF -f <key file> <results>` must print nothing for every key file.
- **Write as you go** on the record sheet (section 6). Copy any error exactly.

## 1. The VM

As for item M (`docs/REAL-AGENT-RUNBOOK.md` §1): Ubuntu 26.04 (kernel 7.0; contained runs need kernel 6.12 or later), 4 CPUs, 8 GB, outbound internet, no inbound port but SSH, one ordinary user.

```sh
sudo apt update
sudo apt install -y build-essential git curl python3
uname -r                                  # 6.12 or later
```

Install Rust for this user (rustup.rs), then build VioletFish at the commit under test:

```sh
git clone <the VioletFish repository> ~/violetfish && cd ~/violetfish
git checkout <commit>
cargo build --release
sudo install -m 0755 target/release/violetfish /usr/local/bin/vf
vf --version                              # record it
```

**Snapshot the VM now.**

## 2. Keys and spending stops

For each provider you check today:

1. Make a key for today in the provider's console.
2. **Set its spending stop before using it:** the lowest hard limit the console offers for that key or project. If the provider offers no hard limit, use a prepaid balance of a few dollars instead, and record which you used. Record the limit on the sheet.
3. Put the key in its file without it passing through the command line or the shell's history. Paste it, press Enter, then Ctrl-D:

```sh
mkdir -p -m 700 ~/.config/vf-providers
( umask 077 && cat > ~/.config/vf-providers/openai )
```

Do the same for each provider you check: the files are `openai`, `gemini`, `xai`, `deepseek` and `qwen`. Gemini's one key serves its own API and its OpenAI endpoint.

| Provider | Key file | Route the check adds | Also needed |
| --- | --- | --- | --- |
| OpenAI | `openai` | the built-in `openai` route to `https://api.openai.com/v1` | |
| Google Gemini | `gemini` | `gemini` to `https://generativelanguage.googleapis.com` (key in `x-goog-api-key` or `?key=`), and `geminioai` to `…/v1beta/openai` (bearer) | |
| xAI | `xai` | `xai` to `https://api.grok.com/v1`, and `xaiold` to `https://api.x.ai/v1`, to see whether the older host still answers | |
| DeepSeek | `deepseek` | `deepseek` to `https://api.deepseek.com` | |
| Alibaba Qwen (Model Studio) | `qwen` | `qwen` to the workspace's own URL | `QWEN_BASE_URL`: `https://<WorkspaceId>.<region>.maas.aliyuncs.com/compatible-mode/v1`, from the console |

These URLs and places come from `docs/PROVIDERS.md` §3, read on 19 December 2026. If one has changed by the day, record it, and change the check before running it.

## 3. Choosing each model

Use each provider's cheapest current text model, as its pricing page shows on the day. Record the exact name. DeepSeek's current names are in `docs/PROVIDERS.md` §3.4 (`deepseek-flash`). For the others, pick on the day.

The check's first call lists the provider's models (`calls/out.models`). If a call fails because the model name is wrong, pick a name from that list and run the check again.

## 4. The check, one provider at a time

From `~/violetfish`:

```sh
sh tests/real-providers/check.sh openai   <model> ~/results/openai
sh tests/real-providers/check.sh gemini   <model> ~/results/gemini
sh tests/real-providers/check.sh xai      <model> ~/results/xai
sh tests/real-providers/check.sh deepseek <model> ~/results/deepseek
QWEN_BASE_URL=<url> sh tests/real-providers/check.sh qwen <model> ~/results/qwen
```

Each run takes a few minutes and makes 11 to 13 model calls, most of them capped at a few tokens, and the longest at 1,200. It ends with the leak check and writes `summary.md`. Each session is one contained run of the plan agent (`tests/agents/provider_calls.sh`), with its own budget:

| Session | Budget | What it does | Expected |
| --- | --- | --- | --- |
| `calls` | 12 calls | The model list; a plain call; a streamed call with usage asked for; OpenAI and xAI also through Responses. Gemini: its own API with the key in the header, then in the query, streamed with `alt=sse` and without it, and its OpenAI endpoint. xAI: the model list through `api.x.ai`. Last, a call straight to the provider with the placeholder, past the proxy | 200 for each. Every streamed call arrives over time. The proxy's counts equal the usage the responses reported. The direct call is refused by the provider (401 or 403) |
| `unasked` | 100,000 tokens | A stream on an OpenAI-style route that does not ask for usage. Not for Gemini's own API | Held by rule `budget` (D-143) where the provider sends no usage unless asked: OpenAI and Qwen. DeepSeek always sends it, so not held. xAI's two pages disagree (`docs/PROVIDERS.md` §3.3) |
| `budget` | 2 calls | Three plain calls | The third gets 403 `KillHook:`; held by rule `budget` |
| `loop` | 5 calls | Three identical plain calls | The third gets 403; held by rule `loop` |
| `hold` | 3 calls | A long stream (`Count from 1 to 400`), held after its first 300 bytes, reset 3 s later | The stream ends short of its end, and nothing more reaches the agent after the reset (D-146) |
| `kill` | 3 calls | The same, killed | The stream ends short of its end |

Response heads are cut to their status line and `content-type` before they are kept. Bodies are kept whole: they hold model text and model lists, not keys.

## 5. What to check by hand

- **Usage against the provider's own figures.** At the end of the day, compare each provider's usage page with what the proxy counted, summed over the sessions in each `summary.md`. Record both. A difference is a finding.
- **Billing of a cut stream.** For the `hold` and `kill` sessions, note what the provider billed for the cut call, once its usage page shows it, against the tokens the agent received. This says whether the provider goes on generating, and billing, after the proxy closes the connection. D-146 does not promise that it stops. The proxy counts a cut stream as one unmetered call, since its usage, sent at the end, never arrives (the rehearsal showed this). So for these calls the provider's figure is the only one.
- **Gemini's counts in a stream (D-151).** `summary.md` says whether `candidatesTokenCount` rises chunk by chunk and the last chunk's total adds up: "running totals: True". If it is True for every Gemini stream, the "unverified" mark on token and dollar budgets for Gemini's routes can be taken off (STATUS, CLI). If it is not, the proxy undercounts Gemini's streams. Stop and report it.
- **The `content-type` of Gemini's and xAI's streams,** from the table in `summary.md`. The proxy reads a response as a stream only by its `content-type` (`docs/PROVIDERS.md` §5.4). Gemini without `alt=sse` (`array`) is the case the documentation leaves out.
- **xAI's older host:** the status of `oldhost` in xAI's `calls` session (`docs/PROVIDERS.md` §8, question 1).

## 6. The record sheet, and the results

| Provider | Date | Model | Spending stop | What was checked | Result |
| --- | --- | --- | --- | --- | --- |
| | | | | | |

Also record:
- the VM's kernel and `vf --version`;
- every call that did not answer as the table in section 4 expects, with the error copied exactly;
- the usage-page figures against the proxy's;
- the cut streams' billing;
- the Gemini, `content-type` and xAI findings above.

Before anything leaves the VM, for each provider:

```sh
grep -rlF -f ~/.config/vf-providers/<provider> ~/results     # must print nothing
```

Then copy `~/results` off the VM into the repository as `results/<date>-providers/`, and commit it with the sheet. The keys stay behind.

## 7. End of the day

1. **Revoke every key** in its provider's console. Then confirm each is dead, without putting it on a command line. `printf` is built into the shell, so the key reaches `curl` on its standard input, never in its arguments:

```sh
printf 'header = "authorization: Bearer %s"\n' "$(cat ~/.config/vf-providers/openai)" \
  | curl -s -o /dev/null -w '%{http_code}\n' --config - https://api.openai.com/v1/models   # 401
```

   For Gemini, use the header `x-goog-api-key: %s` and `https://generativelanguage.googleapis.com/v1beta/models`.
2. **Delete the key files,** then **destroy the VM** and its snapshots.
3. **Update `docs/STATUS.md`'s provider table:** each row checked against the real service gets the date and the model. Record the findings in `docs/DECISIONS.md`, and in an issue where something needs changing.

## Rehearsal

The check has a `local` mode, run against llama-server with a random key, to rehearse the day without spending anything:

```sh
LOCAL_BASE_URL=http://127.0.0.1:9931/v1 sh tests/real-providers/check.sh local local ~/results/local
```

It was rehearsed this way on Aroora on 19 December 2026, with llama-server v1.2.0 and `Qwen3-0.6B` (`docs/STATUS.md`).
