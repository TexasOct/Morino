use super::*;
use crate::test_support::Fixture;

#[test]
fn shutdown_request_is_not_cleanup_observation() {
    let runtime = Fixture::new();
    runtime.request_shutdown();
    runtime.with_term(|term| {
        use alacritty_terminal::{
            index::{Column, Line, Point, Side},
            selection::{Selection, SelectionType},
        };
        term.selection = Some(Selection::new(
            SelectionType::Simple,
            Point::new(Line(0), Column(0)),
            Side::Left,
        ));
        assert!(term.selection.is_some());
    });
    assert!(runtime.with_term(|term| term.selection.is_some()));
    assert!(!runtime.cleanup_finished());
    assert!(runtime.shutdown_until(Instant::now()).is_err());
    runtime.reap();
    assert!(runtime.cleanup_finished());
    assert!(runtime.shutdown_until(Instant::now()).is_ok());
}
