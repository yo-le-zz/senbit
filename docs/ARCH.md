# Architectures: x86_64, ARM64, Raspberry Pi 5

x86_64 is the default and is unchanged. ARM64 (`aarch64`) is written end to end; **nothing of it has been
compiled or run**.

```
devtool --arch aarch64 build        # or SENBIT_ARCH=aarch64
```

## Two ways to build for ARM64

**Natively**, on an arm64 machine (a Raspberry Pi 5, a cloud instance, an arm64 VM): everything works as on
x86_64, `devtool --arch aarch64 build` or even plain `devtool build` there: the compiler is the machine's own,
the libraries and tools the rootfs copies are arm64's. **This is the way for the whole system.**

**Cross**, from x86_64 (`gcc-aarch64-linux-gnu`, `rustup target add aarch64-unknown-linux-musl`): the pieces that
compile and do not copy files from the build machine: the kernel, the Rust userspace, BusyBox, util-linux,
GNU Parted, the `.deb` packages. systemd, the root filesystem (apt packages and glibc are taken from the build
machine), the initramfs and the ISO stop with *"must be built natively"* instead of mixing x86_64 files into an arm64
image.

`devtool/src/arch.rs` holds every constant: kernel `ARCH`/defconfig/image (`Image`), cross prefix (empty when the
build machine is the target), Rust target, Debian architecture and multiarch directory, glibc loader, QEMU
(`qemu-system-aarch64 -M virt`), serial console (`ttyAMA0`), GRUB platform (`arm64-efi`).

| Step | arm64 |
|------|-------|
| Kernel | `ARCH=arm64`, `defconfig`, plus the Pi 5 / `virt` options (`ARM64_CONFIG`, enabled when the kernel has them). The framebuffer/DRM options that x86 requires (`DRM_SIMPLEDRM`, `FB_EFI`, `DRM_BOCHS`, `DRM_VBOXVIDEO`...) are only *recommended* on arm64: its defconfig has `DRM=m`, and VBOXVIDEO/BOCHS are x86 hardware |
| Rust userspace | `aarch64-unknown-linux-musl`, cross linker when cross |
| BusyBox, util-linux, Parted | `CROSS_COMPILE` / `--host=aarch64-linux-gnu` when cross |
| systemd, rootfs, initramfs, ISO | native only |
| `.deb` packages and repository | architecture `arm64` |
| Installer (GRUB, shim, fallback loader) | `arm64-efi`, `grubaa64.efi`, `shimaa64.efi`, `BOOTAA64.EFI`, `ttyAMA0` (chosen at compile time with `target_arch`) |
| GRUB for the installer (`tools/grub`) | built from source for the machine's own architecture: arm64 gets `arm64-efi` only (no BIOS on arm64), x86_64 `i386-pc` + `x86_64-efi` |
| ISO | `grub-mkrescue` of the arm64 machine (`grub-efi-arm64-bin`); UEFI only |
| QEMU (`devtool run`, `devtool test`) | `qemu-system-aarch64 -M virt`, UEFI firmware AAVMF/edk2 (`qemu-efi-aarch64`), KVM when the host is arm64 |

`devtool test --arch aarch64` runs the same unattended installation as on x86_64, in UEFI.

## Raspberry Pi 5

Two ways to boot it.

**A disk image of an installed system** (the direct way): `devtool pi-image` (after the native arm64 build)
writes `dist/senbit-pi.img`: an MBR disk, partition 1 = FAT32 `/boot/firmware` (Raspberry Pi's firmware files, the
kernel `Image`, the Pi 4/5 device trees, the initramfs, `config.txt`, `cmdline.txt`), partition 2 = the ext4 root.
No root and no loop device needed (`mke2fs -d` under `fakeroot`, `mcopy`). Needs the firmware of
Raspberry Pi, which is not redistributed here:

```
git clone --depth 1 https://github.com/raspberrypi/firmware third_party/rpi-firmware   # or $SENBIT_RPI_FIRMWARE
devtool pi-image                                                                      # SENBIT_IMAGE_SIZE_MIB=8192 for 8 GiB
sudo dd if=dist/senbit-pi.img of=/dev/sdX bs=4M status=progress conv=fsync
```

**The installer** on the Pi: `BootMode::RaspberryPi` (detected from `/proc/device-tree/model`) in
`src/installation/bootloader/pi.rs`: MBR disk with a FAT32 firmware partition and the ext4 root, the firmware files
copied from the live system's `/boot/firmware`, `config.txt` and `cmdline.txt` written. There is no GRUB.
Boot the installer from the image above, then install to another drive.

**Rollback** is the firmware's `tryboot`: the `[tryboot]` section of `config.txt` points to `Image.old` and
`initramfs.cpio.gz.old` (`reboot "0 tryboot"`). The automatic boot counter of GRUB does not exist on the Pi.

**Unknowns, to check on a real board**: the pinned kernel (6.18.60) must have the Pi 5 drivers (RP1 is the
risk; the `ARM64_CONFIG` list asks for them, the build log shows what the kernel does not know). If it lacks
them, build the Raspberry Pi fork of the kernel instead (replace `config/kernel/version`).
