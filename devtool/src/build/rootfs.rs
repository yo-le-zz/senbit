use anyhow::{bail, Context, Result};

use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

use crate::build::initramfs;
use crate::paths::Paths;
use crate::ui;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

pub(crate) fn copy_tree(src: &Path, dst: &Path) -> Result<()> {
    if !src.exists() {
        bail!("Source path does not exist: {}", src.display());
    }

    for entry in
        fs::read_dir(src).with_context(|| format!("Failed to read directory {}", src.display()))?
    {
        let entry = entry?;

        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());

        let metadata = fs::symlink_metadata(&src_path)?;

        let file_type = metadata.file_type();

        // Handle symlinks first because symlink_metadata does not
        // classify a symlink to a directory as a directory.
        if file_type.is_symlink() {
            // Remove an existing destination before creating the
            // new symlink.
            if fs::symlink_metadata(&dst_path).is_ok() {
                fs::remove_file(&dst_path)?;
            }

            let target = fs::read_link(&src_path)?;

            #[cfg(unix)]
            std::os::unix::fs::symlink(target, &dst_path)
                .with_context(|| format!("Failed to create symlink {}", dst_path.display()))?;
        } else if file_type.is_dir() {
            fs::create_dir_all(&dst_path)?;

            copy_tree(&src_path, &dst_path)?;
        } else if file_type.is_file() {
            if let Some(parent) = dst_path.parent() {
                fs::create_dir_all(parent)?;
            }

            // If the destination is a symlink, remove it first.
            // Otherwise fs::copy would write through the symlink.
            if fs::symlink_metadata(&dst_path)
                .map(|m| m.file_type().is_symlink())
                .unwrap_or(false)
            {
                fs::remove_file(&dst_path)?;
            }

            fs::copy(&src_path, &dst_path).with_context(|| {
                format!(
                    "Failed to copy {} to {}",
                    src_path.display(),
                    dst_path.display()
                )
            })?;

            // fs::copy sets the mode and THEN writes the data: the kernel clears the
            // setuid/setgid bits on write. Put the exact mode back (sudo needs 4755).
            fs::set_permissions(&dst_path, metadata.permissions()).with_context(|| {
                format!("Failed to set the mode of {}", dst_path.display())
            })?;
        }
    }

    Ok(())
}

