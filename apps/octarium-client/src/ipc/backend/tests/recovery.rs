use std::{
    num::NonZeroUsize,
    sync::{atomic::AtomicBool, mpsc},
    time::{Duration, Instant},
};

use octarium_api::{
    BackendId, QueueRecoveryConsumer, ServiceId, SessionKey, identity::RuntimeLease,
};
use octarium_domain::{SessionId, workspace::WorkspaceId};
use octarium_transport::{Transport, TransportError};
use octarium_wire::{
    ids::WireWorkspaceKey,
    lifecycle::{
        OPERATION_RECOVERY_ACQUIRE, OPERATION_RECOVERY_RELEASE, WireRecoveryGrant,
        WireRecoveryReleased,
    },
};

use super::{
    super::permissions::tests::{pair, reply, request, workspace},
    *,
};

fn service() -> ServiceId {
    ServiceId {
        backend: BackendId::parse("local").unwrap(),
        epoch: 7,
    }
}

fn scope() -> WorkspaceKey {
    WorkspaceKey {
        backend: BackendId::parse("local").unwrap(),
        workspace: WorkspaceId::parse("permissions").unwrap(),
    }
}

type CommandChannel<F> = (
    F,
    octarium_api::requests::RequestReceiver<QueuedCommand, CommandResult>,
);

fn commands() -> CommandChannel<
    impl Fn(QueuedCommand) -> Result<RequestHandle<CommandResult>, BackendError> + Clone,
> {
    let (queue, receiver) =
        octarium_api::requests::RequestQueue::bounded(service(), NonZeroUsize::new(1).unwrap());
    (move |command| queue.submit(command), receiver)
}

fn grant(
    lane: &mut octarium_transport::UnixTransport,
    session: &octarium_transport::Session,
    id: u64,
) {
    let acquire = request(lane, session);
    assert_eq!(acquire.name.as_str(), OPERATION_RECOVERY_ACQUIRE);
    reply(
        lane,
        session,
        acquire,
        serde_json::json!(WireRecoveryGrant {
            grant: id,
            workspace: workspace()
        }),
    );
}

fn claim_command(scope: &WorkspaceKey) -> Command {
    let service = service();
    Command::ClaimQueueRecovery {
        key: octarium_api::commands::QueueRecoveryKey {
            operation: octarium_api::RequestId {
                service: service.clone(),
                sequence: 5,
            },
            lease: RuntimeLease {
                service,
                session: SessionKey {
                    workspace: scope.clone(),
                    session: SessionId::new("recovery"),
                },
                generation: 1,
            },
        },
    }
}

