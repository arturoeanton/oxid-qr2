# Contributing

Corrections, lessons, exercises and new features are welcome. Everything in the repository is in English.

## Before you start

- For a mistake, open an issue with the program that shows it, the backend, and what you expected. The smallest program that fails is the best report.
- For something large, open an issue first, so the work is not lost.
- For a security problem, write to the maintainer in private: see [Security](README.md#security).

## Working on the code

```bash
cargo build --release
tools/check.sh
```

`tools/check.sh` runs what every change must pass: the Rust tests, the IDE in a headless browser and, if Python with Qiskit is installed, the comparison with it. The README lists [what each part of the repository is](README.md#project-layout) and [how to run the tests separately](README.md#tests).

- One improvement per commit, with its test and its documentation (README, tutorial, Help) in the same commit.
- A bug fix comes with a test that fails without it.
- A change to a simulator must leave every backend measuring the same: the fuzz tests check it.
- The web IDE has no build step and no dependencies: plain JavaScript modules in `static/js/`.
- If you add or update a dependency, run `python3 tools/notices.py`.
- Never commit a key. Tests must not need an account or a network.

## Lessons and exercises

- A lesson is one `.qr2` file in `crates/oxid-qr2d/examples_qr2/`. Its first lines (`//! title`, `backend`, `card`, `next`) are what the IDE shows. If it does not fit every remote device, add `//! devices: ibm | why` (or `none | why`): a test checks it. Copy a short one and change it.
- An exercise is graded by running the answer, never by comparing text. Look at the ones in `crates/oxid-qr2d/exercises/`.

By contributing you agree that your work is published under the [MIT license](LICENSE).
