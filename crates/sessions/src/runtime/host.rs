//! Headless coordination state for one open session. The GPUI adapter owns the
//! resource entity and panel; this host owns request receipts and reservations.

use std::{collections::HashMap, time::Instant};

use octarium_domain::session::{DraftMode, PromptImage, presentation::ComposerMode};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AcceptedPrompt {
    pub request_id: String,
    pub text: String,
    pub images: Vec<PromptImage>,
    pub slot: DraftMode,
    pub queued: bool,
}

/// Only accepted transport commands enter this table. A prompt response is an
/// acceptance acknowledgement; the agent-settled event ends the turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingCommand {
    pub kind: String,
    pub cursor: bool,
    pub context: u64,
    pub deadline: Instant,
}

pub enum DeferredIntent {
    Prompt {
        text: String,
        images: Vec<PromptImage>,
        queue: bool,
        mode: ComposerMode,
    },
}

pub struct PendingIntent {
    pub intent: DeferredIntent,
    pub attempts: u8,
    pub version: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptReceipt {
    pub version: u64,
    pub text: String,
    pub images: Vec<PromptImage>,
    pub queue: bool,
    pub mode: ComposerMode,
    pub request_id: Option<String>,
}

/// The agent host supplies runtime generations. This owner only reserves and
/// checks them; it cannot spawn, poll, or stop a runtime.
pub struct SessionRuntimeHost<F> {
    pub settings_context: u64,
    pub pending_settings: Option<crate::resource::settings::SettingsIntent>,
    pub pending_settings_deadline: Option<Instant>,
    pub history_refresh: bool,
    pub pending: HashMap<String, PendingCommand>,
    /// Protects an admitted queue operation through its single absolute deadline.
    pub(crate) queue_control_deadline: Option<Instant>,
    pub abort_after_clear: Option<String>,
    pub recovering_history: bool,
    pub quarantined: Option<u64>,
    pub last_feedback: Option<F>,
    pub idle_since: Option<Instant>,
    pub idle_release_generation: Option<u64>,
    pub start_token: Option<u64>,
    pub start_deadline: Option<Instant>,
    pub start_retry: Option<u8>,
    pub next_prompt_version: u64,
    pub last_prompt_delivery: Option<PromptReceipt>,
    pub pending_prompt: Option<PendingIntent>,
    /// Retained until refusal, immediate acceptance, consumption, or correlated clear.
    pub accepted_prompts: Vec<AcceptedPrompt>,
    pub(crate) queue_ids: HashMap<String, std::num::NonZeroU64>,
    next_queue_id: u64,
}

impl<F> Default for SessionRuntimeHost<F> {
    fn default() -> Self {
        Self {
            settings_context: 0,
            pending_settings: None,
            pending_settings_deadline: None,
            history_refresh: false,
            pending: HashMap::new(),
            queue_control_deadline: None,
            abort_after_clear: None,
            recovering_history: false,
            quarantined: None,
            last_feedback: None,
            idle_since: None,
            idle_release_generation: None,
            start_token: None,
            start_deadline: None,
            start_retry: None,
            next_prompt_version: 0,
            last_prompt_delivery: None,
            pending_prompt: None,
            accepted_prompts: Vec::new(),
            queue_ids: HashMap::new(),
            next_queue_id: 0,
        }
    }
}

impl<F> SessionRuntimeHost<F> {
    pub fn retain_prompt(
        &mut self,
        request_id: String,
        text: String,
        images: Vec<PromptImage>,
        queue: bool,
        mode: ComposerMode,
    ) {
        if images.is_empty() && !queue {
            return;
        }
        self.next_queue_id = self
            .next_queue_id
            .checked_add(1)
            .expect("queue identity exhausted");
        self.queue_ids.insert(
            request_id.clone(),
            std::num::NonZeroU64::new(self.next_queue_id).expect("nonzero sequence"),
        );
        self.accepted_prompts.push(AcceptedPrompt {
            request_id,
            text,
            images,
            slot: match (queue, mode) {
                (false, _) => DraftMode::Prompt,
                (true, ComposerMode::Steer) => DraftMode::Steer,
                (true, ComposerMode::FollowUp) => DraftMode::FollowUp,
            },
            queued: false,
        });
    }

