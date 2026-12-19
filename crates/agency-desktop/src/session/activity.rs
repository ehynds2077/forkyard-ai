use crate::shared::{controller::Controller, theme};
use agency_core::{ProjectId, Session};
pub use agency_protocol::activity::dashboard_eligible;
use eframe::egui;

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

    pub const ALL: [Self; 5] = [
        Self::Attention,
        Self::Ready,
        Self::Working,
        Self::Offline,
        Self::Paused,
    ];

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
            Self::Attention => theme::AMBER,
            Self::Working => theme::GREEN,
            Self::Ready => theme::ORANGE,
            Self::Offline | Self::Paused => theme::MUTED,
            Self::Archived => theme::BORDER,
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

    pub fn color(&self) -> egui::Color32 {
        if self.seen {
            theme::SEEN
        } else {
            self.group.color()
        }
    }
}
pub fn eligible(session: &Session) -> bool {
    agency_protocol::activity::eligible(session)
}
pub fn for_session(controller: &Controller, session: &Session) -> Activity {
    use agency_protocol::activity::Group as HostGroup;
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
    fn stopped_sessions_are_orange_until_seen() {
        assert_eq!(Group::Ready.color(), theme::ORANGE);
        assert!(activity(Group::Ready, false, false).unseen());
        assert_eq!(activity(Group::Ready, false, false).color(), theme::ORANGE);
        assert!(activity(Group::Ready, false, false).waiting_for_user());
        assert!(!activity(Group::Ready, false, true).unseen());
        assert_eq!(activity(Group::Ready, false, true).color(), theme::SEEN);
        // Once seen, a stopped session no longer counts toward the badges.
        assert!(!activity(Group::Ready, false, true).waiting_for_user());
        for group in [Group::Attention, Group::Working, Group::Offline] {
            assert!(!activity(group, group == Group::Working, false).unseen());
        }
    }
}
