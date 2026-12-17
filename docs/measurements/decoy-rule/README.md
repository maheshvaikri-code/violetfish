# Decoy rule benchmark, 64 decoys (item P, D-67)

This is the program behind the figures in [`docs/DECOY-RULE.md`](../../DECOY-RULE.md), section 1, "64 decoys, the rule as built". It times the decoy rule as built, `killhookd::decoy::Decoys`, with 64 decoys, the most one run may hold, beside the work the proxy already does to every request body: parsing the JSON and hashing the body. It is not part of the VioletFish workspace, and nothing in VioletFish depends on it.

```
cargo build --release --locked
./target/release/p-rule-bench <corpus dir>
```

It builds against `crates/killhookd` in this tree, so it measures the code of the branch it is on.

The bodies, the timing and the token generator are those of [`../decoy-scan`](../decoy-scan/), the prototype measured before the rule was built. The generator is drawn from in the same order, so the first 16 of the 64 tokens, and the bodies, are the same for the same corpus, and the rows for 16 decoys can be set beside that program's. One body is new: `adversarial-64`, made of the prefixes of all 64 decoys, with a space after the last one too. Without that space the filler, which repeats, ran the last prefix into the first, and with these tokens that wrote the 64th decoy whole.

The program writes to standard output:

- the correctness checks (`check` lines), with the 64 decoys: true or false only;
- one line per measurement: the kind of body, its size in bytes, the method, the number of decoys, the median time in milliseconds, and the rate in MiB/s.

The methods:

- `already:parse-json`, `already:hash`: what the proxy does today;
- `rule:raw-body`: `Decoys::found` on the body as sent;
- `rule:decoded-strings`: `Decoys::found_in_json` on the parsed body;
- `rule:every-check`: both, plus the request head and the target: what the proxy does to a request whose body is not compressed. A clean request takes every check.

Before measuring, the program checks that the tokens pass the rule's own file checks (`decoy::parse`), and that no body, nor a clean request's head, matches; it stops otherwise. Standard error gets the corpus size, the number of strings and matchers, and the time to build the matchers. The program never prints a token or a body.

`results/` holds three runs on Aroora, on 17 December 2026 from 17:20 to 17:21 UTC:

- the program's output, `run1.tsv` to `run3.tsv`;
- its standard error, `run1.stderr` to `run3.stderr`;
- the machine, and each run's start and end times with the host's load average, in `meta.txt`.

The corpus was the tree of the `p-decoy-rule` branch on Aroora, with this program in it (822,205 bytes). The program ran on the host after the AgentOutlaw table run had finished, beside the host's own work: three virtual machines, a VM manager using one core, and a Go build when the first run started.
