# The running system

What you find on an installed Senbit: login, `sudo`, network, boot report, logs and configuration.
The services are described in [SERVICES.md](SERVICES.md) and the systemd integration in
[SYSTEMD.md](SYSTEMD.md). Every native command is listed in [commands/INDEX.md](../commands/INDEX.md).

## Login and users

The installer creates `root` and one main user. Accounts are the standard files `/etc/passwd`,
`/etc/shadow` and `/etc/group`, with hashed passwords.

`senbit-login` runs on the console. It offers `root` and the normal users (UID 1000 or more) that have a
real shell and a valid password: the system accounts created by packages (`www-data`, `_apt`...) never
appear. After a successful login it starts the user's shell and rebuilds its environment, since systemd
starts services with an almost empty one:

| Variable | Source |
|---|---|
| `HOSTNAME` | `/etc/hostname` |
| `LANG`, `LC_ALL` | `/etc/default/locale` |
| `TZ` | `/etc/timezone` |
| `SENBIT_VERSION` | `/etc/senbit-release` |
| `USER`, `HOME`, `SHELL`... | `/etc/passwd` |

The shell is BusyBox `ash`. It is started in its own session with the terminal as its controlling terminal,
so job control (`Ctrl+Z`, `bg`, `fg`, `Ctrl+C`) works.

Three consoles are available on a machine with a screen: the main one, and `Alt+F2` and `Alt+F3`
(`senbit-login@tty2.service` and `@tty3.service`). Only the main login owns the system API socket
([API.md](API.md)). More consoles: `systemctl enable --now senbit-login@tty4`.

## sudo

Senbit has a native `sudo` (setuid root). It asks for the **root password**, hidden while typed, and keeps
the authentication for five minutes (timestamp stored under a protected directory; symbolic links are
refused). Accounts are managed with `adduser` / `useradd` and their relatives, which are Debian-compatible.

## Network

DHCP and static networking are supported. The installer asks for the mode and writes
`/etc/network/interfaces` (BusyBox `ifup`) and `/etc/resolv.conf`. To change it later, edit
`/etc/network/interfaces` and run `ifdown eth0 && ifup eth0` (see [SERVICES.md](SERVICES.md)).

- **The network card is detected, never assumed.** Only real cards count (`lo`, `dummy0`, bridges, `veth*`
  and `docker0` never do). With one card the installer selects it whatever its name; it asks only when
  there are several. At boot, `senbit-init` configures the detected cards that the file describes.
- **A network failure never blocks the boot.** It is recorded in the boot report and shown at login. The
  reachability test pings the default gateway.

## Boot report

`senbit-init` stops the boot only when it cannot reach systemd. Every other step records its result in
`/run/senbit/boot-report` and the system starts anyway. At login, a box recalls what happened; it stays
until you run `clear`:

```text
┌─ Boot report ───────────────────────────────────────────────────────────┐
│ ✓ 7 OK   ⚠ 1 warning(s)   ✗ 0 failed                                    │
│ ⚠ Network: no default route: the DHCP server did not answer ...         │
└─────────────────────────────────────────────────────────────────────────┘
```

```bash
bootreport             # every step, failed units, what to do
bootreport --logs      # systemd journal of this boot (journalctl -b)
bootreport --kernel    # kernel log
bootreport --failed    # failed systemd units
bootreport --history   # previous boots (/var/log/senbit/boot-report.log)
bootreport --ports     # what listens on the network, and which process (see SECURITY.md)
bootreport --verify    # Senbit files modified since the packages were installed
bootreport --hardware  # disks, network cards and their drivers, missing firmware (see HARDWARE.md)
```

`bootreport` also shows when updates are available (see [UPDATES.md](UPDATES.md)). It is the only
Senbit-specific administration tool: everything else uses the standard commands (`systemctl`,
`journalctl`, `ip`, `apt`, `adduser`...).

## Logs

- Services: `journalctl` (the systemd journal).
- Senbit's own components write structured lines (timestamp, level, module, message) to
  `/var/log/senbit/system.log` and `/run/log/system.log`. Levels: `ERROR`, `WARN`, `INFO`, `DEBUG`, `TRACE`.
- The `log` command reads them:

```bash
log                    # recent entries
log errors             # errors only
log follow             # follow in real time
log show --grep network
log kernel -n 50
log stats
```

