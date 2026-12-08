//! pi-warden state outside the transcript: a verdict dot in the composer's
//! activity row, and a popover carrying the status lines, notices and pending
//! confirmations the bridge routes here instead of widget cards and notices.

use gpui::{AnyElement, Context, Corner, Hsla, MouseButton, anchored, deferred, div, px};
use serde_json::{Value, json};

use super::ansi;
use super::widgets::render_line;
use super::{ChatView, Tone};
use crate::ui::prelude::*;

/// Verdict severity, ordered so the worst state wins the dot.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Level {
    Muted,
    Success,
    Warning,
    Error,
}

impl Level {
    fn parse(token: &str) -> Option<Self> {
        match token {
            "muted" => Some(Self::Muted),
            "success" => Some(Self::Success),
            "warning" => Some(Self::Warning),
            "error" => Some(Self::Error),
            _ => None,
        }
    }

    fn from_tone(tone: Tone) -> Self {
        match tone {
            Tone::Info => Self::Muted,
            Tone::Warning => Self::Warning,
            Tone::Error => Self::Error,
        }
    }

    fn color(self, colors: &crate::ui::ThemeColors) -> Hsla {
        match self {
            Self::Muted => gpui::rgb(IDLE_DOT_GRAY).into(),
            // A passing verdict stays quiet next to the other indicators.
            Self::Success => colors.success.opacity(0.6),
            Self::Warning => colors.warning,
            Self::Error => colors.error,
        }
    }

    fn label_color(self) -> Color {
        match self {
            Self::Muted => Color::Muted,
            Self::Success => Color::Success,
            Self::Warning => Color::Warning,
            Self::Error => Color::Error,
        }
    }
}

struct Notice {
    level: Level,
    text: String,
}

/// A warden confirm/select request, answered from the popover.
pub(super) struct Confirm {
    id: String,
    title: String,
    body: String,
    options: Vec<String>,
}

#[derive(Default)]
pub(super) struct Warden {
    level: Option<Level>,
    lines: Vec<String>,
    notices: Vec<Notice>,
    confirm: Option<Confirm>,
    open: bool,
    unread: usize,
}

const MAX_NOTICES: usize = 30;
/// The always-present idle dot: dark grey in both themes until warden reports something.
const IDLE_DOT_GRAY: u32 = 0x6e6e6e;

