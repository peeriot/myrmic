# Review rules for myrmic

## The `hil` label

The `hil` label starts the hardware-in-the-loop suite in swarm-ci: firmware built from this repository, flashed onto the ESP32-C5, C6 and C61 boards of the rig, and run against a swarm. The rig tests one board at a time, so the label is asked for, not set on every pull request.

Add `hil` (in `labels`) when the pull request changes code that ends up on the device or that builds, flashes or drives it, which is anything under these paths:

- `embedded/esp-hal/crates/` - the firmware itself
- `embedded/esp-hal/signal-layer/boards/` - board definitions compiled into the pipeline codegen
- `embedded/.cargo/`
- `sdk/myrmic-sdk/`, `sdk/myrmic-sdk-macros/`, `sdk/myrmic-common/`
- `sdk/signal-layer/`, except `sdk/signal-layer/linux-codegen/`
- `sdk/tools/aot-compiler/`
- `swarm/zenoh-nano/`, `swarm/cell-protocol/`, `swarm/db-client/`, `swarm/db-commons/`, `swarm/myrmic-tags/`, `swarm/swarm-api/` - compiled into the firmware
- `swarm/myrmic-build/`, `swarm/myrmic-flash/`
- `swarm/myrmic-cli/src/cmd/build.rs`, `swarm/myrmic-cli/src/cmd/flash.rs`, `swarm/myrmic-cli/src/cmd/signal_layer.rs`, `swarm/myrmic-cli/src/cmd/signal_layer/`, `swarm/myrmic-cli/templates/firmware/`, `swarm/myrmic-cli/templates/firmware-pipeline/`
- the signal modules the rig's pipeline uses: `signal-modules/drivers/bme280/`, `signal-modules/drivers/veml7700/`, `signal-modules/drivers/ccs811/`, `signal-modules/drivers/sim-source/`, `signal-modules/steps/moving-average/`, `signal-modules/steps/threshold-trigger/`
- the cells the suite flashes: `tests/fixtures/cell-ble-sensor-client/`, `tests/fixtures/cell-blinky-periodic-logic/`, `tests/fixtures/cell-failing-init-logic/`, `tests/fixtures/cell-ff-receiver-logic/`, `tests/fixtures/cell-ff-sender-logic/`, `tests/fixtures/cell-no-init-logic/`, `tests/fixtures/cell-periodic-fixed-delay-logic/`, `tests/fixtures/cell-room-logic/`, `tests/fixtures/cell-timer-cmd-logic/`, `tests/fixtures/cell-timer-init-logic/`, `tests/fixtures/cell-wdt-selftest-logic/`, `tests/fixtures/cell-wdt-spin-logic/`, `tests/fixtures/tap-bridge/`
- `rust-toolchain.toml`, which the firmware is built with

Documentation-only changes (`*.md`, `doc/`) under these paths do not need it. Host-only code elsewhere under `swarm/` - the database, sorg, the gateway - does not need it either, even though the `myrmic` and `swarm` binaries the suite runs are built from it.

The label is independent of the verdict: add it whether you approve or escalate, and say in the summary that the hardware tests were requested. Never ask for it to be removed; a human does that.

## Docs in step

Book pages under `doc/chapters/` list the source files they document in a `covers:` block, and the Docs check fails when covered code changes without its page. The check cannot judge whether a doc change is right, so review every pull request that changes code a user can notice, or any page under `doc/chapters/`, against `.claude/skills/docs-in-step/references/review-checklist.md`. In short:

- A user-visible change (a command, flag, default, limit, message, output, configuration key, or behaviour) updates the pages that describe it, or the description says `Docs: none (<reason>)` and the reason matches the diff.
- Anything the change removes or renames is gone from every page, including examples, tutorials, and the CLI index.
- Each doc change follows from the code change; wording changed for style alone belongs in another pull request.
- New defaults, limits, aliases, and behaviour match the code, and the code names a page adds exist.
- The new text is as plain and short as the human-written text around it, and follows the [Writing style guide](../doc/chapters/14_contribution/01_writing-style-guide.md): British spelling and lexicon terms in new text, even where older text on the page differs.

Escalate when a user-visible change has no doc change and no credible `Docs: none` reason, or when a page states behaviour the code does not have. Wording and length alone are not a reason to escalate; note them in the summary. Say in the summary which pages changed and whether they match the code.
