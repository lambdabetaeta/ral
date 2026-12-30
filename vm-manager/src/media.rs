//! Guest-media discovery and the immutable image cache.
//! Inflation writes only into files that have no image's name yet.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use sha2::{Digest, Sha256};

use crate::error::{Error, FileOp, HostFile};
use crate::site::{Silent, site};
use crate::spec::BootArtifact;

/// Matches vm-image/build-rootfs.sh's --long=27; the default decoder limit is too small.
pub const ROOTFS_WINDOW: u64 = 1 << 27;

/// How long a cached image stays after the last start that asked for it.
const IMAGE_LIFETIME: Duration = Duration::from_hours(30 * 24);

/// Inflate into a half-made file, verifying its SHA-256.
fn inflate(archive: &Path, into: &mut File, expected: &str) -> Result<(), Error> {
    let source = site!(Silent::RootfsInflate, File::open(archive)).map_err(Error::host_file(
        HostFile::GuestImage,
        FileOp::Open,
        archive,
    ))?;
    let mut decoder = ruzstd::decoding::StreamingDecoder::new_with_max_window_size(
        std::io::BufReader::new(source),
        ROOTFS_WINDOW,
    )
    .map_err(Error::host_file(
        HostFile::GuestImage,
        FileOp::Read,
        archive,
    ))?;
    let mut sink = std::io::BufWriter::new(into);
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = decoder.read(&mut buf).map_err(Error::host_file(
            HostFile::GuestImage,
            FileOp::Unpack,
            archive,
        ))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        sink.write_all(&buf[..n]).map_err(Error::host_file(
            HostFile::GuestImage,
            FileOp::Unpack,
            archive,
        ))?;
    }
    sink.flush().map_err(Error::host_file(
        HostFile::GuestImage,
        FileOp::Unpack,
        archive,
    ))?;
    if hex(&hasher.finalize()) != expected {
        return Err(Error::CorruptGuestImage {
            archive: archive.to_path_buf(),
        });
    }
    Ok(())
}

/// Write a complete, synced file once under an identity-derived name.
fn write_once(
    cache: &Path,
    leaf: &str,
    prepare: impl FnOnce(&mut File) -> Result<(), Error>,
) -> Result<PathBuf, Error> {
    let failed = |act, path: &Path| Error::host_file(HostFile::ImageCache, act, path);
    site!(Silent::RootfsInflate, std::fs::create_dir_all(cache))
        .map_err(failed(FileOp::Make, cache))?;
    let path = cache.join(leaf);
    let lock_path = cache.join(format!("{leaf}.lock"));
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    let lease = site!(Silent::RootfsInflate, &options => open(&lock_path))
        .map_err(failed(FileOp::Open, &lock_path))?;
    lease.lock().map_err(failed(FileOp::Open, &lock_path))?;
    // The mark that `sweep` reads.
    lease
        .set_modified(SystemTime::now())
        .map_err(failed(FileOp::Open, &lock_path))?;
    if site!(Silent::RootfsInflate, &path => try_exists()).map_err(failed(FileOp::Read, &path))? {
        return Ok(path);
    }
    // A fixed name under the lock: the next start writes over what a killed one left. Made before
    // `stage`, so removed after that is closed.
    let half = tempfile::TempPath::try_from_path(cache.join(format!("{leaf}.part")))
        .map_err(failed(FileOp::Create, cache))?;
    let mut stage =
        site!(Silent::RootfsInflate, File::create(&half)).map_err(failed(FileOp::Create, &half))?;
    prepare(&mut stage)?;
    stage.sync_all().map_err(failed(FileOp::Flush, &half))?;
    half.persist_noclobber(&path)
        .map_err(|cause| failed(FileOp::Place, &path)(cause.error))?;
    Ok(path)
}

/// Remove the images that no start has asked for within [`IMAGE_LIFETIME`]. The empty locks
/// stay, since to remove one is to let two hold it.
fn sweep(cache: &Path) -> std::io::Result<()> {
    for entry in site!(Silent::ImageSweep, std::fs::read_dir(cache))? {
        let (lock_path, name) = entry.map(|entry| (entry.path(), entry.file_name()))?;
        let ours = site!(Silent::ImageSweep, &name => to_str())
            .and_then(|name| name.strip_prefix("rootfs-")?.strip_suffix(".img.lock"))
            .is_some_and(is_checksum);
        if ours
            && let Ok(lease) = site!(Silent::ImageSweep, File::open(&lock_path))
            && lease.try_lock().is_ok()
            && let asked = lease.metadata()?.modified()?
            && asked.elapsed().is_ok_and(|age| age > IMAGE_LIFETIME)
        {
            for made in ["", "part"] {
                let _ = site!(
                    Silent::ImageSweep,
                    std::fs::remove_file(lock_path.with_extension(made))
                );
            }
        }
    }
    Ok(())
}

