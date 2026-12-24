//! Mode-preserving local clear shared by both Alacritty projections.
use alacritty_terminal::{
    Term,
    event::EventListener,
    grid::Scroll,
    term::TermMode,
    vte::ansi::{ClearMode, Handler},
};

/// Leave a foreground application's alternate screen alone: its content and
/// the saved primary screen belong to the application until it switches back.
pub(crate) fn primary<T: EventListener>(term: &mut Term<T>) -> bool {
    if term.mode().contains(TermMode::ALT_SCREEN) {
        return false;
    }
    term.clear_screen(ClearMode::All);
    term.clear_screen(ClearMode::Saved);
    term.scroll_display(Scroll::Bottom);
    term.selection = None;
    true
}
