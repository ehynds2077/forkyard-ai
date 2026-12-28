use crate::shared::{controller::Controller, theme};
use eframe::egui;
use forkyard_core::{ProjectId, Session};
pub use forkyard_protocol::activity::dashboard_eligible;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Attention,
    Working,
    Ready,
    Offline,
    Paused,
    Archived,
}

impl Group {
    pub fn waiting_for_user(self) -> bool {
        matches!(self, Self::Attention | Self::Ready | Self::Offline)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Attention => "Needs attention",
            Self::Working => "Working",
            Self::Ready => "Ready for you",
            Self::Offline => "Disconnected",
            Self::Paused => "Paused",
            Self::Archived => "Archived",
        }
    }

    pub fn color(self) -> egui::Color32 {
        match self {
            Self::Attention => theme::wait(),
            Self::Working => theme::live(),
            Self::Ready => theme::orange(),
            Self::Offline | Self::Paused => theme::subtle(),
            Self::Archived => theme::edge(),
        }
    }
}

pub struct Activity {
    pub group: Group,
    pub working: bool,
    pub label: &'static str,
    pub detail: String,
    /// A stopped session the user has already looked at; nothing new.
    pub seen: bool,
}
impl Activity {
    /// Counted by the Dock and dashboard badges. A stopped session the user
    /// has already seen is not waiting for them.
    pub fn waiting_for_user(&self) -> bool {
        !self.working && !self.seen && self.group.waiting_for_user()
    }

    /// Whether looking at this session now should mark it as seen.
    pub fn unseen(&self) -> bool {
        self.group == Group::Ready && !self.working && !self.seen
    }

    /// A finished turn the user has already read. Pausing sets it aside.
    pub fn lounging(&self) -> bool {
        self.group == Group::Ready && !self.working && self.seen
    }

    /// Keep details such as "Ready to review" alongside the read state.
    pub fn status_label(&self) -> std::borrow::Cow<'static, str> {
        if self.lounging() {
            format!("Lounging · {}", self.label).into()
        } else {
            self.label.into()
        }
    }
}
pub fn eligible(session: &Session) -> bool {
    forkyard_protocol::activity::eligible(session)
}
pub fn for_session(controller: &Controller, session: &Session) -> Activity {
    use forkyard_protocol::activity::Group as HostGroup;
    let activity = controller.activity(session);
    let group = match activity.group {
        HostGroup::Attention => Group::Attention,
        HostGroup::Working => Group::Working,
        HostGroup::Ready => Group::Ready,
        HostGroup::Offline => Group::Offline,
        HostGroup::Paused => Group::Paused,
        HostGroup::Archived => Group::Archived,
    };
    Activity {
        group,
        working: activity.working,
        label: activity.label,
        detail: activity.detail,
        seen: activity.seen,
    }
}
pub fn waiting_count(controller: &Controller) -> usize {
    controller
        .workspace
        .sessions
        .iter()
        .filter(|s| {
            dashboard_eligible(&controller.workspace, s)
                && for_session(controller, s).waiting_for_user()
        })
        .count()
}

pub fn working_count(controller: &Controller, project: Option<ProjectId>) -> usize {
    controller
        .workspace
        .sessions
        .iter()
        .filter(|session| {
            project.map_or_else(
                || dashboard_eligible(&controller.workspace, session),
                |id| eligible(session) && session.project_id == id,
            ) && for_session(controller, session).working
        })
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn activity(group: Group, working: bool, seen: bool) -> Activity {
        Activity {
            group,
            working,
            label: "",
            detail: String::new(),
            seen,
        }
    }

    #[test]
    fn a_stopped_session_waits_for_the_user_until_it_is_seen() {
        assert!(activity(Group::Ready, false, false).unseen());
        assert!(activity(Group::Ready, false, false).waiting_for_user());
        assert!(!activity(Group::Ready, false, false).lounging());
        assert!(!activity(Group::Ready, false, true).unseen());
        assert!(activity(Group::Ready, false, true).lounging());
        assert!(!activity(Group::Ready, true, true).lounging());
        // Once seen, a stopped session no longer counts toward the badges.
        assert!(!activity(Group::Ready, false, true).waiting_for_user());
        for group in [
            Group::Attention,
            Group::Working,
            Group::Offline,
            Group::Paused,
            Group::Archived,
        ] {
            assert!(!activity(group, group == Group::Working, false).unseen());
            assert!(!activity(group, false, true).lounging());
        }
    }
}
