//! A shell requires a working directory. Tests that change the process cwd
//! run in isolation.

#[test]
fn a_shell_rooted_at_the_process_cwd_stands_there() {
    let shell = ral_core::test_helper::core_shell();
    assert_eq!(shell.cwd(), std::env::current_dir().unwrap());
}

#[cfg(unix)]
#[test]
fn a_removed_process_cwd_is_no_working_directory() {
    ral_core::isolated!(a_removed_process_cwd_is_no_working_directory, || {
        let dir = tempfile::tempdir().unwrap();
        std::env::set_current_dir(dir.path()).unwrap();
        drop(dir);
        assert_eq!(ral_core::host::cwd(), None);
    });
}
