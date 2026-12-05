use super::*;

#[test]
fn outcome_detail_is_nonempty_and_truncated_at_a_character_boundary() {
    assert_eq!(bounded_detail("好".repeat(2000)).len(), 4095);
    assert!(!bounded_detail(String::new()).is_empty());
}

#[test]
fn stop_and_navigation_first_refuse_final_admission_and_exhaustion_never_wraps() {
    for stop in [false, true] {
        let fence = AdmissionFence::default();
        let admission = fence.admission().unwrap();
        // Force the vulnerable interleaving: the per-request token CAS won,
        // but the final shared fence CAS has not occurred yet.
        admission
            .state
            .compare_exchange(WAITING, ADMITTED, Ordering::AcqRel, Ordering::Acquire)
            .unwrap();
        if stop {
            fence.close();
        } else {
            fence.invalidate().unwrap();
        }
        let (original, generation) = admission.fence.as_ref().unwrap();
        assert!(
            original
                .0
                .compare_exchange(
                    *generation,
                    *generation,
                    Ordering::AcqRel,
                    Ordering::Acquire
                )
                .is_err()
        );
        let old = Admission {
            state: Arc::new(AtomicU8::new(WAITING)),
            fence: admission.fence.clone(),
        };
        assert_eq!(old.admit().unwrap_err().code, ErrorCode::StaleRevision);
        assert_eq!(old.state.load(Ordering::Acquire), WITHDRAWN);
        if stop {
            assert_eq!(
                fence.admission().err().unwrap().code,
                ErrorCode::StaleRevision
            );
        } else {
            fence.admission().unwrap().admit().unwrap();
        }
    }
    let fence = AdmissionFence::default();
    fence.0.store(u64::MAX - 1, Ordering::Release);
    let last = fence.admission().unwrap();
    fence.invalidate().unwrap();
    assert!(last.admit().is_err());
    assert!(fence.invalidate().is_err());
    assert!(fence.admission().is_err());
    assert_eq!(fence.0.load(Ordering::Acquire), u64::MAX);
}