    pub(crate) fn rebind_queue_id(&mut self, request: &str, sequence: std::num::NonZeroU64) {
        *self
            .queue_ids
            .get_mut(request)
            .expect("retained replay receipt") = sequence;
    }

    /// Queue events contain only text, so they cannot retire attachment ownership.
    pub fn prompt_response(
        &mut self,
        request: &str,
        success: bool,
        queued: bool,
    ) -> Option<AcceptedPrompt> {
        let index = self
            .accepted_prompts
            .iter()
            .position(|p| p.request_id == request)?;
        if success && queued {
            self.accepted_prompts[index].queued = true;
            None
        } else {
            let payload = self.accepted_prompts.remove(index);
            self.queue_ids.remove(request);
            (!success).then_some(payload)
        }
    }

    pub fn matching_prompt_request(
        &self,
        message: &octarium_domain::session::message::NormalizedMessage,
    ) -> Option<String> {
        use octarium_domain::session::message::{ContentBlock, MessageRole};
        if message.role != MessageRole::User {
            return None;
        }
        let mut text = String::new();
        let mut images = Vec::new();
        for block in &message.blocks {
            match block {
                ContentBlock::Text(part) => text.push_str(part),
                ContentBlock::Image {
                    mime_type: Some(mime),
                    data: Some(data),
                } => {
                    images.push((mime.as_str(), data.as_str()));
                }
                // Incomplete images and unrecognized content cannot prove that
                // an exact accepted payload was consumed. Raw is evidence only.
                _ => return None,
            }
        }
        self.accepted_prompts
            .iter()
            .filter(|p| {
                p.text.trim() == text
                    && p.images.len() == images.len()
                    && p.images.iter().zip(&images).all(|(image, (mime, data))| {
                        &*image.data == *data && image.mime_type == *mime
                    })
                // Retain the established product ordering for equal queued
                // payloads; no native message schema participates in custody.
            })
            .min_by_key(|p| match p.slot {
                DraftMode::Prompt => 0,
                DraftMode::Steer => 1,
                DraftMode::FollowUp => 2,
            })
            .map(|p| p.request_id.clone())
    }

    pub fn consume_prompt_request(&mut self, request: &str) {
        self.accepted_prompts.retain(|p| p.request_id != request);
        self.queue_ids.remove(request);
    }

    pub fn cleared_images(
        &mut self,
        steering: &[String],
        follow_up: &[String],
    ) -> (Vec<PromptImage>, Vec<PromptImage>) {
        let mut steer = Vec::new();
        let mut follow = Vec::new();
        for (slot, texts, images) in [
            (DraftMode::Steer, steering, &mut steer),
            (DraftMode::FollowUp, follow_up, &mut follow),
        ] {
            for text in texts {
                if let Some(index) = self
                    .accepted_prompts
                    .iter()
                    .position(|p| p.queued && p.slot == slot && p.text.trim() == text)
                {
                    let p = self.accepted_prompts.remove(index);
                    self.queue_ids.remove(&p.request_id);
                    images.extend(p.images);
                }
            }
        }
        (steer, follow)
    }

