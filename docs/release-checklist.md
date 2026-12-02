# Network production verification

The production repository, Publisher setup, release, Catalog publication and Host integration were authorized for this work. The active Host branch is `refactor/complete-platform-shell`; the old `refactor/remove-all-builtins` branch is reference material only.

## Published releases

- Public repository: https://github.com/attsontools/atnetwork
- Baseline: `v0.1.0-alpha.1`, successful five-target Actions run `46893783554`.
- Candidate: `v0.1.0-alpha.2`, successful five-target Actions run `46895354550`.
- Each release contains exactly five standalone installers and five Publisher-signed `.atpkg` files.
- Publisher `attson-network-2026-01` is delegated by signed Root sequence 15, backed up offline and provisioned in the `prod` environment.
- Catalog PRs 132 and 135 published both versions; current Catalog sequence 38 offers `0.1.0-alpha.2`.
- Catalog publication verified all five target packages per release: signature, hashes, exact service/UI/license payload, target, version, Host API and permissions.
- `v0.1.0-alpha.0` failed CI and is preserved for audit; it is not the tested baseline. Its Ping process timeout failure was fixed by bounding both child exit and output draining with the same deadline.

## Executed Host production tests

AT Tool's `production_extracted_network_diagnostics` installed the official macOS arm64 package using its delegated Publisher key and exercised the actual service: localhost DNS, a real temporary TCP listener for port checks and real localhost Ping all passed.

`production_extracted_network_lifecycle` additionally verified Root/Catalog signatures and matched the candidate file's version, platform, immutable URL, size and SHA-256 against the production Catalog. It passed install/start, disable/re-enable, upgrade, corrupted installed executable rejection, rollback, retry, launch confirmation, uninstall with retained app data and reinstall. Every launched version repeated the diagnostics probes. All data and legacy sentinels were generated under temporary directories; real user data was not inspected.

The Host branch removes the Network UI, URL utility, commands and diagnostic implementation while preserving `host.network.diagnostics`, exact parameter validation, service timeout budgets, dynamic navigation and package/Catalog supervision. Final Host integration and signed Host publication are tracked in the overall platform-shell closeout.

Windows/Linux service execution and interactive diagnostic UI acceptance were not performed locally. The five native CI builds and tests do not substitute for those manual environments.
