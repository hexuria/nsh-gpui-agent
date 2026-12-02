# iOS plug proof — line/0.8.0 working tree

Proof of the uncommitted `line/0.8.0` working tree of hexuria/nsh-gpui-agent on the iPhone
simulator: upstream NSH's gallery example (`examples/gallery` of the kit at rev
`1afdcd24b4db74a138a753656115ae6877c11bc0`) with the plug linked, driven by the gpui-agent
CLI 0.5.0 over the loopback agent plane.

- Device: iPhone 18 Pro Max simulator, iOS 27.0, UDID F4E1E75E-3F71-49FC-82FC-6D174FCAE406
- Host: `nsh-gpui-agent-ios-host` built for `aarch64-apple-ios-sim` from this working tree,
  copied into the runtime dir (`cmp` verified) per README "iOS integration"
- Launcher: `nsh-gpui-agent-ios --runtime <runtime> --device <udid> --entry <kit>/examples/gallery`
  with `GPUI_AGENT=1`, loopback `GPUI_AGENT_ADDR`, random one-use `GPUI_AGENT_TOKEN`
  (never written to these receipts; the token file stays inside the app container)
- `nsh` on PATH was a cargo-built `nsh-cli` from the kit checkout (stock nsh absent)
- No videos; no home paths in receipt files; no production services or secrets

## Results

| step | receipt | result |
|---|---|---|
| hello/wait | `01-hello.json` | PASS — protocol 2, app "Native Shell", platform mobile/ios, ready; features include `software_keyboard`, `paste`, `screenshot_inline` |
| tree/snapshot | `02-tree-initial.json` | PASS — gallery index tree, 280 nodes, semantic ids/bounds/names |
| press | `03-press-input-row.json` | PASS — `press n522` ("Input" demo row) `delivered_verified`; navigated to Input demo (`04-tree-input-demo.json`, 260 nodes, textboxes `name`/`email`/`password`/`search`/`code` …) |
| type | `05-type-name.json` | PASS — `type name "Ada Lovelace"` `delivered_verified`, readback value exactly `Ada Lovelace`; `proof-01-typed.png` |
| screenshot | `06-screenshot-typed.json`, `proof-01-typed.png` | PASS — `screenshot --inline` transferred 467677 bytes and wrote the PNG on the Mac |
| paste | `08-paste-name.json` | PASS — after clearing, `paste name "Pasted Text 12345"` `delivered_verified`, readback exactly `Pasted Text 12345`; visible in `proof-02-pasted.png` |
| keyboard hide op | `07-keyboard-show.json`, `14-keyboard-ops-host-refusal.json` | **FAIL — plug bug, see below** — both CLI and raw-protocol host answers are `unsupported_op` |
| keyboard frame assert | `09-tree-keyboard-shown.json`, `12-tree-keyboard-hidden.json` | PARTIAL — see below |

## Keyboard evidence detail

The simulator's hardware keyboard was disconnected (Simulator ▸ I/O ▸ Keyboard) so the
software keyboard appears. With the `name` field focused the keyboard was visibly up
(`proof-05-simulator-keyboard-visibly-up.png`, a Mac-screen capture of the simulator window)
and the gallery demo's own tree-visible status read `Keyboard up, 347 pt`
(`09-tree-keyboard-shown.json`, node `n1866`; also `proof-03-keyboard-up.png`).

`system keyboard-hide` / `system keyboard-show` **cannot be driven at all on iOS**: the host
refuses both with `unsupported_op: this host does not list `system.keyboard_hide` in
hello.features` — proven at raw NDJSON protocol level (HMAC-authenticated, no CLI involved)
in `14-keyboard-ops-host-refusal.json`, so this is the host's own refusal, not a CLI gate.

Instead the keyboard was hidden through the demo's own "On drag" dismiss using the CLI
`drag` op (`11-drag-dismiss.json`, delivered), and the after-tree asserts the keyboard is
gone: node `n1866` reads exactly `Keyboard hidden` in `12-tree-keyboard-hidden.json`
(before: `Keyboard up, 347 pt`), matching `proof-04-keyboard-hidden.png`.