    /// Exact sources are authoritative only after a complete ordered proof in
    /// both slots. Partial caption matches cannot identify duplicate payloads.
    pub fn cleared_payload(
        &mut self,
        steering: Vec<String>,
        follow_up: Vec<String>,
    ) -> octarium_api::QueuedText {
        let proven = [
            (DraftMode::Steer, &steering),
            (DraftMode::FollowUp, &follow_up),
        ]
        .iter()
        .all(|(slot, texts)| {
            let owned: Vec<_> = self
                .accepted_prompts
                .iter()
                .filter(|p| p.queued && p.slot == *slot)
                .collect();
            owned.len() == texts.len()
                && owned
                    .iter()
                    .zip(texts.iter())
                    .all(|(p, t)| p.text.trim() == t)
        });
        if !proven {
            let mut result = octarium_api::QueuedText::default();
            for (slot, returned, texts, images) in [
                (
                    DraftMode::Steer,
                    steering,
                    &mut result.steering,
                    &mut result.steering_images,
                ),
                (
                    DraftMode::FollowUp,
                    follow_up,
                    &mut result.follow_up,
                    &mut result.follow_up_images,
                ),
            ] {
                let mut recovered = HashMap::new();
                for text in returned {
                    if let Some(credit) = recovered.get_mut(&text)
                        && *credit > 0
                    {
                        *credit -= 1;
                        continue;
                    }
                    let mut matches = 0;
                    while let Some(index) = self
                        .accepted_prompts
                        .iter()
                        .position(|p| p.queued && p.slot == slot && p.text.trim() == text)
                    {
                        let p = self.accepted_prompts.remove(index);
                        self.queue_ids.remove(&p.request_id);
                        texts.push(p.text);
                        images.extend(p.images);
                        matches += 1;
                    }
                    if matches > 0 {
                        // Ambiguous originals may all be eligible, but each
                        // accounts for only one returned caption occurrence.
                        recovered.insert(text, matches - 1);
                    } else {
                        texts.push(text);
                    }
                }
            }
            return result;
        }
        let mut result = octarium_api::QueuedText::default();
        self.accepted_prompts.retain(|p| {
            if !p.queued {
                return true;
            }
            let (texts, images) = match p.slot {
                DraftMode::Steer => (&mut result.steering, &mut result.steering_images),
                DraftMode::FollowUp => (&mut result.follow_up, &mut result.follow_up_images),
                DraftMode::Prompt => return true,
            };
            texts.push(p.text.clone());
            images.extend(p.images.iter().cloned());
            false
        });
        self.queue_ids.retain(|request, _| {
            self.accepted_prompts
                .iter()
                .any(|p| &p.request_id == request)
        });
        result
    }

    /// Reserve a start once. Only its matching outcome may clear the slot.
    pub fn reserve_start(&mut self, token: u64, deadline: Instant) -> bool {
        if self.start_token.is_some() || self.quarantined.is_some() {
            return false;
        }
        self.start_retry = None;
        self.start_token = Some(token);
        self.start_deadline = Some(deadline);
        true
    }

    pub fn finish_start(&mut self, token: u64) -> bool {
        if self.start_token != Some(token) {
            return false;
        }
        self.start_token = None;
        self.start_deadline = None;
        true
    }

    /// A refusal never inserts a phantom request. Cursor metadata is captured
    /// from the exact accepted command, not inferred from the reply payload.
    pub fn accepted(&mut self, request_id: String, kind: String, cursor: bool) {
        if matches!(
            kind.as_str(),
            "prompt" | "bash" | "clear_queue" | "resume_queue" | "abort"
        ) {
            self.idle_since = None;
        }
        self.pending.insert(
            request_id,
            PendingCommand {
                kind,
                cursor,
                context: self.settings_context,
                deadline: Instant::now() + std::time::Duration::from_secs(30),
            },
        );
        self.last_feedback = None;
    }

    pub fn correlate(&mut self, request_id: &str) -> Option<PendingCommand> {
        self.pending.remove(request_id)
    }

    /// Only the captured generation can release quarantine; events from that
    /// generation remain blocked until its stop acknowledgement or exit.
    pub fn quarantine(&mut self, generation: u64) {
        self.quarantined = Some(generation);
        self.pending.clear();
    }

    pub fn clear_after_exit(&mut self) {
        self.accepted_prompts.clear();
        self.queue_ids.clear();
        self.pending_settings = None;
        self.pending_settings_deadline = None;
        self.history_refresh = false;
        self.pending.clear();
        self.queue_control_deadline = None;
        self.abort_after_clear = None;
        self.recovering_history = false;
        self.idle_since = None;
        self.idle_release_generation = None;
    }

