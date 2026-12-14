use super::*;

fn obs(
    scope: u64,
    active: bool,
    waiting: bool,
    outcome: Option<Outcome>,
    receipt: Option<&str>,
    initially_unread: bool,
) -> Observation<u64> {
    Observation {
        scope,
        active,
        waiting,
        outcome,
        receipt: receipt.map(str::to_owned),
        initially_unread,
    }
}

#[test]
fn combine_status_respects_precedence_and_never_downgrades_running_to_done() {
    assert_eq!(
        combine_status(StatusLight::Normal, StatusLight::Done),
        StatusLight::Done
    );
    assert_eq!(
        combine_status(StatusLight::Running, StatusLight::Done),
        StatusLight::Running
    );
    assert_eq!(
        combine_status(StatusLight::Done, StatusLight::Running),
        StatusLight::Running
    );
    assert_eq!(
        combine_status(StatusLight::Running, StatusLight::Error),
        StatusLight::Error
    );
    assert_eq!(
        strongest_status([StatusLight::Normal, StatusLight::Done, StatusLight::Running]),
        StatusLight::Running
    );
    assert_eq!(
        strongest_status([StatusLight::Running, StatusLight::Error, StatusLight::Done]),
        StatusLight::Error
    );
    assert_eq!(strongest_status([]), StatusLight::Normal);
}

#[test]
fn ledger_tracks_running_completion_read_decay_and_receipt_dedup() {
    let mut ledger = Ledger::<u64, u64>::default();
    assert_eq!(ledger.indicator(&1), Indicator::default());

    ledger.observe(1, obs(1, true, false, None, None, false), false);
    assert_eq!(ledger.indicator(&1).status, StatusLight::Running);

    ledger.observe(
        1,
        obs(1, false, false, Some(Outcome::Success), Some("r1"), false),
        false,
    );
    assert_eq!(
        ledger.indicator(&1),
        Indicator {
            status: StatusLight::Done,
            unread: Some(Outcome::Success),
        }
    );

    // Reading acknowledges the one-shot result.
    ledger.read(&1);
    assert_eq!(
        ledger.indicator(&1),
        Indicator {
            status: StatusLight::Normal,
            unread: None,
        }
    );

    // Re-observing the same receipt stays normal.
    ledger.observe(
        1,
        obs(1, false, false, Some(Outcome::Success), Some("r1"), true),
        false,
    );
    assert_eq!(ledger.indicator(&1).status, StatusLight::Normal);

    // Observing while actively reading suppresses the unread flash.
    ledger.observe(
        1,
        obs(1, false, false, Some(Outcome::Success), Some("r2"), true),
        true,
    );
    assert_eq!(ledger.indicator(&1).status, StatusLight::Normal);

    // Error outranks Running and decays when read.
    ledger.observe(
        1,
        obs(1, true, false, Some(Outcome::Error), Some("r3"), true),
        false,
    );
    assert_eq!(ledger.indicator(&1).status, StatusLight::Error);
    ledger.read(&1);
    assert_eq!(ledger.indicator(&1).status, StatusLight::Running);
}

#[test]
fn ledger_release_preserves_unread_result_and_aggregates_by_group() {
    let mut ledger = Ledger::<(&'static str, u64), u64>::default();
    ledger.observe(("ws-a", 1), obs(1, true, false, None, None, false), false);
    ledger.observe(("ws-a", 2), obs(1, true, false, None, None, false), false);
    ledger.observe(
        ("ws-a", 2),
        obs(1, false, false, Some(Outcome::Success), None, false),
        false,
    );
    ledger.observe(
        ("ws-b", 3),
        obs(1, true, false, Some(Outcome::Error), Some("e1"), true),
        false,
    );

    let grouped = ledger.aggregate_by_group(|(ws, _)| Some(*ws));
    assert_eq!(grouped.get("ws-a"), Some(&StatusLight::Running));
    assert_eq!(grouped.get("ws-b"), Some(&StatusLight::Error));

    // Releasing ws-a clears live Running on tab 1 while keeping unread Done on tab 2.
    ledger.release_where(|(ws, _)| *ws == "ws-a");
    assert_eq!(ledger.indicator(&("ws-a", 1)).status, StatusLight::Normal);
    assert_eq!(ledger.indicator(&("ws-a", 2)).status, StatusLight::Done);
    let grouped = ledger.aggregate_by_group(|(ws, _)| Some(*ws));
    assert_eq!(grouped.get("ws-a"), Some(&StatusLight::Done));

    ledger.close(&("ws-a", 2));
    assert_eq!(ledger.indicator(&("ws-a", 2)), Indicator::default());
}
