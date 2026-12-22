//! Small factual summaries derived from displayed operations, not their prose
//! or raw envelopes. Activity-only updates replace one cached contribution.
use std::collections::{BTreeMap, HashMap};

use crate::{
    domain::ActivityState,
    i18n::message::{MessageId, UiValue},
    locale::SessionLocale,
    presentation::{DisplayBody, DisplayRow, InformationKind},
};

#[derive(Clone, Copy)]
enum Action {
    Read,
    Edit,
    Write,
    Search,
    Command,
    Agent,
    Think,
    Review,
    Other,
}

impl Action {
    const ALL: [Self; 9] = [
        Self::Read,
        Self::Edit,
        Self::Write,
        Self::Search,
        Self::Command,
        Self::Agent,
        Self::Think,
        Self::Review,
        Self::Other,
    ];

    fn count_label(self) -> MessageId {
        match self {
            Self::Read => MessageId::SessionActionsReads,
            Self::Edit => MessageId::SessionActionsEdits,
            Self::Write => MessageId::SessionActionsWrites,
            Self::Search => MessageId::SessionActionsSearches,
            Self::Command => MessageId::SessionActionsCommands,
            Self::Agent => MessageId::SessionActionsAgents,
            Self::Think => MessageId::SessionActionsThoughts,
            Self::Review => MessageId::SessionActionsReviews,
            Self::Other => MessageId::SessionActionsRecords,
        }
    }
}

pub(super) fn is_operation(row: &DisplayRow) -> bool {
    matches!(&row.body, DisplayBody::Information(info) if matches!(info.kind,
        InformationKind::Tool | InformationKind::Terminal | InformationKind::Thinking
        | InformationKind::ExecutionCode | InformationKind::CodePreview))
}

#[derive(Default)]
pub(crate) struct Summary {
    counts: [usize; 9],
    entries: HashMap<usize, Action>,
    active: BTreeMap<usize, ActivityState>,
}

impl Summary {
    pub(crate) fn update(&mut self, index: usize, row: &DisplayRow) {
        if !is_operation(row) {
            return;
        }
        let DisplayBody::Information(info) = &row.body else {
            return;
        };
        let action = match info.kind {
            InformationKind::Terminal => Action::Command,
            InformationKind::Thinking => Action::Think,
            InformationKind::Tool => match info.summary.category {
                octarium_domain::session::tool::ToolCategory::Read => Action::Read,
                octarium_domain::session::tool::ToolCategory::Write => Action::Write,
                octarium_domain::session::tool::ToolCategory::Edit => Action::Edit,
                octarium_domain::session::tool::ToolCategory::Search => Action::Search,
                octarium_domain::session::tool::ToolCategory::Execute => Action::Command,
                octarium_domain::session::tool::ToolCategory::Delegate => Action::Agent,
                octarium_domain::session::tool::ToolCategory::Review => Action::Review,
                _ => Action::Other,
            },
            _ => Action::Other,
        };
        let active = match info.state {
            Some(
                state @ (ActivityState::Running
                | ActivityState::Queued
                | ActivityState::WaitingForInput),
            ) => Some(state),
            _ => None,
        };
        if let Some(old) = self.entries.insert(index, action) {
            self.counts[old as usize] -= 1;
        }
        self.counts[action as usize] += 1;
        if let Some(state) = active {
            self.active.insert(index, state);
        } else {
            self.active.remove(&index);
        }
    }

    pub(crate) fn commands_only(&self) -> bool {
        !self.entries.is_empty() && self.counts[Action::Command as usize] == self.entries.len()
    }

    pub(crate) fn is_active(&self) -> bool {
        !self.active.is_empty()
    }

    pub(crate) fn text(&self, locale: &SessionLocale) -> String {
        let mut actions = Action::ALL
            .into_iter()
            .filter(|action| !matches!(action, Action::Other) && self.counts[*action as usize] > 0)
            .collect::<Vec<_>>();
        actions.sort_by_key(|action| std::cmp::Reverse(self.counts[*action as usize]));
        let format_count =
            |label, count| locale.tr(label, &[("count", UiValue::Unsigned(count as u64))]);
        let parts = actions
            .iter()
            .take(3)
            .map(|action| format_count(action.count_label(), self.counts[*action as usize]))
            .collect::<Vec<_>>();
        let remaining = &actions[actions.len().min(3)..];
        let other = self.counts[Action::Other as usize]
            + remaining
                .iter()
                .map(|action| self.counts[*action as usize])
                .sum::<usize>();
        let summary = parts.join(&locale.text(MessageId::SessionActionsSeparator));
        if other > 0 {
            let label = if remaining
                .iter()
                .any(|action| matches!(action, Action::Think))
            {
                MessageId::SessionActionsOtherOperations
            } else {
                Action::Other.count_label()
            };
            let other = format_count(label, other);
            if parts.is_empty() {
                return other;
            }
            return locale.tr(
                MessageId::SessionActionsMore,
                &[
                    ("summary", UiValue::Text(summary)),
                    ("other", UiValue::Text(other)),
                ],
            );
        }
        if parts.is_empty() {
            return locale.text(MessageId::SessionActionsWorking);
        }
        summary
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use octarium_domain::settings::locale::SupportedLocale;

    #[test]
    fn ranks_three_actions_and_counts_the_remainder() {
        let summary = Summary {
            counts: [3, 1, 0, 1, 5, 2, 0, 0, 0],
            ..Default::default()
        };
        assert_eq!(
            summary.text(&SessionLocale::new(SupportedLocale::EnUs)),
            "Ran 5 commands, Read 3 files, Called 2 agents, and Used 2 other tools",
        );
        assert_eq!(
            summary.text(&SessionLocale::new(SupportedLocale::ZhCn)),
            "运行了 5 次命令，读取了 3 次文件，调用了 2 次代理，并使用了 2 次其他工具",
        );
    }
}
