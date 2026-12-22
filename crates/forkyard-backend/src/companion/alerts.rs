//! Convert live agent events into one notification per completion or new request.
use crate::companion::push::{AlertKind, PushNotification, PushService};
use crate::{controller::Controller, session_activity};
use forkyard_agents::AgentEventKind;
use forkyard_core::{SessionId, SessionKind};
use forkyard_protocol::activity::{self, Group};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub struct PushTracker {
    working: HashSet<SessionId>,
    pending: HashMap<SessionId, AlertKind>,
    attention: HashMap<SessionId, String>,
    initialized: bool,
    badge: Option<usize>,
}
impl PushTracker {
    pub fn event(&mut self, id: SessionId, kind: &AgentEventKind) {
        match kind {
            AgentEventKind::TurnStarted => {
                self.working.insert(id);
                self.pending.remove(&id);
            }
            AgentEventKind::TurnFinished { .. } if self.working.remove(&id) => {
                self.pending.insert(id, AlertKind::Finished);
            }
            AgentEventKind::Error { .. } => {
                self.working.remove(&id);
                self.pending.remove(&id);
            }
            _ => {}
        }
    }
    fn attention_changed(&mut self, current: HashMap<SessionId, String>) -> HashSet<SessionId> {
        let changed = if self.initialized {
            current
                .iter()
                .filter(|(id, value)| self.attention.get(id) != Some(value))
                .map(|(id, _)| *id)
                .collect()
        } else {
            HashSet::new()
        };
        self.initialized = true;
        self.attention = current;
        changed
    }
}
impl Controller {
    pub(crate) fn poll_push(&mut self) {
        self.push.poll();
        let badge = session_activity::waiting_count(self);
        let mut attention = HashMap::new();
        let mut kinds = HashMap::new();
        for session in self
            .workspace
            .sessions
            .iter()
            .filter(|s| activity::eligible(s))
        {
            let activity = session_activity::for_session(self, session);
            if activity.group != Group::Attention {
                continue;
            }
            let mut requests: Vec<String> = self
                .workspace
                .questions
                .iter()
                .filter(|q| q.from_session == session.id && q.is_pending())
                .map(|q| q.id.to_string())
                .collect();
            if let Some(chat) = self.runtime.chat_state(session.id) {
                requests.extend(
                    chat.requests
                        .iter()
                        .filter(|r| !r.responding)
                        .map(|r| format!("{}:{}", r.method, r.id)),
                );
            }
            requests.sort();
            // Starting or finishing work alongside the same async question is
            // not a new request for attention.
            let label = if requests.is_empty() {
                activity.label
            } else {
                "Pending requests"
            };
            let fingerprint = format!(
                "{}|{}|{}",
                label,
                requests.join(","),
                session.last_error.as_deref().unwrap_or("")
            );
            attention.insert(session.id, fingerprint);
            kinds.insert(
                session.id,
                if activity.label == "Needs attention" {
                    AlertKind::NeedsAttention
                } else {
                    AlertKind::NeedsInput
                },
            );
        }
        let changed = self.push_tracker.attention_changed(attention);
        for id in changed {
            self.push_tracker.pending.insert(id, kinds[&id]);
        }
        let pending = std::mem::take(&mut self.push_tracker.pending);
        for (id, kind) in pending {
            let Ok(session) = self.workspace.session(id) else {
                continue;
            };
            if !activity::eligible(session) || session.paused {
                continue;
            }
            let activity = session_activity::for_session(self, session);
            if (kind == AlertKind::Finished
                && matches!(activity.group, Group::Working | Group::Attention))
                || (kind != AlertKind::Finished && activity.group != Group::Attention)
            {
                continue;
            }
            self.push.notify(PushNotification {
                session_id: Some(id),
                title: session.title.clone(),
                kind: Some(kind),
                badge,
            });
        }
        if self.push_tracker.badge != Some(badge) {
            self.push_tracker.badge = Some(badge);
            self.push.notify(PushNotification {
                session_id: None,
                title: String::new(),
                kind: None,
                badge,
            });
        }
        let existing: HashSet<_> = self
            .workspace
            .sessions
            .iter()
            .filter(|s| s.kind == SessionKind::Agent && !s.is_archived())
            .map(|s| s.id)
            .collect();
        self.push_tracker.working.retain(|id| existing.contains(id));
    }
}

pub fn service(directory: &std::path::Path, wake: forkyard_protocol::Wake) -> PushService {
    PushService::new(directory, wake)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn completion_requires_a_live_start_and_is_not_repeated() {
        let mut tracker = PushTracker::default();
        let id = SessionId::new_v4();
        let done = AgentEventKind::TurnFinished { summary: None };
        tracker.event(id, &done);
        assert!(tracker.pending.is_empty());
        tracker.event(id, &AgentEventKind::TurnStarted);
        tracker.event(id, &done);
        assert_eq!(tracker.pending.remove(&id), Some(AlertKind::Finished));
        tracker.event(id, &done);
        assert!(tracker.pending.is_empty());
    }
    #[test]
    fn new_turn_suppresses_a_pending_completion_and_errors_do_not_say_finished() {
        let mut tracker = PushTracker::default();
        let id = SessionId::new_v4();
        tracker.event(id, &AgentEventKind::TurnStarted);
        tracker.event(id, &AgentEventKind::TurnFinished { summary: None });
        tracker.event(id, &AgentEventKind::TurnStarted);
        assert!(tracker.pending.is_empty());
        tracker.event(
            id,
            &AgentEventKind::Error {
                message: "failure".into(),
            },
        );
        tracker.event(id, &AgentEventKind::TurnFinished { summary: None });
        assert!(tracker.pending.is_empty());
    }
    #[test]
    fn existing_attention_is_silent_but_new_questions_notify_once() {
        let mut tracker = PushTracker::default();
        let id = SessionId::new_v4();
        let snapshot = HashMap::from([(id, "question-1".into())]);
        assert!(tracker.attention_changed(snapshot.clone()).is_empty());
        assert!(tracker.attention_changed(snapshot).is_empty());
        assert!(
            tracker
                .attention_changed(HashMap::from([(id, "question-2".into())]))
                .contains(&id)
        );
        tracker.attention_changed(HashMap::new());
        assert!(
            tracker
                .attention_changed(HashMap::from([(id, "question-3".into())]))
                .contains(&id)
        );
    }
}
