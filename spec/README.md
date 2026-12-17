# spec/

The KillHook specification lives at <https://github.com/killhook/killhook>:
the Internet-Draft, the record schema, the example records and the conformance
rule. Read it there, at its latest commit. This repository keeps no copy, so
that what it cites is never out of date. Change the specification there.

- Draft: [`draft/draft-krishnamoorthy-killhook-00.txt`](https://github.com/killhook/killhook/blob/main/draft/draft-krishnamoorthy-killhook-00.txt)
- Schema: [`schema/killhook.schema.json`](https://github.com/killhook/killhook/blob/main/schema/killhook.schema.json)
- Conformance: [`CONFORMANCE.md`](https://github.com/killhook/killhook/blob/main/CONFORMANCE.md)

## Where the code stands

Checked against killhook/killhook at
[c3859b4](https://github.com/killhook/killhook/commit/c3859b4), 16 December
2026. When the specification moves, check this list again.

The code implements the record format of an earlier revision,
[6124386](https://github.com/killhook/killhook/commit/6124386). The records it
writes lack what later revisions added:

- a report's `id`, now required;
- `basis` and `window_ms` on each report item, now required;
- `ext` on orders, reports and resets, which is optional;
- `class` on a tool or credential grant, and `calls` on a report, both
  optional.

So the reports VioletFish writes today do not validate against the current
schema. Implementing these fields is a separate item.

The commit check for released calls (Section 8 of the draft, with the call
token, check, verdict and outcome records) is not implemented. The draft does
not require it for the Hookable level, and says the authors' implementation
is in progress. Reset is Section 9 of the current draft. The draft's new
Appendix C, Implementation Status, lists VioletFish 0.1.0 and agrees with this
list.
