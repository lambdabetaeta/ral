# vm-image — the guest media

This directory builds `rootfs.img`: the **read-only Ubuntu 26.04 LTS (resolute)
userland** a guest VM boots — the `office` flavor for synod, the `dev` flavor
for exarch and exarch-gui — for either of §2's two
guests — **arm64** for Virtualization.framework on macOS, **amd64** for OpenVMM
on Windows. It is one of the three disks in SYNOD.md §7's stack:

> §7 pins **26.04 LTS**, the current LTS — a question this pipeline settled by
> validating the package set identically against 24.04 and 26.04. The suite
> stays a one-line env knob (`SUITE`); the translation of §7's prose into real
> package names is under *Corrections* below.

```
session.img  (RW, per-session)   overlayfs upper: /work + guest scratch
rootfs.img   (RO, pinned)   <--   build-rootfs.sh BUILDS THIS ONE (in out/rootfs-office/ or out/rootfs-dev/)
boot.img     (ships w/ app)      kernel + ral-guest + ral engine (build-boot.sh)
```

## Building

```sh
just vm::rootfs office    # out/rootfs-office/ only (the default flavor)
just vm::rootfs dev       # out/rootfs-dev/ only
just vm::boot [--clean]   # out/boot/ only; --clean drops the build cache first
just vm::all dev          # both of the above for one flavor
```

On Windows the same recipes run through `wsl.exe`, inside WSL2. The release
workflow runs `just vm::all office` on one native runner per architecture. The
recipes wrap `build-rootfs.sh` and `build-boot.sh`, which are plain `bash`.

**The architecture is the host's, with no override.** `common.sh` maps
`uname -m` to `arm64` (Apple silicon) or `amd64` (x86_64 Linux, WSL2) and
rejects anything else. Nothing here cross-builds: the build executes the
guest's own binaries, and apt resolves the kernel package for the container's
architecture. `common.sh` also checks that podman itself runs containers of
that architecture, and refuses a podman machine that emulates another.

`common.sh` is sourced by both builders and owns what they share: the
architecture and mirror, `SUITE`, `BASE_IMAGE`, the git hash, the podman and
architecture check (`preflight`), the private staging directory (`stage`), the
container invocation and transcript (`run_container`), and the lock-then-swap
publication of `out/<name>/` once the build has stamped itself done
(`publish`). Each builder owns only its container script.

`build-boot.sh` keeps a persistent build cache, mounted at `/build`, holding
cargo's target directory and home: the podman volume `ral-guest-build-<arch>`,
which podman creates on first use and `--clean` removes. A volume needs no host
folder shared with a macOS podman machine. Nothing shipped comes from the cache:
the media is rebuilt from the checkout every time, so a stale cache costs only
disk.

Under WSL, `build-boot.sh` differs in two ways. A checkout on `/mnt/...`
(drvfs) is rsynced to an ext4 copy at
`${XDG_CACHE_HOME:-$HOME/.cache}/ral-guest-src`, which is mounted as `/ral`,
because `cargo build` makes a great many source reads that would otherwise cross
to Windows; the media still lands in the real `out/boot/`. `rsync --delete`
keeps the copy exact, so `--clean` leaves it. `CARGO_BUILD_JOBS` defaults to
half the cores, because the other half is Windows and a full-width release build
makes the VM swap the desktop. Nothing on the Windows side may hold the build's
stdout: killing the `wsl.exe` that started it closes the pipe and leaves orphaned `rustc`
processes. To run unattended, detach inside the VM with
`setsid nohup just vm::boot > ~/guest-boot.log 2>&1 &` and read the log.

| Variable | Read by | Meaning |
|---|---|---|
| `SUITE` | both | Ubuntu suite (`resolute`) |
| `MIRROR` | both | overrides the per-arch mirror, e.g. a `snapshot.ubuntu.com` timestamp |
| `BASE_IMAGE` | both | the build container (`docker.io/library/ubuntu:24.04`) |
| `ZSTD_LEVEL` | rootfs | download compression |
| `CARGO_BUILD_JOBS` | boot | cargo jobs; under WSL, default half the cores |

Outputs: `out/rootfs-<flavor>/` (`rootfs.img`, `rootfs.img.zst`, checksums,
`packages-manifest.txt`, `verify.txt`, `build.log`) and `out/boot/` (`kernel`,
`initramfs.img`, checksums, `boot-manifest.txt`, `kernel-config-check.txt`,
`verify.txt`, `build.log`), each described below.

