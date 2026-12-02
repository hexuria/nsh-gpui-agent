# Windows proof: upstream NSH 0.8.0 development surface

Kit: `hexuria/nsh` `fix/line-080-windows` commit `9d14edd68d4d1a99d1b662603168894f38475d6d`.
Plug: this branch, with `nsh-agent-actions` feature `dev-surface` enabled in `nsh-gpui-agent-windows`.

## Compile and unit gates

- `nsh-platform-windows` builds and tests with and without feature `dev` in the kit branch.
- The upstream Windows workflow commands in `.github/workflows/windows.yml` passed on the kit branch, including the `rust-exports` and `gallery-rs` TSX checks.
- Plug gates passed here: `cargo test -p nsh-agent-actions --features dev-surface` (130 passed), `cargo test -p nsh-gpui-agent-windows` (22 passed), `cargo build -p nsh-gpui-agent-windows --bin nsh-windows-host`, `cargo clippy -p nsh-gpui-agent-windows -p nsh-agent-actions --all-targets --features dev-surface -- -D warnings`, and `cargo fmt --all -- --check`.

## Why the development-surface additions exist

The strict semantic tree needs exact mounted-engine data, not the public out-of-process accessibility projection: engine node ids, parent/child and stack order, test ids, event listener masks, installed keymap bindings, application-menu action ids and roles, text spans, canvas metadata and native geometry. Upstream 0.8.0 exposes no wire query for that whole snapshot. The kit development surface therefore carries these exact additions:

- `Scene::screen_snapshot(&self) -> Result<ScreenSnapshot, String>`
- `RemoteScene::screen_snapshot(&self) -> Result<ScreenSnapshot, String>`
- `SceneQuery::ScreenSnapshot`
- `Screen::snapshot(&self) -> ScreenSnapshot` and the serializable `ScreenSnapshot` / `ViewSnapshot` data

Windows also needed the compile fixes in the kit commit above so its in-process `DevSurface` can invoke those queries and native actions on the UI thread.

## CLI proof

The upstream gallery ran on this Windows machine through the plug host. It was launched with `NSH_GALLERY_DEMO=Stocks` so the menu proof is deterministic. The CLI used loopback only, with the token in the environment and never written to these receipts. `commands.json` records command names, arguments and exit codes.

Visible window, in order:

1. `01-tree.json`: tree answered.
2. `02-press.json`: press on the `Search demos` input answered ok.
3. `03-type-fast-burst.json`: a 62-character mixed-case alphanumeric burst was typed key by key.
4. `04-tree-after-burst.json` and `05-burst-verification.txt`: all 62 characters landed in exact order; zero were lost.
5. `06-screenshot.png`: screenshot captured.
6. `07-keybindings.json` and `08-menu-choose.json`: menu keybinding `menu.Go/Next Demo#10` was resolved by path and id and fired.
7. `09-tree-after-menu.json` and `10-menu-verification.txt`: the AI Chat demo marker `Markdown, a table, code` appeared after the menu choose.

## Hidden and covered windows

The window state files show the actual transitions. `11-minimized-state.json` reports `minimized:true`; `15-restored-state.json` reports `minimized:false`. During the covered check, a maximized Notepad window (`16-cover-open.json`) was in front of the gallery and was closed afterward (`20-cover-close.json`).

Exactly what worked while the gallery window was minimized:

- tree: yes, exit code 0 (`12-minimized-tree.json`)
- press: yes, exit code 0 (`13-minimized-press.json`)
- screenshot: yes, exit code 0 (`14-minimized-screenshot.json`, image in `14-minimized-screenshot.png`)

Exactly what worked while the gallery window was covered:

- tree: yes, exit code 0 (`17-covered-tree.json`)
- press: yes, exit code 0 (`18-covered-press.json`)
- screenshot: yes, exit code 0 (`19-covered-screenshot.json`, image in `19-covered-screenshot.png`)

The screenshots are full window bitmaps even while minimized or covered because the Windows surface renders through `PrintWindow`/its offscreen fallback rather than depending on the visible compositor frame.
