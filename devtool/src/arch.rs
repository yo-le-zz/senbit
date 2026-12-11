//! Target architecture (docs/ARCH.md). x86_64 is the default and nothing changes for it.
//!
//!   devtool --arch aarch64 build       (or SENBIT_ARCH=aarch64)
//!
//! Every architecture-dependent constant lives here: the kernel (ARCH, defconfig, image),
//! the cross compiler, the Rust target, the Debian architecture and multiarch directory,
//! QEMU and the GRUB platform. The steps read them through `current()`.
//!
//! Ported so far (written, not compiled): the kernel, the Rust userspace, BusyBox, the Debian
//! packages (apt) and QEMU. NOT ported: systemd, util-linux and Parted (they stop with a clear
//! message instead of building for the wrong machine), the ISO (arm64 boots from UEFI media or
//! from the Raspberry Pi firmware: see `docs/ARCH.md`).

use std::process::Command;

pub const ENV_ARCH: &str = "SENBIT_ARCH";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Arch {
    X86_64,
    Aarch64,
}

impl Arch {
    pub fn parse(text: &str) -> Option<Arch> {
        match text.trim().to_lowercase().as_str() {
            "" | "x86_64" | "x86-64" | "amd64" => Some(Arch::X86_64),
            "aarch64" | "arm64" => Some(Arch::Aarch64),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Arch::X86_64 => "x86_64",
            Arch::Aarch64 => "aarch64",
        }
    }

    /// The `ARCH=` of the kernel's make.
    pub fn kernel_arch(self) -> &'static str {
        match self {
            Arch::X86_64 => "x86",
            Arch::Aarch64 => "arm64",
        }
    }

    pub fn defconfig(self) -> &'static str {
        match self {
            Arch::X86_64 => "x86_64_defconfig",
            Arch::Aarch64 => "defconfig",
        }
    }

    /// The kernel image, relative to the kernel build directory.
    pub fn kernel_image(self) -> &'static str {
        match self {
            Arch::X86_64 => "arch/x86/boot/bzImage",
            Arch::Aarch64 => "arch/arm64/boot/Image",
        }
    }

    /// Prefix of the cross compiler ("" = the host compiler: native build, or x86_64 on x86_64).
    pub fn cross_prefix(self) -> &'static str {
        if self == host() {
            return "";
        }
        match self {
            Arch::X86_64 => "x86_64-linux-gnu-",
            Arch::Aarch64 => "aarch64-linux-gnu-",
        }
    }

    /// The word `ldconfig -p` uses for the libraries of this architecture.
    pub fn ldconfig_tag(self) -> &'static str {
        match self {
            Arch::X86_64 => "x86-64",
            Arch::Aarch64 => "AArch64",
        }
    }

    pub fn rust_target(self) -> &'static str {
        match self {
            Arch::X86_64 => "x86_64-unknown-linux-musl",
            Arch::Aarch64 => "aarch64-unknown-linux-musl",
        }
    }

    /// The Debian architecture (`dpkg --print-architecture`).
    pub fn deb_arch(self) -> &'static str {
        match self {
            Arch::X86_64 => "amd64",
            Arch::Aarch64 => "arm64",
        }
    }

    /// The Debian multiarch directory (/usr/lib/<this>).
    pub fn multiarch(self) -> &'static str {
        match self {
            Arch::X86_64 => "x86_64-linux-gnu",
            Arch::Aarch64 => "aarch64-linux-gnu",
        }
    }

    /// The dynamic loader of glibc.
    pub fn glibc_loader(self) -> &'static str {
        match self {
            Arch::X86_64 => "ld-linux-x86-64.so.2",
            Arch::Aarch64 => "ld-linux-aarch64.so.1",
        }
    }

    pub fn qemu_system(self) -> &'static str {
        match self {
            Arch::X86_64 => "qemu-system-x86_64",
            Arch::Aarch64 => "qemu-system-aarch64",
        }
    }

    /// QEMU's machine arguments (arm64 has no default machine: `virt`, which boots from UEFI). The CPU
    /// is chosen by the caller: `host` with KVM, `max` when emulated.
    pub fn qemu_machine(self) -> Vec<&'static str> {
        match self {
            Arch::X86_64 => Vec::new(),
            Arch::Aarch64 => vec!["-M", "virt"],
        }
    }

    /// The serial console of the kernel command line.
    pub fn serial_console(self) -> &'static str {
        match self {
            Arch::X86_64 => "ttyS0",
            Arch::Aarch64 => "ttyAMA0",
        }
    }

    /// `grub-install --target=`.
    pub fn grub_target(self) -> &'static str {
        match self {
            Arch::X86_64 => "x86_64-efi",
            Arch::Aarch64 => "arm64-efi",
        }
    }

    /// The default `--host=` of an autotools build.
    pub fn host_triplet(self) -> &'static str {
        self.multiarch()
    }
}

