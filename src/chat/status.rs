//! Subagent and todo indicators in the composer's activity row: a robot with
//! the live-run count and a TODO label that lights up while tasks are
//! unfinished. Each opens a popover carrying the lines the bridge publishes,
//! replacing the widget cards these two widgets used to render.

use gpui::{
    AnyElement, Context, Corner, Hsla, MouseButton, SharedString, TextRun, Window, anchored,
    deferred, div, font, px,
};
use serde_json::Value;

use super::ChatView;
use super::ansi::{self, StyledLine};
use super::widgets::render_line;
use crate::settings::{Settings, THEME_LIGHT};
use crate::ui::prelude::*;

/// Active TODO label color: pi's TUI accent, the same purple-ish dark blue the
/// bridge emits for the popover lines, so the indicator matches its popover.
const TODO_ACTIVE_COLOR: u32 = 0x645b81;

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

/// The popover shell shared with the warden popover: anchored above its
/// indicator, closed by an outside click.
fn popover(
    cx: &mut Context<ChatView>,
    id: &'static str,
    width: gpui::Pixels,
    body: AnyElement,
    close: impl Fn(&mut ChatView) -> bool + 'static,
) -> AnyElement {
    let colors = cx.theme().colors.clone();
    v_flex()
        .id(id)
        .w(width)
        .max_h(px(420.))
        .overflow_y_scroll()
        .p(px(14.))
        .border_1()
        .border_color(colors.border_variant)
        .bg(colors.panel_background)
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

fn title(text: &str) -> AnyElement {
    Label::new(text.to_string())
        .size(LabelSize::Small)
        .color(Color::Placeholder)
        .into_any_element()
}

/// ANSI lines in the buffer font, contrast-corrected on the light theme like
/// the widget cards were.
fn status_lines(lines: &[StyledLine], cx: &mut Context<ChatView>) -> AnyElement {
    let settings = Settings::get(cx);
    let theme = cx.theme();
    let contrast = (theme.name.as_ref() == THEME_LIGHT).then_some(theme.colors.panel_background);
    v_flex()
        .gap(px(4.))
        .font_family(settings.buffer_font_family.clone())
        .text_size(px(settings.buffer_font_size))
        .children(lines.iter().map(|line| render_line(line, true, contrast)))
        .into_any_element()
}

/// One live subagent run: the widget key and its rendered status lines.
struct Run {
    key: String,
    lines: Vec<StyledLine>,
}

#[derive(Default)]
pub(super) struct Subagents {
    runs: Vec<Run>,
    open: bool,
}

impl Subagents {
    /// A `setWidget` under a `subagents:<id>` key; no lines removes the run.
    pub fn apply(&mut self, record: &Value) {
        let Some(key) = record["widgetKey"].as_str() else {
            return;
        };
        let lines: Vec<StyledLine> = string_lines(record)
            .iter()
            .map(|line| ansi::parse(line))
            .collect();
        let existing = self.runs.iter().position(|run| run.key == key);
        match existing {
            Some(index) if lines.is_empty() => {
                self.runs.remove(index);
            }
            Some(index) => self.runs[index].lines = lines,
            None if !lines.is_empty() => self.runs.push(Run {
                key: key.to_string(),
                lines,
            }),
            None => {}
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

    pub fn render_anchored(
        &self,
        window: &Window,
        cx: &mut Context<ChatView>,
    ) -> Option<AnyElement> {
        if !self.open || self.runs.is_empty() {
            return None;
        }
        let colors = cx.theme().colors.clone();
        let mut body = v_flex().gap(px(10.)).child(title("Subagents"));
        for (index, run) in self.runs.iter().enumerate() {
            if index > 0 {
                body = body.child(div().h(px(1.)).bg(colors.border_variant));
            }
            body = body.child(status_lines(&run.lines, cx));
        }
        let width = popover_width(
            self.runs.iter().flat_map(|run| run.lines.iter()),
            window,
            cx,
        );
        Some(anchored_popover(popover(
            cx,
            "subagents-popover",
            width,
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
        let label = if self.active {
            Label::new("TODO")
                .size(LabelSize::Small)
                .custom_color(gpui::rgb(TODO_ACTIVE_COLOR).into())
        } else {
            Label::new("TODO")
                .size(LabelSize::Small)
                .color(Color::Muted)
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
            .child(label)
            .into_any_element()
    }

    pub fn render_anchored(
        &self,
        window: &Window,
        cx: &mut Context<ChatView>,
    ) -> Option<AnyElement> {
        if !self.open || self.lines.is_empty() {
            return None;
        }
        let width = popover_width(self.lines.iter(), window, cx);
        let body = v_flex()
            .gap(px(10.))
            .child(title("Todos"))
            .child(status_lines(&self.lines, cx));
        Some(anchored_popover(popover(
            cx,
            "todos-popover",
            width,
            body.into_any_element(),
            |this| this.todos.close(),
        )))
    }
}

/// Wide enough for the longest row to stay a one-liner: measure the lines
/// in the buffer font, add the popover padding and a slack for fallback
/// glyphs, and cap at the chat column width so a very long subject still
/// wraps instead of overflowing the window.
fn popover_width<'a>(
    lines: impl Iterator<Item = &'a StyledLine>,
    window: &Window,
    cx: &mut Context<ChatView>,
) -> gpui::Pixels {
    let settings = Settings::get(cx);
    let font = font(settings.buffer_font_family.clone());
    let text_system = window.text_system();
    let mut widest = 0.0f32;
    for line in lines {
        if line.text.is_empty() {
            continue;
        }
        let run = TextRun {
            len: line.text.len(),
            font: font.clone(),
            color: Hsla::default(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let width = text_system
            .shape_line(
                SharedString::from(line.text.clone()),
                px(settings.buffer_font_size),
                &[run],
                None,
            )
            .width;
        widest = widest.max(f32::from(width));
    }
    let cap = (f32::from(window.viewport_size().width) - 40.)
        .min(super::CONTENT_MAX_WIDTH)
        .max(360.);
    px((widest + 40.).clamp(360., cap))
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
