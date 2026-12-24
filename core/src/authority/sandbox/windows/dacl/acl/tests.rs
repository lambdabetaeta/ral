// Copyright (c) Microsoft Corporation.
// Licensed under the MIT License.
//
// Ported from `filesystem_dacl.rs` in Microsoft's mxc at 0e7c3dd.

use super::super::GrantKind;
use super::super::tests::{pin, real, with_scoped_state_dir};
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
