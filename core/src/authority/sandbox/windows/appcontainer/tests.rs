use super::*;

#[test]
fn capability_sids_derives_both_network_capabilities_when_allowed() {
    let caps = CapabilitySids::build().expect(
        "internetClient/privateNetworkClientServer are well-known capabilities on any \
         supported Windows version",
    );
    assert_eq!(caps.sids().count(), NETWORK_CAPABILITIES.len());
    for sid in caps.sids() {
        assert!(!sid.is_null());
    }
}

#[test]
fn profile_create_sid_string_and_delete_round_trip() {
    let (pid, started) = creator().expect("read process creation time");
    let name = format!("ral.test.appcontainer.{pid}.{started:016x}");

    let profile = AppContainerProfile::create(&name).expect("first create succeeds");
    let sid_string = profile.sid_string();
    let duplicate = AppContainerProfile::create(&name);
    profile.delete().expect("delete succeeds");
    assert_eq!(
        duplicate.err().map(|failure| failure.cause),
        Some(PrepareCause::Invalid(PrepareInvalid::ProfileExists)),
        "creating {name} again while registered must reject reuse"
    );
    let sid_string = sid_string.expect("SID converts to string form");
    assert!(
        sid_string.starts_with("S-1-15-2-"),
        "unexpected AppContainer SID: {sid_string}"
    );

    let recreated = AppContainerProfile::create(&name).expect("re-create succeeds");
    let recreated_sid = recreated.sid_string();
    recreated.delete().expect("final delete succeeds");
    assert_eq!(
        recreated_sid.expect("SID converts to string form"),
        sid_string
    );
}

#[test]
fn registered_profiles_lists_a_profile_this_process_created() {
    let (pid, started) = creator().expect("read process creation time");
    let name = format!("ral.test.registered.{pid}.{started:016x}");
    let profile = AppContainerProfile::create(&name).expect("create profile");
    let listed = registered_profiles().map(|names| names.contains(&name));
    profile.delete().expect("delete profile");
    assert!(
        listed.expect("enumerate this user's profiles"),
        "this user's registered profiles did not include {name}"
    );
}
