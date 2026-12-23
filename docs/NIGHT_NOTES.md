# Decisions waiting for an answer

Notes from the work on compatibility with IBM and IonQ. Each point works as described; what is open is whether to keep it that way.

## Rounds of a `while` with no limit

A device needs the whole circuit beforehand, so `while (ok[0] == 0)` is written out a fixed number of times. **Chosen: 8 by default, up to 16**, with a field in the dialog. The maximum comes from how many measured bits the rewrite can follow at once (16). With a chance of one half per round, 8 rounds leave 1 run in 256 without an answer.

To change it: `ROUNDS` and `MAX_DECISIONS` in `crates/qr2-lang/src/device.rs`.

## Sending to IonQ's quantum computers

Everything is ready and tried against a stand-in: translation, IonQ's own price (`GET /jobs/estimate`), a confirmation that shows it, debiasing, results and what was charged. **Chosen: turned off.** The dialog shows the price and does not send. Nothing has ever been sent to one of those machines, so three things are not known:

- whether IonQ's machines accept these jobs as they are written, with native gates and debiasing. A first try with a Bell pair would tell. IonQ also has a `dry_run` that checks a job and does not charge for it;
- what a job costs. IonQ publishes no prices: only the account's own estimate says it;
- which machines the plan of the account includes.

To turn it on: `SENDS_TO_QPUS` in `crates/oxid-qr2d/src/ionq.rs`.

## A real test on IonQ's simulators

They are free. Since the last real jobs (22 December 2026) these have changed and have only been tried here: measurements moved to the end, loops written out, and swaps that depend on a measurement. One job with lesson 3 on `forte-1` would check most of it.

A sweep is the other thing to try there. IonQ documents how to send several circuits in one job, but not how their results say which circuit they belong to. **Chosen:** each circuit is sent with its number as its name, and the results are read by that name. If IonQ does not return the names, the job ends with a message instead of results that could be in the wrong place. One sweep of three values on `forte-1` would tell.
