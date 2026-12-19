# A guest path is spelled by the guest

**A path inside the guest is a guest path under POSIX rules on every host; the host never joins it or judges its absoluteness by its own rules.**

## Why

On a Windows host a `PathBuf` joins `/tmp` and `pip` as `/tmp\pip` and judges `/work` relative, so a grant minted by host rules names nothing in the guest and denies the agent its own folder. A host-side simulation of the guest's gate folds grant and request by the same wrong rule and agrees with itself; only a test on the spelling that crosses the wire can see the fault.

## Where

- `GuestPath` (`core/src/path/namespace.rs`) holds the string as the guest spells it; `join` and `is_absolute` apply `PathRules::Posix` whatever the host. `EnginePath::Guest` carries one to an engine in a guest.
- The harness names guest places from `guest_abi::layout` (`WORK`, `SCRATCH`) through `GuestPath::from_static` (`exarch/src/vm.rs`); synod's ceiling spells them as `PathBase::Absolute` strings of the same constants (`synod/src/grant.rs`).
- Pinned by `a_guest_join_is_slash_separated_on_every_host` and `a_guest_path_is_absolute_by_the_guests_rule` (`namespace.rs`) and `the_guest_prefixes_are_spelled_the_guests_way_on_every_host` (`synod/src/grant.rs`), which assert on the bytes that cross the wire.

## See also

[[design/guest-machine|guest-machine]], [[design/capability-freeze|capability-freeze]].
