//! Trusted native-response persistence, not an executor or native adapter test.
use octarium_api::{ServiceId, identity::RuntimeLease};

use super::*;
use crate::workspaces::{WorkspaceDispatchAdmission, WorkspaceNativeAckRecorder};

fn recording(
    adapter: &WorkspaceRegistryAdapter,
    record: &WorkspaceReservationRecord,
    epoch: u128,
    request_id: &str,
) -> WorkspaceNativeAckRecorder {
    let WorkspaceDispatchAdmission::Won(winner) = adapter.arm_workspace_dispatch(record).unwrap()
    else {
        panic!("only a newly persisted winner can own recording custody")
    };
    winner
        .with_current_member_recording(
            RuntimeLease {
                service: ServiceId {
                    backend: backend_id(),
                    epoch,
                },
                session: record.destination.clone(),
                generation: 7,
            },
            |_| Ok(request_id.to_owned()),
        )
        .unwrap()
}

#[test]
fn native_ack_transport_alone_never_records_and_historical_evidence_survives_removal() {
    let (_dir, adapter, paths, project) = setup("native-ack-history");
    let record = adapter
        .reserve_workspace_original(request(project, 0), &Policy)
        .unwrap();
    let recorder = recording(&adapter, &record, u128::MAX, "native-request");
    let dispatched = shard_bytes(&paths, "native-ack-history");
    assert!(
        adapter
            .workspace_native_ack(&record.original.client, &record.original.intent.operation)
            .unwrap()
            .is_none()
    );
    assert_eq!(shard_bytes(&paths, "native-ack-history"), dispatched);
    // Native acceptance may arrive before an unrelated live-resource removal.
    // Persisting that historical response must not require a new live lease.
    adapter
        .remove_workspace(&record.original.workspace)
        .unwrap();
    let before = read_state(&paths, "native-ack-history");
    let receipt = recorder.record(11).unwrap();
    receipt.validate_against(&record, &receipt.armed).unwrap();
    assert_eq!(receipt.revision, before.revision + 1);
    assert_eq!(receipt.historical_lease().service.epoch, u128::MAX);
    let bytes = shard_bytes(&paths, "native-ack-history");
    let json: serde_json::Value = serde_json::from_slice(&bytes.1).unwrap();
    assert_eq!(
        json["version"],
        crate::persistence::BACKEND_BINDINGS_SHARD_VERSION
    );
    assert_eq!(
        json["provisioningNativeAcks"][0]["service_epoch"],
        u128::MAX.to_string()
    );
    let state = read_state(&paths, "native-ack-history");
    assert_eq!(state.provisioning, before.provisioning);
    assert_eq!(state.provisioning_dispatch, before.provisioning_dispatch);
    assert_eq!(
        state.provisioning_native_acks,
        std::slice::from_ref(&receipt)
    );
    assert!(!state.workspaces.contains_key(&record.original.workspace));
    drop(adapter);
    let reopened =
        WorkspaceRegistryAdapter::open_published(paths.clone(), "native-ack-history", backend_id())
            .unwrap();
    assert_eq!(
        reopened
            .workspace_native_ack(&record.original.client, &record.original.intent.operation)
            .unwrap(),
        Some(receipt.clone())
    );
    assert!(
        reopened
            .workspace_native_ack(
                &WorkspaceProvisioningClient::parse("foreign").unwrap(),
                &record.original.intent.operation
            )
            .unwrap()
            .is_none()
    );
    // Identical trusted receipt recording is a no-write historical read; a
    // different response cannot overwrite the immutable original evidence.
    super::super::super::REGISTRY_WRITE_FAULT.with(|fault| fault.set(1));
    let duplicate = reopened
        .mutate(|state| {
            state.record_workspace_native_ack(
                &record,
                &receipt.armed,
                &receipt.historical_lease(),
                11,
                "native-request",
            )
        })
        .unwrap();
    assert_eq!(duplicate, receipt);
    super::super::super::REGISTRY_WRITE_FAULT.with(|fault| assert_eq!(fault.replace(0), 1));
    assert!(
        reopened
            .mutate(|state| state.record_workspace_native_ack(
                &record,
                &receipt.armed,
                &receipt.historical_lease(),
                11,
                "other-request"
            ))
            .is_err()
    );
    assert!(
        reopened
            .mutate(|state| state.mutate(|candidate| {
                candidate.provisioning_native_acks.clear();
                Ok(())
            }))
            .is_err()
    );
    assert_eq!(shard_bytes(&paths, "native-ack-history"), bytes);
    assert!(matches!(
        reopened.arm_workspace_dispatch(&record).unwrap(),
        WorkspaceDispatchAdmission::AlreadyArmed(_)
    ));
    assert_eq!(shard_bytes(&paths, "native-ack-history"), bytes);
}

