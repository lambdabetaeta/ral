use super::*;
use crate::provider::allowance::{BudgetKind, BudgetReset, Consumption};
use std::time::Duration;

fn allowance(scope: Scope, fraction: f64) -> Allowance {
    Allowance {
        scope,
        used: Consumption::Fraction(fraction),
        resets_at: None,
    }
}

fn window(hours: u64, fraction: f64) -> Allowance {
    allowance(Scope::Window(Some(Duration::from_hours(hours))), fraction)
}

fn budget(reset: Option<BudgetReset>) -> Allowance {
    let kind = BudgetKind::Key;
    allowance(Scope::Budget { kind, reset }, 0.96)
}

/// `(pct, windowed, resumes)` of each reminder.
fn told_of(
    model_reminders: &mut ModelReminders,
    a: &[Allowance],
    resumes: bool,
) -> Vec<(u32, bool, bool)> {
    let warnings = model_reminders.climb(&Account::built_in("openrouter"), a, resumes);
    let told = warnings.into_iter().map(|warning| match warning {
        Warning::Model(Reminder::Allowance {
            pct,
            windowed,
            resumes,
            ..
        }) => (pct, windowed, resumes),
        _ => panic!("the model is reminded"),
    });
    told.collect()
}

#[test]
fn each_window_reminds_the_model_once_as_it_crosses_a_rung() {
    let mut model_reminders = ModelReminders::default();
    for (five_hours, week, told) in [
        (0.80, 0.80, vec![]),
        (0.91, 0.91, vec![(91, true, true); 2]),
        (0.92, 0.91, vec![]),
        (0.92, 0.96, vec![(96, true, true)]),
    ] {
        let windows = [window(5, five_hours), window(168, week)];
        assert_eq!(told_of(&mut model_reminders, &windows, true), told);
    }
    let paused = told_of(&mut ModelReminders::default(), &[window(5, 0.91)], false);
    assert_eq!(paused, [(91, true, false)]);
}

/// A purse renews never, a calendar budget as a window does, and each latches
/// apart from the windows.
#[test]
fn a_purse_is_told_apart_from_what_renews() {
    let mut model_reminders = ModelReminders::default();
    let purse = told_of(&mut ModelReminders::default(), &[budget(None)], true);
    assert_eq!(purse, [(96, false, true)]);
    let monthly = [budget(Some(BudgetReset::Monthly)), window(5, 0.96)];
    let told = told_of(&mut model_reminders, &monthly, true);
    assert_eq!(told, [(96, true, true); 2]);
    assert_eq!(told_of(&mut model_reminders, &monthly, true), []);
}

#[test]
fn an_allowance_with_no_fraction_is_skipped() {
    let uncapped = Allowance {
        scope: Scope::Window(None),
        used: Consumption::Counted {
            used: 5,
            limit: None,
            unit: crate::provider::allowance::Unit::Requests,
        },
        resets_at: None,
    };
    let given = std::slice::from_ref(&uncapped);
    assert_eq!(told_of(&mut ModelReminders::default(), given, true), []);
    assert!(told(&Account::built_in("openrouter"), given).is_empty());
}
