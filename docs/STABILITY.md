# Stability

From **1.0.0**, Senbit keeps a promise: what is written on this page does not change in a way that breaks
what you built on it, for as long as the major version is 1. This page says what the promise covers, what it
does not, and how a version earns the word *stable*.

## How a version earns it

A version is stable when it has passed [RELEASING.md](RELEASING.md), and not before: the unit tests, the
build, **`devtool test`** in BIOS and in UEFI (a real unattended installation, a real first boot, the
self-test of the installed system, the power button), and the manual checks that a machine cannot do for you.
The tag that publishes a release is pushed after that, never before. A release that did not pass is a
pre-release and says so.

## What the promise covers

Within 1.x these keep working as documented. New options and new files can appear; none of these is removed or
changes meaning.

**Commands** (names, options, what they print on success, exit status 0 on success):
`sudo`, `log`, `bootreport` (`--banner --logs --kernel --failed --history --ports --verify --hardware`),
`snapshot` (`create list show restore delete`), `rollback` (`--status --yes`), `panic`, `reboot`, `shutdown`,
`halt`, `poweroff`, `adduser` and its relatives, `useradd` and its relatives, `findmnt`, `getent`. An internal
error of a command ends with status 70.

**The system API**: the socket `/run/senbit.sock`, the requests `reboot`, `shutdown`, `halt`, `poweroff`,
`panic`, `ping`, `version`, and the shape of the answers (`ok ...` or `error: ...`). See [API.md](API.md).

**The answers file**: format version 1 (`version = 1`, the default when the line is missing) and every key
documented in [INSTALLER.md](INSTALLER.md). A key can be added; a file written for 1.0 is read by every 1.x.
A file of another format is refused with a message. The kernel parameters `senbit.answers=`, `senbit.noprompt`,
`senbit.repair`.

**Files and folders**: `/etc/senbit-release` (`NAME=`, `VERSION=`), `/etc/senbit/install.toml`,
`/etc/senbit/firewall.nft` and `/etc/senbit/firewall.d/`, `/etc/senbit/provision.d/` and
`/var/lib/senbit/provisioned`, the layout of `/var/lib/senbit/snapshots/<name>/` (`etc.tar.gz`, `packages`,
`status`, `senbit-release`, `boot-files`, `manual`), `/run/senbit/boot-report`.

**Updates**: the packages `senbit-kernel` and `senbit-userspace`, the repository suite `stable` and component
`main`, and the key that signs it. Versions only go up: `apt upgrade` from any 1.x reaches the newest 1.y, and
`rollback` goes back one version. A downgrade other than that is not supported.

**The boot menu**: the entries "Senbit", "Senbit (previous version)" and "Senbit (recovery)", the boot counter
(three failed boots, then the previous version), and the menu of the ISO when it finds an installed system.

## What it does not cover

- Internal code: the Rust modules, the helper scripts of `/usr/lib/senbit/` that this page does not name.
- `devtool` and the way Senbit is built (its options can change; it is a development tool).
- The wording of messages and the layout of the reports (`bootreport`, the installer screens), apart from the
  lines `[smoke] PASS|FAIL|SKIP` of the self-test and the markers that `devtool` waits for.
- The website and the documentation addresses.
- Hardware: only what [HARDWARE.md](HARDWARE.md) says was tried is known to work. A machine that is not in that
  table is untested, whatever the drivers.
- Anything the roadmap calls *later*: other architectures, Wi-Fi. (RAID, LVM/LUKS, dual boot, Secure Boot and ARM64 arrive in 1.1.0 as additions: they change nothing that is promised here.)

## Versions

Senbit follows **MAJOR.MINOR.PATCH**.

- **PATCH** (1.0.1): fixes, nothing else.
- **MINOR** (1.1.0): new features and new options; everything above keeps working.
- **MAJOR** (2.0.0): the only one that may break the promise, with a migration guide in its release notes.

Before something is removed in a major version it is **deprecated** in a minor one: the release notes say so,
and it keeps working. The newest minor of the newest major gets the fixes and the security updates.

Releases before 1.0.0 (0.x) made no such promise.
