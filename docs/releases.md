# Releases

## What a release holds

| File | What it is |
| ---- | ---------- |
| `chrylux_<version>_windows_x64.zip` | The application for Windows: `chrylux.exe`, the license of Chrylux and the licenses of what is compiled into it |
| `chrylux_<version>_windows_x64_setup.exe` | An installer for Windows with the same three files |
| `chrylux_<version>_amd64.deb` | The Debian package, see [linux.md](linux.md) |
| `SHA256SUMS` | The SHA-256 checksums of the three packages |

On Windows there is a choice between the two. Both hold the same application, and neither asks for administrator rights. The application needs the WebView2 runtime of Windows, which is a part of Windows 11.

The zip archive is unpacked, and `chrylux.exe` is started from where it was unpacked. Unpacking runs nothing and writes nothing outside that folder.

Chrylux itself, from the archive as from the installer, keeps its data in `%LOCALAPPDATA%\io.github.houbahop.chrylux`: the settings, the file that marks the running instance, and the data of the web view. That folder stays when the unpacked folder is deleted.

The installer is the one that the application framework builds. It runs with the rights of the user who starts it and installs for that user: it copies the three files to `%LOCALAPPDATA%\Chrylux` unless another folder is chosen, adds Chrylux to the start menu and to the list of installed programs, and writes an uninstaller. A shortcut on the desktop and a start of Chrylux at the end are offered. It loads nothing from the network, and it does not install the WebView2 runtime. A Chrylux that runs from that folder is closed first, after a question. `/S` installs without a window and without that question, and then puts the shortcut on the desktop. The uninstaller removes the files and the entries. It leaves the settings of Chrylux and a key in the registry that names the folder, and deletes both only when that is chosen.

The Debian package is built on Ubuntu 24.04 and depends on the libraries of that system, under the names that system gives them.

The command line tools are in none of the packages. They are built from source, see [command-line.md](command-line.md).

## Checking a download

Each package has an attestation: a statement that a file with this checksum was built by the release workflow of this repository, from which commit, signed with a key that existed for that one run. GitHub keeps the attestation, and the [GitHub CLI](https://cli.github.com) checks a download against it:

```
gh attestation verify chrylux_0.1.0_windows_x64.zip --repo houbahop/chrylux --signer-workflow houbahop/chrylux/.github/workflows/release.yml --source-ref refs/tags/v0.1.0
```

The same command checks the installer. It fails for a file that was changed after it was built, and for one that was built somewhere else or from another tag.

`SHA256SUMS` comes from the same place as the packages. It shows that a download is complete, and it does not show where a package comes from.

The packages carry no signature of a code signing certificate. Windows therefore warns before it runs an installer that was downloaded, and at the first start of a `chrylux.exe` that was downloaded.

## How a release is made

A release is made on GitHub, with a new tag `v<version>` on `main`, such as `v1.2.3`. Nothing else is needed: no file is changed and nothing is committed for a release.

1. Publishing the release makes the tag.
2. The workflow in `.github/workflows/release.yml` checks that the tag names a version and a commit of `main`.
3. It sets that version in its checkout with `packaging/set-version.sh`, builds the packages, checks what they hold, writes the checksums and attests the packages.
4. It adds the packages to the release.

Such a release is public before the workflow has checked the tag, and it has no packages until the workflow is through. A tag that is pushed without a release gets the draft of a release in place of step 4, which a person looks at and publishes.

The version of a release is the one its tag names, and the tag is the one place where it is kept. The repository carries the version `0.0.0`, in `Cargo.toml` and with it in the lock files, so a build from a checkout names itself `0.0.0`. The script takes a version of three numbers and nothing else, and it writes it into `Cargo.toml` and `Cargo.lock`. To build what a release holds from its source, the tag is checked out and the script is called with its version first:

```
sh packaging/set-version.sh 1.2.3
```

The jobs that build the packages can read the repository and nothing else. The job that attests and makes the draft is the only one with more rights, and it runs no code of this repository: it takes the packages the other jobs built.

Started by hand, the workflow builds the packages with the version `0.0.0` and keeps them with the run. It attests nothing and makes no release.

The zip archive for Windows is built by `packaging/windows/build-zip.ps1` and checked by `packaging/windows/check-zip.ps1`. The Debian package is built and checked by the scripts in `packaging/linux`. All of them run on a developer's computer as well, after the user interface was built, and need [cargo-about](https://github.com/EmbarkStudios/cargo-about) for the licenses of the crates in the binary.

The installer is built after the zip archive, on Windows:

```
./packaging/windows/build-installer.ps1 target/package/chrylux_0.0.0_windows_x64.zip
./packaging/windows/check-installer.ps1 -Installer target/package/chrylux_0.0.0_windows_x64_setup.exe -Package target/package/chrylux_0.0.0_windows_x64.zip
```

The first script runs the packaging tool of the framework, `cargo tauri bundle`, which is installed with `cargo install tauri-cli` in the version that the release workflow names. At its first run the tool loads NSIS and one plugin from GitHub and checks them against the checksums in its source. What the installer is told is in the bundle section of `crates/app/tauri.conf.json` and in `packaging/windows/installer.json`. The second script needs 7-Zip. It unpacks the installer and compares each file in it with the file of the archive.

The installer was tried on Windows 11 without a window: installing, installing again and uninstalling, the last two also while the installed Chrylux was running.