impl Warden {
    /// A `setWidget` under the reserved status key: the first line is the level
    /// token the bridge computed, the rest are the rendered status lines.
    pub fn apply_widget(&mut self, record: &Value) {
        let lines: Vec<String> = record["widgetLines"]
            .as_array()
            .map(|lines| {
                lines
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let mut lines = lines.into_iter();
        self.level = lines.next().as_deref().and_then(Level::parse);
        self.lines = lines.collect();
        self.close_if_idle();
    }

    pub fn push_notice(&mut self, tone: Tone, text: String) {
        if self.notices.len() == MAX_NOTICES {
            self.notices.remove(0);
        }
        self.notices.push(Notice {
            level: Level::from_tone(tone),
            text,
        });
        self.unread += 1;
        self.close_if_idle();
    }

    pub fn push_confirm(&mut self, record: &Value) {
        let Some(id) = record["id"].as_str() else {
            return;
        };
        self.confirm = Some(Confirm {
            id: id.to_string(),
            title: record["title"].as_str().unwrap_or_default().to_string(),
            body: record["message"].as_str().unwrap_or_default().to_string(),
            options: record["options"]
                .as_array()
                .map(|options| {
                    options
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default(),
        });
        self.unread += 1;
        self.close_if_idle();
    }

    pub fn take_confirm(&mut self, id: &str) -> Option<Confirm> {
        let confirm = (self.confirm.as_ref()?.id == id).then(|| self.confirm.take().unwrap());
        self.close_if_idle();
        confirm
    }

    /// A confirm pi resolved by timeout leaves nothing to answer once the run settles.
    pub fn clear_confirm(&mut self) {
        self.confirm = None;
        self.close_if_idle();
    }

    pub fn toggle(&mut self) {
        if !self.interactive() {
            return;
        }
        self.open = !self.open;
        if self.open {
            self.unread = 0;
        }
    }

    pub fn close(&mut self) -> bool {
        std::mem::take(&mut self.open)
    }

    fn dot_level(&self) -> Option<Level> {
        if self.confirm.is_some() {
            return Some(Level::Error);
        }
        let unread_worst = (self.unread > 0)
            .then(|| self.notices.iter().map(|notice| notice.level).max())
            .flatten();
        self.level
            .max(unread_worst)
            .or((!self.lines.is_empty()).then_some(Level::Muted))
            .or((!self.notices.is_empty()).then_some(Level::Muted))
    }

    /// Only an amber or red dot has something to review: idle grey and green
    /// verdicts are display-only, with no click and no popover.
    fn interactive(&self) -> bool {
        matches!(self.dot_level(), Some(Level::Warning | Level::Error))
    }

    fn close_if_idle(&mut self) {
        if !self.interactive() {
            self.open = false;
        }
    }

    pub fn render_dot(&self, cx: &mut Context<ChatView>) -> AnyElement {
        let level = self.dot_level().unwrap_or(Level::Muted);
        let interactive = self.interactive();
        let colors = cx.theme().colors.clone();
        let unread = self.unread;
        let open = self.open;
        h_flex()
            .gap(px(4.))
            .child(
                div()
                    .id("warden-dot")
                    .p(px(4.))
                    .when(interactive, |this| {
                        this.cursor_pointer()
                            .when(open, |this| this.bg(colors.ghost_element_selected))
                            .hover(|style| style.bg(colors.ghost_element_hover))
                            .on_mouse_down(MouseButton::Left, |_, window, _| {
                                window.prevent_default()
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.subagents.close();
                                this.todos.close();
                                this.warden.toggle();
                                cx.notify();
                            }))
                    })
                    .tooltip(Tooltip::text("pi-warden status, notices and confirmations"))
                    .child(
                        div()
                            .w(px(9.))
                            .h(px(9.))
                            .rounded_full()
                            .bg(level.color(&colors)),
                    ),
            )
            .when(unread > 0 && interactive, |this| {
                this.child(
                    Label::new(unread.to_string())
                        .size(LabelSize::XSmall)
                        .color(Color::Muted),
                )
            })
            .into_any_element()
    }

    pub fn render_popover(&self, cx: &mut Context<ChatView>) -> AnyElement {
        let colors = cx.theme().colors.clone();
        let title = |text: &str| {
            Label::new(text.to_string())
                .size(LabelSize::Small)
                .color(Color::Placeholder)
                .into_any_element()
        };
        let mut sections: Vec<AnyElement> = Vec::new();

        if let Some(confirm) = &self.confirm {
            let id = confirm.id.clone();
            let approve_id = id.clone();
            let deny_id = id.clone();
            let mut buttons = h_flex().gap(px(6.));
            if confirm.options.is_empty() {
                buttons = buttons
                    .child(
                        Button::new(("warden-confirm", 0usize), "Approve")
                            .style(ButtonStyle::Tinted(TintColor::Accent))
                            .size(ButtonSize::Compact)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.answer_warden_confirm(
                                    &approve_id,
                                    json!({ "confirmed": true }),
                                    cx,
                                );
                            })),
                    )
                    .child(
                        Button::new(("warden-confirm", 1usize), "Deny")
                            .style(ButtonStyle::Tinted(TintColor::Error))
                            .size(ButtonSize::Compact)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.answer_warden_confirm(
                                    &deny_id,
                                    json!({ "confirmed": false }),
                                    cx,
                                );
                            })),
                    );
            } else {
                for (index, option) in confirm.options.iter().enumerate() {
                    let option_id = id.clone();
                    let value = option.clone();
                    buttons = buttons.child(
                        Button::new(("warden-choice", index), option.clone())
                            .size(ButtonSize::Compact)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.answer_warden_confirm(
                                    &option_id,
                                    json!({ "value": value.clone() }),
                                    cx,
                                );
                            })),
                    );
                }
            }
            sections.push(
                v_flex()
                    .gap(px(4.))
                    .child(title("Confirmation"))
                    .child(
                        Label::new(confirm.title.clone())
                            .size(LabelSize::Small)
                            .color(Color::Warning),
                    )
                    .when(!confirm.body.trim().is_empty(), |this| {
                        this.child(
                            Label::new(confirm.body.clone())
                                .size(LabelSize::XSmall)
                                .color(Color::Muted),
                        )
                    })
                    .child(buttons)
                    .into_any_element(),
            );
        }

        if !self.lines.is_empty() {
            let mut children = vec![title("Status")];
            children.extend(
                self.lines
                    .iter()
                    .map(|line| render_line(&ansi::parse(line), true, None)),
            );
            sections.push(v_flex().gap(px(4.)).children(children).into_any_element());
        }

        if !self.notices.is_empty() {
            let mut children = vec![title("Notifications")];
            children.extend(self.notices.iter().rev().map(|notice| {
                Label::new(notice.text.clone())
                    .size(LabelSize::XSmall)
                    .color(notice.level.label_color())
                    .into_any_element()
            }));
            sections.push(v_flex().gap(px(4.)).children(children).into_any_element());
        }

        if sections.is_empty() {
            sections.push(
                Label::new("No warden activity in this session.")
                    .size(LabelSize::Small)
                    .color(Color::Muted)
                    .into_any_element(),
            );
        }

        let mut body = v_flex().gap(px(10.));
        for (index, section) in sections.into_iter().enumerate() {
            if index > 0 {
                body = body.child(div().h(px(1.)).bg(colors.border_variant));
            }
            body = body.child(section);
        }

        v_flex()
            .id("warden-popover")
            .w(px(360.))
            .max_h(px(420.))
            .overflow_y_scroll()
            .p(px(14.))
            .border_1()
            .border_color(colors.border)
            .bg(colors.elevated_surface_background)
            .shadow_lg()
            .occlude()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                if this.warden.close() {
                    cx.notify();
                }
            }))
            .child(body)
            .into_any_element()
    }

    /// The popover, anchored above the dot like the usage popover above its ring.
    pub fn render_anchored(&self, cx: &mut Context<ChatView>) -> Option<AnyElement> {
        (self.open && self.interactive()).then(|| {
            let popover = self.render_popover(cx);
            div()
                .absolute()
                .top_0()
                .right_0()
                .child(
                    deferred(
                        anchored()
                            .anchor(Corner::BottomRight)
                            .snap_to_window_with_margin(px(8.))
                            .child(div().pb(px(6.)).child(popover)),
                    )
                    .with_priority(1),
                )
                .into_any_element()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_amber_and_red_dots_open() {
        let mut warden = Warden::default();
        assert!(!warden.interactive());
        warden.apply_widget(&json!({ "widgetLines": ["success", "ALLOW read"] }));
        assert!(!warden.interactive());
        warden.toggle();
        assert!(!warden.open);
        warden.apply_widget(&json!({ "widgetLines": ["warning", "WARN taint"] }));
        assert!(warden.interactive());
        warden.toggle();
        assert!(warden.open);
        // Back to green: an open popover closes itself.
        warden.apply_widget(&json!({ "widgetLines": ["success", "ALLOW read"] }));
        assert!(!warden.open);
        // A pending confirmation is always reviewable.
        warden.push_confirm(&json!({ "id": "c1", "title": "warden", "message": "hold" }));
        assert!(warden.interactive());
        warden.clear_confirm();
        assert!(!warden.interactive());
    }
}
