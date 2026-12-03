# Roadmap

The roadmap is organized by **capability, not by date**: a version is released when its goal is reached.
Each milestone is small on purpose, and is finished only when:

- it works in a QEMU virtual machine, with BIOS and with UEFI firmware;
- it is documented in `docs/`;
- it is in the release notes (`docs/releases/`).

Priorities, set by the project owner: **recovery**, then **security**, then **declarative deployment**,
then **real hardware**. Until then, the target stays QEMU.

## Done

| Version | Subject |
|---|---|
| 0.1 – 0.3 | Foundation and server basics: build system (`devtool`), Linux kernel, `senbit-init`, BIOS and UEFI boot, installer, login, native commands, logging; real `apt` and `dpkg` with Debian 12 packages; systemd as PID 1, `systemctl`, `journalctl`, DHCP and static networking, SSH with `apt install openssh-server` |
| 0.4 | System updates: `senbit-kernel` and `senbit-userspace` packages, signed update repository on GitHub Pages, `apt upgrade`, snapshot before an update, automatic rollback after 3 failed boots, the `rollback` command |

## 0.6 — Recovery and security (in progress)

**Goal: a Senbit that fails can be repaired without reinstalling, and a server that is safe by default.**
Details in [SYSTEM.md](SYSTEM.md) (recovery), [SECURITY.md](SECURITY.md) and [API.md](API.md).

Written, **to be tested in a VM**:

Recovery

- ● **Recovery boot entry** in GRUB: boots to a root shell (systemd `rescue.target`); it does not count as
  a failed boot
- ● **Repair from the ISO**: the ISO finds an installed Senbit (even without `/usr`) and offers to boot it,
  boot it in recovery mode, repair it or install again. Repair uses the ISO's own tools: it restores missing
  system files from the ISO, reinstalls the Senbit packages from the update site, restores `/etc` from a
  snapshot, rewrites the boot menu, opens a shell. The GRUB entry only shows when a system is installed
- ● **`snapshot` command**: `create`, `list`, `show`, `restore`, `delete` for the configuration (`/etc`), the
  package list and a record of the boot files; apt takes one before every upgrade
- ● **Filesystem check** (`e2fsck -p`) of the root partition at every boot, before it is mounted; the result
  is in the boot report
- ● **System API** ([API.md](API.md)): documented protocol, `ping` and `version` requests, a real
  **`panic`** (command and request), and a panic hook for every native command and for `senbit-init`
- ● **`panic=10`** on every kernel command line: after a kernel panic the machine reboots by itself, so
  the boot counter and the rollback do their work
- ● **Consoles and job control**: two more logins on Alt+F2 and Alt+F3 (`senbit-login@tty2`, `@tty3`).
  Job control was already in the code (the shell gets its own session and controlling terminal)

Security

- ● **Firewall**: nftables is part of the image; a default ruleset (inbound denied, SSH and DHCP allowed),
  your own rules in `/etc/senbit/firewall.d/`, loaded by `senbit-firewall.service`
- ● **Exposure report**: `bootreport --ports` lists the listening ports and the process behind each; the login
  banner counts the ones reachable from the network
- ● **File integrity**: the Senbit packages ship MD5 sums; `bootreport --verify` runs `dpkg --verify` on them,
  and the login banner warns when a file was modified (checked once per boot)
- ● **Hardening defaults**: sysctl settings (`50-senbit.conf`) and SSH defaults (no root login)
- ● **`sudo` lockout** after five wrong passwords
- ● **Opt-in automatic upgrades**: `senbit-auto-upgrade.timer`, off by default

Still to do:

- [ ] Confirm Docker Engine networking in a VM (the kernel has the nftables and NAT options)
- [ ] Integrity data for a fresh image: the sums are known to dpkg only after the first install through apt

Decision to take before this milestone is closed: snapshots of the *whole disk* need a filesystem that can
do it (Btrfs, or LVM thin volumes). With ext4 only, the `snapshot` command covers configuration and boot
files, not data. The milestone is planned for ext4 only.

**Done when:** in a VM, a broken `/etc/fstab` or a deleted boot file is repaired from the recovery entry or
from the ISO, a configuration change is undone with `snapshot restore`, `sudo panic` ends with the machine
back on its feet, a fresh install has a firewall, `bootreport --ports` lists what listens on the network,
and a modified packaged file is reported at the next login.

## 0.7 — Declarative deployment (in progress)

**Goal: install the same server twice, or a hundred times, without answering questions.**
Details in [INSTALLER.md](INSTALLER.md), example in [examples/senbit-install.example.toml](examples/senbit-install.example.toml).

Written, **to be tested in a VM**:

- ● **Unattended install** from an answers file, given four ways: kernel command line (URL, device or path),
  QEMU `fw_cfg`, a disk or USB stick, or baked into the ISO (`devtool build iso --answers`). Nothing is erased
  without `confirm = "erase"`, a countdown can be cancelled, an installed Senbit is left alone unless `force`
- ● **First-boot provisioning**: packages, services, files and commands, run once with the network up
  (`senbit-provision.service`)
- ● **Export** of the answers of every installation to `/etc/senbit/install.toml`, to install the same machine
  again
- ● **VM disk image** (`devtool build image --answers FILE`): the real ISO installs a disk in QEMU, the disk
  boots once for the first-boot tasks, the result is a compressed qcow2
- ● **Checksums**: a `.sha256` next to every ISO and image
- ● `devtool run --new --answers FILE`: the quickest way to try an answers file

