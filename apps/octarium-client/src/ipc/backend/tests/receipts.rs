//! Real socket and reader, scripted peer. This checks the transport boundary,
//! not the session scheduler or the daemon's execution of the commands.
use std::{sync::mpsc, time::Duration};

use octarium_wire::catalog::{OPERATION_COMMAND, WireCommandResult};
use serde_json::json;

use crate::ipc::backend::permission_tests::{pair, reply, request};

#[test]
fn held_original_receipt_allows_another_command_to_complete_on_the_same_socket() {
    let (release, held) = mpsc::channel();
    let (client, peer) = pair(move |mut lane, link| {
        let a = request(&mut lane, &link);
        let b = request(&mut lane, &link);
        assert_eq!((a.id.sequence, b.id.sequence), (41, 42));
        assert_eq!(a.name.as_str(), OPERATION_COMMAND);
        assert_eq!(b.name, a.name);
        reply(&mut lane, &link, b, json!({"kind":"applied", "revision":2}));
        held.recv_timeout(Duration::from_secs(5)).unwrap();
        reply(&mut lane, &link, a, json!({"kind":"applied", "revision":1}));
    });
    let a = client
        .start_call_at(41, OPERATION_COMMAND, json!({}), None)
        .unwrap();
    let b = client
        .call_at::<WireCommandResult>(42, OPERATION_COMMAND, json!({}))
        .unwrap();
    assert!(matches!(b, WireCommandResult::Applied { revision: 2 }));
    release.send(()).unwrap();
    assert!(matches!(
        a.wait(&client).unwrap(),
        WireCommandResult::Applied { revision: 1 }
    ));
    peer.join().unwrap();
}

#[test]
fn dropping_a_written_receipt_neither_cancels_nor_replays_the_command() {
    let (client, peer) = pair(move |mut lane, link| {
        let a = request(&mut lane, &link);
        let b = request(&mut lane, &link);
        assert_eq!((a.id.sequence, b.id.sequence), (51, 52));
        assert_eq!(b.name.as_str(), OPERATION_COMMAND);
        reply(&mut lane, &link, a, json!({"kind":"applied", "revision":1}));
        reply(&mut lane, &link, b, json!({"kind":"applied", "revision":2}));
    });
    let a = client
        .start_call_at(51, OPERATION_COMMAND, json!({}), None)
        .unwrap();
    drop(a);
    let b = client
        .call_at::<WireCommandResult>(52, OPERATION_COMMAND, json!({}))
        .unwrap();
    assert!(matches!(b, WireCommandResult::Applied { revision: 2 }));
    peer.join().unwrap();
}
