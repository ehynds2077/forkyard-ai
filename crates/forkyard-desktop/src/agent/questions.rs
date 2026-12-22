use crate::{
    app::panes::{SessionPane, SessionView},
    shared::{controller::Controller, theme},
};
use eframe::egui::{self, RichText};
use forkyard_core::{SessionId, UserQuestion, Workspace};
use forkyard_protocol::agent::ChatRequest;
use serde_json::{Value, json};
use std::collections::HashMap;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
enum Tab {
    #[default]
    Pending,
    Answered,
    Dismissed,
}

#[derive(Default)]
pub struct QuestionsView {
    sessions: HashMap<SessionId, Questions>,
}

impl SessionView for QuestionsView {
    fn key(&self) -> &'static str {
        "questions"
    }
    fn title(&self) -> &'static str {
        "Questions"
    }
    fn ui(&mut self, ui: &mut egui::Ui, controller: &mut Controller, pane: &mut SessionPane) {
        let questions = self.sessions.entry(pane.session).or_default();
        let requests = native_requests(controller, pane.session);
        if let Some(action) = questions.show(ui, &controller.workspace, pane.session, &requests) {
            let result = match action {
                Answer::Saved(id, answer) => controller.answer_question(id, answer),
                Answer::Dismiss(id) => controller.dismiss_question(pane.session, id),
                Answer::Native(id, answers) => {
                    controller.runtime.respond(pane.session, id, answers)
                }
            };
            if let Err(error) = result {
                controller.notice = Some(format!("Update question: {error:#}"));
            }
        }
    }
}

#[derive(Default)]
struct Questions {
    tab: Tab,
    selected: Option<Uuid>,
    drafts: HashMap<Uuid, String>,
    selected_native: Option<String>,
    native_drafts: HashMap<(String, String), String>,
}

enum Answer {
    Saved(Uuid, String),
    Native(Value, Value),
    Dismiss(Uuid),
}

fn native_requests(controller: &Controller, session: SessionId) -> Vec<ChatRequest> {
    controller
        .runtime
        .chat_state(session)
        .map(|state| {
            state
                .requests
                .into_iter()
                .filter(|r| r.method == "item/tool/requestUserInput")
                .collect()
        })
        .unwrap_or_default()
}

pub fn native_count(controller: &Controller, session: SessionId) -> usize {
    native_requests(controller, session).len()
}

pub fn pending_preview(controller: &Controller, session: SessionId) -> Option<String> {
    native_requests(controller, session)
        .first()
        .map(request_title)
        .or_else(|| {
            controller
                .workspace
                .questions
                .iter()
                .find(|q| q.is_pending() && visible(&controller.workspace, q, session))
                .map(|q| q.text.clone())
        })
}

