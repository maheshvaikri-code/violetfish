# spec/

The KillHook specification now has its own home:
<https://github.com/killhook/killhook>. That repository is the source of truth
for the Internet-Draft, the record schema, the example records and the
conformance rule.

The files here are a copy kept so that this repository builds and tests
without a network. They match killhook/killhook at commit
[7de5817](https://github.com/killhook/killhook/commit/7de5817) (draft 00,
records v0.1). Change the specification there first, then update the copy here.

## Where the code stands

The code implements the record format of the earlier revision,
[6124386](https://github.com/killhook/killhook/commit/6124386). The records it
writes lack what 7de5817 added:

- a report's `id`, now required;
- `basis` and `window_ms` on each report item, now required;
- `ext` on orders, reports and resets, which is optional.

So the reports VioletFish writes today do not validate against
`killhook.schema.json` here. Implementing these fields is a separate item.
Until it is done, this section stays, and the copy is not refreshed again
without saying here what the code does not yet do.
