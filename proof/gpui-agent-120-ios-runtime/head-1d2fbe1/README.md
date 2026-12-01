# Runtime validation at final head `1d2fbe1` — hexuria/nsh-gpui-agent PR #42

Validated commit: `1d2fbe194871ebc28587462fbe335f1d496aaf3f` (`agent: Close clipboard provenance races`, branch `feat/gpui-agent-ios-web-menu`), fetched and verified with `git log -1 --format=%H`.
Same environment as the preliminary run: cargo 1.100.1, iPhone 17 Pro simulator iOS 27.0 (UDID 405F45A9-B471-47B7-A5D9-E545EA624713), gpui-agent CLI v0.5.0 (hexuria/gpui-agent `84bd013`). Host rebuilt from this commit (`cargo build --locked -p nsh-gpui-agent-ios-host --target aarch64-apple-ios-sim` + `-p nsh-gpui-agent-ios`), copied to `$HOME/.nsh-agent-runtime/ios/iphonesimulator/nsh-ios-host` and `cmp`-verified per README. `RUSTC_WRAPPER=` empty, dedicated build folder, `nsh update` never run. The gallery reopened directly on the Inputs demo (last-open demo persists), so no navigation step was needed.

## Results at this head (all PASS, identical shape to preliminary 130f7a42 run)

| File | Proves |
|---|---|
| 01-hello.json | protocol 2 host, `modifiers` absent from features |
| 04-snap-after-setvalue.json | `name`="Juan" → `selection: 4-4`; empty `email` → `selection: 0-0` |
| 06-snap-after-type.json | typed "Dela" → "JuanDela" → `selection: 8-8` — caret tracks text length |
| 08-snap-emoji.json | "A😀B" (4 UTF-16 units, 3 code points) → `selection: 4-4` — offsets are UTF-16 |
| 09-key-cmdv.json | cmd+V refused `unsupported_op` — honest fail-closed, modifiers unsupported on iOS |
| 11-snap-after-paste.json | paste-insert "zz" → "A😀Bzz" → `selection: 6-6` — correct UTF-16 caret after paste |
| 13-snap-final.json | `email`="maria@example.com" → `selection: 17-17` |
| inputs-final.png | screenshot of the Inputs page at chain end |
| sim-run.mov | Simulator-only video covering the whole chain above |

`system-text-menu` count is 0 in every snapshot — never projected on iOS.

## What the new commit changes and what this run proves about it

`1d2fbe1` hardens malformed selection handling (negative/reversed offsets rejected in `input_selection`) and clipboard provenance (NSString equality, fail-closed when the clip cannot be compared). Selection reporting behavior on well-formed input is materially unchanged — and this run reproduces exactly the same correct caret/UTF-16 offsets as the preliminary run. The malformed-selection and provenance paths cannot be driven through the wire protocol from outside (they concern internal native edge cases and the unsupported-modifier clipboard path), so their hardening is verified here only by the absence of regressions in the observable behavior, not by direct exercise.

## Limitations

- Same as the preliminary run: scroll `delivered_unverified`, carets only (no non-collapsed ranges), simulator only.
- The clipboard-provenance internals remain unobservable end-to-end because iOS modifier delivery is unsupported by design.
