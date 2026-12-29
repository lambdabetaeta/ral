// Copyright (c) Microsoft Corporation.
// Licensed under the MIT License.
//
// Ported from `filesystem_dacl.rs` in Microsoft's mxc at 0e7c3dd.

use super::super::GrantKind;
use super::super::tests::{grant, labelled, pin, real, with_scoped_state_dir};
use super::*;
#[test]
fn sid_parse_rejects_empty_and_oversized() {
    let empty = OwnedSid::parse("");
    assert!(matches!(
        empty,
        Err(DaclError::Failed(DaclFailure::InvalidSid(_)))
    ));
    let huge = "S-1-".to_string() + &"1".repeat(MAX_SID_STRING_LEN);
    let err = OwnedSid::parse(&huge);
    assert!(matches!(
        err,
        Err(DaclError::Failed(DaclFailure::InvalidSid(_)))
    ));
}

#[test]
fn everyone_read_rights_do_not_replace_an_appcontainer_grant() {
    with_scoped_state_dir(|| {
        let td = tempfile::tempdir().unwrap();
        let file = td.path().join("image.exe");
        std::fs::write(&file, b"image").unwrap();
        let pin = pin(&real(&file), GrantKind::ReadOnly).unwrap().unwrap();
        let mut empty = [0u32; 2];
        let acl = empty.as_mut_ptr().cast::<ACL>();
        // SAFETY: `empty` provides eight bytes of DWORD-aligned ACL storage.
        assert_ne!(unsafe { InitializeAcl(acl, ACL_CB, ACL_REVISION) }, 0);
        assert_eq!(
            set_security(
                pin.target(),
                DACL_SECURITY_INFORMATION
                    | windows_sys::Win32::Security::PROTECTED_DACL_SECURITY_INFORMATION,
                acl,
                std::ptr::null_mut(),
            ),
            ERROR_SUCCESS
        );
        apply_explicit_ace(pin.target(), "S-1-1-0", super::super::RO_MASK, false).unwrap();
        assert!(!appcontainer_already_grants(
            pin.target(),
            super::super::RO_MASK
        ));
    });
}

#[test]
fn a_folder_with_no_permission_list_is_refused_and_left_as_it_was() {
    with_scoped_state_dir(|| {
        let td = tempfile::tempdir().unwrap();
        let folder = real(td.path());
        let held = pin(&folder, GrantKind::ReadWrite).unwrap().unwrap();
        assert_eq!(
            set_security(
                held.target(),
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ),
            ERROR_SUCCESS
        );
        let before = Security::of(held.target(), AclKind::Dacl).unwrap();
        assert!(before.acl.is_null() && !labelled(&folder));
        let cancel =
            crate::process::cancel::Scope::clone(&crate::process::cancel::SessionScope::default());
        let refused = grant(&folder, "S-1-15-3-1024-1", GrantKind::ReadWrite, &cancel);
        assert!(matches!(
            refused,
            Err(DaclError::Failed(DaclFailure::NoPermissionList(_)))
        ));
        let after = Security::of(held.target(), AclKind::Dacl).unwrap();
        assert!(after.acl.is_null() && !labelled(&folder));
    });
}