fn is_checksum(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub enum Rootfs {
    Plain(PathBuf),
    Packed { archive: PathBuf, checksum: PathBuf },
}

/// A guest userland, as `vm-image/build-rootfs.sh` builds it. An installation ships exactly one,
/// as `boot/rootfs.img.zst`; a checkout keeps each in `vm-image/out/rootfs-<name>/`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum RootfsFlavor {
    /// Documents and office tools, without a compiler: synod's.
    Office,
    /// Compilers and version control: exarch's and exarch-gui's.
    Dev,
}

impl RootfsFlavor {
    /// The argument `build-rootfs.sh` and `just vm::rootfs` take.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Office => "office",
            Self::Dev => "dev",
        }
    }
}

/// Boot files found together in one installation or checkout.
pub struct Layout {
    pub kernel: PathBuf,
    pub initramfs: PathBuf,
    pub rootfs: Rootfs,
}

/// Looks for media without reading it: an installation's (inside a macOS bundle, then beside
/// the executable), then the checkout's own build of `flavor`.
///
/// # Errors
/// Returns [`Error::NoGuestImage`] with every directory tried.
pub fn locate(exe: &Path, flavor: RootfsFlavor) -> Result<Layout, Error> {
    let mut looked_in = Vec::new();
    if let Some(dir) = site!(Silent::CheckoutRoot, exe => parent()) {
        let bundle = site!(Silent::CheckoutRoot, dir => parent())
            .map(|contents| contents.join("Resources").join("boot"));
        for boot in bundle.into_iter().chain([dir.join("boot")]) {
            let kernel = boot.join("kernel");
            let initramfs = boot.join("initramfs.img");
            looked_in.push(boot.clone());
            if !is_file(&kernel) || !is_file(&initramfs) {
                continue;
            }
            let (archive, checksum) = (boot.join("rootfs.img.zst"), boot.join("rootfs.img.sha256"));
            let plain = boot.join("rootfs.img");
            let rootfs = if is_file(&archive) && is_file(&checksum) {
                Rootfs::Packed { archive, checksum }
            } else if is_file(&plain) {
                Rootfs::Plain(plain)
            } else {
                continue;
            };
            return Ok(Layout {
                kernel,
                initramfs,
                rootfs,
            });
        }
    }
    if let Some(checkout) = checkout(exe) {
        let out = checkout.join("vm-image").join("out");
        let boot = out.join("boot");
        let rootfs_dir = out.join(format!("rootfs-{}", flavor.name()));
        let kernel = boot.join("kernel");
        let initramfs = boot.join("initramfs.img");
        let rootfs = rootfs_dir.join("rootfs.img");
        looked_in.extend([boot, rootfs_dir]);
        if [&kernel, &initramfs, &rootfs]
            .into_iter()
            .all(|path| is_file(path))
        {
            return Ok(Layout {
                kernel,
                initramfs,
                rootfs: Rootfs::Plain(rootfs),
            });
        }
    }
    Err(Error::NoGuestImage { flavor, looked_in })
}

/// The checkout an executable under its `target` directory was built in.
pub(crate) fn checkout(exe: &Path) -> Option<&Path> {
    site!(Silent::CheckoutRoot, exe => ancestors())
        .find(|dir| dir.ends_with("target"))
        .and_then(|target| site!(Silent::CheckoutRoot, target => parent()))
}

fn is_file(path: &Path) -> bool {
    site!(Silent::BootMediaProbe, path => is_file())
}

