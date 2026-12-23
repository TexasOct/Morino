//! Original controller poll/wake cases at their canonical execution/resource owners.
use std::{
    sync::atomic::{AtomicUsize, Ordering},
    time::Instant,
};

use octarium_agent_protocol::RecordedSelection;
use octarium_domain::{DiagnosticOrigin, SessionId, TimelineItem};
use octarium_pi::{
    process::{RuntimeEvent, RuntimeEventKind},
    protocol::{DecodedRecord, PiEvent},
};

use super::{Arc, Duration, Harness};
use crate::{
    resource::SessionResource,
    service::{ExecutionFeedback, RoutedExecutionEvent},
};

fn attached(probe: &mut Harness, id: &SessionId) -> SessionResource {
    probe.open(&id.0);
    probe
        .service
        .ensure_runtime(id, RecordedSelection::default())
        .unwrap();
    probe.run_jobs();
    probe.service.receive_lifecycle(Duration::from_secs(10));
    let mut resource = SessionResource::new(super::summary(&id.0));
    resource
        .attach_runtime(probe.service.generation(id).unwrap())
        .unwrap();
    resource
}

fn diagnostic(id: &SessionId, generation: u64, message: &str) -> RuntimeEvent {
    RuntimeEvent {
        observation: octarium_agent_protocol::AgentObservation::synthetic(),
        session_id: id.clone(),
        generation,
        kind: RuntimeEventKind::Record(DecodedRecord::Event(Box::new(PiEvent::Diagnostic {
            message: message.into(),
            origin: DiagnosticOrigin::Unspecified,
        }))),
    }
}

/// Drive the real service-generation fence and resource reducer, without a UI projector.
fn route_pending(probe: &mut Harness, resource: &mut SessionResource) {
    for event in probe.service.take_events() {
        if let RoutedExecutionEvent::Delivered(event) = probe.service.route_event(event) {
            resource.route_runtime_event(*event);
        }
    }
}