## What is in the image, and what a session may add

The guest reaches the network only through the host's `CONNECT`-only proxy
(§6), and no hypervisor here configures a network adapter: its only
interface is loopback, where PID 1 carries each connection to the proxy's
port over vsock to `netgate`, in a host process, which admits TCP connections
to port 443 of the public addresses an exact list of DNS names resolves to,
once, on the host — and nothing else. So installs at runtime are
possible: an agent types `apt install NAME`, and the engine, which is root,
does it. What it installs is **forgotten at the next boot**, because the root
overlay is per-session (§7). That is what makes the rootfs load-bearing: not
that nothing can be installed, but that nothing installed *lasts*, so whatever
an agent may rely on is exactly what is in the image. Hence an image that is
deliberately rich — a full document stack, a wide font set, full locales — and
just as deliberately lean where it counts: **no compilers, headers, or build
systems**. Those earn their weight only for software that outlives the session,
and here nothing does.

**The index is frozen, and exact.** The image keeps apt's lists for `main` and
`universe` of the release pocket, with the English descriptions, so `apt
search` answers with no `apt update`. That pocket, over `https`, is the only
source, and Ubuntu does not change it after the release: the lists stay true
of the archive, and there are **no security updates**. `/usr/sbin/policy-rc.d`
exits 101, so no package starts a service.

No ral binaries live here either; ral-guest and the engine ship in `boot.img`,
versioned with the app so the `Attach` handshake can enforce the pairing (§7).

## Two guests, one recipe

§2 fixes the platform matrix: macOS runs Virtualization.framework on arm64,
Windows runs OpenVMM on the Windows Hypervisor Platform on x86_64. The
*userland* does not care — an office userland is an office userland — so both
scripts derive everything from the host's architecture (see *Building*):

| | arm64 | amd64 |
|---|---|---|
| Host that builds it | Apple-silicon Mac | x86_64 Linux, or WSL2 on the Windows box |
| Mirror | `ports.ubuntu.com/ubuntu-ports` | `archive.ubuntu.com/ubuntu` |
| Rust target (boot media) | `aarch64-unknown-linux-musl` | `x86_64-unknown-linux-musl` |
| Kernel handed to the loader | raw ARM64 `Image` | x86 `bzImage` |
| Guest device model | virtio | VMBus, plus virtio-fs on VPCI |

Two consequences worth stating before they surprise anyone:

- **The mirrors are not interchangeable.** arm64 packages live only on
  `ports.ubuntu.com`, amd64 packages only on `archive.ubuntu.com`. Both
  scripts take the mirror from `common.sh`, so the pair cannot disagree, and an
  explicit `MIRROR` still wins (for a `snapshot.ubuntu.com` pin). It is `https`:
  `mmdebstrap` bakes it into the guest's `sources.list`, and the guest's only
  route out is a `CONNECT`-only proxy on port 443.
- **You build the media for the host that will boot it.** The container is the
  image's own architecture, and `common.sh` refuses a podman machine of another
  architecture before any build work: apt resolves the kernel package for the
  container's native architecture, and the `fc-cache` pass and every spot-check
  *execute* guest binaries. Nothing here is cross-architecture, and no qemu is
  involved on either host.

Because a developer builds one guest at a time, `out/` deliberately does **not**
encode the architecture in any path — `vm_manager::media::locate` and the bundle's
resource map look in the one fixed place. `out/boot/boot-manifest.txt`'s
leading `arch=` line is how you know which guest is currently sitting there.

That same manifest carries `boot_contract=` and `proto_version=` lines: the
kernel-command-line agreement (`guest_abi::boot::CONTRACT`) and engine protocol
(`ral_core::protocol::PROTOCOL_VERSION`). `vm-image/build-tools`'s
`media-manifest` compiles and prints both constants from the guest's checkout.
Its `check-media` compares the recorded versions before packaging, through
`tauri.bundle.conf.json`'s `beforeBuildCommand`. Absent media is left to the
bundler; present media with an absent or unreadable manifest is refused, as is
a missing, malformed or mismatched version.

## Contents

