# A guest image enters the cache only verified

**A guest image enters the cache only as a complete, synced file whose SHA-256 matches, under a name derived from its identity, so a failed or concurrent preparation never leaves a partial image visible.**

## Why

An installed rootfs ships compressed, with its checksum, and is inflated once into the host's cache. A name that is a function of the checksum (`rootfs-<sha256>.img`) makes "exists" mean "complete and verified"; an interrupted, corrupt or racing inflation must not be able to leave a file under that name that a boot would then trust.

## Where

- `publish` in `vm-manager/src/media.rs`: takes an exclusive lock on `<leaf>.lock`, returns at once if the named image exists, otherwise prepares into a fresh temporary file in the cache, `sync_all`s it and places it with `persist_noclobber`.
- `inflate` writes into that unpublished file and compares the digest of what it wrote with the expected checksum before `publish` places it; a mismatch is `Error::CorruptGuestImage`.
- `Layout::ready` refuses a checksum token that is not 64 hex digits before touching the cache, and derives the leaf from the checksum.
- Unpacked media (a checkout's `rootfs.img`) never enters the cache and is used where it stands.
- A crash can leave an unpublished temporary file in the cache, never a file under an image name.
- Pinned by `a_mismatched_checksum_publishes_no_image`, `invalid_checksum_tokens_are_refused_before_publication`, `failed_preparation_leaves_no_image_and_can_be_retried` and `concurrent_publishers_prepare_one_complete_image` in `media.rs`.

## See also

[[design/guest-machine|guest-machine]], [[invariants/boot-media-skew-fails-packaging|boot-media-skew-fails-packaging]], [[map/vm|vm]]