## Plug bugs / gaps found (report-only; nothing fixed)

1. **`system.keyboard_show` / `system.keyboard_hide` unreachable on iOS.** In
   `crates/nsh-gpui-agent/src/lib.rs` `features()` adds those feature names only under
   `cfg!(target_os = "android")`, so an iOS host never advertises them and its own server-side
   feature check then refuses the ops — even though `Op::System` dispatch handles them
   (lib.rs lines ~347–351) and the iOS adapter implements `keyboard()`/`keyboard_frame()`
   in `ios.rs`. Present in HEAD too, not introduced by this working tree.
2. **The keyboard frame never appears in the snapshot on iOS.** While the keyboard was
   visibly up (347 pt per the app itself), the tree contained no `system-keyboard` root node
   (`09-tree-keyboard-shown.json` has exactly one root). `keyboard_frame()` reads the window's
   `keyboardLayoutGuide`; empirically it yields nothing here, so even if the ops were
   advertised, the frame could not be asserted through the plug's own channel — the assertion
   above had to use the app's own tree-visible keyboard status instead.
3. Minor: after `type`/`paste` the readback reports `"focused": false` although the field
   holds the software keyboard's focus; consistent with the upstream iOS fixture failures the
   README already records (keyboard focus), noted not repaired.

## Focused re-run after the feature/frame fix (receipts 20–28)

After the working-tree fix (feature advertisement under `cfg(ios)`, forced `layoutIfNeeded()`
on every `keyboard_frame()` read) the host was rebuilt, re-copied (`cmp` verified) and the
focused proof re-run on the same simulator:

| step | receipt | result |
|---|---|---|
| hello | `20-hello.json` | features now list `system.keyboard_show` and `system.keyboard_hide` |
| type | `21-type-name.json` | PASS — `type name "Grace Hopper"` `delivered_verified` |
| keyboard up state | `22-tree-keyboard-shown.json` | app status `Keyboard up, 347 pt`; **still no `system-keyboard` root node (roots: 1)** |
| **keyboard hide** | `23-keyboard-hide.json`, `26-keyboard-hide-cycle.json` | **DELIVERED** — `ok: true, delivery_status: delivered_unverified` (previously `unsupported_op`); the software keyboard visibly disappears (`proof-06-screen-keyboard-up.png` → `proof-07-screen-keyboard-hidden.png`) and the app's tree status flips to `Keyboard hidden` (`24-tree-after-hide.json`, `27-tree-after-hide-cycle.json`) |
| keyboard show | `28-keyboard-show.json` | reaches the implementation: with no input focused the host answers `no input has the focus` (`delivery_uncertain`) — a semantic refusal, not a feature gate |
| paste regression | `25-paste-verify.json` | PASS — `paste name "Paste Still Works"` `delivered_verified`, exact readback |

**Verdicts:** `keyboard_hide` IS now delivered and actually hides the iOS software keyboard —
proven visually and through the tree. However the `system-keyboard` frame node STILL never
appears in the snapshot while the keyboard is up (roots stay 1 in every tree, before and after),
so the forced `layoutIfNeeded()` did not repair frame detection; the frame-gone assertion is
vacuous through the plug's own channel and was evidenced instead by the app's tree-visible
keyboard status plus Mac-screen captures of the simulator. Remaining gap: whatever keeps
`keyboardLayoutGuide.layoutFrame` zero/ safe-area-sized in this host (NSH window not driven by
Auto Layout is a suspect) is not fixed by forcing layout passes.

## Notes

- Inline screenshots capture the app surface only; the software keyboard is outside it, so
  `proof-05-…` (Mac-screen capture) is the visual keyboard-up evidence.
- CLI/protocol version skew: the plug links gpui-agent protocol 0.6.0 while the CLI is 0.5.0;
  all exercised ops were interoperable regardless.
- The plug's `paste` inserts at the caret as one paste (verified end-append first, then exact
  value after clearing).