| File | What it is |
|------|-----------|
| `packages-office.txt`, `packages-dev.txt` | Each flavor's pinned package set, one per line, grouped by rationale. Comments and blanks are stripped by the build. |
| `common.sh` | The skeleton both builders share (see *Building*). |
| `build-rootfs.sh` | The rootfs pipeline: one strict-mode script that runs a container and emits the image, checksum, manifest, and verification. |
| `build-boot.sh` | The boot-media pipeline: Ubuntu's kernel plus this repo's initramfs, with `ral-guest` and the engine inside it (see the last section). |
| `out/` | Build products (git-ignored), for whichever architecture was built last. |

Build products in `out/rootfs-<flavor>/`:

- `rootfs.img` — the ext4 image (what the hypervisor mounts)
- `rootfs.img.zst` — zstd-compressed image (what a user downloads)
- `rootfs.img.sha256`, `rootfs.img.zst.sha256` — checksums of both
- `packages-manifest.txt` — `dpkg -l` capture; the exact version-pin record
- `verify.txt` — spot-check results
- `build.log` — full build transcript

## How the pipeline works

Neither macOS nor Windows has `mmdebstrap` or ext4 tooling, so the build runs
entirely inside a **`ubuntu:24.04` container of the image's own architecture**.
That base image is multi-arch, so podman pulls the host's native build and no
qemu emulation is involved either way; the container asserts as much before it
starts (see *Two guests, one recipe*). The 24.04 base only supplies the build
*tooling* — `mmdebstrap` builds any suite, and its shipped keyring already
verifies 26.04's archive signature. Inside it:

1. **`mmdebstrap`** assembles the rootfs *tree* from `packages-<flavor>.txt`,
   keeping apt's package lists (`--skip=cleanup/apt/lists`) and fetching the
   translations it would otherwise turn off. The archives it downloaded are
   deleted.
2. **`fc-cache -f`** in the office tree pre-builds the fontconfig cache. Without it the
   first fontconfig consumer in the guest (LibreOffice, ImageMagick, any
   renderer) pays a cold scan over the whole wide font set on first boot,
   dominated by the Noto CJK faces and measured here at *minutes*. Baking
   `/var/cache/fontconfig` into the image makes first use fast.
3. **`mkfs.ext4 -d <tree>`** turns that directory straight into an ext4 image —
   **no loop mount, no privilege on the image step** — then **`resize2fs -M`**
   shrinks it to the smallest size the content needs. `rootfs.img` is the RO
   overlay *lower* layer (§7): immutable at the block layer, it never grows
   (all guest writes land in the overlay *upper* on `session.img`), so free
   space inside it would be pure download bloat. Sizing is thus *determined*,
   not guessed.
4. **`zstd`** produces `rootfs.img.zst` — the artifact a user actually
   downloads; the hypervisor mounts the raw `.img`. Both get a `.sha256`.
5. A `dpkg -l` manifest read straight from the tree's dpkg db (`--admindir`,
   no chroot), and chroot checks. Two are fatal for both flavours:
   `apt-get install -s hello` must succeed, and `apt search` must find a
   word that only a long description holds. The office checks, `latexmk` on a
   two-page paper with a bibliography among them, are recorded and never fatal.

The container is `--privileged` only because `mmdebstrap`'s root mode and the
chroot checks bind-mount `/proc,/sys,/dev` — not for the image creation itself.

