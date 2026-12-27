# Fuzz targets

Chrylux reads two things it does not control: what a device sends, and the file that keeps the lighting. The targets here feed both with input made up by a fuzzer, [libFuzzer](https://llvm.org/docs/LibFuzzer.html) through [cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz).

| Target | Input | What has to hold |
| ------ | ----- | ---------------- |
| `frame` | One report | Parsing does not panic, and a report that parses is written back as it was |
| `saved_lighting` | The file that keeps the lighting | Reading does not panic, and what was read is written and read again as the same |
| `device` | Questions to a device, and its answers | No answer makes the handle panic, and a request the allowlist refuses is not sent |
| `session` | What the application asks of a device, and its answers | No answer makes the session panic, and it keeps lighting only for clusters and zones the device reported |

In `device` and `session` the device is `Scripted` in `src/scripted.rs`: it answers with the bytes of the input, in the right form or not. It also checks every request that reaches it, and ends the run if one is not a well-formed report, goes to a reserved sub ID, or calls a function the allowlist does not permit for a feature the device was asked for at that index.

## Running

This directory is a workspace of its own. It needs the nightly toolchain pinned in `rust-toolchain.toml`, which rustup installs, a C++ compiler for libFuzzer, and cargo-fuzz. The targets have been run on Linux.

```
cargo install cargo-fuzz --locked
cd fuzz
mkdir -p corpus/session
cargo fuzz run session corpus/session seeds/session -- -max_total_time=600
```

The first directory collects the inputs the fuzzer finds, and is not kept in the repository. The second holds the seed inputs. An input that fails is written to `artifacts`, and `cargo fuzz run session <file>` runs it again.

## Seed inputs

A device has to give a dozen fitting answers before a session with it has clusters and zones, and a fuzzer does not get there by chance in a short run. The inputs in `seeds` start it behind that point. `src/seeds.rs` makes them and says what each byte means, and its tests keep them fitting:

```
cargo test --lib
CHRYLUX_WRITE_SEEDS=1 cargo test --lib
```

The first command checks that each seed gets as far as it was made for and that the files are the ones made there. The second writes the files anew after a change.

CI checks the seeds and runs each target for 45 seconds from them.