Filtering by level, module and time, JSON output, rotation and clearing are covered in
[commands/log/README.md](../commands/log/README.md).

## Configuration

| Setting | File |
|---|---|
| Hostname | `/etc/hostname` |
| Keyboard | `/etc/default/keyboard` (`XKBLAYOUT="fr"`...); the console keymap is restored at boot |
| Locale | `/etc/default/locale` |
| Timezone | `/etc/timezone` |
| Version | `/etc/senbit-release` |
| Network | `/etc/network/interfaces`, `/etc/resolv.conf` |

## Recovery

Written, to be tested in a virtual machine (milestone 0.6, see [ROADMAP.md](ROADMAP.md)).

- **GRUB menu**: `Senbit`, `Senbit (previous version)` and `Senbit (recovery)`. The recovery entry boots to
  a root shell with the services stopped (systemd `rescue.target`, the root password is asked). Choosing it
  does not count as a failed boot.
- **`sudo snapshot`** saves and restores the configuration:

```bash
snapshot                          # list
sudo snapshot create before-ssh   # keep the current /etc (never removed automatically)
snapshot show NAME                # what a snapshot holds
sudo snapshot restore NAME        # put /etc back (asks first, takes a safety snapshot first)
sudo snapshot delete NAME
```

  A snapshot holds `/etc`, the package list with versions, the dpkg state and a record of the boot files.
  apt takes one before every upgrade (the last 3 are kept). `restore` puts back the files the snapshot holds;
  files created since then stay. For the kernel and initramfs, use `rollback` ([UPDATES.md](UPDATES.md)).
- **The ISO knows about your installation.** When you boot the ISO on a machine that already has a Senbit,
  it does not install over it blindly. It asks (and boots the installed system by itself after 5 seconds if
  you type nothing):

```text
  1) Boot the installed Senbit              [default]
  2) Boot it in recovery mode (a root shell, the services stopped)
  3) Repair it (works even if system files are missing)
  4) Install Senbit again (erases the disk you choose)
```

  Add `senbit.noprompt` to the ISO's kernel command line to skip the menu (scripts, test VMs). The
  installation is recognized by files outside `/usr` (`/etc/senbit-release`, or the kernel and the
  initramfs in `/boot`), so a system whose `/usr` was deleted is still found.
- **Repair works with the ISO's own tools**, not the installed system's: its BusyBox, `cpio` and `apt`. It
  mounts only the root partition on `/newroot`, runs the automatic filesystem check (and a full one if
  asked), then `/usr/lib/senbit/repair` offers:
  1. **Check** the essential files and report what is missing.
  2. **Restore the missing system files** from the ISO (`/usr`, `/bin`, `/sbin`, `/lib`, `/lib64`). It only
     adds what is absent, keeps modes and the `sudo` setuid bit, and never touches `/etc`, `/var`, `/home`
     or `/boot`.
  3. **Restore all system files** from the ISO (overwrites), after a confirmation.
  4. **Reinstall the Senbit packages** (`senbit-userspace`, `senbit-kernel`) downloaded from the update
     site with `apt-get download`, unpacked on the system. Needs a network.
  5. **Restore `/etc` from a snapshot** of the installed system.
  6. **Rewrite the boot menu** (`/boot/grub/grub.cfg`).
  7. **Open a shell**: inside the installed system when it still has a working shell, in the ISO's own
     environment (with the system on `/newroot`) when it does not.

  The GRUB menu of the ISO has a "Senbit (repair an installed system)" entry only when GRUB finds an
  installed Senbit on a disk: on an empty machine there is nothing to repair, so it is not shown.
- **Filesystem check at every boot**: `senbit-init` runs `e2fsck -p` on the root partition before mounting
  it. On a cleanly shut down filesystem it ends at once; after a power cut or a crash it repairs what is
  safe to repair. The result is in the boot report (`bootreport`): a warning means errors were found, and
  `Filesystem check` says when a full check is needed.
- **After a kernel panic** the machine reboots by itself after 10 seconds (`panic=10`), so the boot counter
  can bring the previous version back. `sudo panic` triggers a real one on purpose ([API.md](API.md)).

## Debugging a boot

`./scripts/devtool run --debug` writes the whole boot (kernel, `senbit-init`, systemd, journal, login) to
`build/vm/qemu.log`, without cluttering the screen. Without QEMU, add `senbit.debug` to the `linux` line
in GRUB.
