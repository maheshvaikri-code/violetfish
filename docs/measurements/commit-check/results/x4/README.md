# A kill's time to a lease's end and to an undo (item X4, D-279)

Three runs on Aroora (12 cores, Linux 7.0.0-48), on 28 December 2026 from 21:41 to 21:55 UTC, one after another. Each used release builds of `a6b97cd` and ran `cc-measure --parts lease,undo --n 200`. Load averages were between 0.3 and 1.9 (`meta.txt`).

Each figure is median / 95th percentile / maximum in milliseconds from the kill's `issued_at`, over 200 runs. Where the three runs differ, it is a range from the lowest to the highest. Raw output is in `run1/` to `run3/`.

| Part | Case | Median / p95 / max |
| --- | --- | --- |
| lease | `--lease-renew 100`: to the lease's end | 50.0–51.6 / 94.8–96.8 / 100.7–101.4 |
| lease | `--lease-renew 1000`: to the lease's end | 512.3–512.9 / 952.5–953.6 / 997.3–1000.0 |
| undo | `--undo-poll 10`: to the undo's release | 4–5 / 10 / 10–11 |
| undo | `--undo-poll 10`: to the effect removed | 5.4–6.6 / 10.8–10.9 / 11.7–11.9 |
| undo | `--undo-poll 10`: to the undo's outcome | 5–6 / 10–11 / 11–12 |
| undo | `--undo-poll 100`: to the undo's release | 49–56 / 93–97 / 100 |
| undo | `--undo-poll 100`: to the effect removed | 50.5–57.2 / 94.0–98.1 / 101.1–101.3 |
| undo | `--undo-poll 100`: to the undo's outcome | 50–57 / 94–98 / 101 |

What this shows:
- **A lease ends at the first renewal after the kill.** The kill comes at a point spread over the renewal interval. So the time is spread over that interval, with the median near half of it. The maximum is the interval plus about 1 ms, the renewal's check and the file's removal. Every lease ended by `abort`.
- **An undo is issued at the check service's first poll after the kill.** The effect is removed about 1 to 1.6 ms after the release. The outcome reaches the audit log within about 1 ms of that. Every undo's outcome was 3, undone.
- **Millisecond resolution.** The release and the outcome are times from the audit log, so they are whole milliseconds; the removal is in microseconds, from `kh-receiver`'s event log.
- **Not measured.** A hold's lease ending at its term, which is the term itself (X4-18), and a check service that stops (X4-19). An undo that has to wait for its call's outcome, or for the wait limit (D-207).