pub fn build(p: &Paths) -> Result<()> {
    let rootfs = p.rootfs_dir();

    let overlay = p.senbit_rootfs_overlay();

    ui::info("Preparing root filesystem...");

    // Recreate the generated rootfs.
    let _ = fs::remove_dir_all(&rootfs);

    fs::create_dir_all(&rootfs)?;

    // Merged-/usr layout, like Debian 12 / Fedora / Arch:
    //
    //   /bin -> usr/bin   /sbin -> usr/sbin   /lib -> usr/lib   /lib64 -> usr/lib64
    //
    // Debian packages (apt/dpkg) assume it, and systemd flags a split layout
    // as "System is tainted: unmerged-usr". The links are RELATIVE so they
    // stay valid wherever the rootfs is mounted. Everything below keeps
    // writing to "bin/", "sbin/"... : the links send it to /usr.
    //
    // /var/run is handled separately by init.
    for dir in [
        "usr/bin",
        "usr/sbin",
        "usr/lib",
        "usr/lib64",
        "usr/share/keymaps",
        "usr/share/consolefonts",
        "usr/local/bin",
        "usr/local/sbin",
        "usr/local/lib",
        "usr/local/share",
        "etc",
        "proc",
        "sys",
        "dev",
        "run",
        "tmp",
        "var",
        "var/tmp",
        "var/log",
        "var/cache",
        "var/lib",
        "var/spool",
        "var/opt",
        "root",
        "home",
        "mnt",
        "opt",
        "srv",
        "media",
        // SysV directories: update-rc.d (init-system-helpers) and
        // systemd-sysv-install put their links there (docker.io, ssh...).
        "etc/init.d",
        "etc/default",
        "etc/rc0.d",
        "etc/rc1.d",
        "etc/rc2.d",
        "etc/rc3.d",
        "etc/rc4.d",
        "etc/rc5.d",
        "etc/rc6.d",
        "etc/rcS.d",
    ] {
        fs::create_dir_all(rootfs.join(dir))?;
    }

    for (link, target) in [
        ("bin", "usr/bin"),
        ("sbin", "usr/sbin"),
        ("lib", "usr/lib"),
        ("lib64", "usr/lib64"),
    ] {
        symlink(target, rootfs.join(link))
            .with_context(|| format!("Failed to create the /{link} -> {target} link"))?;
    }

    // Permissions that matter before the first boot (tmpfiles.d fixes the
    // rest at every boot).
    #[cfg(unix)]
    {
        for (dir, mode) in [("tmp", 0o1777), ("var/tmp", 0o1777), ("root", 0o700)] {
            fs::set_permissions(rootfs.join(dir), fs::Permissions::from_mode(mode))?;
        }
    }

    // Console fonts are generated by the standalone
    // tools/fonts tool before rootfs assembly.
    let console_fonts = p.console_fonts_dir();

    if !console_fonts.is_dir() {
        bail!(
            "Console fonts have not been built: {}",
            console_fonts.display()
        );
    }

    copy_tree(&console_fonts, &rootfs.join("usr/share/consolefonts"))?;

    // Senbit overlay:
    //
    //   /etc/network/interfaces
    //   /usr/share/udhcpc/default.script
    if overlay.is_dir() {
        copy_tree(&overlay, &rootfs)?;
    } else {
        ui::info(&format!(
            "Warning: rootfs overlay not found: {}",
            overlay.display()
        ));
    }

    // Directories used by BusyBox ifupdown.
    for dir in [
        "etc/network/if-pre-up.d",
        "etc/network/if-up.d",
        "etc/network/if-down.d",
        "etc/network/if-post-down.d",
        "usr/share/udhcpc",
    ] {
        fs::create_dir_all(rootfs.join(dir))?;
    }

    // DHCP script compiled into BusyBox:
    //
    // CONFIG_UDHCPC_DEFAULT_SCRIPT=
    // "/usr/share/udhcpc/default.script"
    let udhcpc_script = rootfs.join("usr/share/udhcpc/default.script");

    if !udhcpc_script.exists() {
        bail!(
            "Missing udhcpc default.script in rootfs: {}\n\
             Expected it in the overlay: {}",
            udhcpc_script.display(),
            overlay.join("usr/share/udhcpc/default.script").display()
        );
    }

    #[cfg(unix)]
    {
        let mut permissions = fs::metadata(&udhcpc_script)?.permissions();

        permissions.set_mode(0o755);

        fs::set_permissions(&udhcpc_script, permissions)?;
    }

    ui::info("Installing BusyBox into root filesystem...");

    let busybox_install = p.busybox_build_dir().join("_install");

    if !busybox_install.is_dir() {
        bail!(
            "BusyBox install directory does not exist: {}",
            busybox_install.display()
        );
    }

    copy_tree(&busybox_install, &rootfs)?;

    // BusyBox is copied after the overlay, so verify
    // the DHCP script again.
    if !udhcpc_script.exists() {
        bail!(
            "BusyBox/rootfs assembly removed udhcpc default.script: {}",
            udhcpc_script.display()
        );
    }

    // Required network files.
    for path in [
        "bin/busybox",
        "bin/sh",
        "sbin/ifup",
        "sbin/ifdown",
        "sbin/udhcpc",
        "usr/share/udhcpc/default.script",
    ] {
        let full = rootfs.join(path);

        // symlink_metadata counts symlinks as valid files.
        //
        // Example:
        //   sbin/ifup -> ../bin/busybox
        if fs::symlink_metadata(&full).is_err() {
            bail!(
                "Required network file missing from rootfs: {}",
                full.display()
            );
        }
    }

    // The `ip` applet is used by default.script.
    if !["bin/ip", "sbin/ip", "usr/bin/ip", "usr/sbin/ip"]
        .iter()
        .any(|p| fs::symlink_metadata(rootfs.join(p)).is_ok())
    {
        bail!(
            "`ip` applet missing from rootfs \
             (check BusyBox install)"
        );
    }

    // Static partitioning tools used by the installer:
    //
    //   parted/partprobe from GNU Parted
    //   fdisk/sfdisk from util-linux
    //
    // They must be static because the rootfs has no libc
    // or shared libraries.
    for (src, dst) in [
        (p.parted_binary(), "usr/sbin/parted"),
        (
            p.parted_build_dir().join("_install/usr/sbin/partprobe"),
            "usr/sbin/partprobe",
        ),
        (p.util_linux_fdisk(), "usr/sbin/fdisk"),
        (p.util_linux_sfdisk(), "usr/sbin/sfdisk"),
    ] {
        if !src.is_file() {
            bail!("Missing build tool for rootfs: {}", src.display());
        }

        let dest = rootfs.join(dst);

        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }

        if fs::symlink_metadata(&dest).is_ok() {
            fs::remove_file(&dest)?;
        }

        fs::copy(&src, &dest).with_context(|| format!("Failed to install {}", src.display()))?;

        #[cfg(unix)]
        {
            let mut permissions = fs::metadata(&dest)?.permissions();

            permissions.set_mode(0o755);

            fs::set_permissions(&dest, permissions)?;
        }
    }

    // systemd (PID 1 after Senbit's init exec()s it) + its shared libraries,
    // after BusyBox so systemd's own halt/reboot/... links take precedence.
    ui::info("Installing systemd...");
    crate::build::systemd::install_into_rootfs(p, &rootfs)?;

    // apt + dpkg and their Debian libraries (remote repository).
    ui::info("Installing apt and dpkg...");
    crate::build::apt::install_into_rootfs(p, &rootfs)?;

    // Install the GRUB rootfs.
    ui::info("Installing GRUB rootfs...");

    let grub_rootfs = p.grub_rootfs_dir();

    if grub_rootfs.is_dir() {
        copy_tree(&grub_rootfs, &rootfs)?;
    } else {
        ui::info(&format!(
            "Warning: GRUB rootfs not found: {}",
            grub_rootfs.display()
        ));
    }

    // ========================================================
    // Install Senbit commands
    // ========================================================
    //
    // `devtool build commands` detects every crate of commands/ (one
    // folder = one command), compiles them and stages the binaries in:
    //
    //   build/commands/stage/bin
    //   build/commands/stage/sbin
    //
    // They are copied into the final rootfs here, AFTER BusyBox, systemd and
    // the Debian packages, so a Senbit command always wins over a link of
    // the same name (reboot, poweroff...).
    //
    // Keeping command generation separate from rootfs assembly
    // prevents rootfs regeneration from deleting the commands.
    // ========================================================

    ui::info("Installing Senbit commands...");

    let commands_rootfs = p.commands_stage_dir();

    if !commands_rootfs.is_dir() {
        bail!(
            "Senbit commands have not been built: {}\n\nRun:\n  devtool build commands",
            commands_rootfs.display()
        );
    }
    copy_tree(&commands_rootfs, &rootfs)?;

    // Install the Senbit init binary.
    let init_binary = p.senbit_binary();

    if !init_binary.exists() {
        bail!(
            "Senbit init binary does not exist: {}",
            init_binary.display()
        );
    }

    fs::create_dir_all(rootfs.join("sbin"))?;

    fs::copy(&init_binary, rootfs.join("sbin/senbit-init"))
        .with_context(|| format!("Failed to install init binary {}", init_binary.display()))?;

    // Create /sbin/init -> senbit-init.
    let init_link = rootfs.join("sbin/init");

    if fs::symlink_metadata(&init_link).is_ok() {
        fs::remove_file(&init_link)?;
    }

    #[cfg(unix)]
    std::os::unix::fs::symlink("senbit-init", &init_link)?;

    // Create /init -> sbin/senbit-init.
    //
    // The kernel looks for /init at the root of the initramfs.
    // Without it, the kernel cannot start the userspace init.
    let root_init = rootfs.join("init");

    if fs::symlink_metadata(&root_init).is_ok() {
        fs::remove_file(&root_init)?;
    }

    #[cfg(unix)]
    std::os::unix::fs::symlink("sbin/senbit-init", &root_init)?;

    // ========================================================
    // Install senbit-login (run by senbit-login.service)
    // ========================================================
    //
    // The login is NOT part of senbit-init: it is an independent
    // component started by systemd. The unit file comes from the rootfs
    // overlay (usr/lib/systemd/system/senbit-login.service) and its
    // ExecStart must point to this path.

    let login_binary = p.login_binary();

    if !login_binary.is_file() {
        bail!(
            "senbit-login binary does not exist: {}\n\
             Run: devtool build rust",
            login_binary.display()
        );
    }

    let login_dest = rootfs.join("sbin/senbit-login");

    fs::copy(&login_binary, &login_dest)
        .with_context(|| format!("Failed to install login binary {}", login_binary.display()))?;

    #[cfg(unix)]
    {
        let mut permissions = fs::metadata(&login_dest)?.permissions();

        permissions.set_mode(0o755);

        fs::set_permissions(&login_dest, permissions)?;
    }

    // Everything systemd needs, every path used by Senbit's units.
    crate::build::systemd::verify_rootfs(&rootfs)?;

    // Secure Boot chain (shim, signed GRUB, public key) when keys/ exists (docs/SECUREBOOT.md).
    crate::secureboot::stage(p, &rootfs)?;

    // `--answers FILE`: the ISO installs by itself (docs/INSTALLER.md).
    crate::answers::bake_into(&rootfs)?;

    initramfs::build(p, &rootfs)?;

    ui::ok("Root filesystem built successfully.");

    Ok(())
}