fn wait_admission(
    consumer: &QueueRecoveryConsumer,
    command: &Command,
) -> Result<octarium_api::RequestHandle<CommandResult>, BackendError> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match consumer.command(command.clone()) {
            Err(error) if error.code == ErrorCode::Busy => {}
            result => return result,
        }
        assert!(
            Instant::now() < deadline,
            "recovery registration did not finish"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn final_drop_uses_the_control_lane_even_when_business_admission_is_full() {
    let (released, release_seen) = mpsc::sync_channel(1);
    let (queued, acquire_queued) = mpsc::sync_channel(1);
    let (client, server) = pair(move |mut lane, session| {
        grant(&mut lane, &session, 11);
        let release = request(&mut lane, &session);
        assert_eq!(release.name.as_str(), OPERATION_RECOVERY_RELEASE);
        assert_eq!(release.arguments["grant"], 11);
        released.send(()).unwrap();
        acquire_queued.recv().unwrap();
        assert!(
            matches!(
                lane.receive_timeout(Duration::from_millis(100)),
                Err(TransportError::Timeout)
            ),
            "replacement cannot overtake withdrawal ACK"
        );
        reply(
            &mut lane,
            &session,
            release,
            serde_json::json!(WireRecoveryReleased { grant: 11 }),
        );
        grant(&mut lane, &session, 12);
        let release = request(&mut lane, &session);
        assert_eq!(release.arguments["grant"], 12);
        reply(
            &mut lane,
            &session,
            release,
            serde_json::json!(WireRecoveryReleased { grant: 12 }),
        );
    });
    let scope = scope();
    let recoveries = Arc::new(Recoveries::start(
        client.requests.clone(),
        scope.clone(),
        request_failed,
    ));
    let (queue, receiver) = commands();
    let stop = Arc::new(AtomicBool::new(false));
    let first = recoveries
        .acquire(&scope, queue.clone(), stop.clone())
        .unwrap();
    let command = claim_command(&scope);
    let _request = wait_admission(&first, &command).unwrap();
    assert!(
        matches!(first.command(command.clone()), Err(error) if error.code == ErrorCode::QueueFull)
    );
    drop(first);
    release_seen.recv_timeout(Duration::from_secs(5)).unwrap();
    // Returning a placeholder must not wait for the withheld release ACK.
    let replacement = recoveries.acquire(&scope, queue, stop).unwrap();
    assert!(
        matches!(replacement.command(command.clone()), Err(error) if error.code == ErrorCode::Busy)
    );
    queued.send(()).unwrap();
    let old = receiver.try_recv().unwrap();
    assert_eq!(
        old.payload.recovery_grant,
        Some(11),
        "queued work never borrows replacement custody"
    );
    let _request = wait_admission(&replacement, &command).unwrap();
    assert_eq!(
        receiver.try_recv().unwrap().payload.recovery_grant,
        Some(12)
    );
    drop(replacement);
    server.join().unwrap();
    client.disconnect("test complete");
}

#[test]
fn drop_during_registration_withdraws_before_a_replacement_can_acquire() {
    let (seen, started) = mpsc::sync_channel(1);
    let (finish, released) = mpsc::sync_channel(1);
    let (client, server) = pair(move |mut lane, session| {
        let acquire = request(&mut lane, &session);
        assert_eq!(acquire.name.as_str(), OPERATION_RECOVERY_ACQUIRE);
        seen.send(()).unwrap();
        released.recv().unwrap();
        reply(
            &mut lane,
            &session,
            acquire,
            serde_json::json!(WireRecoveryGrant {
                grant: 21,
                workspace: workspace()
            }),
        );
        let release = request(&mut lane, &session);
        assert_eq!(release.name.as_str(), OPERATION_RECOVERY_RELEASE);
        assert_eq!(release.arguments["grant"], 21);
        assert!(
            matches!(
                lane.receive_timeout(Duration::from_millis(100)),
                Err(TransportError::Timeout)
            ),
            "replacement cannot overtake a dropped pending registration's release ACK"
        );
        reply(
            &mut lane,
            &session,
            release,
            serde_json::json!(WireRecoveryReleased { grant: 21 }),
        );
        grant(&mut lane, &session, 22);
        let release = request(&mut lane, &session);
        assert_eq!(release.arguments["grant"], 22);
        reply(
            &mut lane,
            &session,
            release,
            serde_json::json!(WireRecoveryReleased { grant: 22 }),
        );
    });
    let scope = scope();
    let lane = Recoveries::start(client.requests.clone(), scope.clone(), request_failed);
    let (queue, receiver) = commands();
    let stop = Arc::new(AtomicBool::new(false));
    let first = lane.acquire(&scope, queue.clone(), stop.clone()).unwrap();
    started.recv_timeout(Duration::from_secs(5)).unwrap();
    let command = claim_command(&scope);
    assert!(matches!(first.command(command.clone()), Err(error) if error.code == ErrorCode::Busy));
    assert!(matches!(
        receiver.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    drop(first);
    let replacement = lane.acquire(&scope, queue, stop).unwrap();
    assert!(
        matches!(replacement.command(command.clone()), Err(error) if error.code == ErrorCode::Busy)
    );
    finish.send(()).unwrap();
    let _request = wait_admission(&replacement, &command).unwrap();
    assert_eq!(
        receiver.try_recv().unwrap().payload.recovery_grant,
        Some(22)
    );
    drop(replacement);
    server.join().unwrap();
    client.disconnect("test complete");
}

#[test]
fn mismatched_recovery_release_ack_closes_the_connection() {
    let (client, server) = pair(move |mut lane, session| {
        grant(&mut lane, &session, 1);
        let release = request(&mut lane, &session);
        reply(
            &mut lane,
            &session,
            release,
            serde_json::json!(WireRecoveryReleased { grant: 99 }),
        );
        assert!(matches!(lane.receive(), Err(TransportError::Closed)));
    });
    let scope = scope();
    let lane = Recoveries::start(client.requests.clone(), scope.clone(), request_failed);
    let (queue, _receiver) = commands();
    let consumer = lane
        .acquire(&scope, queue, Arc::new(AtomicBool::new(false)))
        .unwrap();
    let _request = wait_admission(&consumer, &claim_command(&scope)).unwrap();
    drop(consumer);
    server.join().unwrap();
    client.disconnect("test complete");
}

#[test]
fn invalid_recovery_registration_is_not_published() {
    let scope = scope();
    let foreign = WorkspaceKey {
        workspace: WorkspaceId::parse("other-workspace").unwrap(),
        backend: scope.backend.clone(),
    };
    for invalid in [
        WireRecoveryGrant {
            grant: 0,
            workspace: WireWorkspaceKey::from(&scope),
        },
        WireRecoveryGrant {
            grant: 31,
            workspace: WireWorkspaceKey::from(&foreign),
        },
    ] {
        let (client, server) = pair(move |mut lane, session| {
            let acquire = request(&mut lane, &session);
            assert_eq!(acquire.name.as_str(), OPERATION_RECOVERY_ACQUIRE);
            reply(&mut lane, &session, acquire, serde_json::json!(invalid));
            assert!(matches!(lane.receive(), Err(TransportError::Closed)));
        });
        let lane = Recoveries::start(client.requests.clone(), scope.clone(), request_failed);
        let (queue, _receiver) = commands();
        let consumer = lane
            .acquire(&scope, queue, Arc::new(AtomicBool::new(false)))
            .unwrap();
        assert!(
            matches!(wait_admission(&consumer, &claim_command(&scope)), Err(error) if error.code == ErrorCode::InvalidInput)
        );
        server.join().unwrap();
    }
}
