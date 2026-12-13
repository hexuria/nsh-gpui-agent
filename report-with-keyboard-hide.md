# e2e accounts-927-second on android

App b6176fd4, gpui-agent-cli 0.5.0, host mobile (phone), features: press, scroll, drag, swipe, long_press, system.back, software_keyboard, paste, system.rotate, system.keyboard_show, system.keyboard_hide, system.background, system.foreground, press_within, assert_states, snapshot_since, snapshot_compact, expect_fingerprint, secret_redaction, screenshot_inline.

| # | recipe | result | ms | failing step | error / note |
|---|---|---|---|---|---|
| 1 | sign-in-mock-fresh | pass | 13194 |  |  |
| 2 | setup-start | pass | 3444 |  |  |
| 3 | sign-up | fail | 20572 | s11 | `node 1164` is offscreen (it has no native view); on screen: ["New tax profile", "The 9-digit TIN, the registered name and the head office's address. Branches inherit the address unless you change it.", "TIN", "1", "2", "3", "4", "5", "6", "7", "8", "8", "-", "-", "Taxpayer type", "Individual", "Registered name", "Start from", "Nothing yet: I choose the forms", "Add a tax year after, and choose its forms.", "Head-office address", "ZIP code", "Choose…", "RDO", "Choose…", "Phone", "Email", "Verify this TIN", "Optional", "Add both photos to send returns from the app. Skip this and you can still prepare and print; you can verify later.", "No Form 2303 (employee)", "Has a Form 2303 (business)", "TIN ID", "Tap to add", "Selfie", "Tap to add", "+ National ID (optional, makes the check stronger)", "Cancel", "Create taxpayer"] [screenshot](03-sign-up/failure.png) |
| 4 | sign-out-a | not run | 0 |  | sign-up failed and the suite needs it |
| 5 | account-b-sign-in | not run | 0 |  | sign-up failed and the suite needs it |
| 6 | setup-start-b | not run | 0 |  | sign-up failed and the suite needs it |
| 7 | sign-up-b | not run | 0 |  | sign-up failed and the suite needs it |
| 8 | sign-out-b | not run | 0 |  | sign-up failed and the suite needs it |
| 9 | account-a-return | not run | 0 |  | sign-up failed and the suite needs it |
| 10 | account-a-data | not run | 0 |  | sign-up failed and the suite needs it |
