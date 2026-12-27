# Releases

## What a release holds

| File | What it is |
| ---- | ---------- |
| `chrylux_<version>_windows_x64.zip` | The application for Windows: `chrylux.exe`, the license of Chrylux and the licenses of what is compiled into it |
| `chrylux_<version>_amd64.deb` | The Debian package, see [linux.md](linux.md) |
| `SHA256SUMS` | The SHA-256 checksums of the two packages |

The package for Windows holds no installer. It is unpacked, and `chrylux.exe` is started from where it was unpacked. Nothing in it asks for administrator rights. The application needs the WebView2 runtime of Windows, which is a part of Windows 11.

The Debian package is built on Ubuntu 24.04 and depends on the libraries of that system, under the names that system gives them.

The command line tools are in neither package. They are built from source, see [command-line.md](command-line.md).

## Checking a download

Each package has an attestation: a statement that a file with this checksum was built by the release workflow of this repository, from which commit, signed with a key that existed for that one run. GitHub keeps the attestation, and the [GitHub CLI](https://cli.github.com) checks a download against it:

```
gh attestation verify chrylux_0.1.0_windows_x64.zip --repo houbahop/chrylux --signer-workflow houbahop/chrylux/.github/workflows/release.yml --source-ref refs/tags/v0.1.0
```

The command fails for a file that was changed after it was built, and for one that was built somewhere else or from another tag.

`SHA256SUMS` comes from the same place as the packages. It shows that a download is complete, and it does not show where a package comes from.

The packages carry no signature of a code signing certificate. Windows therefore warns at the first start of a `chrylux.exe` that was downloaded.

## How a release is made

1. The version in `Cargo.toml` is the one to release, on `main`.
2. A tag `v<version>` on that commit is pushed.
3. The workflow in `.github/workflows/release.yml` checks that the tag names the version of `Cargo.toml` and a commit of `main`, builds both packages, checks what they hold, writes the checksums, attests the packages and makes the draft of a release.
4. A person looks at the draft and publishes it.

The jobs that build the packages can read the repository and nothing else. The job that attests and makes the draft is the only one with more rights, and it runs no code of this repository: it takes the packages the other jobs built.

Started by hand, the workflow builds the packages and keeps them with the run. It attests nothing and makes no release.

The package for Windows is built by `packaging/windows/build-zip.ps1` and checked by `packaging/windows/check-zip.ps1`. The Debian package is built and checked by the scripts in `packaging/linux`. All of them run on a developer's computer as well, after the user interface was built, and need [cargo-about](https://github.com/EmbarkStudios/cargo-about) for the licenses of the crates in the binary.
