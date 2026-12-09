//! Subagent and todo indicators in the composer's activity row: a robot with
//! the live-run count and a TODO label that lights up while tasks are
//! unfinished. Each opens a popover carrying the lines the bridge publishes,
//! replacing the widget cards these two widgets used to render.

use gpui::{AnyElement, Context, Corner, MouseButton, StyledText, anchored, deferred, div, px};
use serde_json::Value;

use super::ChatView;
use super::ansi::{self, StyledLine};
use super::widgets::render_line;
use crate::settings::{Settings, THEME_LIGHT};
use crate::ui::prelude::*;

pub(super) const POPOVER_WIDTH: f32 = 360.;
const SUBAGENT_PROMPT_PREFIX: &str = "prompt:";

/// The raw `widgetLines` strings, trailing empty lines dropped like the cards do.
fn string_lines(record: &Value) -> Vec<String> {
    let mut lines: Vec<String> = record["widgetLines"]
        .as_array()
        .map(|lines| {
            lines
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines
}

fn popover(
    cx: &mut Context<ChatView>,
    id: &'static str,
    body: AnyElement,
    close: impl Fn(&mut ChatView) -> bool + 'static,
) -> AnyElement {
    let colors = cx.theme().colors.clone();
    v_flex()
        .id(id)
        .w(px(POPOVER_WIDTH))
        .max_h(px(420.))
        .overflow_y_scroll()
        .p(px(14.))
        .border_1()
        .border_color(colors.border_variant)
        .bg(colors.editor_background)
        .occlude()
        .on_mouse_down_out(cx.listener(move |this, _, _, cx| {
            if close(this) {
                cx.notify();
            }
        }))
        .child(body)
        .into_any_element()
}

fn anchored_popover(popover: AnyElement) -> AnyElement {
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
}

fn status_lines(
    lines: &[StyledLine],
    prompt: Option<&str>,
    cx: &mut Context<ChatView>,
) -> AnyElement {
    let settings = Settings::get(cx);
    let theme = cx.theme();
    let contrast = (theme.name.as_ref() == THEME_LIGHT).then_some(theme.colors.editor_background);
    v_flex()
        .gap(px(4.))
        .font_family(settings.buffer_font_family.clone())
        .text_size(px(settings.buffer_font_size))
        .children(lines.iter().map(|line| render_line(line, true, contrast)))
        .when_some(prompt, |this, prompt| {
            this.child(div().child(StyledText::new(prompt.to_string())))
        })
        .into_any_element()
}

struct Run {
    key: String,
    lines: Vec<StyledLine>,
    prompt: Option<String>,
}

#[derive(Default)]
pub(super) struct Subagents {
    runs: Vec<Run>,
    open: bool,
}

impl Subagents {
    /// A `setWidget` under a `subagents:<id>` key; the tagged prompt is plain
    /// text, unlike the ANSI stats. No lines removes the run.
    pub fn apply(&mut self, record: &Value) {
        let Some(key) = record["widgetKey"].as_str() else {
            return;
        };
        let mut raw = string_lines(record);
        let prompt = raw
            .get(1)
            .and_then(|line| line.strip_prefix(SUBAGENT_PROMPT_PREFIX))
            .map(str::to_string);
        if prompt.is_some() {
            raw.remove(1);
        }
        let existing = self.runs.iter().position(|run| run.key == key);
        if raw.is_empty() {
            if let Some(index) = existing {
                self.runs.remove(index);
            }
        } else {
            let run = Run {
                key: key.to_string(),
                lines: raw.iter().map(|line| ansi::parse(line)).collect(),
                prompt,
            };
            if let Some(index) = existing {
                self.runs[index] = run;
            } else {
                self.runs.push(run);
            }
        }
        if self.runs.is_empty() {
            self.open = false;
        }
    }

    pub fn toggle(&mut self) {
        self.open = !self.open;
    }

    pub fn close(&mut self) -> bool {
        std::mem::take(&mut self.open)
    }

    pub fn render_indicator(&self, cx: &mut Context<ChatView>) -> AnyElement {
        let count = self.runs.len();
        let interactive = count > 0;
        let color = if interactive {
            Color::Default
        } else {
            Color::Muted
        };
        let colors = cx.theme().colors.clone();
        let open = self.open;
        h_flex()
            .id("subagents-indicator")
            .gap(px(3.))
            .p(px(4.))
            .when(interactive, |this| {
                this.cursor_pointer()
                    .when(open, |this| this.bg(colors.ghost_element_selected))
                    .hover(|style| style.bg(colors.ghost_element_hover))
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.warden.close();
                        this.todos.close();
                        this.subagents.toggle();
                        cx.notify();
                    }))
            })
            .tooltip(Tooltip::text("Subagent runs"))
            .child(
                Label::new(count.to_string())
                    .size(LabelSize::Small)
                    .color(color),
            )
            .child(
                Icon::new(IconName::Robot)
                    .size(IconSize::XSmall)
                    .color(color),
            )
            .into_any_element()
    }

    pub fn render_anchored(&self, cx: &mut Context<ChatView>) -> Option<AnyElement> {
        if !self.open || self.runs.is_empty() {
            return None;
        }
        let colors = cx.theme().colors.clone();
        let mut body = v_flex().gap(px(10.));
        for (index, run) in self.runs.iter().enumerate() {
            if index > 0 {
                body = body.child(div().h(px(1.)).bg(colors.border_variant));
            }
            body = body.child(status_lines(&run.lines, run.prompt.as_deref(), cx));
        }
        Some(anchored_popover(popover(
            cx,
            "subagents-popover",
            body.into_any_element(),
            |this| this.subagents.close(),
        )))
    }
}

