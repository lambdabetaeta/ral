# A far path is spelled by its machine

**A path on another machine, a guest's or a place's, is a far path under POSIX rules on every host; the host never joins it, judges its absoluteness by its own rules, or opens it.**

## Why

On a Windows host a `PathBuf` joins `/tmp` and `pip` as `/tmp\pip` and judges `/work` relative, so a grant minted by host rules names nothing in the guest and denies the agent its own folder. A host-side simulation of the guest's gate folds grant and request by the same wrong rule and agrees with itself; only a test on the spelling that crosses the wire can see the fault. On a Linux host the rules agree, and the harm is another: the same spelling names a different file here.

## Where

- `FarPath` (`core/src/path/namespace.rs`) holds the string as its machine spells it; `join` and `is_absolute` apply `PathRules::Posix` whatever the host. `EnginePath::Far` carries one to an engine on another machine.
- The harness names guest places from `guest_abi::layout` (`WORK`, `SCRATCH`) through `FarPath::from_static` (`exarch/src/vm.rs`); synod's ceiling spells them as `PathBase::Absolute` strings of the same constants (`synod/src/grant.rs`). A place's cwd comes from `config.ral` and its scratch from its keeper's greeting (`exarch/src/place/link.rs`).
- Pinned by `a_far_join_is_slash_separated_on_every_host` and `a_far_path_is_absolute_by_its_machines_rule` (`namespace.rs`) and `the_guest_prefixes_are_spelled_the_guests_way_on_every_host` (`synod/src/grant.rs`), which assert on the bytes that cross the wire.

## See also

[[design/places|places]], [[design/guest-machine|guest-machine]], [[design/capability-freeze|capability-freeze]].
