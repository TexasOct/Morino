use nsh_core::element::reactive::{Runtime, create_root};

use super::*;

#[test]
fn first_prompt_wins_and_its_callback_can_open_the_next_prompt() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, ()) = create_root(|| {
        let close = Rc::new(WindowClose::default());
        let confirm = || CloseKind::Confirm(ClosePrompt::default());
        let cancelled = Rc::new(Cell::new(0));
        close.request(
            confirm(),
            Rc::new({
                let close = close.clone();
                let cancelled = cancelled.clone();
                move || {
                    assert!(close.pending().get_untracked().is_none());
                    close.request(
                        confirm(),
                        Rc::new(|| panic!("the second prompt must be cancelled")),
                        Rc::new({
                            let cancelled = cancelled.clone();
                            move || cancelled.set(cancelled.get() + 1)
                        }),
                    );
                }
            }),
            Rc::new(|| panic!("the first prompt must be confirmed")),
        );
        let first_id = close.pending().get_untracked().unwrap().id;
        close.request(
            confirm(),
            Rc::new(|| panic!("the duplicate must not replace the first prompt")),
            Rc::new(|| panic!("the duplicate must not be cancelled")),
        );
        close.confirm();
        let next_id = close.pending().get_untracked().unwrap().id;
        assert_ne!(first_id, next_id);
        close.cancel();
        close.cancel();
        close.confirm();
        assert_eq!(cancelled.get(), 1);
        assert!(close.pending().get_untracked().is_none());
    });
    owner.dispose();
}
