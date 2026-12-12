# Secure Boot

x86_64 UEFI only, through Debian's **shim** (signed by Microsoft's key) and a **MOK** (Machine Owner
Key) that belongs to you. Written, never tried on a real machine. The ISO itself is **not** signed:
start it with Secure Boot turned off; the installed system then boots with it on.

## Build side

```
devtool secureboot-keys        # keys/senbit-mok.{key,crt,der}  (openssl; keys/ is in .gitignore)
devtool build                  # signs the kernel, builds a signed standalone GRUB, stages shim
```

Needs `sbsigntool` and `grub-efi-amd64-bin` (`grub-mkstandalone`) on the build machine.
Without `keys/` nothing changes and the installer refuses to install under Secure Boot. In CI the
key comes from a secret that is written to `keys/` before the build. **Back the key up**: a new key
means enrolling again on every machine.

The build puts these in the root filesystem: `/usr/lib/senbit/secureboot/{shimx64.efi,mmx64.efi,grubx64.efi,senbit-mok.der}`.
A signed kernel also boots with Secure Boot off.

## Install side

Used when the firmware has Secure Boot **on** (the `SecureBoot` EFI variable) or when the answers
file says `install.secure_boot = true`. The installer then writes `EFI/Senbit/{shimx64,mmx64,grubx64}.efi`,
makes the shim `EFI/BOOT/BOOTX64.EFI` (on a dedicated ESP; on a shared one it adds a firmware
entry), and runs `mokutil --import senbit-mok.der` with a one-time password that it prints at the end.

At the **first boot** a blue screen (MokManager) appears: *Enroll MOK* → *Continue* → *Yes* → type
the password. After that the machine boots normally.

## Limits

* The embedded GRUB looks for `grub.cfg` in `/boot/grub` or `/grub` (separate `/boot`, RAID).
* Secure Boot with LUKS or LVM roots is not covered (they are not supported anyway).
* Kernel lockdown is on under Secure Boot: unsigned modules do not load.
* `docs/HARDWARE.md` still says Secure Boot must be off for the ISO: that stays true.