impl Layout {
    /// # Errors
    /// Returns the checksum, inflation or cache refusal.
    pub fn ready(self, cache: &Path) -> Result<BootArtifact, Error> {
        let rootfs = match self.rootfs {
            Rootfs::Plain(path) => path,
            Rootfs::Packed { archive, checksum } => {
                let line =
                    site!(Silent::BootMediaProbe, std::fs::read_to_string(&checksum)).map_err(
                        Error::host_file(HostFile::ImageChecksum, FileOp::Read, &checksum),
                    )?;
                let expected = line
                    .split_whitespace()
                    .next()
                    .filter(|hash| is_checksum(hash))
                    .ok_or_else(|| {
                        Error::host_file(HostFile::ImageChecksum, FileOp::Read, &checksum)(
                            "expected a 64-digit SHA-256 checksum as the first token",
                        )
                    })?
                    .to_ascii_lowercase();
                let image = write_once(cache, &format!("rootfs-{expected}.img"), |stage| {
                    inflate(&archive, stage, &expected)
                })?;
                // What cannot be removed now stays for a later start.
                let _ = sweep(cache);
                image
            }
        };
        Ok(BootArtifact {
            kernel: self.kernel,
            initramfs: self.initramfs,
            rootfs,
        })
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;

    fn installed(boot: &Path) {
        std::fs::create_dir_all(boot).unwrap();
        for leaf in ["kernel", "initramfs.img", "rootfs.img"] {
            std::fs::write(boot.join(leaf), b"media").unwrap();
        }
    }

    /// An installation holding the image of b"rootfs\n" packed, and its cache.
    struct Packed {
        _dir: tempfile::TempDir,
        exe: PathBuf,
        boot: PathBuf,
        cache: PathBuf,
    }

    impl Packed {
        fn new(checksum: &str) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let boot = dir.path().join("boot");
            installed(&boot);
            let frame = b"\x28\xb5\x2f\xfd\x04\x58\x39\x00\x00rootfs\n\xf4\xd4\xd4\x5c";
            std::fs::write(boot.join("rootfs.img.zst"), frame).unwrap();
            std::fs::write(boot.join("rootfs.img.sha256"), checksum).unwrap();
            Self {
                exe: dir.path().join("synod"),
                cache: dir.path().join("cache"),
                boot,
                _dir: dir,
            }
        }

        fn ready(&self) -> Result<BootArtifact, Error> {
            locate(&self.exe, RootfsFlavor::Office)
                .unwrap()
                .ready(&self.cache)
        }
    }

    #[test]
    fn invalid_checksum_tokens_are_refused_before_inflation() {
        for token in ["", &"a".repeat(63), &"a".repeat(65), &"g".repeat(64)] {
            let packed = Packed::new(token);
            assert!(matches!(
                packed.ready(),
                Err(Error::HostFile {
                    file: HostFile::ImageChecksum,
                    act: FileOp::Read,
                    path,
                    ..
                }) if path == packed.boot.join("rootfs.img.sha256")
            ));
            assert!(!packed.cache.exists());
        }
    }

    #[test]
    fn a_mismatched_checksum_caches_no_image() {
        let checksum = "0".repeat(64);
        let packed = Packed::new(&checksum);
        assert!(matches!(
            packed.ready(),
            Err(Error::CorruptGuestImage { archive })
                if archive == packed.boot.join("rootfs.img.zst")
        ));
        let entries = std::fs::read_dir(&packed.cache).unwrap();
        let entries: Vec<_> = entries.map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(entries, [&*format!("rootfs-{checksum}.img.lock")]);
    }

    #[test]
    fn uppercase_checksums_are_accepted_and_ready_reuses_the_image() {
        let checksum = hex(&Sha256::digest(b"rootfs\n"));
        let upper = checksum.to_ascii_uppercase();
        let packed = Packed::new(&format!("{upper}  rootfs.img\n"));
        let first = packed.ready().unwrap();
        let image = packed.cache.join(format!("rootfs-{checksum}.img"));
        assert_eq!(first.rootfs, image);
        std::fs::write(packed.boot.join("rootfs.img.zst"), b"unreadable").unwrap();
        assert_eq!(packed.ready().unwrap(), first);
        assert_eq!(std::fs::read(image).unwrap(), b"rootfs\n");
    }