fn request_title(request: &ChatRequest) -> String {
    request.params["questions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|q| q["question"].as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

fn request_key(request: &ChatRequest) -> String {
    // JSON-RPC IDs restart when app-server reconnects. Never reuse an old
    // answer draft for a new turn, thread, or tool call with the same ID.
    json!([
        request.params["threadId"],
        request.params["turnId"],
        request.params["itemId"],
        request.id
    ])
    .to_string()
}

fn visible(workspace: &Workspace, question: &UserQuestion, session: SessionId) -> bool {
    question.from_session == session
        && workspace
            .session(session)
            .is_ok_and(|session| !session.is_archived())
}

pub fn pending_count(workspace: &Workspace, session: SessionId) -> usize {
    workspace
        .questions
        .iter()
        .filter(|q| q.is_pending() && visible(workspace, q, session))
        .count()
}

impl Questions {
    fn reconcile<'a>(
        &mut self,
        workspace: &'a Workspace,
        session: SessionId,
    ) -> Vec<&'a UserQuestion> {
        self.drafts.retain(|id, _| {
            workspace
                .questions
                .iter()
                .any(|q| q.id == *id && q.is_pending())
        });
        let mut questions = workspace
            .questions
            .iter()
            .filter(|q| {
                visible(workspace, q, session)
                    && match self.tab {
                        Tab::Pending => q.is_pending(),
                        Tab::Answered => q.answer.is_some(),
                        Tab::Dismissed => q.dismissed,
                    }
            })
            .collect::<Vec<_>>();
        if self.tab != Tab::Pending {
            questions.reverse();
        }
        if !questions.iter().any(|q| Some(q.id) == self.selected) {
            self.selected = questions.first().map(|q| q.id);
        }
        questions
    }

    // Render inside the session pane. Only this agent's questions are shown;
    // switching views leaves both the agent process and reply drafts intact.
    fn show(
        &mut self,
        ui: &mut egui::Ui,
        workspace: &Workspace,
        session: SessionId,
        requests: &[ChatRequest],
    ) -> Option<Answer> {
        self.native_drafts
            .retain(|(id, _), _| requests.iter().any(|r| request_key(r) == *id));
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(
                &mut self.tab,
                Tab::Pending,
                format!(
                    "Needs reply ({})",
                    pending_count(workspace, session) + requests.len()
                ),
            );
            ui.selectable_value(&mut self.tab, Tab::Answered, "Answered");
            ui.selectable_value(&mut self.tab, Tab::Dismissed, "Dismissed");
        });
        ui.separator();
        let previous = self.selected;
        let questions = self.reconcile(workspace, session);
        let requests = if self.tab == Tab::Pending {
            requests
        } else {
            &[]
        };
        if !requests
            .iter()
            .any(|r| Some(request_key(r)) == self.selected_native)
        {
            self.selected_native = None;
        }
        if self.selected.is_none() && self.selected_native.is_none() {
            self.selected_native = requests.first().map(request_key);
        }
        if self.selected_native.is_some() {
            self.selected = None;
        }
        let selection_changed = previous != self.selected;
        if questions.is_empty() && requests.is_empty() {
            ui.add_space(12.0);
            ui.strong(match self.tab {
                Tab::Pending => "You're all caught up",
                Tab::Answered => "No answers yet",
                Tab::Dismissed => "No dismissed questions",
            });
            ui.add(
                egui::Label::new(match self.tab {
                    Tab::Pending => "Questions from this agent will appear here.",
                    Tab::Answered => "Your saved replies to this agent will appear here.",
                    Tab::Dismissed => "Questions you dismiss will appear here.",
                })
                .wrap(),
            );
            return None;
        }

        // Wide panes get a question list beside the reply; split/narrow panes
        // stack a bounded list above it. Neither layout grows with the queue.
        let wide = ui.available_width() >= 640.0;
        if wide {
            egui::Panel::left(ui.make_persistent_id("session_question_list"))
                .default_size(260.0)
                .size_range(200.0..=320.0)
                .resizable(true)
                .frame(egui::Frame::new().inner_margin(egui::Margin {
                    right: 12,
                    ..Default::default()
                }))
                .show(ui, |ui| {
                    self.list(
                        ui,
                        &questions,
                        requests,
                        selection_changed,
                        ui.available_height(),
                    )
                });
        } else {
            let height = (ui.available_height() * 0.28).min(168.0);
            self.list(ui, &questions, requests, selection_changed, height);
            ui.separator();
        }
        egui::Frame::new()
            .inner_margin(egui::Margin {
                left: if wide { 12 } else { 0 },
                ..Default::default()
            })
            .show(ui, |ui| {
                if let Some(request) = requests
                    .iter()
                    .find(|r| Some(request_key(r)) == self.selected_native)
                {
                    self.native_detail(ui, request)
                } else {
                    questions
                        .iter()
                        .find(|q| Some(q.id) == self.selected)
                        .and_then(|q| self.detail(ui, q))
                }
            })
            .inner
    }

    fn list(
        &mut self,
        ui: &mut egui::Ui,
        questions: &[&UserQuestion],
        requests: &[ChatRequest],
        selection_changed: bool,
        height: f32,
    ) {
        egui::ScrollArea::vertical()
            .id_salt(("question_list", self.tab))
            .max_height(height)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for request in requests {
                    let id = request_key(request);
                    let title = request_title(request);
                    if ui
                        .push_id(("native", &id), |ui| {
                            question_row(ui, &title, self.selected_native.as_ref() == Some(&id))
                        })
                        .inner
                        .clicked()
                    {
                        self.selected_native = Some(id);
                        self.selected = None;
                    }
                }
                for question in questions {
                    let preview = question
                        .text
                        .split_whitespace()
                        .take(40)
                        .collect::<Vec<_>>()
                        .join(" ");
                    let selected = self.selected == Some(question.id);
                    let response = ui
                        .push_id(question.id, |ui| question_row(ui, &preview, selected))
                        .inner;
                    if selection_changed && selected {
                        response.scroll_to_me(Some(egui::Align::Center));
                    }
                    if response.clicked() {
                        self.selected = Some(question.id);
                        self.selected_native = None;
                    }
                }
            });
    }

    fn native_detail(&mut self, ui: &mut egui::Ui, request: &ChatRequest) -> Option<Answer> {
        let key = request_key(request);
        let questions = request.params["questions"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let complete = !questions.is_empty()
            && questions.iter().all(|q| {
                self.native_drafts
                    .get(&(key.clone(), q["id"].as_str().unwrap_or_default().into()))
                    .is_some_and(|answer| !answer.trim().is_empty())
            });
        let mut action = None;
        egui::Panel::bottom(ui.make_persistent_id(("native_reply", &key)))
            .frame(egui::Frame::new().inner_margin(egui::Margin {
                top: 10,
                ..Default::default()
            }))
            .resizable(false)
            .show(ui, |ui| {
                if ui
                    .add_enabled(
                        complete && !request.responding,
                        theme::primary(if request.responding {
                            "Sending…"
                        } else {
                            "Send answer"
                        }),
                    )
                    .clicked()
                {
                    let answers = questions
                        .iter()
                        .map(|q| {
                            let id = q["id"].as_str().unwrap_or_default();
                            let answer = self.native_drafts[&(key.clone(), id.into())].trim();
                            (id.to_owned(), json!({"answers":[answer]}))
                        })
                        .collect::<serde_json::Map<_, _>>();
                    action = Some(Answer::Native(
                        request.id.clone(),
                        json!({"answers":answers}),
                    ));
                }
            });
        egui::ScrollArea::vertical()
            .id_salt(("native_question", &key))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_enabled_ui(!request.responding, |ui| {
                    for question in questions {
                        let id = question["id"].as_str().unwrap_or_default();
                        ui.push_id(id, |ui| {
                            ui.strong(question["header"].as_str().unwrap_or("Question"));
                            ui.add(
                                egui::Label::new(question["question"].as_str().unwrap_or_default())
                                    .wrap()
                                    .selectable(true),
                            );
                            ui.add_space(10.0);
                            let draft = self
                                .native_drafts
                                .entry((key.clone(), id.into()))
                                .or_default();
                            let options = question["options"]
                                .as_array()
                                .map(Vec::as_slice)
                                .unwrap_or(&[]);
                            for option in options {
                                let label = option["label"].as_str().unwrap_or_default();
                                if ui.radio(draft == label, label).clicked() {
                                    *draft = label.into();
                                }
                                if let Some(description) = option["description"].as_str() {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(description)
                                                .small()
                                                .color(theme::subtle()),
                                        )
                                        .wrap(),
                                    );
                                }
                                ui.add_space(8.0);
                            }
                            if options.is_empty() || question["isOther"] == true {
                                ui.add(
                                    egui::TextEdit::singleline(draft)
                                        .id(ui.make_persistent_id(("native_draft", &key, id)))
                                        .password(question["isSecret"] == true)
                                        .hint_text(if options.is_empty() {
                                            "Your answer…"
                                        } else {
                                            "Or write your own answer…"
                                        })
                                        .desired_width(f32::INFINITY),
                                );
                            }
                            ui.add_space(18.0);
                        });
                    }
                });
            });
        action
    }

    fn detail(&mut self, ui: &mut egui::Ui, question: &UserQuestion) -> Option<Answer> {
        let mut answer = None;
        egui::Panel::bottom(ui.make_persistent_id(("question_reply", question.id)))
            .resizable(false)
            .frame(egui::Frame::new().inner_margin(egui::Margin {
                top: 10,
                ..Default::default()
            }))
            .show(ui, |ui| {
                if question.dismissed {
                    ui.label("Dismissed. No answer was sent.");
                } else if question.answer.is_some() {
                    let status = if question.delivered {
                        "Answer delivered"
                    } else {
                        "Answer saved. It will be delivered when the agent is running and ready."
                    };
                    let color = if question.delivered {
                        theme::live()
                    } else {
                        theme::wait()
                    };
                    ui.add(egui::Label::new(RichText::new(status).color(color)).wrap());
                } else {
                    let draft = self.drafts.entry(question.id).or_default();
                    ui.label("Your answer");
                    egui::ScrollArea::vertical()
                        .id_salt(("question_draft_scroll", question.id))
                        .max_height(100.0)
                        .show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::multiline(draft)
                                    .id(ui.make_persistent_id(("question_draft", question.id)))
                                    .desired_rows(3)
                                    .hint_text("Write a reply…")
                                    .desired_width(f32::INFINITY),
                            );
                        });
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(!draft.trim().is_empty(), theme::primary("Send answer"))
                            .clicked()
                        {
                            answer = Some(Answer::Saved(question.id, draft.clone()));
                        }
                        if ui
                            .button("Dismiss")
                            .on_hover_text("Clear this question without sending an answer.")
                            .clicked()
                        {
                            answer = Some(Answer::Dismiss(question.id));
                        }
                    });
                }
            });
        egui::ScrollArea::vertical()
            .id_salt(("question_detail", question.id))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add(egui::Label::new(&question.text).wrap().selectable(true));
                if question.is_pending() {
                    let draft = self.drafts.entry(question.id).or_default();
                    for option in &question.options {
                        ui.add_space(8.0);
                        if ui.radio(draft == option, option).clicked() {
                            draft.clone_from(option);
                        }
                    }
                }
                if let Some(answer) = &question.answer {
                    ui.add_space(12.0);
                    ui.strong("Your answer");
                    ui.add(egui::Label::new(answer).wrap().selectable(true));
                }
            });
        answer
    }
}

