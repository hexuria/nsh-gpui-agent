# Windows text-menu runtime proof

Runtime evidence for `hexuria/nsh-gpui-agent` commit `6d7c481ddf0c3e611640de6f5a7f8fb6ba6080ee` driving the gallery from `hexuria/nsh` commit `317a96cbad593f0d88e2ac614702c29f4e2116bb` on Windows Server 2022.

The host was built as `nsh-windows-host.exe` from the adapter checkout and placed in a scratch runtime root. The gallery ran with `GPUI_AGENT=1`, loopback `127.0.0.1:17421`, a random nonempty token, and `NSH_RUNTIME` pointing at that scratch root. The token is not present in this evidence.

## What the evidence proves

- `modal-menu-proof.mp4` — final 14.8-second annotated desktop recording of the modal text-menu flow. It proves the visible UI sequence happened on this machine; it is not a substitute for the machine-readable JSON snapshots.
- `insertion-menu.png` — native insertion menu open over the input. It proves a menu was visibly open; it does not by itself prove semantic projection.
- `selection-menu.png` — native selection menu open after Select All. It proves the visible menu state; it does not prove clipboard ownership.
- `restored-paste.png` — input visibly restored after owned paste. It proves the final visible value; exact value evidence is in the JSON snapshots.
- `foreign-paste-refused.png` — state after foreign paste refusal. It does not by itself prove refusal; the refusal is in `final-12-click-foreign-paste.txt`.
- `password-menu.png` — visible password-menu state. Because `gpui-agent` does not move the physical mouse before opening the menu, the native menu appeared at the pointer location near another input; semantic ownership evidence is in `final-14-password-menu.json`.
- `hello.txt` and `doctor.txt` — the pinned CLI connected to the running Windows host; doctor completed a semantic snapshot.
- `environment-proof.txt` — exact commits, runtime root, launch command shape, and process proof. It redacts the token and does not prove correctness of any menu behavior.
- `run-menu-proof-final.ps1` — the exact scripted final flow. It documents commands, but script text alone is not evidence that they succeeded.
- `final-01-*` — setting the target input to `menu-proof` succeeded.
- `final-02-*` and `final-03-*` — secondary press opened the menu and a full JSON snapshot completed while the Win32 modal menu was open. `final-03-insertion-menu.json` proves `system-text-menu` existed with state `insertion`, owner field `n3940`, `system-text-menu-paste`, and `system-text-menu-select-all`. This successful snapshot during `TrackPopupMenuEx` is the critical proof that posted `UiThread::invoke` closures execute inside the menu modal loop. `final-03-insertion-menu-refs.txt` proves the refs view omitted `system-text-menu`; therefore the stricter “visible in `snapshot --refs`” requirement was not met.
- `final-04-*` — clicking `system-text-menu-select-all` succeeded and the input selection was ordered UTF-16 `0-10`.
- `final-05-*` and `final-06-*` — the reopened menu was projected as `selection`; a full JSON snapshot again completed while the modal menu was open. The refs output again omitted `system-text-menu`.
- `final-07-*` — clicking `system-text-menu-copy` succeeded; clipboard text was `menu-proof` and the Windows clipboard sequence number changed. These files do not prove paste ownership by themselves.
- `final-08-*` — deletion of the selected text left the input empty.
- `final-09-*` and `final-10-*` — clicking `system-text-menu-paste` after menu Copy succeeded and restored the input value to `menu-proof`.
- `final-11-*` and `final-12-*` — overwriting the clipboard externally with `foreign-proof` invalidated ownership. Paste was still exposed as enabled, but clicking it failed with `the clipboard was not set by this run`; the input remained `menu-proof`.
- `final-13-*`, `final-14-*`, and `final-15-*` — the password input accepted masked text; its `system-text-menu` projected with no child item IDs, so cut/copy/paste/select-all were absent. A direct copy attempt failed because `system-text-menu-copy` did not exist. The refs output again omitted `system-text-menu`.
- `.meta` files — command durations/exit metadata for their same-named outputs. They do not prove semantic behavior alone.
- `final-flow-status.txt` — the scripted final flow reached completion.

## What this evidence does not prove

- It does not prove every Windows application or every NSH input configuration.
- It does not prove that `snapshot --refs` exposes menus; in this run full JSON snapshots exposed them while refs output omitted them.
- It does not prove first-attempt determinism: an initial unrecorded owned-paste attempt after Copy refused once, then the final clean recorded run succeeded.
- It does not expose or validate any token, credential, real taxpayer data, or network submission behavior.
- It does not test non-loopback agent access.
