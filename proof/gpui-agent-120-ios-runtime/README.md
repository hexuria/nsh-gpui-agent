# Runtime validation evidence — hexuria/nsh-gpui-agent PR #42 @ `130f7a42`

Validated commit: `130f7a42317553c01988afa46a7b4f9927166516` (branch `feat/gpui-agent-ios-web-menu`)
Environment: macOS arm64, cargo 1.100.1 (rustup stable), iPhone 17 Pro simulator (iOS 27.0, UDID 405F45A9-B471-47B7-A5D9-E545EA624713), gpui-agent CLI v0.5.0 built from hexuria/gpui-agent main `84bd013` (includes required `fcfc5693`). Dedicated build folders, `RUSTC_WRAPPER=` empty, `nsh update` never run.

## What each file proves

**Selection reporting (PASS)** — input nodes carry `selection: start-end` states with plausible ordered UTF-16 offsets that move consistently with text length:

- `08-snapshot-after-setvalue.json`: `name` = "Juan" → `selection: 4-4` (caret after 4 chars)
- `10-snapshot-after-type.json`: `name` = "JuanDela" → `selection: 8-8` (caret moved exactly by the typed length)
- `12-snapshot-emoji.json`: `name` = "A😀B" (3 code points, 4 UTF-16 units) → `selection: 4-4` — proves offsets are UTF-16, not bytes or code points
- `15-snapshot-after-paste.json`: `name` = "A😀Bzz" → `selection: 6-6` — correct UTF-16 caret after paste-insert
- `18-snapshot-email.json`: `name` = "Maria" → `5-5`; `email` = "maria@example.com" (17 chars) → `17-17`

**Fail-closed menu/clipboard (PASS as far as testable)**

- No snapshot contains `system-text-menu` anywhere in the tree (verified across 06/08/10/12/15/18) — the edit menu is never projected on iOS
- `13-key-cmdv.json`: a cmd+V chord is refused with `unsupported_op` because the iOS host does not advertise `modifiers` in `hello.features`. This refusal is the expected honest behavior — iOS modifier delivery is unsupported, and the host fails closed instead of pretending.
- `16-paste-noarg.json`: the CLI has no paste-from-clipboard operation at all (TEXT argument required), so there is no path by which clipboard text alone could be treated as clipboard-owned input. The `paste` op that exists inserts explicit text through the input pipeline (`14`/`15`).
- What is NOT proven: the internal pasteboard-provenance plumbing (changeCount comparison) cannot be exercised end-to-end without modifier delivery, so no clipboard-owned paste can be triggered on iOS at all. The fail-closed posture is proven; positive clipboard provenance is out of reach on this host by design.

**UI evidence**

- `simulator-run.mov` — Simulator-only video of visible typing/selection behavior driven purely through gpui-agent ops
- `input-page-with-caret.png`, `input-page-final.png` — screenshots of the Inputs demo page mid-validation
- `command-log.md` — full command/result table
- `01-hello.json` — host capabilities advertisement (note: `modifiers` absent)

## What this evidence does NOT prove

- The first recording of the complete initial run (navigation scroll → press → full typing chain) was lost: the CoreSimulator recording session became stuck ("Host recording is already in progress") and its unfinished data file lacked the finalized QuickTime moov atom. The video here is a faithful re-run of the same typing operations on the same app, captured after a simulator reboot, and shows the same visible behavior. All JSON snapshots of the original run are intact.
- Scroll delivery: `delivered_unverified` — the semantic tree bounds did not change after scrolling (content-relative coordinates), so scroll correctness is not visually proven here.
- Selection ranges (non-collapsed start ≠ end) were not exercised — only caret positions, as ordered by the job ("at least a caret after typing").
- No real-device proof; simulator only.

## Limitations / validation gaps

- iOS modifier delivery is unsupported by design on this host; keyboard-chord clipboard paths are untestable, and their refusal is the proven-correct behavior.
- Pasteboard provenance internals (changeCount comparison) are not observable through the wire protocol; proven indirectly only by the absence of any clipboard-owned treatment.