#[derive(Default)]
pub(super) struct Todos {
    /// Unfinished tasks remain: the label takes the accent color.
    active: bool,
    completed: usize,
    total: usize,
    lines: Vec<StyledLine>,
    open: bool,
}

impl Todos {
    /// The `rpiv-todos` widget: the bridge prepends a summary line
    /// (`active 2/5` or `idle 5/5`) before the rendered overlay rows.
    pub fn apply(&mut self, record: &Value) {
        let raw = string_lines(record);
        let Some(summary) = raw.first() else {
            *self = Self::default();
            return;
        };
        let mut parts = summary.split_whitespace();
        let token = parts.next().unwrap_or_default();
        if matches!(token, "active" | "idle") {
            self.active = token == "active";
            if let Some((completed, total)) = parts.next().and_then(|counts| counts.split_once('/'))
            {
                self.completed = completed.parse().unwrap_or(0);
                self.total = total.parse().unwrap_or(0);
            }
            self.lines = raw[1..].iter().map(|line| ansi::parse(line)).collect();
        } else {
            // No summary token (todo intercept off): show the lines as they are.
            self.active = false;
            self.completed = 0;
            self.total = 0;
            self.lines = raw.iter().map(|line| ansi::parse(line)).collect();
        }
    }

    pub fn toggle(&mut self) {
        self.open = !self.open;
    }

    pub fn close(&mut self) -> bool {
        std::mem::take(&mut self.open)
    }

    pub fn render_indicator(&self, cx: &mut Context<ChatView>) -> AnyElement {
        let interactive = !self.lines.is_empty();
        let color = if self.active {
            Color::Default
        } else {
            Color::Muted
        };
        let colors = cx.theme().colors.clone();
        let open = self.open;
        let tooltip = if self.total > 0 {
            format!("Todo list ({}/{} done)", self.completed, self.total)
        } else {
            "Todo list".to_string()
        };
        div()
            .id("todos-indicator")
            .p(px(4.))
            .when(interactive, |this| {
                this.cursor_pointer()
                    .when(open, |this| this.bg(colors.ghost_element_selected))
                    .hover(|style| style.bg(colors.ghost_element_hover))
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.warden.close();
                        this.subagents.close();
                        this.todos.toggle();
                        cx.notify();
                    }))
            })
            .tooltip(Tooltip::text(tooltip))
            .child(Label::new("TODO").size(LabelSize::Small).color(color))
            .into_any_element()
    }

    pub fn render_anchored(&self, cx: &mut Context<ChatView>) -> Option<AnyElement> {
        if !self.open || self.lines.is_empty() {
            return None;
        }
        let body = status_lines(&self.lines, None, cx);
        Some(anchored_popover(popover(cx, "todos-popover", body, |this| {
            this.todos.close()
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn todo_summary_drives_the_indicator() {
        let mut todos = Todos::default();
        todos.apply(&json!({ "widgetKey": "rpiv-todos", "widgetLines": ["active 1/3", "row"] }));
        assert!(todos.active);
        assert_eq!((todos.completed, todos.total), (1, 3));
        assert_eq!(todos.lines.len(), 1);
        todos.apply(&json!({ "widgetKey": "rpiv-todos", "widgetLines": ["idle 3/3", "row"] }));
        assert!(!todos.active);
        todos.apply(&json!({ "widgetKey": "rpiv-todos", "widgetLines": [] }));
        assert!(!todos.active);
        assert!(todos.lines.is_empty());
        assert_eq!(todos.total, 0);
    }

    #[test]
    fn todo_lines_without_a_summary_still_render() {
        let mut todos = Todos::default();
        todos.apply(&json!({ "widgetKey": "rpiv-todos", "widgetLines": ["○ Todos (0/1)", "row"] }));
        assert!(!todos.active);
        assert_eq!(todos.lines.len(), 2);
    }

    #[test]
    fn subagent_widgets_track_runs() {
        let mut subagents = Subagents::default();
        subagents.apply(&json!({ "widgetKey": "subagents:w1", "widgetLines": ["w1 running"] }));
        subagents.apply(&json!({ "widgetKey": "subagents:w2", "widgetLines": ["w2 running"] }));
        assert_eq!(subagents.runs.len(), 2);
        subagents.apply(&json!({ "widgetKey": "subagents:w1", "widgetLines": ["w1 done"] }));
        assert_eq!(subagents.runs.len(), 2);
        subagents.apply(&json!({ "widgetKey": "subagents:w1", "widgetLines": [] }));
        assert_eq!(subagents.runs.len(), 1);
        assert_eq!(subagents.runs[0].key, "subagents:w2");
    }

    #[test]
    fn idle_indicators_close_their_popovers() {
        let mut subagents = Subagents::default();
        subagents.apply(&json!({ "widgetKey": "subagents:w1", "widgetLines": ["w1 running"] }));
        subagents.toggle();
        assert!(subagents.open);
        subagents.apply(&json!({ "widgetKey": "subagents:w1", "widgetLines": [] }));
        assert!(!subagents.open);

        let mut todos = Todos::default();
        todos.apply(&json!({ "widgetKey": "rpiv-todos", "widgetLines": ["active 0/1", "row"] }));
        todos.toggle();
        assert!(todos.open);
        todos.apply(&json!({ "widgetKey": "rpiv-todos", "widgetLines": [] }));
        assert!(!todos.open);
    }
}