    pub fn defer(&mut self, intent: DeferredIntent) {
        let slot = &mut self.pending_prompt;
        let same = match (slot.as_ref().map(|pending| &pending.intent), &intent) {
            (
                Some(DeferredIntent::Prompt {
                    text: old,
                    images: old_images,
                    queue: old_queue,
                    mode: old_mode,
                }),
                DeferredIntent::Prompt {
                    text,
                    images,
                    queue,
                    mode,
                },
            ) => old == text && old_images == images && old_queue == queue && old_mode == mode,
            _ => false,
        };
        if !same {
            self.next_prompt_version = self.next_prompt_version.wrapping_add(1).max(1);
            *slot = Some(PendingIntent {
                intent,
                attempts: 0,
                version: self.next_prompt_version,
            });
        }
        self.last_feedback = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    mod queue_items {
        use super::*;

        #[test]
        fn partial_clear_retains_foreign_caption_occurrences_equal_to_an_original() {
            let mut host = SessionRuntimeHost::<()>::default();
            host.retain_prompt(
                "one".into(),
                " exact \n".into(),
                vec![],
                true,
                ComposerMode::Steer,
            );
            assert!(host.prompt_response("one", true, true).is_none());
            let returned = host.cleared_payload(
                vec![
                    "exact".into(),
                    "exact".into(),
                    "foreign".into(),
                    "foreign".into(),
                ],
                vec![],
            );
            assert_eq!(
                returned.steering,
                [" exact \n", "exact", "foreign", "foreign"]
            );
            assert!(returned.steering_images.is_empty());
            assert!(host.accepted_prompts.is_empty());
        }

        #[test]
        fn text_only_queue_payload_has_receipt_identity_until_consumption() {
            let mut host = SessionRuntimeHost::<()>::default();
            host.retain_prompt(
                "one".into(),
                " same \n\t".into(),
                vec![],
                true,
                ComposerMode::FollowUp,
            );
            host.retain_prompt(
                "two".into(),
                " same \n\t".into(),
                vec![],
                true,
                ComposerMode::FollowUp,
            );
            assert!(host.prompt_response("foreign", true, true).is_none());
            assert!(host.prompt_response("one", true, true).is_none());
            assert!(host.prompt_response("two", true, true).is_none());
            assert_eq!(host.accepted_prompts.len(), 2);
            host.consume_prompt_request("one");
            assert_eq!(host.accepted_prompts.len(), 1);
            assert_eq!(host.accepted_prompts[0].request_id, "two");
            assert_eq!(host.accepted_prompts[0].text, " same \n\t");
            host.cleared_images(&[], &["same".into()]);
            assert!(host.accepted_prompts.is_empty());
        }

        #[test]
        fn text_only_refusal_returns_original_source_once_without_retaining_immediate_prompt() {
            let mut host = SessionRuntimeHost::<()>::default();
            host.retain_prompt(
                "immediate".into(),
                "plain".into(),
                vec![],
                false,
                ComposerMode::Steer,
            );
            assert!(host.accepted_prompts.is_empty());
            host.retain_prompt(
                "queued".into(),
                " \nexact\t".into(),
                vec![],
                true,
                ComposerMode::Steer,
            );
            assert_eq!(
                host.prompt_response("queued", false, false).unwrap().text,
                " \nexact\t"
            );
            assert!(host.prompt_response("queued", false, false).is_none());
        }
    }

    #[test]
    fn identical_queue_images_consume_steering_before_follow_up() {
        let image = PromptImage {
            mime_type: "image/png".into(),
            data: "YWJj".into(),
            display_name: None,
        };
        let mut host = SessionRuntimeHost::<()>::default();
        host.retain_prompt(
            "follow".into(),
            "same".into(),
            vec![image.clone()],
            true,
            ComposerMode::FollowUp,
        );
        host.retain_prompt(
            "steer".into(),
            "same".into(),
            vec![image.clone()],
            true,
            ComposerMode::Steer,
        );
        host.prompt_response("follow", true, true);
        host.prompt_response("steer", true, true);
        let message = octarium_domain::session::message::NormalizedMessage::new(
            octarium_domain::session::message::MessageRole::User,
            vec![
                octarium_domain::session::message::ContentBlock::Text("same".into()),
                octarium_domain::session::message::ContentBlock::Image {
                    mime_type: Some(image.mime_type.clone()),
                    data: Some(image.data.to_string()),
                },
            ],
            // Another adapter's native source need not have Pi's role/content shape.
            serde_json::json!({"speaker":"human","payload":"opaque-source"}),
        );
        let request = host.matching_prompt_request(&message).unwrap();
        assert_eq!(request, "steer");
        host.consume_prompt_request(&request);
        let returned = host.cleared_images(&[], &["same".into()]);
        assert!(returned.0.is_empty());
        assert_eq!(returned.1, vec![image]);
    }

    #[test]
    fn prompt_custody_uses_only_complete_normalized_user_payloads() {
        use octarium_domain::session::message::{ContentBlock, MessageRole, NormalizedMessage};
        let mut host = SessionRuntimeHost::<()>::default();
        host.retain_prompt(
            "accepted".into(),
            " same ".into(),
            Vec::new(),
            true,
            ComposerMode::Steer,
        );
        let forged_raw =
            serde_json::json!({"role":"user","content":[{"type":"text","text":"same"}]});
        for (role, blocks) in [
            (
                MessageRole::Assistant,
                vec![ContentBlock::Text("same".into())],
            ),
            (
                MessageRole::User,
                vec![ContentBlock::Text("different".into())],
            ),
            (
                MessageRole::User,
                vec![
                    ContentBlock::Text("same".into()),
                    ContentBlock::Unknown(serde_json::json!({"future":"attachment"}).into()),
                ],
            ),
            (
                MessageRole::User,
                vec![
                    ContentBlock::Text("same".into()),
                    ContentBlock::Image {
                        mime_type: Some("image/png".into()),
                        data: None,
                    },
                ],
            ),
        ] {
            let message = NormalizedMessage::new(role, blocks, forged_raw.clone());
            assert_eq!(host.matching_prompt_request(&message), None);
            assert_eq!(
                host.accepted_prompts.len(),
                1,
                "evidence cannot retire custody"
            );
        }
        let message = NormalizedMessage::new(
            MessageRole::User,
            vec![
                ContentBlock::Text("sa".into()),
                ContentBlock::Text("me".into()),
            ],
            serde_json::json!({"foreign":"schema"}),
        );
        assert_eq!(
            host.matching_prompt_request(&message).as_deref(),
            Some("accepted")
        );
        host.consume_prompt_request("accepted");
        assert!(host.accepted_prompts.is_empty());
    }

    #[test]
    fn accepted_requests_and_start_reservations_are_exact() {
        let mut host = SessionRuntimeHost::<()>::default();
        let now = Instant::now();
        assert!(host.reserve_start(4, now));
        assert!(!host.reserve_start(5, now));
        assert!(!host.finish_start(5));
        assert!(host.finish_start(4));
        assert!(host.correlate("unaccepted").is_none());
        host.accepted("id".into(), "get_entries".into(), true);
        assert!(host.correlate("id").unwrap().cursor);
        assert!(host.correlate("id").is_none());
        host.quarantine(4);
        assert!(!host.reserve_start(6, now));
    }

    #[test]
    fn exact_deferred_prompt_survives_duplicate_then_changes_version() {
        let mut host = SessionRuntimeHost::<()>::default();
        let prompt = |text: &str| DeferredIntent::Prompt {
            text: text.into(),
            images: Vec::new(),
            queue: false,
            mode: ComposerMode::Steer,
        };
        host.defer(prompt(" a "));
        let version = host.pending_prompt.as_ref().unwrap().version;
        host.defer(prompt(" a "));
        assert_eq!(host.pending_prompt.as_ref().unwrap().version, version);
        host.defer(prompt("a"));
        assert_ne!(host.pending_prompt.as_ref().unwrap().version, version);
    }
}