    #[test]
    fn an_image_goes_once_no_start_has_asked_for_it_for_long() {
        let packed = Packed::new(&hex(&Sha256::digest(b"rootfs\n")));
        let current = packed.ready().unwrap().rootfs;
        let at = |leaf: &str| packed.cache.join(leaf);
        let old = SystemTime::now() - IMAGE_LIFETIME - Duration::from_secs(1);
        let laid = |leaf: String, asked: SystemTime| {
            std::fs::write(at(&leaf), b"image").unwrap();
            let lock = File::create(at(&format!("{leaf}.lock"))).unwrap();
            lock.set_modified(asked).unwrap();
            (at(&leaf), lock)
        };
        let image = |digit: &str| format!("rootfs-{}.img", digit.repeat(64));
        let (stale, _) = laid(image("a"), old);
        let half = at(&format!("{}.part", image("a")));
        std::fs::write(&half, b"of a killed start").unwrap();
        let (recent, _) = laid(image("b"), SystemTime::now());
        let (held, lock) = laid(image("c"), old);
        lock.lock().unwrap();
        let (foreign, _) = laid("rootfs-mine.img".into(), old);
        assert_eq!(packed.ready().unwrap().rootfs, current);
        assert!(!stale.exists() && !half.exists());
        assert_eq!(
            [&current, &recent, &held, &foreign].map(|path| path.exists()),
            [true; 4]
        );
    }

    #[test]
    fn installed_media_prefers_a_complete_packed_pair() {
        let dir = tempfile::tempdir().unwrap();
        let boot = dir.path().join("boot");
        installed(&boot);
        let exe = dir.path().join("synod.exe");
        let archive = boot.join("rootfs.img.zst");
        std::fs::write(&archive, b"archive").unwrap();
        assert!(matches!(
            locate(&exe, RootfsFlavor::Office).unwrap().rootfs,
            Rootfs::Plain(_)
        ));
        std::fs::write(boot.join("rootfs.img.sha256"), b"checksum").unwrap();
        let layout = locate(&exe, RootfsFlavor::Office).unwrap();
        assert!(
            matches!(&layout.rootfs, Rootfs::Packed { archive: found, .. } if found == &archive)
        );
    }

    #[test]
    fn bundle_media_precedes_media_beside_the_executable() {
        let dir = tempfile::tempdir().unwrap();
        let contents = dir.path().join("Contents");
        let bundle = contents.join("Resources").join("boot");
        let beside = contents.join("MacOS").join("boot");
        installed(&bundle);
        installed(&beside);
        let layout = locate(&contents.join("MacOS").join("synod"), RootfsFlavor::Office).unwrap();
        assert_eq!(layout.kernel, bundle.join("kernel"));
    }

    #[test]
    fn a_checkout_uses_the_rootfs_subdirectory() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("vm-image").join("out");
        for file in [
            "boot/kernel",
            "boot/initramfs.img",
            "rootfs-office/rootfs.img",
            "rootfs-dev/rootfs.img",
        ] {
            let path = out.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"media").unwrap();
        }
        let exe = dir.path().join("target/debug/deps/synod");
        for (flavor, sub) in [
            (RootfsFlavor::Office, "rootfs-office"),
            (RootfsFlavor::Dev, "rootfs-dev"),
        ] {
            let image = out.join(sub).join("rootfs.img");
            let layout = locate(&exe, flavor).unwrap();
            assert!(matches!(layout.rootfs, Rootfs::Plain(found) if found == image));
        }
    }

    #[test]
    fn failed_preparation_leaves_no_image_and_can_be_retried() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rootfs-key.img");
        std::fs::write(dir.path().join("rootfs-key.img.part"), b"of a killed start").unwrap();
        let result = write_once(dir.path(), "rootfs-key.img", |stage| {
            stage.write_all(b"partial").unwrap();
            Err(Error::CorruptGuestImage {
                archive: PathBuf::from("rootfs.img.zst"),
            })
        });
        assert!(result.is_err());
        assert!(!path.exists());
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            1,
            "only the lock remains"
        );
        write_once(dir.path(), "rootfs-key.img", |stage| {
            stage.write_all(b"complete").unwrap();
            Ok(())
        })
        .unwrap();
        assert_eq!(std::fs::read(path).unwrap(), b"complete");
    }

    #[test]
    fn concurrent_writers_prepare_one_complete_image() {
        use std::sync::Barrier;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let dir = tempfile::tempdir().unwrap();
        let barrier = Barrier::new(4);
        let prepared = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    barrier.wait();
                    let path = write_once(dir.path(), "rootfs-key.img", |stage| {
                        prepared.fetch_add(1, Ordering::SeqCst);
                        stage.write_all(b"complete").unwrap();
                        Ok(())
                    })
                    .unwrap();
                    assert_eq!(std::fs::read(path).unwrap(), b"complete");
                });
            }
        });
        assert_eq!(prepared.load(Ordering::SeqCst), 1);
        write_once(dir.path(), "rootfs-key.img", |_| {
            panic!("cached media is immutable")
        })
        .unwrap();
    }
}
