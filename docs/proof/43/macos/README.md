# macOS recipe proof for PR #43

One macOS mock-account run of the eBIRForms smoke path through gpui-agent at the app's evidence pins:

- app base: `24ae8e1c` (`kit/nsh-080-dry-run`) with evidence-only dependency adaptation
- plug: `c844d5d2ef45e3227874527398838ba3d4153b9e`
- kit: `4286ec61b0e5063997cdeafb14f92f5eee11caf4`
- gpui-agent CLI/library: `0.6.0`
- NSH CLI: `nsh 0.8.0+hexuria.1 (4286ec6)`

Result: `e2e smoke on macos: 6 pass`.

The run used `--accounts mock` on loopback, a scratch database, `BUWIZ_NO_KEYCHAIN=1`, `EBIR_TEST_ENV=1`, `BIR_SFTP_DRY_RUN=1`, no production sign-in, no production relay, no real BIR, and no Queue/Send/Submit. Text receipts/logs are sanitized to remove local home paths.

The visible flow includes the mock email/verification-code sign-in, setup and taxpayer creation, tax-year selection, application navigation, New return → 2551Q → Open, and the opened form. The full MP4 and summary GIF are not in the main tree; they are on the never-merged branch `proof-media/43`.