#[test]
fn native_ack_lost_write_receipt_is_unknown_and_observation_never_replays() {
    for fault in [1, 2] {
        let (_dir, adapter, paths, project) = setup("native-ack-uncertain");
        let record = adapter
            .reserve_workspace_original(request(project, 0), &Policy)
            .unwrap();
        let recorder = recording(&adapter, &record, 9, "native-request");
        let before = shard_bytes(&paths, "native-ack-uncertain");
        super::super::super::REGISTRY_WRITE_FAULT.with(|value| value.set(fault));
        assert_eq!(recorder.record(4).unwrap_err().code, ErrorCode::WriteFailed);
        let observed = adapter
            .workspace_native_ack(&record.original.client, &record.original.intent.operation)
            .unwrap();
        assert_eq!(observed.is_some(), fault == 2);
        if fault == 1 {
            assert_eq!(shard_bytes(&paths, "native-ack-uncertain"), before);
        }
        drop(adapter);
        let reopened = WorkspaceRegistryAdapter::open_published(
            paths.clone(),
            "native-ack-uncertain",
            backend_id(),
        )
        .unwrap();
        let bytes = shard_bytes(&paths, "native-ack-uncertain");
        assert_eq!(
            reopened
                .workspace_native_ack(&record.original.client, &record.original.intent.operation)
                .unwrap(),
            observed
        );
        assert!(matches!(
            reopened.arm_workspace_dispatch(&record).unwrap(),
            WorkspaceDispatchAdmission::AlreadyArmed(_)
        ));
        assert_eq!(shard_bytes(&paths, "native-ack-uncertain"), bytes);
    }
}

#[test]
fn native_ack_invalid_correlation_or_stale_activation_cannot_publish() {
    for case in 0..3 {
        let (_dir, adapter, paths, project) = setup("native-ack-refusal");
        let record = adapter
            .reserve_workspace_original(request(project, 0), &Policy)
            .unwrap();
        let recorder = recording(&adapter, &record, 9, "native-request");
        let before = shard_bytes(&paths, "native-ack-refusal");
        let activation = fs::read(paths.activation_path()).unwrap();
        if case != 0 {
            let mut value: serde_json::Value = serde_json::from_slice(&activation).unwrap();
            if case == 1 {
                value["generation"] = "another-generation".into();
            } else {
                value["backendId"] = "another-backend".into();
            }
            fs::write(paths.activation_path(), serde_json::to_vec(&value).unwrap()).unwrap();
        }
        assert!(recorder.record(if case == 0 { 0 } else { 4 }).is_err());
        assert_eq!(shard_bytes(&paths, "native-ack-refusal"), before);
        fs::write(paths.activation_path(), activation).unwrap();
        assert!(
            adapter
                .workspace_native_ack(&record.original.client, &record.original.intent.operation)
                .unwrap()
                .is_none()
        );
    }
}

#[test]
fn native_ack_validation_is_strict_at_every_boundary() {
    let (_dir, adapter, paths, project) = setup("native-ack-v4");
    let record = adapter
        .reserve_workspace_original(request(project, 0), &Policy)
        .unwrap();
    let recorder = recording(&adapter, &record, u128::MAX, "native-request");
    let before = read_state(&paths, "native-ack-v4");
    assert!(
        adapter
            .workspace_native_ack(&record.original.client, &record.original.intent.operation)
            .unwrap()
            .is_none()
    );
    let receipt = recorder.record(4).unwrap();
    let current = read_state(&paths, "native-ack-v4");
    let bytes = serde_json::to_vec(&current).unwrap();
    assert_eq!(current.version, crate::persistence::BACKEND_STATE_VERSION);
    assert_eq!(current.revision, before.revision + 1);
    assert_eq!(current.provisioning, before.provisioning);
    assert_eq!(current.provisioning_dispatch, before.provisioning_dispatch);
    assert_eq!(current.session_read_cursors, before.session_read_cursors);
    assert_eq!(current.provisioning_native_acks, [receipt]);
    let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    for case in 0..15 {
        let mut bad = value.clone();
        match case {
            0 => {
                bad.as_object_mut()
                    .unwrap()
                    .remove("provisioningNativeAcks");
            }
            1 => bad["provisioningNativeAcks"] = serde_json::Value::Null,
            2 => bad["provisioningNativeAcks"][0]["unknown"] = true.into(),
            3 => bad["provisioningNativeAcks"][0]["armed"]["unknown"] = true.into(),
            4 => bad["provisioningNativeAcks"][0]["service_epoch"] = 9.into(),
            5 => bad["provisioningNativeAcks"][0]["service_epoch"] = "0".into(),
            6 => {
                bad["provisioningNativeAcks"][0]["service_epoch"] = format!("{}0", u128::MAX).into()
            }
            7 => bad["provisioningNativeAcks"][0]["generation"] = 0.into(),
            8 => bad["provisioningNativeAcks"][0]["opening_incarnation"] = 0.into(),
            9 => bad["provisioningNativeAcks"][0]["request_id"] = "bad\nrequest".into(),
            10 => bad["provisioningNativeAcks"][0]["revision"] = (current.revision + 1).into(),
            11 => bad["provisioningNativeAcks"][0]["backend"] = "foreign".into(),
            12 => bad["provisioningNativeAcks"][0]["session"] = "foreign".into(),
            13 => bad["provisioningNativeAcks"][0]["armed"]["reservation_revision"] = 0.into(),
            14 => {
                let receipt = bad["provisioningNativeAcks"][0].clone();
                bad["provisioningNativeAcks"]
                    .as_array_mut()
                    .unwrap()
                    .push(receipt);
            }
            _ => unreachable!(),
        }
        assert!(
            decode_backend_state(&serde_json::to_vec(&bad).unwrap()).is_err(),
            "case {case}"
        );
    }
    for version in 1..crate::persistence::BACKEND_STATE_VERSION {
        let mut mixed = value.clone();
        mixed["version"] = version.into();
        assert!(decode_backend_state(&serde_json::to_vec(&mixed).unwrap()).is_err());
    }
    for extra in [",\"version\":8}", ",\"provisioningNativeAcks\":[]}"] {
        let mut duplicate = serde_json::to_vec(&value).unwrap();
        duplicate.pop();
        duplicate.extend_from_slice(extra.as_bytes());
        assert!(decode_backend_state(&duplicate).is_err());
    }
}
