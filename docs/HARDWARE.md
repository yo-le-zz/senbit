# Real hardware

Senbit is developed in QEMU. This page is what to know, and what to do, to try it on a **physical PC or
server**. Everything here is written and waits for its first test on a real machine: the table at the end is
where the results go.

## What Senbit is built for

| | |
|---|---|
| CPU | x86_64 |
| Firmware | UEFI **or** BIOS. The **ISO** needs Secure Boot turned off; an installed system can boot with it on if the build has a signing key ([SECUREBOOT.md](SECUREBOOT.md), 1.1.0) |
| Disks | SATA/AHCI, NVMe, SD/eMMC, USB disks (also UAS), virtio. The installer names NVMe/SD partitions (`nvme0n1p1`) correctly |
| Network | Wired cards: Intel (e1000, e1000e, igb, igc, ixgbe, i40e, ice), Realtek (r8169, 8139), Broadcom (tg3, bnx2, bnx2x), Mellanox (mlx4, mlx5), NVIDIA (forcedeth), Marvell (sky2), VMware (vmxnet3), virtio; USB Ethernet adapters (CDC, ASIX, Realtek RTL8152) |
| Console | The screen the firmware gives (UEFI GOP framebuffer or VGA text) and the keyboard: USB (all host controllers) and PS/2 |
| Servers | ACPI power button (a press powers off), IPMI, hardware sensors (coretemp, k10temp), watchdog, IOMMU, PCIe hot-plug |

Drivers are built into the kernel (the root filesystem has no kernel modules): a card that is in the list
works without anything to load. The list is `RECOMMENDED_CONFIG` in `devtool/src/build/kernel.rs`; an option
that a kernel version does not have is reported at build time, not an error.

## Not supported

- Suspend and hibernation. (Since 1.1.0, written and not yet tested: RAID, LUKS/LVM root, dual boot, Secure Boot for the installed system: see [SERVER.md](SERVER.md), [SECUREBOOT.md](SECUREBOOT.md).)
- **Wi-Fi and Bluetooth**: Senbit is a server system, and these chips need firmware at probe time (see below).
- **Graphics acceleration and desktops**: the console is a framebuffer text console.
- Architectures other than x86_64 and ARM64. ARM64 and the Raspberry Pi 5 are new in 1.1.0 and not yet tested on hardware ([ARCH.md](ARCH.md)).

## Putting Senbit on a USB stick

The ISO is a hybrid image: it boots in BIOS and UEFI, from a CD or from a USB stick.

```bash
sha256sum -c senbit.iso.sha256                        # the download is intact
lsblk                                                 # find the stick: THE WRONG DEVICE IS ERASED
sudo dd if=senbit.iso of=/dev/sdX bs=4M conv=fsync status=progress
```

Then start the machine from the stick (the boot menu key is F12, F11, F8 or Esc depending on the maker). In
the firmware settings: **Secure Boot off**; UEFI mode is the better choice on a recent machine.

For many machines, give the answers file on a second stick (`senbit-install.toml` at its root) or by URL: see
[INSTALLER.md](INSTALLER.md) ("Unattended installation").

## Testing a machine

Do the steps in this order and note what fails. Each one is a line of the table below.

1. **Boot the ISO**: the GRUB menu shows, then the installer (or the menu of an installed Senbit).
2. **Keyboard**: the keys of the installer work (USB and built-in).
3. **Disks**: the installer lists the machine's disks, with the right sizes.
4. **Install**, then **reboot from the disk** (remove the stick).
5. **Login**, then `sudo bootreport --hardware`: save the whole output (`... > hardware.txt`).
6. **Network**: `bootreport` shows no network warning; `ping` reaches the gateway; `apt update` works.
7. **Power button**: a short press shuts the system down cleanly.
8. **Updates and rollback**: `sudo apt upgrade`, `sudo rollback`; the **recovery** entry in the GRUB menu.
9. **Reboot ten times**: it always comes back (the boot counter and the rollback must not trigger).

### `bootreport --hardware`

```bash
sudo bootreport --hardware
```

It lists the machine (maker, model, firmware, CPU, memory, **UEFI or BIOS and Secure Boot**), the disks, the
network cards **with the driver that serves each**, the PCI devices **that have no driver**, the USB devices,
and the **firmware files the kernel asked for and could not load**, each with the Debian package that holds
it. A card with "no driver", or a missing disk, is a driver to add to the kernel: send the report.

## The power button

The kernel turns the ACPI power button into a key event, and `senbit-login` reads it: **a short press powers
the machine off**, like the `poweroff` command (systemd stops every service in order first). It needs nothing
installed. In QEMU, `system_powerdown` in the monitor is a press.

## Firmware

**Decision: Senbit ships no firmware.** The files of `linux-firmware` are proprietary (non-free) and large, and
most wired server hardware does not need any: Intel and NVMe devices work without. Where one is wanted, it
is opt-in:

```bash
# 1. let apt see Debian's firmware packages
sudo sed -i 's/^Components: main$/Components: main non-free-firmware/' /etc/apt/sources.list.d/senbit.sources
sudo apt update
# 2. the package that `bootreport --hardware` named, for example
sudo apt install firmware-realtek
```

(For an image or an installation without questions, put `components = ["main", "non-free-firmware"]` in the
`[apt]` section of `config.toml`, or run these commands from `[provision] commands`.)

Limits to know:

- A driver that asks for its firmware **when the interface comes up** (most Realtek cards) finds it in
  `/lib/firmware` after the package is installed: it works at the next boot.
- A driver that asks **while it probes**, before the system is up (Wi-Fi, graphics), cannot find a file that
  `apt` installed later: the files would have to be inside the initramfs. That is why Wi-Fi and graphics
  acceleration are not supported.
- CPU **microcode** updates (`intel-microcode`, `amd64-microcode`) are not applied at boot yet.

## Machines tried

Add a line per machine: what worked, what did not, and attach the `bootreport --hardware` output to the
issue. "ok" means the step of the list above went through.

| Machine | Boot | Install | Network | Power button | Notes |
|---|---|---|---|---|---|
| *(none yet)* | | | | | |
