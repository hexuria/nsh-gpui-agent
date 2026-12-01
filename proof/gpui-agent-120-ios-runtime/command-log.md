# Command log — gpui-agent-120 iOS runtime validation

Repo: hexuria/nsh-gpui-agent at exact `130f7a42317553c01988afa46a7b4f9927166516`
CLI: hexuria/gpui-agent main `84bd013` (includes required `fcfc5693`), gpui-agent CLI v0.5.0
Host: iPhone 17 Pro simulator, iOS 27.0 (UDID 405F45A9-B471-47B7-A5D9-E545EA624713)
App: pinned NSH gallery (nsh `365864ba`, examples/gallery) via `nsh-gpui-agent-ios` launcher, `GPUI_AGENT=1`, addr 127.0.0.1:17421
`cargo --version`: cargo 1.100.1 (rustup, stable); `RUSTC_WRAPPER=` empty. Dedicated build folder `/Users/devin/BuwizJobs/gpui42/target` (host) and `target-cli` (CLI). `nsh update` never run.

All driving was through gpui-agent operations only. No fixed-coordinate taps, no OS-level input.

| # | Command | File | Result |
|---|---|---|---|
| 01 | `gpui-agent hello` | 01-hello.json | ok, protocol 2, features list lacks `modifiers` |
| 02 | `gpui-agent snapshot` | 02-snapshot-initial.json | ok, 713 nodes (matches README expectation) |
| 03 | `gpui-agent scroll --x 200 --y 700 --dy -1200` ×2 | 03-scroll1.json, 03b-scroll2.json | delivered_unverified; node bounds unchanged in tree |
| 05 | `gpui-agent press n522` (Inputs demo row) | 05-press-input-try1.json | delivered_verified; navigated to Inputs page |
| 06 | `gpui-agent snapshot` | 06-snapshot-inputpage.json | 432 nodes; textboxes `name`, `email`, `password` visible |
| 07 | `gpui-agent set-value name "Juan"` | 07-setvalue-juan.json | delivered_verified |
| 08 | `gpui-agent snapshot` | 08-snapshot-after-setvalue.json | `name` states: `selection: 4-4` — caret after 4 chars |
| 09 | `gpui-agent type name "Dela"` | 09-type-dela.json | delivered_verified, value `JuanDela` |
| 10 | `gpui-agent snapshot` | 10-snapshot-after-type.json | `name` states: `selection: 8-8` — caret moved with text length |
| 11 | `gpui-agent set-value name "A😀B"` | 11-setvalue-emoji.json | delivered_verified |
| 12 | `gpui-agent snapshot` | 12-snapshot-emoji.json | value `A😀B` (3 code points, 4 UTF-16 units); states: `selection: 4-4` — offsets are UTF-16 |
| 13 | `gpui-agent key name v --mod cmd` | 13-key-cmdv.json | rc=1 `unsupported_op` — host does not advertise `modifiers`; refused honestly |
| 14 | `gpui-agent paste name "zz"` | 14-paste-zz.json | delivered_verified, value `A😀Bzz` |
| 15 | `gpui-agent snapshot` | 15-snapshot-after-paste.json | states: `selection: 6-6` — 6 UTF-16 units, caret correct after paste-insert |
| 16 | `gpui-agent paste name` (no text) | 16-paste-noarg.json | rc=2 CLI usage error — no clipboard-paste op exists; TEXT is required |
| 17 | `gpui-agent type email "maria@example.com"` | 17-type-email.json | delivered_verified |
| 18 | `gpui-agent snapshot` | 18-snapshot-email.json | `name` `Maria` → `selection: 5-5`; `email` 17 chars → `selection: 17-17` |
| 19 | (video re-run, after simulator restart) `gpui-agent set-value/type` on name/email | 19-snapshot-video-run.json, simulator-run.mov | visible typing captured in video |

Screenshots: `input-page-with-caret.png` (after the emoji/zz sequence), `input-page-final.png` (after Maria/email).
Video: `simulator-run.mov` — Simulator-only recording of the visible type/set-value sequence (re-run; the original full-run recording was lost to a stuck CoreSimulator recording session and is documented in README).