Run it with `just vm::rootfs` (see *Building*, which also lists the env
knobs). The multi-GB tree and apt cache live only in the
container's ephemeral layer (`--rm`) and are reclaimed on exit; only the final
artifacts are written to `out/rootfs-<flavor>/`, via a staging dir that is published only once
the build has stamped itself done (podman's exit status is not trusted).

### mmdebstrap over debootstrap; `minbase`; Recommends off

- **mmdebstrap**, as §9 specifies. It worked in-container with no fallback.
- **`--variant=minbase`**: the Essential set and Priority `required`, and
  nothing else. That does not include apt, which resolute ranks `important`,
  so both package lists name `apt` and `ubuntu-keyring`. Not
  `important`/`standard` (they pull an `ubuntu-minimal`-ish set we do not want),
  and emphatically not `buildd` (that *is* `build-essential`). This is the
  leanest base that still has a real userland (`passwd`, `util-linux`,
  `base-files`) — which the engine's jail (§5), running every command as one
  unprivileged user, wants.
- **`Apt::Install-Recommends "false"`**: Recommends is the channel through which
  compilers, `-dev` headers, and desktop/X integration would sneak in. It is
  off; everything genuinely needed is named explicitly in `packages-<flavor>.txt`;
  and the office `verify.txt` asserts that no `gcc/g++/make/build-essential/
  dpkg-dev/binutils/libc6-dev` landed.
- **`--components=main,universe`**: csvkit, ripgrep, the tesseract language data,
  and the metric-compatible fonts live in `universe`.

### Reproducible-ish

The image carries a **fixed UUID and hash_seed**, one per flavor, with eager
table initialisation, so rebuilds do not churn the bytes for cosmetic reasons
and the two flavors are never mistaken for each other. Its label is
`ral-<flavor>` (ext4 allows 16 bytes). The
suite and package set are pinned, and `packages-manifest.txt` records the exact
version of every package pulled — that file *is* the pin. For bit-for-bit
reproducibility, point `MIRROR` at a `snapshot.ubuntu.com` timestamp instead of
the live mirror; the manifest then documents which snapshot. (The live mirror
depends on the architecture and the two do not overlap: arm64 packages are
served from `ports.ubuntu.com/ubuntu-ports` and amd64 packages from
`archive.ubuntu.com/ubuntu` — a common trap, which is why both scripts derive
the mirror from the host's architecture rather than let a caller pair them wrongly.)

## Corrections to §7's package names

§7 is prose, not a package list. Translating it to real noble package names:

1. **No `libreoffice-core-nogui`.** That package does not exist. "Headless" is a
   *runtime flag* (`soffice --headless`), not a build flavour. The headless set
   is `libreoffice-writer` + `libreoffice-calc` + `libreoffice-impress` +
   `libreoffice-core`; with Recommends off, the GUI integration packages
   (`libreoffice-gtk3`, `libreoffice-gnome`) are simply never pulled. This gives
   full headless docx/xlsx/pptx read, write, and `--convert-to`.
2. **No `python3-pptx` in Ubuntu 24.04 *or* 26.04.** python-pptx is genuinely
   not packaged for either release (universe included; no alternative name;
   re-checked on resolute). It is **dropped** to keep the image apt-pure and
   reproducible: a build-time `pip` would make the rootfs depend on a resolver
   run rather than on a package set, and it is the *reproducibility* of the
   image that argument protects, not the guest's inability to fetch. **pptx is
   not lost**: LibreOffice headless reads and writes pptx via `--convert-to`; only
   the Python *binding* is absent. If a native binding is later required, the
   clean fallback is to `apt install` its dependencies (`python3-lxml`,
   `python3-pil`, `python3-xlsxwriter`) and then `pip install --no-deps
   python-pptx` as a single documented build-time step, removing pip afterward —
   deliberately *not* the default.
3. **`iconv`** is not its own package; it ships in `libc-bin` (as §7 notes),
   which is listed.
4. **Full locales** are provided by `locales-all` (every locale pre-compiled),
   so there is no `locale-gen` step to run in a network-less image.
5. The **fonts-noto family** is spelled as its real split packages:
   `fonts-noto-core`, `-extra`, `-ui-core`, `-cjk`, `-color-emoji`.
   `fonts-noto-cjk` is large; it is included on purpose so
   international correspondence renders without tofu (the §7 concern), but it is
   the first thing to drop if image size ever bites.
6. The metric-compatible MS substitutes are `fonts-crosextra-carlito`
   (= Calibri) and `fonts-crosextra-caladea` (= Cambria) — the pair that makes a
   converted letter reflow the same as the original.

## Sizes and results

As built on an Apple-Silicon Mac (podman, native arm64), Ubuntu 26.04 LTS
(resolute) / arm64. The amd64 image is the same package set from the same
suite, so the numbers should land close — but no figure below has been measured
on x86_64, and none is asserted for it:

| Quantity | Value |
|----------|-------|
| Packages installed (`dpkg`) | **402** |
| Package tree (apparent) | 1,978 MiB |
| Content in ext4 (used blocks) | 2,095 MiB |
| **`rootfs.img`** (snug ext4, `resize2fs -M`) | **2,198,302,720 B = 2,096 MiB (2.20 GB)** |
| — trimmed vs. naive sizing | 730 MiB removed |
| **`rootfs.img.zst`** (zstd -19, the download) | **510,343,471 B = 487 MiB** (ratio 4.31) |
| `rootfs.img` SHA-256 | `2a45b3fae66efc5c65fe6cdb880718b348c8209055901d234d23290f4e9a114f` |
| `rootfs.img.zst` SHA-256 | `49d6ad93823a2755a7c3e1f190f208af6a36689fb4f8d132284a623b4224d4ed` |
| Build wall time (assemble → mkfs → verify) | ~245 s |

Spot-checks (`out/rootfs-office/verify.txt`): Python stack imports (pandas 2.3.3, Pillow
12.1.1, plus openpyxl / python-docx / pypdf); pandoc 3.7.0.2; LibreOffice
26.2.2.2 present; tesseract languages eng/fra/deu/spa/ita/por/nld (+osd);
qpdf 12.3.2, ripgrep 15.1.0, ocrmypdf 16.13.0; and **no toolchain present**.

The `soffice` headless `txt→pdf` convert is one of them, and is non-fatal; when
it fails, `verify.txt` keeps its exit status and output. The dev image's check
is not: its build fails unless `gcc`, `git` and `cargo` each run in the tree.

The table predates apt and the index. On amd64 the index is 121 MB in the
image and, compressed alone by `zstd -19`, 25 MB.

Nor does it count the office image's TeX (`texlive-latex-base`,
`-latex-recommended`, `-fonts-recommended`, `lmodern`, `latexmk`, and what they
pull: 30 packages, perl's library among them), measured on amd64:

| Added to the office image | Tree | `zstd -19 --long=27` |
|---|---|---|
| `texlive-latex-base`, `latexmk` | 185 MB | 59 MB |
| and `texlive-latex-recommended` | 211 MB | 67 MB |
| and `texlive-fonts-recommended` | 225 MB | 73 MB |
| and `lmodern` (what is shipped) | 260 MB | 82 MB |

The compressed column is the added files compressed by themselves. Compressing
whole images, with and without them, gave 74 MB. `cm-super` (52 MB more) is
left out: without it a T1 document that does not load `lmodern` gets bitmap
fonts. `cm-super-minimal` covers 10 pt only.

> SHA-256 values above are for the specific build recorded here; a rebuild
> against the live archive will differ until the recipe is pinned to a
> `snapshot.ubuntu.com` timestamp (see *What full determinism would take*).

## Open questions

### Image format: ext4 now, squashfs later?

The lower layer is read-only, so a **squashfs** image would be the natural fit:
compressed on disk (much smaller at rest than even a snug ext4), mounted
directly with no unpack step, and inherently immutable. We are **not** taking it
now for one concrete reason: §7 fixes the on-disk format as *raw ext4 images*,
which both hypervisors attach byte for byte (virtio-blk under
Virtualization.framework, VMBus SCSI under OpenVMM), and the overlayfs
lower/upper split is described against ext4 block devices. A squashfs lower
would need the overlay story re-examined on both ports. It stays a live option —
the `.zst` we ship already recovers most of the at-rest size win for the
download — but the format is load-bearing for both ports, so changing it is not
a rootfs-only decision.

### Distribution: download the CI artifact, or build it on the user's machine?

Today the model is: CI builds this image once, publishes `rootfs.img.zst` + its
`sha256`, and every install downloads it. An alternative Alex is weighing is to
have the **installer build the rootfs locally** instead:

- **Shape.** A tiny pinned builder VM — the shipped kernel plus a small
  `mmdebstrap` initramfs — runs *this same recipe* against a snapshot-pinned
  mirror. With reproducible-mode `mmdebstrap` and deterministic `mkfs.ext4`
  (fixed UUID, `hash_seed`, `SOURCE_DATE_EPOCH`), every machine yields a
  **byte-identical** image, verifiable against the *same* published `sha256` as
  the CI artifact. Package integrity rides apt's existing signature chain.
- **Costs, honestly.** Ten-plus minutes of apt at install time; a real
  install-time failure surface (flaky mirrors, corporate proxies, and sites that
  block Ubuntu mirrors outright — those need the prebuilt artifact regardless);
  and reproducibility corner cases that CI otherwise absorbs by building once.
- **Position.** The CI artifact stays canonical. A local build is a possible
  *second* path over the same pinned recipe — not a replacement.

### What full determinism would take

The pipeline is already **reproducible-ish**: fixed suite + package set, a
`dpkg -l` manifest that records every exact version, a fixed FS UUID and
`hash_seed`, and eager (non-lazy) inode/journal init so `mkfs` output does not
churn. To make it **byte-for-byte** deterministic — the precondition for the
verify-by-shared-sha256 story above — the recipe would additionally need:

- **`snapshot.ubuntu.com` pinning** instead of whichever live archive the
  architecture selects, so the exact package bytes are frozen at a timestamp
  rather than whatever the mirror serves today (point `MIRROR` at a snapshot
  URL; it overrides the derived one on both arches).
- **`SOURCE_DATE_EPOCH`** honoured through every stage that stamps a time
  (mmdebstrap supports it; it is already pinned as an env var here) so
  timestamps in the tree are fixed.
- **`mkfs.ext4` determinism flags** — the fixed UUID / `hash_seed` / eager-init
  set is already applied; a fully reproducible run would also want to confirm
  `resize2fs -M` and any e2fsprogs version differences do not perturb the
  layout (pin the builder image's e2fsprogs version).

These are **notes, not implemented here** — the current build targets the live
archive for reliability and records versions in the manifest.

## `boot.img`: Ubuntu's own kernel, plus this repo's own initramfs

`rootfs.img` is only the userland; to boot, the guest also needs `boot.img` —
still **built by a different script** (`build-boot.sh`, this directory) since
it ships with each app rather than being downloaded like `rootfs.img`
(§7), but resolved here because the two pipelines share one pinned suite, one
architecture, and one container of the guest's own architecture.

**The kernel is Ubuntu's stock `linux-generic` build for the guest's
architecture, unmodified — not a custom kernel.** It is already built, signed,
and validated by Canonical's own pipeline across the exact feature set the two
hypervisor paths need between them — VMBus (`CONFIG_HYPERV`,
`CONFIG_HYPERV_VSOCKETS`, `CONFIG_PCI_HYPERV`) on amd64; virtio, virtiofs,
`vsock`, overlayfs and ext4 on both — so lifting it trades zero engineering
cost for a small boot-time module-load cost that a from-scratch kernel config
and rebuild would only marginally improve — while creating a liability (kernel
config maintenance, security patch tracking) this project would then own
forever.
`build-boot.sh` extracts `vmlinuz` and the needed `.ko` set straight from the
pinned suite's own `linux-image-generic` package for that architecture, inside
the same container that builds `rootfs.img`, so kernel and userland share one
suite and mirror. The kernel is that of the suite's updates pocket, unlike the
rootfs: the release's `hv_sock` (7.0.0-14) gives the end of a stream as an error
where it arrives with the last bytes, which Ubuntu mended in 7.0.0-28.28. The
guest's tunnels no longer end by it.

**What the two loaders want differs, and the script is asymmetric on purpose:**

- **arm64.** `VZLinuxBootLoader` on Apple silicon boots only a raw
  uncompressed ARM64 `Image`, and Ubuntu ships `vmlinuz` wrapped — a
  unified-image PE whose kernel is its `.linux` section, an EFI zboot PE, and a
  compressed payload, nested differently per suite. So the arm64 path *peels*:
  one layer at a time, refusing any format it does not recognise, until `file`
  agrees it is an `ARM64 boot executable`.
- **amd64.** OpenVMM's direct Linux boot loads a **bzImage**, and
  Ubuntu's `vmlinuz-*-generic` for amd64 already *is* one. So the amd64 path
  unwraps **nothing**: the bytes are copied through and asserted to be a "Linux
  kernel x86 boot executable bzImage". Peeling here would be actively wrong —
  it would yield a bare ELF `vmlinux` that no loader will start.

That asymmetry is the kind of thing that reads as an oversight, so it is spelled
out in the script at the point of use as well as here.

**Neither `ral-guest` nor the engine live in `rootfs.img`.** The initramfs
carries `ral-guest` as `/init` and `exarch` as `/engine`. `ral-guest` is one
binary-only workspace crate, depending on `guest-abi`, libc and rustix. Its
assembly stage:

1. mounts devtmpfs, loads the kernel modules to a fixpoint, and adopts the
   console;
2. probes the ordered disk pairs (virtio-blk, then SCSI), waits briefly for
   enumeration, and unconditionally formats the chosen session disk;
3. mounts the read-only rootfs and writable session disk, then assembles their
   overlay;
4. installs `/engine` fresh at `guest_abi::boot::DEFAULT_ENGINE` on the overlay;
5. reclaims the initramfs, moves the overlay to `/`, and enters it.

The same PID 1 then calls `init::serve`, with no exec between assembly and
supervision. Mounts and the engine's environment are shared with the factory
engines, and console lines carry the `ral-guest:` prefix.

Both `ral-guest` and `exarch` are cross-built for the guest's musl target
(`aarch64-unknown-linux-musl` or `x86_64-unknown-linux-musl`) *inside* the same
container (rustup + `musl-tools`, the recipe `build-binaries.yml`'s
musl jobs use — no `cross-rs` container needed,
since neither binary pulls `jemalloc-sys` or a C dependency), and the build
refuses either binary that is not a static binary of the guest's own
architecture. `mke2fs` is the one non-Rust piece the initramfs carries: it is
vendored from the container's own `e2fsprogs` package together with every
shared library `ldd` reports, resolved in the same pinned container so glibc
versions match exactly — the technique every distro's own initramfs tooling
already uses internally.

`vm-manager`'s `BootArtifact { kernel, initramfs, rootfs }` is unchanged.
The guest installs the engine at `guest_abi::boot::DEFAULT_ENGINE`, the same
path the shared boot contract names — and the Windows backend takes that same `BootArtifact`, three
paths and nothing hypervisor-shaped about them.

### Which modules each guest carries, and why

The module set is the one part of `boot.img` that is genuinely per-guest, so it
is *derived*, never asserted: `build-boot.sh` records the real `CONFIG_*` value
of every symbol it cares about into `kernel-config-check.txt`, ships only the
ones the pinned kernel package built as `=m` (a `=y` needs nothing shipped),
orders them by `modules.dep`'s own transitive lines, and **fails the build** if
a name in its table is `=m` yet absent from `modules.dep` — the signature of a
module renamed under a kernel bump, caught at build time instead of at
`mount(2)` in a guest nobody can log into. The command jail's kernel features
are required, not derived: `CONFIG_SECCOMP_FILTER`, `CONFIG_NET_NS`,
`CONFIG_SECURITY_YAMA` and `CONFIG_SECURITY_LANDLOCK` must be `=y`, and
`CONFIG_LSM` must name `yama` and `landlock`. At boot `ral-guest` requires
`kernel.yama.ptrace_scope = 3` and refuses to boot below Landlock ABI 6
(Linux 6.12), since every command's jail scopes signals and abstract Unix
sockets.

So the table below is the *question* the build asks of the kernel config, not a
list of files: a driver named here is carried only if this kernel built it as a
module, and several are compiled in.

| Concern | arm64 (Virtualization.framework) | amd64 (OpenVMM) |
|---|---|---|
| Bus / devices | `virtio`, `virtio_mmio`, `virtio_pci`, `virtio_blk` | `hv_vmbus`, `hv_storvsc`, `hv_utils`, `hv_balloon`, `pci-hyperv`, `virtio`, `virtio_pci` |
| Control plane (`AF_VSOCK`) | `vsock` + `vmw_vsock_virtio_transport` | `vsock` + `hv_sock` |
| Granted folder | `virtiofs` | `virtiofs` + `fuse` |
| Overlay + disks | `overlay`, `ext4` | `overlay`, `ext4`, `scsi_mod`, `sd_mod` |
| Console | `hvc0` (`virtio_console`) | `ttyS0` (8250, compiled in) |

The amd64 column earns its differences one at a time:

- **`hv_vmbus` is the bus.** Nothing else in that column is reachable until it
  has enumerated; `hv_storvsc` is the SCSI HBA both disks arrive behind,
  `hv_utils` the KVP/shutdown/timesync services the host expects a well-behaved
  guest to answer, `hv_balloon` its dynamic-memory client.
- **There is deliberately no `hv_netvsc`.** Ubuntu builds it, and no hypervisor
  here gives the guest a paravirtualised NIC (§6) — its network is a
  proxy reached over vsock — so shipping its driver would load code for hardware
  that is not there. `CONFIG_HYPERV_NET` is still *recorded* in
  `kernel-config-check.txt`, so the artifact shows a decision rather than an
  omission.
- **The transports are mirror images.** `CONFIG_HYPERV_VSOCKETS` is recorded and
  declined on arm64; `CONFIG_VIRTIO_VSOCKETS` is recorded and declined on amd64.
  Above either one the guest speaks the same `AF_VSOCK` API, which is the whole
  reason §2 can promise "the guest-side code is identical on both".
- **The workspace is the same filesystem on another transport.** OpenVMM
  serves virtio-fs as a PCI device on a VMBus-tunnelled PCI bus (VPCI):
  `pci-hyperv` brings the bus up, `virtio_pci` binds the device and `virtiofs`
  mounts it. Ubuntu's resolute kernel (7.0.0) builds `virtio`, `virtio_pci` and
  `fuse` in (`virtio_ring` is built with `CONFIG_VIRTIO`; it has no symbol of
  its own). `pci-hyperv` pulls
  `pci-hyperv-intf` and `hv_storvsc` pulls `scsi_transport_fc` through
  `modules.dep` — so a resolute amd64 build ships eleven files: `hv_vmbus`,
  `pci-hyperv-intf`, `pci-hyperv`, `scsi_transport_fc`, `virtiofs`, `overlay`,
  `vsock`, `hv_balloon`, `hv_utils`, `hv_storvsc`, `hv_sock`.
- **SCSI and ext4 are compiled in.** `CONFIG_SCSI`, `CONFIG_BLK_DEV_SD` and
  `CONFIG_EXT4_FS` are `=y` in Ubuntu's amd64 config, so nothing is shipped for
  them — but they are named in the table anyway, so that a kernel which makes
  any of them a module ships it, resolved from `modules.dep` like everything
  else rather than assumed absent forever.
- **The console needs nothing.** `CONFIG_SERIAL_8250` is `=y`, and the *host*
  writes the kernel command line, so `boot.img` is neutral about whether it is
  handed `console=hvc0` or `console=ttyS0`.

Run it with `just vm::boot` (see *Building*); outputs land in
`vm-image/out/boot/`, swapped in whole and only on success.

The products are `kernel`, `initramfs.img`, a `.sha256` for each,
`boot-manifest.txt` (the architecture, on its own leading line, plus the kernel
package version and the git commit hash of the ral-guest/exarch source built in
— recording the hash only here, not in a `build.rs`, is the whole of the
version-stamping decision — and the `boot_contract=` and `proto_version=` lines
that `check-media` reads back), `kernel-config-check.txt` (the real `CONFIG_*`
values the config-grep pass found), `verify.txt` (which asserts the kernel's
format, the two binaries' architecture and static linkage, and lists the
shipped modules in load order), and `build.log`.

**Smoke-boot is human-in-the-loop, not CI**: on macOS, build `rootfs.img` and
`boot.img`, run `codesign -s - -f --entitlements exarch/Entitlements.plist`
over the debug `vm-manager`/`synod` binaries (macOS invalidates the ad-hoc signature on every
rebuild), then boot via `vm-manager/examples/boot-smoke.rs` with the three
real artifacts, and confirm on stdout `ral-guest`'s own `eprintln` lines
(`guest filesystems up`, `engine running as pid`), that `announce_root()`
reports the session overlay rather than a fallback, and that the guest dials
the host's vsock control port within `lifecycle::BOOT_TIMEOUT` (60 s). On Windows
the same smoke boot (`just vm::smoke`) needs the Windows Hypervisor Platform
enabled and `openvmm.exe` staged (`scripts/build-openvmm.ps1`), and runs
unelevated; the media itself is verified without booting either way
(`verify.txt`).

### Open past this point

- **Exact module set vs. the real kernel config**: `build-boot.sh`'s
  config-grep pass records what the pinned kernel package actually built
  (`kernel-config-check.txt`); which virtio transport
  (`virtio_mmio`/`virtio_pci`) Virtualization.framework actually attaches on
  is confirmed only by the smoke-boot above, not by this non-booting pass —
  both are shipped if both are modules, so whichever it is, is already
  loaded.
- **The amd64 table's provenance**: every module name in it was checked against
  Ubuntu's own `linux-modules-7.0.0-14-generic` (amd64, resolute), and against
  7.0.0-56 of the updates pocket, which has them all: its config
  (from `linux-buildinfo`) for `=m` versus `=y`, and a `depmod` over its files
  run through `build-boot.sh`'s own selection and ordering. Resolute has no
  `linux-modules-extra` for `generic`, so nothing else is fetched. No full
  amd64 build has been run yet on the fleet; the build's hard failure stops a
  drifted name before it ships a boot artifact that would fail at `mount(2)`.
- **Windows boot path**: no UEFI and no unified kernel image. OpenVMM's direct
  Linux boot takes the bzImage and this initramfs directly, the way
  `VZLinuxBootLoader` takes the `Image` — so the UKI step §2 anticipated is
  simply not needed. What remains open is validation on real hardware: a
  Windows box with the Windows Hypervisor Platform, per §10.