fn question_row(ui: &mut egui::Ui, preview: &str, selected: bool) -> egui::Response {
    let response = ui.add_sized(
        [ui.available_width(), 54.0],
        egui::Button::new("")
            .selected(selected)
            .frame_when_inactive(selected),
    );
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), preview));
    if ui.is_rect_visible(response.rect) {
        let mut job = egui::text::LayoutJob::simple(
            preview.to_owned(),
            egui::FontId::proportional(13.0),
            theme::title(),
            (response.rect.width() - 20.0).max(1.0),
        );
        job.wrap.max_rows = 2;
        let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
        ui.painter().galley(
            response.rect.min + egui::vec2(10.0, 9.0),
            galley,
            theme::title(),
        );
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use forkyard_core::{Provider, SessionRole, SessionStatus};

    fn fixture(count: usize) -> Workspace {
        let mut workspace = Workspace::default();
        let project = workspace
            .add_project("Forkyard", "/tmp/forkyard".into(), "")
            .unwrap();
        let session = workspace
            .create_session(project, "Builder", "", Provider::Codex, SessionRole::Worker)
            .unwrap();
        for index in 0..count {
            workspace
                .ask_user(
                    session,
                    format!("Question {index}: Which approach should I use?"),
                )
                .unwrap();
        }
        workspace
    }

    fn draw(
        ctx: &egui::Context,
        inbox: &mut Questions,
        workspace: &Workspace,
        size: egui::Vec2,
        events: Vec<egui::Event>,
    ) -> (egui::Rect, egui::FullOutput, Option<Answer>) {
        draw_requests(ctx, inbox, workspace, size, events, &[])
    }

    fn draw_requests(
        ctx: &egui::Context,
        inbox: &mut Questions,
        workspace: &Workspace,
        size: egui::Vec2,
        events: Vec<egui::Event>,
        requests: &[ChatRequest],
    ) -> (egui::Rect, egui::FullOutput, Option<Answer>) {
        let mut terminal = egui::Rect::NOTHING;
        let mut action = None;
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                events,
                ..Default::default()
            },
            |ui| {
                egui::Panel::top("tabs").exact_size(40.0).show(ui, |ui| {
                    ui.label("Agent   Questions   Terminal   Changes");
                });
                egui::CentralPanel::default().show(ui, |ui| {
                    terminal = ui.available_rect_before_wrap();
                    action = inbox.show(ui, workspace, workspace.sessions[0].id, requests);
                });
            },
        );
        output.textures_delta.clear();
        (terminal, output, action)
    }

    fn text_rect(output: &egui::FullOutput, label: &str) -> egui::Rect {
        output
            .shapes
            .iter()
            .find_map(|shape| {
                if let egui::Shape::Text(text) = &shape.shape
                    && text.galley.text() == label
                {
                    Some(egui::Rect::from_min_size(text.pos, text.galley.size()))
                } else {
                    None
                }
            })
            .unwrap_or_else(|| panic!("Missing text: {label}"))
    }

    fn click(pos: egui::Pos2) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    }

    #[test]
    fn native_choices_require_explicit_complete_answers_and_clear_resolved_drafts() {
        for size in [egui::vec2(320.0, 640.0), egui::vec2(1100.0, 820.0)] {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            let workspace = fixture(0);
            let requests = vec![ChatRequest {
                id: json!(7),
                method: "item/tool/requestUserInput".into(),
                responding: false,
                params: json!({"questions":[
                    {"id":"choice","header":"Approach","question":"Which approach should I use?","options":[{"label":"First option","description":"Keep the current behavior."},{"label":"Second option","description":"Use the new behavior."}]},
                    {"id":"detail","header":"Details","question":"Any additional details?","isSecret":true}
                ]}),
            }];
            let mut inbox = Questions::default();
            for _ in 0..3 {
                draw_requests(&ctx, &mut inbox, &workspace, size, vec![], &requests);
            }
            let (bounds, output, _) =
                draw_requests(&ctx, &mut inbox, &workspace, size, vec![], &requests);
            assert!(bounds.contains_rect(text_rect(&output, "Send answer")));
            let choose = text_rect(&output, "Second option").center();
            assert!(
                draw_requests(&ctx, &mut inbox, &workspace, size, click(choose), &requests)
                    .2
                    .is_none()
            );
            assert_eq!(
                inbox.native_drafts[&(request_key(&requests[0]), "choice".into())],
                "Second option"
            );
            let send = text_rect(&output, "Send answer").center();
            assert!(
                draw_requests(&ctx, &mut inbox, &workspace, size, click(send), &requests)
                    .2
                    .is_none()
            );
            inbox.native_drafts.insert(
                (request_key(&requests[0]), "detail".into()),
                "private detail".into(),
            );
            let (_, output, _) =
                draw_requests(&ctx, &mut inbox, &workspace, size, vec![], &requests);
            assert!(!output.shapes.iter().any(|s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text().contains("private detail"))));
            let Some(Answer::Native(id, result)) =
                draw_requests(&ctx, &mut inbox, &workspace, size, click(send), &requests).2
            else {
                panic!("Native reply missing");
            };
            assert_eq!(id, json!(7));
            assert_eq!(
                result,
                json!({"answers":{"choice":{"answers":["Second option"]},"detail":{"answers":["private detail"]}}})
            );
            draw_requests(&ctx, &mut inbox, &workspace, size, vec![], &[]);
            assert!(inbox.native_drafts.is_empty());
            assert!(inbox.selected_native.is_none());
        }
    }

    #[test]
    fn long_questions_and_drafts_keep_reply_controls_inside_wide_and_narrow_panes() {
        for size in [
            egui::vec2(320.0, 640.0),
            egui::vec2(700.0, 640.0),
            egui::vec2(1100.0, 820.0),
        ] {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            let mut workspace = fixture(100);
            workspace.questions[0].text = "A long question with context.\n".repeat(200);
            let mut inbox = Questions::default();
            inbox
                .drafts
                .insert(workspace.questions[0].id, "A long reply.\n".repeat(80));
            for _ in 0..3 {
                draw(&ctx, &mut inbox, &workspace, size, vec![]);
            }
            let (bounds, output, _) = draw(&ctx, &mut inbox, &workspace, size, vec![]);
            let send = text_rect(&output, "Send answer");
            assert!(
                bounds.contains_rect(send),
                "Reply controls escaped the pane: {send:?}, {bounds:?}"
            );
            assert!(bounds.contains_rect(text_rect(&output, "Your answer")));
            workspace.questions.truncate(1);
            let (single, _, _) = draw(&ctx, &mut inbox, &workspace, size, vec![]);
            assert_eq!(single, bounds, "Question count changed the pane bounds");
        }
    }

    #[test]
    fn inbox_keeps_drafts_and_advances_after_save_with_answer_history() {
        let mut workspace = fixture(2);
        let first = workspace.questions[0].id;
        let second = workspace.questions[1].id;
        let session = workspace.sessions[0].id;
        let mut inbox = Questions::default();
        inbox.drafts.insert(first, "Use the side panel".into());
        inbox.reconcile(&workspace, session);
        assert_eq!(inbox.selected, Some(first));
        inbox.selected = Some(second);
        inbox.drafts.insert(second, "A separate reply".into());
        inbox.tab = Tab::Answered;
        assert!(inbox.reconcile(&workspace, session).is_empty());
        inbox.tab = Tab::Pending;
        inbox.reconcile(&workspace, session);
        assert_eq!(inbox.drafts[&first], "Use the side panel");
        assert_eq!(inbox.drafts[&second], "A separate reply");

        let ctx = egui::Context::default();
        theme::install(&ctx);
        let size = egui::vec2(1240.0, 820.0);
        for _ in 0..3 {
            draw(&ctx, &mut inbox, &workspace, size, vec![]);
        }
        let (_, output, _) = draw(&ctx, &mut inbox, &workspace, size, vec![]);
        let pos = text_rect(&output, "Send answer").center();
        let (_, _, action) = draw(
            &ctx,
            &mut inbox,
            &workspace,
            size,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let Some(Answer::Saved(id, answer)) = action else {
            panic!("Send did not produce an answer");
        };
        assert_eq!(id, first);
        assert_eq!(answer, "Use the side panel");
        workspace.questions[0].answer = Some(answer);
        assert_eq!(inbox.reconcile(&workspace, session).len(), 1);
        assert_eq!(inbox.selected, Some(second));
        assert!(!inbox.drafts.contains_key(&first));
        assert_eq!(inbox.drafts[&second], "A separate reply");
        inbox.tab = Tab::Answered;
        draw(&ctx, &mut inbox, &workspace, size, vec![]);
        let (_, output, _) = draw(&ctx, &mut inbox, &workspace, size, vec![]);
        text_rect(
            &output,
            "Answer saved. It will be delivered when the agent is running and ready.",
        );
        workspace.questions[0].delivered = true;
        let (_, output, _) = draw(&ctx, &mut inbox, &workspace, size, vec![]);
        text_rect(&output, "Answer delivered");
    }

    #[test]
    fn dismissed_questions_advance_selection_clear_drafts_and_keep_history() {
        for size in [egui::vec2(320.0, 640.0), egui::vec2(1100.0, 820.0)] {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            let mut workspace = fixture(2);
            let session = workspace.sessions[0].id;
            let first = workspace.questions[0].id;
            let second = workspace.questions[1].id;
            let mut inbox = Questions::default();
            inbox.drafts.insert(first, "Unsent draft".into());
            for _ in 0..3 {
                draw(&ctx, &mut inbox, &workspace, size, vec![]);
            }
            let (bounds, output, _) = draw(&ctx, &mut inbox, &workspace, size, vec![]);
            let dismiss = text_rect(&output, "Dismiss");
            assert!(bounds.contains_rect(dismiss));
            let (_, _, action) = draw(&ctx, &mut inbox, &workspace, size, click(dismiss.center()));
            assert!(matches!(action, Some(Answer::Dismiss(id)) if id == first));
            workspace.questions[0].dismissed = true;
            assert_eq!(pending_count(&workspace, session), 1);
            assert_eq!(inbox.reconcile(&workspace, session).len(), 1);
            assert_eq!(inbox.selected, Some(second));
            assert!(!inbox.drafts.contains_key(&first));
            inbox.tab = Tab::Answered;
            assert!(inbox.reconcile(&workspace, session).is_empty());
            inbox.tab = Tab::Dismissed;
            assert_eq!(inbox.reconcile(&workspace, session)[0].id, first);
            draw(&ctx, &mut inbox, &workspace, size, vec![]);
            let (_, output, _) = draw(&ctx, &mut inbox, &workspace, size, vec![]);
            text_rect(&output, "Dismissed. No answer was sent.");
        }
    }

    #[test]
    fn questions_and_counts_are_scoped_to_each_session() {
        let mut workspace = fixture(2);
        let session = workspace.sessions[0].id;
        let other_session = workspace
            .create_session(
                workspace.sessions[0].project_id,
                "Reviewer",
                "",
                Provider::Claude,
                SessionRole::Worker,
            )
            .unwrap();
        let other = workspace
            .ask_user(other_session, "Ready to review?".into())
            .unwrap();
        let mut inbox = Questions::default();
        assert_eq!(pending_count(&workspace, session), 2);
        assert_eq!(pending_count(&workspace, other_session), 1);
        assert_eq!(inbox.reconcile(&workspace, session).len(), 2);
        assert_eq!(inbox.reconcile(&workspace, other_session)[0].id, other);
        workspace.questions[0].answer = Some("Yes".into());
        assert_eq!(pending_count(&workspace, session), 1);
        inbox.tab = Tab::Answered;
        assert!(inbox.reconcile(&workspace, other_session).is_empty());
        assert_eq!(inbox.reconcile(&workspace, session).len(), 1);
        workspace.session_mut(session).unwrap().status = SessionStatus::Archived;
        assert_eq!(pending_count(&workspace, session), 0);
        assert!(inbox.reconcile(&workspace, session).is_empty());
        workspace.sessions.retain(|s| s.id != other_session);
        inbox.tab = Tab::Pending;
        assert_eq!(pending_count(&workspace, other_session), 0);
        assert!(inbox.reconcile(&workspace, other_session).is_empty());
        assert_eq!(inbox.selected, None);
    }
}
