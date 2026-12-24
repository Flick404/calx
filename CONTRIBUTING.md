# Contributing to Calx

Thank you for looking. Calx is young, and the most valuable contributions right now are small and concrete.

## Reporting a wrong result

If Calx computes something differently from the spreadsheet program you trust, open an issue with:

- the formula (and the values of the cells it reads), or a small `.xlsx` file;
- what Calx shows and what you expected.

`calx-cli verify your-file.xlsx` lists every cell where Calx disagrees with the values stored in a file, which makes a good bug report by itself.

## Building and testing

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

The app: `cargo run -p calx-app`. The browser build: `tools/build-web.sh`, then serve the `web/` directory.

## Adding a function

1. Find the family it belongs to in `crates/calx-core/src/functions/` and add a function with the signature `fn name(c: &mut EvalCtx, a: &[Operand]) -> FnResult`.
2. Add a `func!` line to that file's table: name, minimum and maximum argument counts, which parameters take whole ranges, flags, category, the function, a signature and a one-sentence summary in your own words.
3. Add formulas that exercise it to `tools/conformance/corpus.tsv`. If you can run the comparison (`python tools/conformance/run.py`, on Windows with Excel), do, and commit the updated `reference_results.tsv`. If you cannot, say so in the pull request and someone else will.

A parameter that is not marked as taking ranges receives a single value; if a caller passes a range, the engine calls the function once per cell and returns an array. Functions never need to loop for that themselves.

## Style

- Comments say why, not what.
- Text shown to users is plain: no jargon, no abbreviations they would have to look up.
- Behaviour that differs from other spreadsheets on purpose goes in `tools/conformance/known_differences.tsv` with its reason, and in the README if a user would notice it.

## Licence

By contributing you agree that your work is licensed under MIT or Apache-2.0, at the user's option, like the rest of the project.
