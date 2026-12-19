// Copyright (c) Microsoft Corporation.
// Licensed under the MIT License.
//
// Ported from `filesystem_dacl.rs` in Microsoft's mxc at 0e7c3dd.

use super::*;
use std::path::PathBuf;
#[test]
fn mutex_name_case_insensitive() {
    let a = mutex_name_for(&PathBuf::from(r"C:\Tmp\Foo"));
    let b = mutex_name_for(&PathBuf::from(r"c:\tmp\foo"));
    assert_eq!(a, b);
}
