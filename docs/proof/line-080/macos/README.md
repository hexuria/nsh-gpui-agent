# macOS development-surface proof, NSH line/0.8.0

Kit commit: `c807b4d9f52a8d7765ebb279e7236554840bcd03`.
Plug host: `nsh-macos-host` built from this pull request's branch. Upstream gallery: `examples/gallery` in the kit checkout. Driver: `gpui-agent-cli 0.6.0` over loopback with the run's token in the environment.

The host was launched through the kit `nsh run` command with `NSH_RUNTIME` pointing at the plug host. No videos were recorded. Paths in the outputs are relative; no home paths or tokens are committed.

## Receipts

- `hello.json`: protocol handshake; the host is `nsh-macos-host`, framework `nsh`, OS `macos`, with trusted desktop input and `paste` advertised.
- `tree-initial.txt`: initial semantic tree read through the kit's development surface.
- `press-button.json`, `tree-button.txt`, `press-input.json`, `tree-input.txt`: pressing the sidebar's Button row navigates to Button, then pressing Input navigates back to Input.
- `type-fast-burst.ndjson` and `tree-after-type.txt`: the City input was typed one character at a time with no pause; the final tree reads `london-fast-burst` and the gallery shows `0 found`.
- `paste.json`: one paste into the Name input, `delivered_verified` with value `pasted-clip`.
- `menu-choose.json`, `menu-choose-reopen.json`, `menu-choose-close.json`: application-menu Sidebar commands through the semantic menu keybinding. Gallery action ids are reissued when it rebuilds the menu, so the later receipts use the id current at that moment.
- `proof-sidebar-open.png`: after the menu command reopened the sidebar; it also shows the typed and pasted values.
- `proof-final.png`: after the menu command closed the sidebar; the typed and pasted values remain.
- `screenshot*.json`: screenshot transfer receipts.
- `refs.env.txt`: client-side refs used by the receipt commands. These are proof-reading aids, not stable app identifiers.

All commands exited zero. The one attempted press of the title-bar sidebar toggle was not part of the proof and is not committed; the menu-opened sidebar was used for row presses instead.
