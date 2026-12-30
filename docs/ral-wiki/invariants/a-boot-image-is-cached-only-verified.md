# A guest image enters the cache only verified

**A guest image enters the cache only as a complete, synced file whose SHA-256 matches, under a name derived from its identity, so a failed or concurrent preparation never leaves a partial image visible.**

## Why

An installed rootfs ships compressed, with its checksum, and is inflated once into the host's cache. A name that is a function of the checksum (`rootfs-<sha256>.img`) makes "exists" mean "complete and verified"; an interrupted, corrupt or racing inflation must not be able to leave a file under that name that a boot would then trust.

## Where

- `write_once` in `vm-manager/src/media.rs`: takes an exclusive lock on `<leaf>.lock`, returns at once if the named image exists, otherwise prepares into `<leaf>.part`, `sync_all`s it and places it with `persist_noclobber`.
- `inflate` writes into that file and compares the digest of what it wrote with the expected checksum before `write_once` places it; a mismatch is `Error::CorruptGuestImage`.
- `Layout::ready` refuses a checksum token that is not 64 hex digits before touching the cache, and derives the leaf from the checksum.
- Unpacked media (a checkout's `rootfs.img`) never enters the cache and is used where it stands.
- A crash can leave a `.part` in the cache, never a half-made file under an image name. The next start that wants that image writes over it, and one that sweeps the image removes it.
- Pinned by `a_mismatched_checksum_caches_no_image`, `invalid_checksum_tokens_are_refused_before_inflation`, `failed_preparation_leaves_no_image_and_can_be_retried` and `concurrent_writers_prepare_one_complete_image` in `media.rs`.

## See also

[[design/guest-machine|guest-machine]], [[invariants/boot-media-skew-fails-packaging|boot-media-skew-fails-packaging]], [[map/vm|vm]]
