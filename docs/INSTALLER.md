# Installer

The Senbit ISO boots on **BIOS and UEFI**. It starts an interactive installer when no installation is found.

```text
                 Senbit ISO
                     │
          ┌──────────┴──────────┐
          ▼                     ▼
        BIOS                  UEFI
     GRUB i386-pc         GRUB x86_64-efi
          └──────────┬──────────┘
                     ▼
               Senbit Linux
```

## How an installation goes

The installer asks **everything first and writes nothing**, then installs after a final confirmation.

1. **Questions**: keyboard, disk, partitioning, root and user accounts, hostname, language, timezone,
   network (DHCP, or static address, gateway and DNS).
2. **Summary**: everything that will be done. *Nothing has been written to the disk yet.*
3. **Decision**: cancel (the default), start over, or install.
4. **Installation**: about fourteen steps, from creating the partitions to writing everything to the disk.
   Each step is displayed as it runs, with its duration.

Cancelling or starting over before the confirmation never modifies the disk.

## What it can do

| Area | Details |
|---|---|
| Disks | Detects the boot mode, the disks and the existing partitions. Automatic partitioning, manual partitioning with `fdisk`, or an existing partition. |
| RAID | `layout = "raid"`: 2 disks or more, level 0, 1, 5, 6 or 10, `/boot` in RAID 1, GRUB on every disk ([SERVER.md](SERVER.md)). |
| Dual boot | `layout = "free-space"`: Senbit goes in the largest free space of a disk that already holds Windows or another Linux; they are added to the GRUB menu. Nothing is resized or erased ([below](#dual-boot)). |
| LVM / LUKS | `luks`, `lvm` (+ `luks_passphrase`): LUKS2 root with LVM inside, `/boot` plain ([SERVER.md](SERVER.md)). |
| Secure Boot | shim + MOK, when the build has a key ([SECUREBOOT.md](SECUREBOOT.md)). |
| Raspberry Pi | firmware partition instead of GRUB ([ARCH.md](ARCH.md)), started. |
| BIOS | MBR partition table, ext4 root, GRUB with the `i386-pc` target. |
| UEFI | GPT partition table, FAT32 EFI System Partition, ext4 root, GRUB with the `x86_64-efi` target. |
| Accounts | `root` and a main user, in `/etc/passwd`, `/etc/shadow` and `/etc/group`, with hashed passwords. |
| Settings | Hostname, locale, timezone, keyboard layout, network. Written to the target system and restored at every boot. |
| Network | The real network card is detected (a single card is selected without asking). DHCP or static: `/etc/network/interfaces` and `/etc/resolv.conf`. |
| Bootloader | GRUB, with the boot menu written by `/usr/lib/senbit/grub-config`: the installed system already has the boot counter that makes the automatic rollback work (see [UPDATES.md](UPDATES.md)). |

## Unattended installation

With an **answers file**, a machine installs itself: you start it, it installs, reboots, then installs
the packages, starts the services and runs your commands. Nobody answers anything. A complete, commented
example is [examples/senbit-install.example.toml](examples/senbit-install.example.toml).

```text
power on ──► the ISO finds the answers ──► installs (nothing is asked) ──► reboots
         ──► first boot: network up, packages, services, commands ──► done
```

### The file

One TOML file with five sections: `[install]` (which disk, and the permission to erase it), `[system]`
(hostname, keyboard, language, timezone), `[network]` (card, DHCP or static address), `[accounts]` (root and
one user) and `[provision]` (what the first boot does). Every value has a default except the passwords
and `confirm`.

```toml
[install]
confirm = "erase"          # required: without it, nothing is erased
disk = "/dev/vda"

[system]
hostname = "web-01"

[accounts]
root_password_hash = "$6$..."      # openssl passwd -6
[accounts.user]
name = "admin"
password_hash = "$6$..."

[provision]
packages = ["openssh-server", "nginx"]
enable = ["ssh.service", "nginx.service"]
```

Write the passwords in clear (`root_password`, `password`) if you like: **the installer hashes them when it
installs**, so the installed system, and the `/etc/senbit/install.toml` it writes, only ever hold hashes. The
answers file itself keeps them readable, so keep it private (it sits in the ISO, on the stick or on your
server). To avoid that, give a SHA-512 hash instead (`root_password_hash`, `password_hash`, starting with
`$6$`: `openssl passwd -6`).

### Four ways to give it to a machine

The first one found wins, in this order. Choose what fits how you install: one machine, a rack, a network.

| # | How | When it is the right one |
|---|---|---|
| 1 | **Kernel command line**: `senbit.answers=https://host/web-01.toml`, or `senbit.answers=/dev/sdb1:path/file.toml`, or an absolute path of the ISO. `senbit.answers=off` disables everything (interactive installer) | A generic ISO, PXE or a boot menu: one URL per machine, the file stays on your server. The ISO gets its address by DHCP first |
| 2 | **QEMU `fw_cfg`**: `-fw_cfg name=opt/senbit/install.toml,file=web-01.toml` (with `devtool`: `devtool run --new --answers web-01.toml`) | Virtual machines: no second disk, no network needed |
| 3 | **A disk or a USB stick** with `senbit-install.toml` at its root (any filesystem the kernel reads; mounted read-only) | Hardware without network, a rack with a stick, a cloud "config drive". The disk it came from is never chosen by `install.disk = "auto"` |
| 4 | **In the ISO**: `devtool build iso --answers web-01.toml` | One ISO per profile (web server, database...): start it and it installs |

### What protects your disks

- **Nothing is erased unless the file says `confirm = "erase"`.** Without it the installer says why and asks
  its questions.
- **A countdown** (`countdown`, 10 seconds by default) shows what will be erased; pressing Enter cancels and
  starts the interactive installer. `countdown = 0` removes the wait.
- **A machine that already has a Senbit** is not touched: the ISO offers its usual menu (boot, recovery,
  repair). Unless the file says `force = true`.
- `install.disk` must name a disk that exists. `"auto"` only works when the machine has exactly one disk (the
  medium that holds the answers is not counted), and the same goes for the network card.
- A file with a mistake (a bad hash, an address without `/24`, a path with `..`) is refused with the reason,
  and the interactive installer starts: you are never left with a half-installed machine.

### The first boot: packages, services, commands

The installer writes the `[provision]` tasks to the new system, and `senbit-provision.service` runs them at
the first boot:

1. waits for the network (up to two minutes) and updates the package lists;
2. `apt-get install` the `packages` (a file you wrote in `[[provision.files]]` is kept, never replaced);
3. `systemctl enable --now` for each unit of `enable`;
4. runs `commands` as root, in order, stopping at the first error.

When everything worked, `/var/lib/senbit/provisioned` is written and nothing runs again. When something
fails, the service tries again every 30 seconds. See `journalctl -u senbit-provision` or
`/var/log/senbit/provision.log`, and `systemctl status senbit-provision`.

### The answers of every installation

At the end of **every** installation, interactive or not, the answers are written to
`/etc/senbit/install.toml` of the new system (passwords as hashes, readable by root only). It is the way to
install the same machine again, or a hundred like it: install one machine by hand, copy that file, change
what differs (`hostname`, `disk`, `address`), add `confirm = "erase"`, and give it to the ISO.

### A disk image instead of an installation

```bash
./scripts/devtool build                                   # the ISO, without --answers
./scripts/devtool build image --answers web-01.toml       # build/image/senbit.qcow2
./scripts/devtool build image --answers web-01.toml --image-size 20G --uefi
```

`devtool` boots the real ISO in QEMU with an empty disk and the file (method 2), lets it install, then boots
the disk once so that the first-boot tasks (packages, services, commands) are done **inside the image**.
You get a compressed `qcow2` that boots ready, and its `.sha256`. The ISO also gets a `.sha256`: check a
download with `sha256sum -c senbit.iso.sha256`.

### Many machines

| You have | Do this |
|---|---|
| a few VMs | method 2 (`fw_cfg`), or an image per profile |
| a rack with a network | method 1 with a URL per machine (`senbit.answers=https://deploy/$HOSTNAME.toml` from your PXE menu) |
| machines without network | method 3: one USB stick per profile, or one stick with several files and `senbit.answers=/dev/sdb1:web-01.toml` |
| the same server again and again | method 4, or an image: no question and no network at install time |

Keep the files in a repository: they are the description of your servers.

When the ISO finds a Senbit already installed, it offers to boot it, boot it in recovery mode, repair it or
install again, instead of installing over it: see *Recovery* in [SYSTEM.md](SYSTEM.md).

After the installation, the system boots on its own: see [ARCHITECTURE.md](ARCHITECTURE.md) and
[SYSTEM.md](SYSTEM.md).


## Dual boot

Shrink the other system's partition first (Windows: Disk Management, *Shrink Volume*; the installer
never resizes anything), leave at least **8 GiB** unallocated, then choose *"Install next to the
existing systems"*, or in an answers file:

```toml
[install]
confirm = "erase"        # still required: the partition table is modified
disk    = "/dev/nvme0n1"
layout  = "free-space"
```

* **UEFI**: the existing ESP is reused and not formatted (any disk, not only the target). GRUB goes to
  `EFI/Senbit/`, the entry is registered with `efibootmgr`, and the fallback loader
  `EFI/BOOT/BOOTX64.EFI` of the other system is **not** replaced. If the firmware entry cannot be
  written, add `Senbit` from the firmware menu.
* **BIOS**: GRUB goes in the MBR of the disk; on GPT a 1 MiB BIOS Boot partition is added if missing.
* The menu gets *Windows Boot Manager* and one entry per other Linux with a `shimx64.efi` or
  `grubx64.efi` on the ESP, found at install time (`/etc/senbit/grub-extra.cfg`, kept by every
  regeneration of `grub.cfg`). In BIOS mode a Windows entry looks for `bootmgr` when GRUB runs.

Windows updates sometimes put themselves first in the firmware boot order: change it back in the
firmware menu or with `efibootmgr -o`.
