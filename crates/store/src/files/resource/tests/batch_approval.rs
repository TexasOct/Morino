use super::super::FileResourceState;
use octarium_domain::files::resource::BatchApproval;

#[test]
fn approval_rejects_any_new_edit_revision_even_after_undo() {
    assert!(BatchApproval::Discard(7).valid(7, &FileResourceState::Dirty));
    assert!(!BatchApproval::Discard(7).valid(8, &FileResourceState::Clean));
    assert!(!BatchApproval::Saved(7).valid(8, &FileResourceState::Clean));
    assert!(!BatchApproval::AutoClean(7).valid(7, &FileResourceState::Dirty));
    assert!(!BatchApproval::Discard(7).valid(7, &FileResourceState::Saving { generation: 3 }));
}
