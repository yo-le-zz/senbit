# Releasing

How a version of Senbit gets published. [STABILITY.md](STABILITY.md) says why each step is there: a release is
stable because it passed this page, in this order.

## 1. The code

```bash
cargo test                                   # senbit-init
for c in commands/*/ components/*/; do (cd "$c" && cargo test); done   # commands and senbit-login
cargo test --manifest-path devtool/Cargo.toml                          # devtool
```

All green. A warning that is new is read, not ignored.

## 2. The build

```bash
./scripts/devtool build --force
```

The kernel build lists the options it could not enable: read them. The ISO and its `.sha256` are in `iso/`.

### Everything at once: `devtool build --release`

```bash
./scripts/devtool build --release          # every architecture that can be built here
./scripts/devtool build --release --arch aarch64   # only one
```

It builds each architecture with a child `devtool --arch <a> build all` (then `build package`, and `pi-image`
for arm64 when Raspberry Pi's firmware is in `third_party/rpi-firmware`), and puts the result in
`release/<version>/` (the version is the one of `devtool`'s `Cargo.toml`):

```
release/1.1.0/
  senbit-1.1.0-x86_64.iso   senbit-1.1.0-x86_64.iso.sha256
  senbit-1.1.0-aarch64.iso  senbit-1.1.0-aarch64.iso.sha256     UEFI
  senbit-1.1.0-pi5.img      senbit-1.1.0-pi5.img.sha256         if the firmware is there
  packages/<arch>/*.deb                                         senbit-kernel, senbit-userspace
  SHA256SUMS
  RELEASE_NOTES.md                                              docs/releases/<version>.md
```

* **This machine's own architecture** is built natively. The Rust target is installed with `rustup target add`.
* **Another architecture** is built **natively inside Docker** (`docker/Dockerfile.build`, platform
  `linux/arm64` or `linux/amd64`; QEMU user emulation is set up with `tonistiigi/binfmt`). Slow under emulation
  (the kernel alone takes hours): for the arm64 release, an arm64 machine is faster. systemd and the root filesystem
  cannot be cross compiled, which is why it is native-in-a-container and not a cross build.
* **Without Docker**, the other architectures are skipped and listed as such. One architecture failing does not
  stop the others; the exit code is an error only if nothing was built.
* Everything lives in separate directories per architecture (`build/`, `iso/`, `dist/` for x86_64; `build-aarch64/`,
  `iso-aarch64/`, `dist-aarch64/` for arm64), so the architectures never overwrite each other. The container uses
  `build-docker/` (ignored by git).

Nothing is pushed. At the end it prints the commands: `git tag v<version> && git push origin v<version>`, then
`gh release create ... --draft`, or drag `release/<version>/` onto the release page. Steps 3 and 4 below still apply
before the tag.

## 3. The acceptance test: `devtool test`

```bash
./scripts/devtool test            # BIOS
./scripts/devtool test --uefi     # UEFI
```

It needs no one at the keyboard. In QEMU it does what a user does:

1. installs the ISO **without a question** with `tests/smoke/install.toml` (a clear password, a file, a first-boot
   command), and waits for the installer to say it went through;
2. boots the installed disk; at its first boot `/usr/lib/senbit/selftest` checks the system, one line per check
   (`[smoke] PASS name`): systemd as PID 1, no failed unit, the login and its API socket, the second console,
   the network, the saved answers and the hashed password, the setuid `sudo`, the boot menu and its recovery entry,
   the filesystem check, the firewall, `snapshot` (create, list, show, delete, **restore**), `rollback`,
   `bootreport` in all its modes, the essential files;
3. presses the **power button** through the QEMU monitor: the machine must shut down by itself.

Every check must pass, and the machine must power off. The whole console is kept in `build/smoke/console.log`.
To see the checks on a real machine: `sudo /usr/lib/senbit/selftest`.

## 4. What a machine cannot do for you

Tick these by hand in a VM (and on real hardware when you have it), and in the release notes:

- [ ] **Upgrade**: install the *previous* release, then `sudo apt upgrade` to this one, then reboot. Everything still
  works, the boot menu is the new one.
- [ ] **Rollback**: break `/boot/vmlinuz`, reboot three times: GRUB starts the previous version by itself, and the
  choice stays. `sudo rollback` goes back and forward.
- [ ] **Recovery entry**: "Senbit (recovery)" gives a root shell.
- [ ] **ISO menu** on a machine that has a Senbit: boot, recovery, repair, reinstall. Delete `/usr` on the disk, then
  *repair* brings it back.
- [ ] **A second machine installed from the answers** of the first (`/etc/senbit/install.toml`).
- [ ] **The sources** of the answers file: a USB stick or a second disk, a URL on the kernel command line.
- [ ] **`devtool build image`**, then boot the image.
- [ ] **Real hardware** (the table of [HARDWARE.md](HARDWARE.md)): the steps of its procedure.

## 5. The release notes

`docs/releases/X.Y.Z.md`: what is new, what was tested, **what is still limited**. The boxes of its *Testing*
section are the boxes of the two steps above: tick only what was done. A box that is not ticked stays in the
notes as a limitation.

## 6. The version

Raise it in `Cargo.toml` (and `Cargo.lock`: `cargo update -p senbit --offline`, or edit the one line), then
commit. `docs/API.md` and the site only show it as an example.

## 7. The tag

```bash
git tag vX.Y.Z
git push --tags
```

The `publish-updates` workflow builds Senbit, publishes the update repository on GitHub Pages, and attaches the ISO
and its `.sha256` to a **draft** release whose text is `docs/releases/X.Y.Z.md`.

## 8. The draft

Download the ISO from the draft, check it (`sha256sum -c senbit-X.Y.Z-x86_64.iso.sha256`), boot it once. Then publish
the release. Then, on a machine that has the previous version, `sudo apt update && sudo apt upgrade`.

## When a step fails

Nothing is published. Fix, and start again from step 1: a fix that was not followed by `devtool test` is not a fix.
