//! The audit's reproduction: data nested past any stack, built in ral and
//! encoded on the default spawned stack.

use crate::common::must_succeed;
use ral_core::View;
use ral_core::test_helper::deep::on_a_small_stack;

#[test]
fn a_list_nested_two_hundred_thousand_deep_encodes_as_json() {
    let json = on_a_small_stack(|| {
        let value = must_succeed(
            "let deep = fold { |acc x| return [$acc] } [] !{range 0 200000}; return !{to-json $deep}",
        );
        let View::String(json) = value.view() else {
            panic!("to-json writes text")
        };
        json.to_string()
    });
    assert_eq!(json.len(), 2 * 200_001);
    assert!(json.starts_with("[[") && json.ends_with("]]"));
}
