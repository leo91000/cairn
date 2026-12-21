//! One clock per composer turn. Replay observes the same immutable event times
//! as the live writer, including text revisions coalesced out of the UI stream.
use super::{Card, Event, RECENT};
use crate::validation::text;
use cairn_contracts::{EventKind, TimelineContent, TurnTiming};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TurnClock {
    message: String,
    started: i64,
    activity: Option<i64>,
    plan: Option<i64>,
    // Position and first nonblank time. The reducer can subsequently mark a
    // short reply as a failure echo, so keep alternatives until it settles.
    replies: Vec<(i64, i64)>,
}

impl TurnClock {
    pub(super) fn observe(
        clock: &mut Option<Self>,
        event: Event<'_>,
        changed: &[(Option<Card>, Card)],
    ) {
        if event.attempt_marker()
            && let Some(message) = event.data()["turnMessageId"].as_str()
        {
            if clock
                .as_ref()
                .is_none_or(|current| current.message != message)
            {
                *clock = Some(Self {
                    message: message.to_owned(),
                    started: event.created_at,
                    activity: None,
                    plan: None,
                    replies: Vec::new(),
                });
            }
            return;
        }
        let Some(clock) = clock else { return };
        let item = event.item();
        // Startup can restore a missing summary at finishedAt. It is not a
        // new observation of agent activity or of the first text.
        if item["recovered"] == true {
            return;
        }

        let top_level = event.item_event() && text(item, "parent_id").is_empty();
        let kind = text(item, "type");
        if top_level && !kind.is_empty() {
            clock.activity.get_or_insert(event.created_at);
            if kind == "proposed_plan"
                && *event.kind == EventKind::ItemCompleted
                && text(item, "request_id") == clock.message
                && !text(item, "text").trim().is_empty()
            {
                clock.plan.get_or_insert(event.created_at);
            }
        }

        for (_, card) in changed {
            let TimelineContent::AgentMessage { echo, .. } = &card.content else {
                continue;
            };
            if *echo {
                clock
                    .replies
                    .retain(|(position, _)| *position != card.position);
            } else if top_level && card.source == event.id && kind == "agent_message" {
                if text(item, "text").trim().is_empty() {
                    clock
                        .replies
                        .retain(|(position, _)| *position != card.position);
                } else if clock.replies.len() <= RECENT
                    && !clock
                        .replies
                        .iter()
                        .any(|(position, _)| *position == card.position)
                {
                    clock.replies.push((card.position, event.created_at));
                }
            }
        }
    }

    pub(crate) fn finish(&self, message: &str, sent: i64, finished: i64) -> Option<TurnTiming> {
        if message != self.message || sent > self.started || self.started > finished {
            return None;
        }
        let since_start = |at: i64| {
            (self.started..=finished)
                .contains(&at)
                .then(|| self.started.abs_diff(at))
        };
        let first = self
            .replies
            .iter()
            .map(|(_, at)| *at)
            .chain(self.plan)
            .min();
        Some(TurnTiming {
            queue_ms: self.started.abs_diff(sent),
            first_activity_ms: self.activity.and_then(since_start),
            first_text_ms: first.and_then(since_start),
            execution_ms: self.started.abs_diff(finished),
            total_ms: sent.abs_diff(finished),
        })
    }
}