fn diagnostics(resource: &SessionResource) -> Vec<&str> {
    resource
        .conversation()
        .timeline
        .iter()
        .filter_map(|item| match item {
            TimelineItem::Diagnostic { message, .. } => Some(message.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn slow_poll_drains_startups_once_then_idle_tick_only_checks_idle_release() {
    let mut probe = Harness::new();
    let id = SessionId::new("session-1");
    probe.open(&id.0);
    let runtime = probe.service.test_runtime();
    let guard = runtime.lock().unwrap();
    assert_eq!(
        probe
            .service
            .ensure_runtime(&id, RecordedSelection::default()),
        Err(ExecutionFeedback::Busy)
    );
    let now = Instant::now();
    // These are the actual two canonical operations called by BackendWorker::pump.
    probe.service.tick_startups(now);
    probe.service.drain(Duration::from_secs(1));
    assert_eq!(probe.service.sessions[&id].host.start_retry, Some(1));
    probe.service.tick_idle(now, Duration::ZERO);
    assert_eq!(
        probe.service.sessions[&id].host.start_retry,
        Some(1),
        "a slow poll must not spend two retry attempts"
    );
    drop(guard);
    probe.service.tick_startups(now);
    probe.service.drain(Duration::from_secs(1));
    assert_eq!(
        probe.jobs.lock().unwrap().len(),
        2,
        "one start and one poll"
    );
    assert_eq!(probe.service.sessions[&id].host.start_retry, None);
}

#[test]
fn nonempty_poll_wakes_the_ui_and_reports_work() {
    let mut probe = Harness::new();
    let wake_count = Arc::new(AtomicUsize::new(0));
    let wake = Arc::clone(&wake_count);
    probe.service.set_worker_wake(Arc::new(move || {
        wake.fetch_add(1, Ordering::SeqCst);
    }));
    probe.service.request_poll();
    probe
        .service
        .test_runtime()
        .lock()
        .unwrap()
        .queue_poll(vec![RuntimeEvent {
            observation: octarium_agent_protocol::AgentObservation::synthetic(),
            session_id: SessionId::new("unopened"),
            generation: 1,
            kind: RuntimeEventKind::Stderr("queued".into()),
        }]);
    probe.run_jobs();
    assert_eq!(wake_count.load(Ordering::SeqCst), 1);
    let result = probe.service.drain(Duration::from_secs(10));
    assert_eq!(result.processed, 1);
    assert!(result.needs_frame);
}

#[test]
fn event_after_empty_poll_wakes_one_frame_and_projects_only_matching_generation() {
    let mut probe = Harness::new();
    let id = SessionId::new("session-1");
    let mut resource = attached(&mut probe, &id);
    let generation = probe.service.generation(&id).unwrap();
    let (wake_tx, wake_rx) = std::sync::mpsc::sync_channel(1);
    probe.service.set_worker_wake(Arc::new(move || {
        let _ = wake_tx.try_send(());
    }));
    assert!(probe.service.request_poll());
    assert!(probe.run_next_job(), "the first poll runs on the worker");
    assert!(probe.service.receive_poll_batch().is_some());
    assert_eq!(wake_rx.try_recv(), Ok(()), "empty completion wakes once");
    assert!(wake_rx.try_recv().is_err());
    {
        let runtime = probe.service.test_runtime();
        let mut runtime = runtime.lock().unwrap();
        runtime.queue_poll(vec![
            diagnostic(&id, generation - 1, "stale event"),
            diagnostic(&id, generation, "late event"),
        ]);
        // Both actual producer notifications share the capacity-one frame token.
        runtime.trigger_event_ready();
        runtime.trigger_event_ready();
    }
    assert_eq!(wake_rx.try_recv(), Ok(()));
    assert!(wake_rx.try_recv().is_err());
    assert!(probe.service.request_poll());
    assert!(probe.run_next_job());
    let result = probe.service.drain(Duration::from_secs(10));
    route_pending(&mut probe, &mut resource);
    probe.service.request_poll();
    assert_eq!(result.processed, 2);
    let diagnostics = diagnostics(&resource);
    assert_eq!(
        diagnostics
            .iter()
            .filter(|d| d.contains("late event"))
            .count(),
        1
    );
    assert!(!diagnostics.iter().any(|d| d.contains("stale event")));
    assert!(probe.service.poll_in_flight, "the next frame polls again");
}

#[test]
fn enqueue_during_empty_poll_rearms_after_an_early_frame() {
    let mut probe = Harness::new();
    let id = SessionId::new("session-1");
    let mut resource = attached(&mut probe, &id);
    let generation = probe.service.generation(&id).unwrap();
    let (wake_tx, wake_rx) = std::sync::mpsc::sync_channel(1);
    probe.service.set_worker_wake(Arc::new(move || {
        let _ = wake_tx.try_send(());
    }));
    assert!(probe.service.request_poll());
    // Hold the actual empty result before intake. Unlike the old manually
    // injected tuple, this keeps its original registered producer and epoch.
    probe
        .run_next_job()
        .then_some(())
        .expect("actual empty poll worker");
    let empty = probe
        .service
        .poll_rx
        .try_recv()
        .expect("held actual empty result");
    let callback = {
        let runtime = probe.service.test_runtime();
        let mut runtime = runtime.lock().unwrap();
        runtime.queue_poll(vec![diagnostic(&id, generation, "raced event")]);
        runtime.trigger_event_ready();
        runtime.event_ready_wake.clone().unwrap()
    };
    assert_eq!(wake_rx.try_recv(), Ok(()));
    // Producer callbacks never borrow the service; repeated notifications
    // still coalesce while its unique mutable reference is held.
    let held_service = &mut probe.service;
    callback();
    callback();
    let _ = held_service;
    assert_eq!(wake_rx.try_recv(), Ok(()));
    assert!(wake_rx.try_recv().is_err());
    probe.service.poll_tx.send(empty).unwrap();
    let result = probe.service.drain(Duration::from_secs(10));
    assert_eq!(result.processed, 0);
    assert!(result.poll_scheduled, "late enqueue re-arms an empty poll");
    assert!(probe.run_next_job());
    let result = probe.service.drain(Duration::from_secs(10));
    route_pending(&mut probe, &mut resource);
    assert_eq!(result.processed, 1);
    assert_eq!(
        diagnostics(&resource)
            .iter()
            .filter(|d| d.contains("raced event"))
            .count(),
        1
    );
}
