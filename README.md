<div align="center">

# ReChord

**An independent fork of ReChord, itself a fork of BitChord.**

A community-maintained Android music-player fork with an ongoing effort to integrate a Rust-based audio engine.

<p>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0-blue.svg" alt="GPL-3.0 License"></a>
  <img src="https://img.shields.io/badge/platform-Android-green.svg" alt="Android">
  <img src="https://img.shields.io/badge/language-Kotlin%20%7C%20Rust-orange.svg" alt="Kotlin and Rust">
  <img src="https://img.shields.io/badge/UI-Jetpack%20Compose-blueviolet.svg" alt="Jetpack Compose">
</p>

</div>

> [!IMPORTANT]
> **This repository is an independent fork.** It is not the official ReChord project and is not affiliated with, endorsed by, or maintained by the ReChord or BitChord upstream teams. The project name is retained to identify its code lineage; this repository is maintained independently.

## Project lineage

This repository descends from the following projects:

```text
TeamBitChord/BitChord
        │
        ▼
dabestakoh/ReChord
        │
        ▼
Myst555/ReChord  ← this repository
```

- **Original project:** [BitChord](https://github.com/TeamBitChord/BitChord)
- **Intermediate fork:** [ReChord by dabestakoh](https://github.com/dabestakoh/ReChord)
- **This independent fork:** [Myst555/ReChord](https://github.com/Myst555/ReChord)

The application code, features, design work, and other contributions inherited from upstream remain attributable to their respective authors. Changes made in this repository are maintained separately and should not be interpreted as work produced by the upstream teams.

## About

ReChord is an Android music player based on the BitChord codebase and the subsequent ReChord fork. This repository continues that code lineage while maintaining its own changes and development direction.

One major direction of this fork is the gradual integration of **Dazz It!'s Rust audio engine** into the Android application. The goal is to move selected audio-engine responsibilities from the inherited Kotlin/C++/Media3 implementation into a Rust core, with Kotlin communicating with Rust through UniFFI-generated bindings.

The migration is incremental. Existing playback components are retained where needed while replacement components are developed and tested. The presence of a migration plan or Rust source code does not mean every planned feature or replacement path is complete.

## Inherited application functionality

The following capabilities are part of the ReChord/BitChord application lineage represented by the upstream project. They are included here as inherited project functionality, not as a claim that this independent fork created them or that every feature has been independently revalidated on every device.

- **Music playback and discovery** — inherited playback, lyrics, queue, discovery, and streaming-related functionality.
- **Local music library** — local-library support and high-resolution audio formats, subject to the decoders and output paths available in the current build.
- **USB audio and DAC support** — inherited USB audio and bit-perfect-oriented playback paths.
- **Audio processing** — equalization and other audio-processing features from the inherited application.
- **Now Playing presentation** — multiple Now Playing styles and artwork-focused layouts.
- **Adaptive layouts** — UI support inherited for different Android form factors and display orientations.

For the authoritative feature history and original attribution, see the [intermediate ReChord repository](https://github.com/dabestakoh/ReChord) and the [original BitChord repository](https://github.com/TeamBitChord/BitChord).

## Rust audio-engine direction

The principal technical direction in this fork is the migration of selected audio-engine components to **Dazz It!'s Rust codebase**.

- Dazz It!: [https://github.com/androidoreo8/Dazz-It-](https://github.com/androidoreo8/Dazz-It-)
- Rust workspace: `rust-core/`
- Rust library crate: `dazzit-core`
- Native library: `libdazzit_core.so`
- Kotlin interoperability: [UniFFI](https://github.com/mozilla/uniffi-rs)

### Intended responsibilities

| Area | Existing application path | Intended Rust-based path |
| --- | --- | --- |
| Local decoding | Media3 extractors and existing custom decoders | Symphonia-based Rust decoder |
| Fidelity reporting | Kotlin fidelity model and existing output components | Rust `fidelity.rs` as the authority for `OutputStatus` |
| USB output | Existing USB audio and native output components | Rust USB stream implementation, with Android device access managed by Kotlin |
| DSD | Existing DSD extractors and native components | Rust DSD implementation |
| Equalization and DSP | Existing Kotlin/C++ processing chain | Rust DSP and PEQ components |
| Kotlin/Rust boundary | Existing Android/native interfaces | UniFFI-generated Kotlin bindings |

This table describes the intended migration architecture. It does not indicate that each replacement is already integrated or used for all playback.

### Architecture principles

1. **Kotlin reports Android-side facts; Rust evaluates fidelity status.** The Rust fidelity model is intended to be the single authority for `OutputStatus`.
2. **Use UniFFI for new Rust/Kotlin APIs.** Update the Rust API and regenerate bindings instead of adding handwritten JNI interfaces for new Rust functionality.
3. **Keep Android framework ownership in Kotlin.** Android APIs such as `UsbManager`, `AudioManager`, USB permissions, and Android lifecycle APIs remain on the Kotlin side.
4. **Treat unknown information conservatively.** Missing or assumed output facts must not increase the reported fidelity status.
5. **Migrate incrementally.** Existing playback paths remain available where needed until replacement paths have been integrated and tested.
6. **Preserve third-party notices.** Code brought in from Dazz It! and other dependencies must retain its applicable license and copyright notices.

### Migration roadmap

The development plan is organized into these phases:

| Phase | Scope |
| --- | --- |
| 0 | Workspace setup, Android build integration, and baseline verification |
| 1 | Rust fidelity model, shared types, UniFFI bindings, and Kotlin bridge |
| 2 | Rust local-file decoder and PCM playback integration |
| 3 | Direct USB DAC output through the Rust USB implementation |
| 4 | DSD support, including DoP and native-output paths where supported |
| 5 | Rust EQ and DSP integration |
| 6 | BPA1 peer-to-peer streaming |
| 7 | Legacy audio-engine cleanup after replacement paths reach parity |

The roadmap is a plan, not a completion checklist. Check the source tree, recent commits, tests, and current development notes before treating an individual phase as complete.

## Technology

The project uses or is being developed around the following technologies:

- **Kotlin** — Android application and platform integration.
- **Jetpack Compose** — declarative Android UI.
- **Rust** — native audio-engine components.
- **UniFFI** — Rust-to-Kotlin bindings.
- **Cargo** — Rust workspace and dependency management.
- **Gradle** — Android build system.
- **Android SDK and NDK** — Android application and native compilation.
- **Symphonia** — media-format and decoding library used by the Rust core.
- **Media3** — inherited playback infrastructure that remains relevant during the migration.

## Repository structure

The main project areas include:

```text
ReChord/
├── app/                    # Android application
├── rust-core/              # Rust audio-engine workspace member
├── uniffi-bindgen/          # UniFFI binding-generation support
├── scripts/
│   ├── build-rust.sh       # Builds the Rust Android library
│   └── gen-bindings.sh     # Generates Kotlin UniFFI bindings
├── Cargo.toml              # Rust workspace definition
├── build.gradle.kts        # Root Gradle configuration
└── settings.gradle.kts     # Gradle project configuration
```

Generated native libraries and generated Kotlin bindings are build outputs and may not be present in a fresh checkout.

## Build from source

### Requirements

For the Android application:

- Android Studio.
- JDK 17.
- Android SDK and the platform/build tools required by the project.
- Android NDK.
- CMake 3.22.1, as configured by the Android build.

For the Rust Android library:

- Rust toolchain installed through `rustup`.
- `cargo-ndk`.
- The Rust Android target for the ABI being built.
- `ANDROID_NDK_HOME` pointing to the installed Android NDK.
- `curl`, `sha256sum`, `tar`, and CMake for the Rust build script's pinned Opus dependency setup.

Use the SDK/NDK versions compatible with the checked-out project configuration. Requirements may change as the project evolves.

### 1. Clone this repository

```bash
git clone https://github.com/Myst555/ReChord.git
cd ReChord
```

### 2. Configure the Android NDK

Set `ANDROID_NDK_HOME` to the NDK directory installed through Android Studio.

Example on Linux:

```bash
export ANDROID_NDK_HOME="$ANDROID_HOME/ndk/<installed-ndk-version>"
```

On Windows, run the shell scripts from a compatible Bash environment and make sure the NDK path is accessible from that environment.

### 3. Build the Rust library

The Rust build script's default ABI is `arm64-v8a`:

```bash
./scripts/build-rust.sh
```

To build for 32-bit ARM:

```bash
DAZZIT_ABI=armeabi-v7a ./scripts/build-rust.sh
```

The script places the native library under the corresponding application JNI library directory:

```text
app/src/main/jniLibs/<abi>/libdazzit_core.so
```

**ABI limitation:** The Rust build script currently supports `arm64-v8a` and `armeabi-v7a`. The Android Gradle configuration also lists `x86_64`, but the Rust script does not currently build the Rust library for that ABI. Do not assume that an x86_64 emulator build contains the Rust engine.

### 4. Generate Kotlin bindings

Build the Rust library first, then run:

```bash
./scripts/gen-bindings.sh
```

The generated Kotlin bindings are written to:

```text
app/src/generated/kotlin/
```

Regenerate the bindings after changing the exported Rust API.

### 5. Build the Android application

Development debug build:

```bash
./gradlew :app:assembleDevDebug
```

Production-flavor debug build:

```bash
./gradlew :app:assembleProdDebug
```

A release build may require signing configuration. Check `app/build.gradle.kts` and the repository's signing example/configuration files before attempting a signed release.

> [!NOTE]
> These commands describe the repository's documented build workflow. They are not a claim that a clean build has been tested on every operating system, NDK version, or ABI.

## Rust development checks

Run these commands from the repository root:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

These commands check Rust formatting, lint the workspace, and run Rust tests. They do not replace Android compilation, device testing, or end-to-end playback verification.

## Testing and verification

A successful Rust compilation by itself does not establish that the Android audio path works correctly.

For changes affecting the audio engine, use the relevant checks:

- Rust formatting, Clippy, and workspace tests.
- Android Kotlin compilation and applicable unit tests.
- APK assembly for the intended ABI.
- Installation and runtime testing on a real device or supported emulator.
- Playback tests for the affected codecs and output paths.
- Log inspection for crashes, decoder errors, output failures, and USB lifecycle issues.

Depending on the change, also test:

- Seeking and track transitions.
- Gapless playback and format changes.
- USB DAC connection, disconnection, and reconnection.
- Sample-rate negotiation and output-format reporting.
- Buffer underruns and long-duration playback.
- DSD output mode and DAC capability handling.
- EQ/DSP state and its effect on fidelity reporting.

Do not describe a playback path as verified unless it has been tested on the relevant target.

## Development notes

The migration plan is intentionally conservative because the inherited playback stack has responsibilities beyond decoding and audio output. Queue management, media sessions, crossfade, AutoMix, streaming resolution, and fallback playback may depend on existing Media3 components.

The legacy path should only be removed after the corresponding Rust path has demonstrated functional parity for the use cases it replaces. A staged migration is preferred over removing multiple established playback components at once.

## Credits and upstream attribution

This repository contains work from multiple projects and contributors. Their work remains credited to its respective authors.

- **[BitChord](https://github.com/TeamBitChord/BitChord)** — Original application foundation and upstream project.
- **[ReChord](https://github.com/dabestakoh/ReChord)** — Intermediate fork from which this repository descends. Its existing changes and contributions remain attributable to its maintainers and contributors.
- **[Dazz It!](https://github.com/androidoreo8/Dazz-It-)** — Rust audio-engine codebase used as the basis for the Rust integration in this fork; MIT License.
- **[UniFFI](https://github.com/mozilla/uniffi-rs)** — Rust foreign-function interface and binding-generation tooling.
- **[Symphonia](https://github.com/pdeljanov/Symphonia)** — Rust media-format and decoding library.
- **Other upstream and third-party contributors** — See the upstream repositories, source-file notices, and [`NOTICE`](NOTICE).

This list is not a replacement for the full copyright and license notices included with the source code.

## Licensing

The inherited application code is distributed under the **GNU General Public License v3.0 (GPL-3.0)**. See [`LICENSE`](LICENSE) and [`NOTICE`](NOTICE).

The Rust audio-engine code derived from Dazz It! is identified as MIT-licensed in the integration plan. Its applicable copyright and license notices must be retained. MIT-licensed code can be incorporated into a GPL-3.0 project while preserving the MIT notice; the combined project remains subject to the applicable GPL-3.0 distribution requirements.

Individual dependencies and inherited components may carry additional license terms. Review their own license files and notices before redistributing modified builds.

### Independence and trademarks

This repository is an independently maintained fork. It is not an official release of BitChord or the intermediate ReChord project, and it is not affiliated with, endorsed by, or sponsored by their maintainers.

Project names, product names, logos, and trademarks remain the property of their respective owners. Their use here identifies project lineage or compatible technologies and does not imply endorsement.

## Contributing

Contributions and technical feedback are welcome.

Before submitting changes:

1. Review the existing project structure and relevant development notes.
2. Identify whether the change affects inherited application code, the Rust engine, or the Kotlin/Rust boundary.
3. Preserve upstream attribution and third-party license notices.
4. Keep changes focused and avoid removing legacy playback paths before replacement paths are verified.
5. Run the checks relevant to the changed code.
6. Include device model, Android version, ABI, DAC model (if applicable), logs, and reproduction steps when reporting audio issues.

When modifying the Rust API, update the UniFFI-exported interface and regenerate the Kotlin bindings rather than introducing a handwritten JNI interface for new functionality.

## Disclaimer

This project is provided as open-source software. Audio output behavior depends on the Android device, operating-system audio stack, DAC, connection method, source format, and application configuration. A displayed fidelity status is only as reliable as the facts available to the application and the checks implemented by the current version.

---

<div align="center">

**Myst555/ReChord**

*An independent continuation of the BitChord → ReChord project lineage.*

</div>