- ● The ISO and its checksum are published with every release (see 0.9)

**Done when:** one command creates a VM, installs Senbit with no question, and ends with a working login and
SSH.

## 0.8 — Real hardware (in progress)

**Goal: boot and install on one physical x86_64 machine.** Details in [HARDWARE.md](HARDWARE.md).

Written, **to be tested on a real machine**:

- ● **Drivers**: the kernel has the storage (SATA, NVMe, SD, USB), USB, wired network (Intel, Realtek, Broadcom,
  Mellanox and more, USB adapters), UEFI and server platform options, built in
- ● **`bootreport --hardware`**: machine, UEFI/BIOS and Secure Boot, disks, network cards with their driver, PCI
  devices without a driver, USB devices, firmware the kernel could not load (with its Debian package)
- ● **Firmware policy**: none shipped, opt-in with `non-free-firmware`; what that cannot cover is documented
- ● **What is not supported** is written down (Secure Boot, Wi-Fi, graphics, encryption)
- ● **Test procedure** and a table of the machines tried, USB stick instructions

- ● The power button powers the machine off (see 0.9)

Still to do:

- [ ] A first machine tried, and its line in the table
- [ ] The drivers that the first tests show are missing

**Done when:** a complete installation, a reboot, an update and a rollback were done on a physical machine.

## 0.9 — Releases and daily comfort (in progress)

**Goal: a release that ships by itself, and the small things that make testing faster.**

Written, **to be tested**:

- ● **Releases**: on a version tag, the build workflow attaches the ISO and its SHA-256 to a **draft** GitHub
  release, with `docs/releases/<version>.md` as its text. You check it, then publish it
- ● **The power button** (ACPI) powers the machine off: `senbit-login` reads the key event, nothing to install.
  In QEMU, `system_powerdown` in the monitor presses it
- ● **`devtool run --iso`** boots the ISO that is already built, rebuilding nothing (`--iso FILE` for another one)
- ● **Passwords in clear in an answers file**: the installer hashes them when it installs; the installed system and
  the answers it saves only hold hashes

**Done when:** a version tag produces a draft release with the ISO, and a short press of the power button in a VM
shuts the system down.

## 1.0 — Stable (in progress)

**Goal: a release whose promise can be checked, not only believed.**
Details in [STABILITY.md](STABILITY.md) and [RELEASING.md](RELEASING.md).

Written:

- ● **The promise**: what 1.x keeps working (commands, the system API, the answers file, files, updates, the boot
  menu), what it does not cover, and the versioning and deprecation rules
- ● **The process**: the steps of a release, in order, and the rule that the tag comes last
- ● **`devtool test`**: the acceptance test, with no human: unattended installation, first boot, the self-test of
  the installed system (about thirty checks, `/usr/lib/senbit/selftest`) and the power button, in BIOS and UEFI
- ● **A versioned answers file** (`version = 1`): a file of another format is refused with a message
- ● **Reliable markers** on the serial console (kernel log level 2), so that a test never misses the end of a step

Still to do (only a machine can do them):

- [ ] `devtool test` passes, in BIOS and in UEFI
- [ ] The upgrade from the previous release, the rollback and the recovery, ticked by hand
- [ ] The first physical machine, in the table of [HARDWARE.md](HARDWARE.md)
- [ ] Everything of 0.6 to 0.9 that is marked "to be tested" is ticked in its release notes

**Done when:** a version has passed [RELEASING.md](RELEASING.md) from the first step to the last, and its tag was
pushed after.

## Later, not planned

Ideas, with no order and no date: other architectures, management of several machines, remote
administration, a declarative configuration of the running system (beyond the install), Btrfs or LVM
snapshots of the whole disk. They are taken up only when the milestones above are done.

### ARM64 and the Raspberry Pi 5

Senbit runs on **x86_64 only** today: it does not boot on a Raspberry Pi. What a port needs, so that the cost is
known before it is decided:

- **Kernel**: an `arm64` build with the Pi 5 device tree (`bcm2712-rpi-5-b`). The RP1 chip, which carries the
  Ethernet, the USB ports and the GPIO of the Pi 5, is only partly in mainline kernels: what the pinned
  version covers has to be checked, and the Raspberry Pi fork may be needed.
- **Userspace**: the Rust crates (`aarch64-unknown-linux-musl`), BusyBox, util-linux, Parted, systemd and
  apt/dpkg built or fetched for `arm64`. `devtool` assumes x86_64 in many places (paths, targets, the Debian
  architecture) and builds on the host: cross-compiling, or building on an ARM machine, has to be chosen.
- **Boot**: a Pi has no BIOS, UEFI or GRUB. Its firmware reads a FAT partition (`config.txt`, `cmdline.txt`, the
  kernel, the device tree, the initramfs). The boot counter, the "previous version" entry and the recovery entry
  of 0.6.0 are GRUB features: the Pi firmware's `tryboot` would replace them.
- **Installer and media**: no ISO. A bootable SD card or USB disk image that runs the installer, and a new boot
  mode in the installer (detected from the device tree).
- **Tests**: QEMU can run an `arm64` Senbit (kernel, userspace, installer) without a Pi, but not the Pi's own
  firmware, RP1 or boot: those need the real board.

## Always

- Documentation kept in line with the code, and release notes for every version.
- `cargo test` and the build in GitHub Actions stay green.
- No Senbit-specific command where a standard one exists: `rollback` and `snapshot` are the exceptions,
  because nothing standard does the job.
