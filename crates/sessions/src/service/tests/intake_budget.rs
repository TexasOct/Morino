//! Exact intake receipts paired with the Sessions UI projection successors.
use std::{sync::atomic::AtomicUsize, time::Instant};

use octarium_agent_protocol::{AgentEnvelope, AgentObservation};
use octarium_domain::DiagnosticOrigin;
use octarium_pi::protocol::{DecodedRecord, PiEvent};

use super::{super::DrainResult, *};
use crate::service::EVENT_QUOTA;

fn batch(h: &mut Harness, total: usize) -> (Vec<String>, Arc<AtomicUsize>) {
    let id = SessionId::new("budget");
    h.open(&id.0);
    let generation = h.run_start(&id);
    // Complete the startup poll before admitting our retained batch.
    h.run_jobs();
    h.service.drain(Duration::from_secs(1));
    assert!(h.service.take_events().is_empty());
    let wakes = Arc::new(AtomicUsize::new(0));
    let counter = wakes.clone();
    h.service.set_worker_wake(Arc::new(move || {
        counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }));
    let events: Vec<_> = (0..total)
        .map(|index| RuntimeEvent {
            observation: AgentObservation::synthetic(),
            session_id: id.clone(),
            generation,
            kind: RuntimeEventKind::Record(DecodedRecord::Event(Box::new(PiEvent::Diagnostic {
                message: format!("batch {index}"),
                origin: DiagnosticOrigin::Unspecified,
            }))),
        })
        .collect();
    let expected = events
        .iter()
        .cloned()
        .map(AgentEnvelope::from)
        .map(|event| format!("{event:?}"))
        .collect();
    h.service.test_runtime().lock().unwrap().queue_poll(events);
    assert!(h.service.request_poll());
    assert_eq!(h.run_jobs(), 1);
    assert_eq!(wakes.load(std::sync::atomic::Ordering::SeqCst), 1);
    (expected, wakes)
}

fn first(h: &mut Harness) -> DrainResult {
    let start = Instant::now();
    let mut reads = 0;
    h.service.drain_with_clock(Duration::from_millis(4), || {
        reads += 1;
        start
            + if reads == 1 {
                Duration::ZERO
            } else {
                Duration::from_millis(5)
            }
    })
}

#[test]
fn drain_defers_the_remainder_of_its_budget_and_reports_the_follow_up() {
    let mut h = Harness::new();
    let (expected, wakes) = batch(&mut h, 5);
    let result = first(&mut h);
    assert_eq!((result.processed, result.deferred), (1, 4));
    assert!(result.needs_frame);
    assert!(!result.poll_scheduled);
    assert!(!h.service.request_poll());
    let mut events = h.service.take_events();
    assert_eq!(events.len(), 1);
    let start = Instant::now();
    let result = h.service.drain_with_clock(Duration::from_secs(1), || start);
    assert_eq!((result.processed, result.deferred), (4, 0));
    let remainder = h.service.take_events();
    assert_eq!(remainder.len(), 4);
    events.extend(remainder);
    assert_eq!(
        events
            .iter()
            .map(|event| format!("{event:?}"))
            .collect::<Vec<_>>(),
        expected
    );
    // Projection consumption is separate: emptying it permits the producer's
    // maintenance turn before another drain admits the next poll.
    assert!(!result.poll_scheduled);
    // Retiring the original producer leaves a quiet maintenance turn in which
    // queue accounting can claim its guard before the next poll is admitted.
    let maintenance = h.service.drain_with_clock(Duration::from_secs(1), || start);
    assert_eq!((maintenance.processed, maintenance.deferred), (0, 0));
    assert!(!maintenance.poll_scheduled);
    assert!(!maintenance.needs_frame);
    assert!(h.jobs.lock().unwrap().is_empty());
    assert_eq!(wakes.load(std::sync::atomic::Ordering::SeqCst), 1);
    let result = h.service.drain_with_clock(Duration::from_secs(1), || start);
    assert!(result.poll_scheduled);
    assert!(!result.needs_frame);
    assert_eq!(h.jobs.lock().unwrap().len(), 1);
    assert_eq!(wakes.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(h.run_jobs(), 1);
    assert_eq!(wakes.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[test]
fn large_poll_retains_order_and_bounds_intake_and_projection() {
    let mut h = Harness::new();
    let total = EVENT_QUOTA + 5;
    let (expected, wakes) = batch(&mut h, total);
    let result = first(&mut h);
    assert_eq!((result.processed, result.deferred), (1, total - 1));
    assert!(result.needs_frame);
    assert!(!result.poll_scheduled);
    let mut events = h.service.take_events();
    assert_eq!(h.service.poll_batch.len(), total - 1);
    assert!(!h.service.request_poll());
    let start = Instant::now();
    let result = h.service.drain_with_clock(Duration::from_secs(1), || start);
    assert_eq!((result.processed, result.deferred), (EVENT_QUOTA, 4));
    assert!(result.needs_frame);
    assert!(!result.poll_scheduled);
    events.extend(h.service.take_events());
    assert!(!h.service.request_poll());
    let result = h.service.drain_with_clock(Duration::from_secs(1), || start);
    assert_eq!((result.processed, result.deferred), (4, 0));
    assert!(!result.poll_scheduled);
    events.extend(h.service.take_events());
    assert_eq!(events.len(), total);
    assert_eq!(
        events
            .iter()
            .map(|event| format!("{event:?}"))
            .collect::<Vec<_>>(),
        expected
    );
    let maintenance = h.service.drain_with_clock(Duration::from_secs(1), || start);
    assert_eq!((maintenance.processed, maintenance.deferred), (0, 0));
    assert!(!maintenance.poll_scheduled);
    assert!(!maintenance.needs_frame);
    assert!(h.jobs.lock().unwrap().is_empty());
    assert_eq!(wakes.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(
        h.service
            .drain_with_clock(Duration::from_secs(1), || start)
            .poll_scheduled
    );
    assert!(!h.service.request_poll());
    assert_eq!(h.jobs.lock().unwrap().len(), 1);
    assert_eq!(wakes.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(h.run_jobs(), 1);
    assert_eq!(wakes.load(std::sync::atomic::Ordering::SeqCst), 2);
}
