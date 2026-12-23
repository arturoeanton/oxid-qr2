# Decisions waiting for an answer

Notes from the work on compatibility with IBM and IonQ. Each point works as described; what is open is whether to keep it that way.

## Rounds of a `while` with no limit

A device needs the whole circuit beforehand, so `while (ok[0] == 0)` is written out a fixed number of times. **Chosen: 8 by default, up to 16**, with a field in the dialog. The maximum comes from how many measured bits the rewrite can follow at once (16). With a chance of one half per round, 8 rounds leave 1 run in 256 without an answer.

To change it: `ROUNDS` and `MAX_DECISIONS` in `crates/qr2-lang/src/device.rs`.
