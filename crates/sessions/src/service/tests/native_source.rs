use octarium_agent_protocol::NativeSessionRef;

use super::*;

#[test]
fn native_source_confirmation_is_exact_generation_idempotent_and_conflict_safe() {
    let mut h = Harness::new();
    let id = SessionId::new("native-source");
    h.open(&id.0);
    let first = h._root.path().join("first.jsonl");
    h.service.test_runtime().lock().unwrap().native_file = Some(first.clone());
    let generation = h.run_start(&id);
    let second = h._root.path().join("second.jsonl");
    std::fs::write(&first, "fixture").unwrap();
    std::fs::write(&second, "fixture").unwrap();
    assert!(
        h.service
            .confirm_native_source(&id, generation + 1, &first)
            .is_err()
    );
    assert_eq!(
        h.service.sessions[&id].native,
        Some(NativeSessionRef::file(&first))
    );
    h.service
        .confirm_native_source(&id, generation, &first)
        .unwrap();
    h.service
        .confirm_native_source(&id, generation, &first)
        .unwrap();
    assert!(
        h.service
            .confirm_native_source(&id, generation, &second)
            .is_err()
    );
    assert_eq!(
        h.service.sessions[&id].native,
        Some(NativeSessionRef::file(&first))
    );
    #[cfg(unix)]
    {
        let alias = h._root.path().join("alias.jsonl");
        std::os::unix::fs::symlink(&first, &alias).unwrap();
        h.service
            .confirm_native_source(&id, generation, &alias)
            .unwrap();
        assert_eq!(
            h.service.sessions[&id].native,
            Some(NativeSessionRef::file(&first))
        );
    }
    h.service.quarantine(&id, generation);
    assert!(
        h.service
            .confirm_native_source(&id, generation, &second)
            .is_err()
    );
    assert_eq!(
        h.service.sessions[&id].native,
        Some(NativeSessionRef::file(&first))
    );
}
