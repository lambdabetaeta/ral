use super::*;
use crate::agent::TestLaunch;
use crate::record::Span;

mod disk;

/// A stale measure neither tells again nor re-arms; a fall below does.
#[test]
fn stale_measure_neither_warns_nor_rearms() {
    let over = || {
        Pressure::Over(Load {
            used: 400,
            total: Some(500),
            trigger: 450,
            unit: Unit::Tokens,
            planned: Some(Span::new(1, 7).expect("a run")),
        })
    };
    let mut gauges = Gauges::default();
    for (reading, tells) in [
        (over(), true),
        (Pressure::Unknown, false),
        (over(), false),
        (Pressure::Under, false),
        (over(), true),
    ] {
        assert_eq!(gauges.pressure(reading).is_some(), tells);
    }
}
