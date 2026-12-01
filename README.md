[English](README.md) | [Русский](README.ru.md)

# Starkee DiskMap

<img src="icongit.png" width="96" height="96" alt="Starkee DiskMap icon">

[GitHub](https://github.com/Midnightful/starkee-diskmap) · [Download](https://github.com/Midnightful/starkee-diskmap/releases)

Starkee DiskMap is a native disk-usage analyzer for Windows 10 and 11 (x64). Scan a drive or folder, then browse the largest items in a size-sorted tree, an extension breakdown, and an interactive Treemap or Sunburst chart.

![Starkee DiskMap screenshot](docs/il.png)

## Features

- Direct NTFS MFT scans for volume roots and a Win32 directory-walk fallback.
- Size × Age filters, duplicate candidates, file previews, and USN activity monitoring on NTFS.
- Scan snapshots, comparison, and standalone HTML, JSON, or CSV reports.
- Hard-link and junction inspection, file-lock diagnostics, and verified cross-drive moves with a junction at the old location.
- Portable settings and optional Explorer integration.

Standalone HTML report use English.

The app checks GitHub Releases in the background on startup. A newer stable release can be downloaded, verified, and installed from the update prompt.

To publish an update, bump the version in `Cargo.toml`, refresh `Cargo.lock`, and build the release. Publish a matching stable tag such as `v0.2.0` with `starkee-diskmap.exe` attached directly to the release. The updater uses the asset's SHA-256 digest from GitHub.

## Build and run

In Developer PowerShell for Visual Studio with MSVC Build Tools and the Windows SDK installed:

~~~powershell
cargo build --release --locked
.\target\release\starkee-diskmap.exe
~~~

Open a folder from the terminal or produce a text report:

~~~powershell
.\target\release\starkee-diskmap.exe D:\Projects
.\target\release\starkee-diskmap.exe C:\ --cli | Out-Host
~~~

Select a drive or folder and click **Scan**. Use **Ctrl+K** to open the command palette. Media previews require ffmpeg and ffprobe in PATH.

## Contributing

Run **cargo fmt --all -- --check** and **cargo test --locked** before submitting changes. English UI strings live at their call sites. Translations are UTF-8 TSV files in **src/locales**, with the English string in the first column and its translation in the second. To add a locale, add its catalog and map its Windows primary language ID in **src/i18n.rs**. Missing entries fall back to English.

## Support

You can support ongoing development on [Boosty](https://boosty.to/midnightful) (supports international Visa/Mastercard).