/// The architecture of the machine the build runs on.
pub fn host() -> Arch {
    match std::env::consts::ARCH {
        "aarch64" => Arch::Aarch64,
        _ => Arch::X86_64,
    }
}

/// True when the target is not the build machine's own architecture: a cross build. Steps that
/// copy files from the build machine (systemd, the rootfs) cannot be cross builds: they must run
/// natively, on an arm64 machine (a Pi 5, a cloud instance, an arm64 VM).
pub fn is_cross() -> bool {
    current() != host()
}

/// The architecture of this run: `--arch` / SENBIT_ARCH, x86_64 otherwise. An unknown value is
/// caught at startup by `check_env`.
pub fn current() -> Arch {
    std::env::var(ENV_ARCH).ok().and_then(|text| Arch::parse(&text)).unwrap_or(Arch::X86_64)
}

/// Startup check of SENBIT_ARCH: a typo must stop the build, not build x86_64.
pub fn check_env() -> Result<(), String> {
    match std::env::var(ENV_ARCH) {
        Ok(text) if Arch::parse(&text).is_none() => {
            Err(format!("{ENV_ARCH}='{text}': use x86_64 or aarch64"))
        }
        _ => Ok(()),
    }
}

/// `make` for the kernel: ARCH and CROSS_COMPILE set for the target.
pub fn kernel_make() -> Command {
    let arch = current();
    let mut command = Command::new("make");
    if arch != Arch::X86_64 {
        command.arg(format!("ARCH={}", arch.kernel_arch()));
    }
    if !arch.cross_prefix().is_empty() {
        command.arg(format!("CROSS_COMPILE={}", arch.cross_prefix()));
    }
    command
}

/// `make` for BusyBox and other userland: only the cross compiler.
pub fn cross_make() -> Command {
    let arch = current();
    let mut command = Command::new("make");
    if !arch.cross_prefix().is_empty() {
        command.arg(format!("CROSS_COMPILE={}", arch.cross_prefix()));
    }
    command
}

/// Arguments and environment of an autotools `configure` for the target: `--host=` and the cross
/// compiler. Empty for x86_64 on an x86_64 host.
pub fn configure_cross(command: &mut Command) {
    let arch = current();
    if !is_cross() {
        return;
    }
    command.arg(format!("--host={}", arch.host_triplet()));
    command.env("CC", format!("{}gcc", arch.cross_prefix()));
    command.env("AR", format!("{}ar", arch.cross_prefix()));
    command.env("STRIP", format!("{}strip", arch.cross_prefix()));
    command.env("RANLIB", format!("{}ranlib", arch.cross_prefix()));
}

/// A step that copies files from the build machine (systemd, the rootfs, the ISO) cannot cross
/// build: it stops here, with the way out.
pub fn require_native(step: &str) -> anyhow::Result<()> {
    if is_cross() {
        anyhow::bail!(
            "{step} must be built natively: this machine is {} and the target is {}. \
             Run the build on an {} machine (Raspberry Pi 5, cloud instance, VM): docs/ARCH.md.",
            host().name(),
            current().name(),
            current().name()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_read() {
        assert_eq!(Arch::parse("arm64"), Some(Arch::Aarch64));
        assert_eq!(Arch::parse("AArch64"), Some(Arch::Aarch64));
        assert_eq!(Arch::parse("amd64"), Some(Arch::X86_64));
        assert_eq!(Arch::parse(""), Some(Arch::X86_64));
        assert_eq!(Arch::parse("riscv"), None);
    }

    #[test]
    fn x86_64_keeps_its_historical_values() {
        let a = Arch::X86_64;
        assert_eq!(a.kernel_image(), "arch/x86/boot/bzImage");
        assert_eq!(a.defconfig(), "x86_64_defconfig");
        assert_eq!(a.deb_arch(), "amd64");
        assert_eq!(a.rust_target(), "x86_64-unknown-linux-musl");
        assert_eq!(a.cross_prefix(), "");
        assert_eq!(a.glibc_loader(), "ld-linux-x86-64.so.2");
        assert!(a.qemu_machine().is_empty());
    }

    #[test]
    fn a_native_build_has_no_cross_prefix() {
        // The prefix is empty for the machine's own architecture, whatever the machine is.
        assert_eq!(host().cross_prefix(), "");
        assert_ne!(Arch::X86_64.ldconfig_tag(), Arch::Aarch64.ldconfig_tag());
    }

    #[test]
    fn aarch64_values() {
        let a = Arch::Aarch64;
        assert_eq!(a.kernel_image(), "arch/arm64/boot/Image");
        assert_eq!(a.deb_arch(), "arm64");
        assert_eq!(a.multiarch(), "aarch64-linux-gnu");
        assert_eq!(a.grub_target(), "arm64-efi");
        assert_eq!(a.serial_console(), "ttyAMA0");
        assert_eq!(a.qemu_machine(), vec!["-M", "virt"]);
    }
}
