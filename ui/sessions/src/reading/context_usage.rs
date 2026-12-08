//! Read-only composer telemetry, projected from the admitted detail lane.
use octarium_api::{commands::ModelChoice, snapshots::SessionSnapshot};
use octarium_domain::session::usage::TokenUsage;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TokenBreakdown {
    pub input: u64,
    pub cached_input: u64,
    pub cache_write_input: u64,
    pub output: u64,
    pub reasoning_output: u64,
    pub total: u64,
}

impl From<&TokenUsage> for TokenBreakdown {
    fn from(usage: &TokenUsage) -> Self {
        Self {
            input: usage.input,
            cached_input: usage.cached_input,
            cache_write_input: usage.cache_write_input,
            output: usage.output,
            reasoning_output: usage.reasoning_output,
            total: usage.total,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContextUsage {
    pub used: Option<u64>,
    pub window: Option<u64>,
    pub last: Option<TokenBreakdown>,
    pub total: Option<TokenBreakdown>,
}

impl ContextUsage {
    pub(crate) fn project(control: &SessionSnapshot, detail: &SessionSnapshot) -> Option<Self> {
        let incarnation =
            |snapshot: &SessionSnapshot| snapshot.opening.as_ref().map(|o| o.incarnation);
        if control.key != detail.key
            || control.generation != detail.generation
            || incarnation(control) != incarnation(detail)
            || control.summary.session_file != detail.summary.session_file
        {
            return None;
        }
        let conversation = &detail.conversation;
        let usage = conversation.usage.as_ref();
        let counters = usage.filter(|usage| usage.counters_available != Some(false));
        let used = conversation
            .context_tokens
            .or_else(|| usage.and_then(|usage| usage.context_tokens));
        // Only pair runtime capacity with its own occupancy sample. Pi's message
        // count has no reported window; use exact observed-model metadata then.
        let sample =
            usage.filter(|usage| usage.context_tokens.is_some() && usage.context_tokens == used);
        let settings = &control.settings;
        let selected = settings.displayed();
        let selected_id = selected.and_then(|selection| selection.model.as_ref());
        let (provider, model) = if let Some(sample) = sample {
            (sample.provider.as_deref(), sample.model.as_deref())
        } else {
            (
                conversation.current_provider.as_deref(),
                conversation.current_model.as_deref(),
            )
        };
        let matches = selected_id.is_none_or(|id| {
            provider.is_none_or(|provider| provider == id.provider)
                && model.is_none_or(|model| model == id.id)
        });
        let window = (matches && used.is_some())
            .then(|| {
                sample
                    .and_then(|sample| sample.context_window)
                    .filter(|window| *window > 0)
                    .or_else(|| {
                        let identity = ModelChoice::new(provider?, model?);
                        selected
                            .and_then(|selection| selection.selected_model.as_ref())
                            .filter(|model| model.identity == identity)
                            .and_then(|model| model.context_window)
                            .filter(|window| *window > 0)
                            .or_else(|| {
                                settings
                                    .model_option(&identity)
                                    .and_then(|model| model.context_window)
                                    .filter(|window| *window > 0)
                            })
                    })
            })
            .flatten();
        if used.is_none() && counters.is_none() {
            return None;
        }
        Some(Self {
            used,
            window,
            last: counters.map(|usage| TokenBreakdown::from(&usage.last)),
            total: counters.map(|usage| TokenBreakdown::from(&usage.total)),
        })
    }
}
