# Senbit on a server

Everything here is **written but never compiled or run by its author**. Each section says how to
check it (`devtool test --raid`, the self-test, the commands below). Cases in
[releases/1.1.0.md](releases/1.1.0.md) are for you to tick.

## What a server image carries

The root filesystem installs these tools (`[apt] bootstrap` in `config.toml`): `mdadm` (software
RAID), `lvm2`, `cryptsetup-bin` (LUKS), `xfsprogs`, `btrfs-progs`, `smartmontools`, `nvme-cli`,
`hdparm`, `ethtool`, `ipmitool`. The kernel has the matching drivers: md RAID 0/1/10/4/5/6,
device-mapper (crypt, snapshot, thin, mirror, raid, multipath, integrity), SAS/FC/RAID controllers,
iSCSI, NVMe over TCP, NFS/CIFS, bonding, bridge, VLAN, VXLAN, WireGuard, BBR, MCE.

## Installing on RAID

Interactive: with two disks or more the installer offers **"RAID: use several disks together"**,
asks the level and the disks (space bar to select, ALL of them are erased).

Unattended:

```toml
[install]
confirm    = "erase"
layout     = "raid"
raid_level = "5"                       # 0, 1, 5, 6 or 10
disks      = ["/dev/sda", "/dev/sdb", "/dev/sdc"]
```

| Level | Minimum disks | Survives |
|-------|---------------|----------|
| 0     | 2             | nothing (striping) |
| 1     | 2             | all disks but one |
| 5     | 3             | one failed disk |
| 6     | 4             | two failed disks |
| 10    | 4             | one disk per mirror |

Layout, the same on every disk (GPT):

| Partition | UEFI | BIOS |
|-----------|------|------|
| 1 | ESP, 512 MiB, formatted FAT32 | BIOS Boot, 2 MiB |
| 2 | member of `/dev/md0` = `/boot`, RAID 1 over **all** disks, metadata 1.0 | same |
| 3 | member of `/dev/md1` = `/`, the chosen level, metadata 1.2 | same |

`/boot` is a RAID 1 with its superblock at the end, so GRUB reads it as a plain filesystem. GRUB
is installed on **every** disk (one ESP or BIOS Boot partition each): the machine boots from
whichever disk is left. `/etc/mdadm/mdadm.conf` is written; `/etc/fstab` gets a `/boot` line.
At boot, `senbit-init` assembles the arrays from the superblocks (by UUID, whatever the host name
they were created under), then looks for the installation. A degraded array starts (`--run`).

The initial synchronisation runs in the background after the installation (`cat /proc/mdstat`).
The installer does not wait for it.

Check: `devtool test --raid` (three QEMU disks, RAID 5) runs the installation and these checks of
the self-test: `/proc/mdstat` lists arrays, `/` and `/boot` are on them, no failed member,
`mdadm.conf` written.

## LVM and LUKS for the root filesystem

Stack, from the disk (or `/dev/md1`) up: **LUKS2** (optional) → **LVM** (optional) → ext4. LVM sits
*inside* the LUKS container, so one passphrase unlocks everything. Volume group `senbit`, logical
volume `root` (all the space).

Interactive: *Root filesystem* menu (plain, encrypted, LVM, LVM on an encrypted disk), then the
passphrase twice. Unattended:

```toml
[install]
confirm         = "erase"
layout          = "entire-disk"      # or "raid"
luks            = true
luks_passphrase = "a long passphrase" # clear text: keep this file secret
lvm             = true
```

`luks` and `lvm` work with `entire-disk` and `raid` only. `/boot` is **never** encrypted: GRUB reads it
before anything is unlocked, so a single disk gets the same layout as a RAID member (partition 1 ESP or
BIOS Boot, 2 = `/boot` ext4 1 GiB, 3 = the container) and a RAID keeps `/dev/md0`.

At every boot `senbit-init` asks for the passphrase on the console (three tries per container), opens
`luks-<uuid>`, activates the volume group, then looks for the installation as usual. The ISO never asks:
only an installed system (`root=` on its command line) or the repair entry does. The passphrase is **not**
saved in `/etc/senbit/install.toml` of the new system (only `luks = true`), and there is no recovery if it
is lost. Secure Boot works with it (the signed GRUB reads `/boot`).

Check: the self-test runs `volumes-root-on-dm`, `volumes-boot-separate`, `luks-open`, `lvm-volume-group`
when `/etc/senbit/install.toml` says `luks = true` or `lvm = true`. There is no automatic QEMU test: typing a
passphrase at the boot prompt needs a person (or `expect`).

### Still by hand

* Replacing a failed disk: `mdadm /dev/md1 --add /dev/sdX3`, copy the partition table
  (`sfdisk -d /dev/sda | sfdisk /dev/sdX`), `grub-install /dev/sdX`.
* Growing an array or a logical volume; extra LUKS/LVM disks beyond the root.
* Unlocking by key file, TPM or network (Tang/Clevis): the passphrase is typed on the console.

## Monitoring

`smartctl -a /dev/sda`, `nvme smart-log /dev/nvme0`, `ipmitool sensor`, `ethtool eth0`,
`cat /proc/mdstat`, `mdadm --detail /dev/md1`. Mail from `mdadm --monitor` needs a mail agent,
which Senbit does not install.

## Dual boot

See [INSTALLER.md](INSTALLER.md): `layout = "free-space"` installs next to Windows or another
Linux, in the largest free space of the disk, and adds them to the GRUB menu. Senbit never
resizes a partition: shrink Windows first.
