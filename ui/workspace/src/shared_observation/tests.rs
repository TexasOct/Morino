use octarium_api::BackendId;
use octarium_domain::workspace::WorkspaceId;

use super::*;

struct Observation(Option<Lease<Self>>);

#[tokio::test(flavor = "current_thread")]
async fn same_key_acquire_waits_for_the_original_release_acknowledgement() {
    let runtime = Handle::current();
    let owner = SharedObservations::default();
    let key = WorkspaceKey {
        backend: BackendId::parse("shared-workspace").unwrap(),
        workspace: WorkspaceId::new(),
    };
    let first = owner
        .open(
            &runtime,
            key.clone(),
            async { Ok::<_, ()>(()) },
            |_, _| Ok(()),
            |(), lease| async { Ok(Arc::new(Observation(Some(lease)))) },
        )
        .await
        .unwrap();
    let retained = owner
        .open(
            &runtime,
            key.clone(),
            async { Ok(()) },
            |_, _| Ok::<_, ()>(()),
            |(), _| async { panic!("retained observation acquired twice") },
        )
        .await
        .unwrap();
    assert!(Arc::ptr_eq(&first, &retained));
    drop(retained);

    let lease = Arc::try_unwrap(first).ok().unwrap().0.unwrap();
    let (acknowledge, ack) = oneshot::channel();
    lease.release(&runtime, async {}, async { ack.await.unwrap() });

    let (resolved, resolution) = oneshot::channel();
    let (acquired, mut acquisition) = oneshot::channel();
    let reopening = runtime.spawn(async move {
        owner
            .open(
                &Handle::current(),
                key,
                async {
                    resolved.send(()).unwrap();
                    Ok(())
                },
                |_, _| Ok::<_, ()>(()),
                |(), lease| async {
                    acquired.send(()).unwrap();
                    Ok(Arc::new(Observation(Some(lease))))
                },
            )
            .await
            .unwrap()
    });
    resolution.await.unwrap();
    assert!(matches!(
        acquisition.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    ));
    acknowledge.send(()).unwrap();
    acquisition.await.unwrap();
    reopening.await.unwrap();
}
