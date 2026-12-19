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
[ab87f5f](https://github.com/killhook/killhook/commit/ab87f5f), 19 December
2026. When the specification moves, check this list again.

Since [c96f616](https://github.com/killhook/killhook/commit/c96f616), the
previous commit checked, only the schema's description of `epoch` changed: it
now agrees with the draft's Section 6.2, that epochs need not be unique, that
a receiver does not require successive orders' epochs to increase, and that
the epoch orders a reset relative to an order from the same issuer. VioletFish
already works that way: orders of one kind are accepted in any order, and a
record older than a later record of the other kind from the same key, for an
overlapping name, is refused as superseded (D-41).

Every order, report and reset the test suite writes validates against the
schema at the upstream repository's latest commit; CI checks this on each
push (item S3, D-89). What the records still lack is optional:

- `ext` on orders, reports and resets;
- `class` on a tool or credential grant, and `calls` on a report, which come
  with the commit check.

Orders and resets a supervisor receives may carry `ext`: it must be an object
whose member names are reversed domain names, and what it holds is ignored. A
record with any other member not defined for it is refused, as Section 5
requires (item S4, D-90).

The commit check for released calls (Section 8 of the draft, with the call
token, check, verdict and outcome records) is not implemented. The draft does
not require it for the Hookable level, and says the authors' implementation
is in progress. Reset is Section 9 of the current draft. The draft's
Appendix C, Implementation Status, describes release 0.1.0, whose reports lack
`id`, `basis` and `window_ms`. That is still true of 0.1.0 but not of the code
on `main`; once a release includes item S, the appendix can drop it.
