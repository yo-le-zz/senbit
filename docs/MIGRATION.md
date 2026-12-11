# Migrating a Debian or Ubuntu server to Senbit

`senbit-migrate` converts a running Debian or Ubuntu **in place**, without reinstalling. Written,
not run on a real server: try it on a copy first.

```
senbit-migrate check     # can this machine be migrated? changes nothing
senbit-migrate plan      # what apply would do
senbit-migrate export    # senbit-install.toml: the answers file of this machine
senbit-migrate apply     # does it
senbit-migrate revert    # back to plain Debian
```

## Requirements (`check`)

Debian 12 or later, or Ubuntu 22.04 or later; x86_64; systemd; the root filesystem in ext4 or XFS;
200 MiB free in `/boot`; GRUB with `update-grub`; root.

## What `apply` does

1. Adds the Senbit apt repository and its key (`SENBIT_REPO`, `SENBIT_KEY` to use a mirror).
2. Installs `senbit-kernel` (`/boot/vmlinuz`, the initramfs) and `senbit-userspace`.
3. Writes `/etc/grub.d/09_senbit` and runs `update-grub`: **Senbit** becomes the first menu entry,
   the Debian or Ubuntu entry stays as the fallback.
4. Converts the network configuration (netplan, systemd-networkd, ifupdown) to
   `/etc/network/interfaces`; the original is saved as `interfaces.pre-senbit`.

Nothing is erased: files, services and packages stay. The Senbit kernel and initramfs find the
root by `/etc/senbit-release`, and start the systemd of the Debian root.

## `export`

Writes `senbit-install.toml` (mode 600) from the machine: host name, time zone, locale, keyboard,
`root` and the first user with their **password hashes** from `/etc/shadow` (they must be SHA-512,
`$6$`; set the passwords again with `passwd` otherwise), the network (static or DHCP), the manually
installed packages (`apt-mark showmanual`), `authorized_keys` and the SSH host keys as
`[[provision.files]]`. `confirm = "erase"` is left out on purpose: a fresh installation ERASES a
disk, add it yourself. **Review the package list**: a package that is not in Debian main stops the
first boot of the new machine.

## Reverting

`senbit-migrate revert` removes the two packages, the GRUB entry and the repository, restores the
network file and runs `update-grub`. Or simply choose the Debian entry in the GRUB menu.

## Limits

Ubuntu snaps, cloud-init and netplan-only features are not carried over. Docker works if the Senbit
kernel has what it needs (it does: overlayfs, nftables). Not tested on a real server.
