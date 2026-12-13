# Decoy scan benchmark (item P)

This is the program behind the figures in [`docs/DECOY-RULE.md`](../../DECOY-RULE.md), section 1, and the checks in section 3. It measures what scanning a model request body for decoy strings would cost, beside the work the proxy already does on every body: parsing the JSON and hashing the body. It is not part of the VioletFish workspace, and nothing in VioletFish depends on it.

```
cargo build --release --locked
./target/release/p-scan-bench <corpus dir>
```

The corpus is any folder of text. Its `.rs`, `.md`, `.sh` and `.toml` files fill the request bodies with realistic tool output; `target` and `.git` folders are skipped. The tokens are made by a fixed pseudo-random generator, so every run uses the same ones.

The program writes to standard output:

- the correctness checks (`check` lines);
- one line per measurement: the kind of body, its size in bytes, the method, the number of decoys, the median time in milliseconds, and the rate in MiB/s.

Standard error gets the corpus size and the matcher's build time. The program never prints a token or a body.

`results/` holds three runs on Aroora, on 13 December 2026 from 22:59 to 23:02 UTC:

- the program's output, `run1.tsv` to `run3.tsv`;
- its standard error, `run1.stderr` to `run3.stderr`;
- each run's start and end times, with the host's load average, in `meta.txt`.

The corpus was the copy of this repository on Aroora (701,624 bytes). The program ran on the host while the AgentOutlaw table run was stopped. Two unrelated virtual machines kept running beside it.
