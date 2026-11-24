# Contributing to Mio

You/your agent want/s contribute to Mio? That's awesome! Here's a quick rundown of basics you'll need to test everything out.
> [!CAUTION]
> While Mio does not forbid AI contributions, please be sure you are not submitting un-verified slop. Mio is maintainted by one person, so verifying everything before requesting a PR is a must. If you notoriously break this rule and ship slop, you might get blocked. But if you are here to contribute, then don't be scared, just be sure you at least partially know what you're doing :)

Everything goes through `cargo x`, a small task runner in `xtask/`. Run `cargo x` with no task to see the full list.

## Setup

You need Rust and git. Then:

```sh
cargo x setup
```

On Windows this installs a Debian WSL distro for the image build, plus libmpv and the test clip. On Linux it installs the system packages instead. The VM tests want KVM. On WSL, run `modprobe kvm_amd` (or `kvm_intel`) in the distro if QEMU is slow.

## Run the app on your PC

```sh
cargo x app                    # the Home screen
cargo x app path/to/episode.mkv
cargo x app --add-folder D:/anime
```

This runs the UI and player straight on your desktop, which is the fastest way to test UI work. (the agents will thank you.) Other tests will most certainly require usage of a vm.

## Run it in a VM

```sh
cargo x vm --dev --app --stay
```

This boots the test image in QEMU with your `image/mkosi.extra` changes applied, already paired for developer mode. Leave it running and steer it from another terminal with `cargo x dev --host vm`:

```sh
cargo x dev --host vm state             # what is on screen, as JSON
cargo x dev --host vm tree --targets    # what can be tapped, by label
cargo x dev --host vm tap Settings --shot
cargo x dev --host vm until screen=Settings
cargo x dev --host vm logs --since last --errors
cargo x dev --host vm push-app          # hot-swap the app; reverts if it doesn't start
```

`cargo x dev help` lists every command. Repeatable checks are flows, one command per line (see `image/flows/smoke.flow`), run with `cargo x dev run FILE`.

## Build and test the image

```sh
cargo x test          # Rust tests
cargo x image         # dist/mio-<version>.img
cargo x image-test    # builds a test image and boots it in QEMU: stick pulled, A/B updates, Secure Boot
cargo x flash         # writes dist/ to a stick, keeping its saved data
```

To try a build on a real machine without reflashing, turn on developer mode on it, pair once with `cargo x dev pair`, and use `cargo x push` for a full update or `cargo x dev push-app` for just the app.
