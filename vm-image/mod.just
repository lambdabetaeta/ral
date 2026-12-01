set windows-shell := ['powershell.exe', '-NoLogo', '-NoProfile', '-Command']

# Guests are built for this host's arch: nothing here cross-builds.

# The userland rootfs for office or dev.
[unix]
rootfs flavor='office':
    bash build-rootfs.sh {{flavor}}

rootfs-office:
    @just vm::rootfs office

rootfs-dev:
    @just vm::rootfs dev

all flavor='office': (rootfs flavor) boot

# The kernel and initramfs; `--clean` drops the kept build cache.
[unix]
boot *flags:
    bash build-boot.sh {{flags}}

[windows]
rootfs flavor='office':
    wsl.exe -- bash -lc 'cd "$(wslpath "{{source_directory()}}")" && bash build-rootfs.sh {{flavor}}'

[windows]
boot *flags:
    wsl.exe -- bash -lc 'cd "$(wslpath "{{source_directory()}}")" && bash build-boot.sh {{flags}}'

# Boot the Windows machine layer empty, share folders into it live, and hold it open (needs WHP
# and a staged openvmm.exe; no elevation). The first folder is shared writable, the rest read-only.
[no-cd]
[windows]
smoke KERNEL=(source_directory() / 'out/boot/kernel') INITRAMFS=(source_directory() / 'out/boot/initramfs.img') ROOTFS=(source_directory() / 'out/rootfs-office/rootfs.img') *FOLDERS=((justfile_directory() / 'docs') + ' ' + source_directory()):
    cargo run -p vm-manager --example boot-smoke -- {{KERNEL}} {{INITRAMFS}} {{ROOTFS}} {{FOLDERS}}
