# e2e accounts-927-second on android

App b6176fd4, gpui-agent-cli 0.5.0, host mobile (phone), features: press, scroll, drag, swipe, long_press, system.back, software_keyboard, paste, system.rotate, system.keyboard_show, system.keyboard_hide, system.background, system.foreground, press_within, assert_states, snapshot_since, snapshot_compact, expect_fingerprint, secret_redaction, screenshot_inline.

| # | recipe | result | ms | failing step | error / note |
|---|---|---|---|---|---|
| 1 | sign-in-mock-fresh | pass | 23434 |  |  |
| 2 | setup-start | pass | 4737 |  |  |
| 3 | sign-up | pass | 58354 |  |  |
| 4 | sign-out-a | pass | 10405 |  |  |
| 5 | account-b-sign-in | pass | 19559 |  |  |
| 6 | setup-start-b | pass | 3389 |  |  |
| 7 | sign-up-b | pass | 54547 |  |  |
| 8 | sign-out-b | pass | 10477 |  |  |
| 9 | account-a-return | pass | 19864 |  |  |
| 10 | account-a-data | pass | 14738 |  |  |
