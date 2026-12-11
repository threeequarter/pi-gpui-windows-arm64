//! Subagent and todo indicators in the composer's activity row: a robot with
//! the live-run count and a TODO label that lights up while tasks are
//! unfinished. Each opens a popover carrying the lines the bridge publishes,
//! replacing the widget cards these two widgets used to render.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, Context, Corner, Hsla, MouseButton, MouseDownEvent, Pixels, Point,
    SharedString, StyledText, TextRun, Window, anchored, canvas, deferred, div, font, phi, point,
    px,
};
use serde_json::Value;

use super::ChatView;
use super::ansi::{self, StyledLine};
use super::widgets::render_line;
use crate::settings::{Settings, THEME_LIGHT};
use crate::ui::prelude::*;

pub(super) const POPOVER_WIDTH: f32 = 360.;
const POPOVER_MAX_HEIGHT: f32 = 420.;
const POPOVER_PADDING: f32 = 14.;
const RUN_GAP: f32 = 10.;
const LINE_GAP: f32 = 4.;
const SEPARATOR_HEIGHT: f32 = 1.;
const MAX_VISIBLE_RUNS: usize = 4;
const SUBAGENT_PROMPT_PREFIX: &str = "prompt:";
const SUBAGENT_RESULT_PREFIX: &str = "result:";
const DONE_KEY_PREFIX: &str = "subagents-done:";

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
    max_h: Pixels,
    close: impl Fn(&mut ChatView, &MouseDownEvent) -> bool + 'static,
) -> AnyElement {
    let colors = cx.theme().colors.clone();
    v_flex()
        .id(id)
        .w(px(POPOVER_WIDTH))
        .max_h(max_h)
        .overflow_y_scroll()
        .p(px(POPOVER_PADDING))
        .border_1()
        .border_color(colors.border_variant)
        .bg(colors.editor_background)
        .occlude()
        .on_mouse_down_out(cx.listener(move |this, event, _, cx| {
            if close(this, event) {
                cx.notify();
            }
        }))
        .child(body)
        .into_any_element()
}

fn anchored_popover(popover: AnyElement, offset: Point<gpui::Pixels>) -> AnyElement {
    div()
        .absolute()
        .top_0()
        .right_0()
        .child(
            deferred(
                anchored()
                    .anchor(Corner::BottomRight)
                    .offset(offset)
                    .snap_to_window_with_margin(px(8.))
                    .child(div().pb(px(6.)).child(popover)),
            )
            .with_priority(1),
        )
        .into_any_element()
}

fn status_lines(lines: &[StyledLine], cx: &mut Context<ChatView>) -> AnyElement {
    let settings = Settings::get(cx);
    let theme = cx.theme();
    let contrast = (theme.name.as_ref() == THEME_LIGHT).then_some(theme.colors.editor_background);
    v_flex()
        .gap(px(LINE_GAP))
        .font_family(settings.buffer_font_family.clone())
        .text_size(px(settings.buffer_font_size))
        .children(lines.iter().map(|line| render_line(line, true, contrast)))
        .into_any_element()
}

struct Run {
    key: String,
    done: bool,
    lines: Vec<StyledLine>,
    prompt: Option<String>,
    result: Option<String>,
}

impl Run {
    /// The secondary popover text: the task while live, the result once done.
    fn detail(&self) -> Option<&str> {
        if self.done {
            self.result.as_deref()
        } else {
            self.prompt.as_deref()
        }
    }
}

/// Height of the first four run blocks plus popover chrome; with more runs
/// the list scrolls at that height instead of growing.
fn runs_scroll_height(runs: &[Run], window: &Window, cx: &App) -> Option<Pixels> {
    if runs.len() <= MAX_VISIBLE_RUNS {
        return None;
    }
    let settings = Settings::get(cx);
    let font_size = px(settings.buffer_font_size);
    let line_height = phi().to_pixels(font_size.into(), window.rem_size());
    let wrap_width = px(POPOVER_WIDTH - 2. * POPOVER_PADDING);
    let run_font = font(settings.buffer_font_family.clone());
    let mut height = px(2. * POPOVER_PADDING + 2.);
    for (index, run) in runs.iter().take(MAX_VISIBLE_RUNS).enumerate() {
        if index > 0 {
            height += px(RUN_GAP + SEPARATOR_HEIGHT);
        }
        for (line_index, line) in run.lines.iter().enumerate() {
            if line_index > 0 {
                height += px(LINE_GAP);
            }
            let text_run = TextRun {
                len: line.text.len(),
                font: run_font.clone(),
                color: Hsla::default(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let wrapped = window
                .text_system()
                .shape_text(line.text.clone(), font_size, &[text_run], Some(wrap_width), None)
                .ok()?;
            for wrapped_line in &wrapped {
                height += wrapped_line.size(line_height).height;
            }
        }
    }
    Some(height)
}

#[derive(Default)]
pub(super) struct Subagents {
    runs: Vec<Run>,
    open: bool,
    prompt_open: Option<String>,
    /// Painted bounds of the prompt popup: a click inside it must not close
    /// the stats popover underneath.
    prompt_bounds: Rc<Cell<Option<Bounds<gpui::Pixels>>>>,
}

impl Subagents {
    /// A `setWidget` under a `subagents:<id>` (live) or `subagents-done:<id>`
    /// (finished) key; tagged prompt/result lines are plain text, unlike the
    /// ANSI stats. No lines removes the run.
    pub fn apply(&mut self, record: &Value) {
        let Some(key) = record["widgetKey"].as_str() else {
            return;
        };
        let mut raw = string_lines(record);
        let mut prompt = None;
        let mut result = None;
        raw.retain(|line| {
            if let Some(text) = line.strip_prefix(SUBAGENT_PROMPT_PREFIX) {
                prompt = Some(text.to_string());
                false
            } else if let Some(text) = line.strip_prefix(SUBAGENT_RESULT_PREFIX) {
                result = Some(text.to_string());
                false
            } else {
                true
            }
        });
        let existing = self.runs.iter().position(|run| run.key == key);
        if raw.is_empty() {
            if let Some(index) = existing {
                self.runs.remove(index);
            }
        } else {
            let run = Run {
                key: key.to_string(),
                done: key.starts_with(DONE_KEY_PREFIX),
                lines: raw.iter().map(|line| ansi::parse(line)).collect(),
                prompt,
                result,
            };
            if let Some(index) = existing {
                self.runs[index] = run;
            } else {
                self.runs.push(run);
            }
        }
        if self.runs.is_empty() {
            self.open = false;
            self.prompt_open = None;
        } else if self.prompt_open.as_ref().is_some_and(|key| {
            !self
                .runs
                .iter()
                .any(|run| &run.key == key && run.detail().is_some())
        }) {
            self.prompt_open = None;
        }
    }

    /// Live runs only; finished runs stay listed but do not count or pulse.
    pub fn count(&self) -> usize {
        self.runs.iter().filter(|run| !run.done).count()
    }

    pub fn toggle(&mut self) {
        self.open = !self.open;
        self.prompt_open = None;
    }

    pub fn close(&mut self) -> bool {
        self.prompt_open = None;
        std::mem::take(&mut self.open)
    }

    fn close_prompt(&mut self) -> bool {
        std::mem::take(&mut self.prompt_open).is_some()
    }

    pub fn render_indicator(&self, cx: &mut Context<ChatView>) -> AnyElement {
        let count = self.count();
        let interactive = !self.runs.is_empty();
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
            self.prompt_bounds.set(None);
            return None;
        }
        let colors = cx.theme().colors.clone();
        let mut body = v_flex().gap(px(RUN_GAP));
        for (index, run) in self.runs.iter().enumerate() {
            if index > 0 {
                body = body.child(div().h(px(SEPARATOR_HEIGHT)).bg(colors.border_variant));
            }
            let key = run.key.clone();
            let tooltip = if run.done {
                "Show result"
            } else {
                "Show prompt"
            };
            body = body.child(
                div()
                    .id(SharedString::from(key.clone()))
                    .when(run.detail().is_some(), |this| {
                        this.cursor_pointer()
                            .hover(|style| style.bg(colors.ghost_element_hover))
                            .tooltip(Tooltip::text(tooltip))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.subagents.prompt_open = Some(key.clone());
                                cx.notify();
                            }))
                    })
                    .child(status_lines(&run.lines, cx)),
            );
        }
        let prompt_bounds = self.prompt_bounds.clone();
        let stats = anchored_popover(
            popover(
                cx,
                "subagents-popover",
                body.into_any_element(),
                runs_scroll_height(&self.runs, window, cx).unwrap_or(px(POPOVER_MAX_HEIGHT)),
                move |this, event| {
                    if this.subagents.prompt_open.is_some()
                        && prompt_bounds
                            .get()
                            .is_some_and(|bounds| bounds.contains(&event.position))
                    {
                        return false;
                    }
                    this.subagents.close()
                },
            ),
            point(px(0.), px(0.)),
        );
        let prompt = self
            .prompt_open
            .as_ref()
            .and_then(|key| self.runs.iter().find(|run| &run.key == key))
            .and_then(|run| run.detail())
            .map(|prompt| {
                let settings = Settings::get(cx);
                let text = v_flex()
                    .font_family(settings.buffer_font_family.clone())
                    .text_size(px(settings.buffer_font_size))
                    .child(StyledText::new(prompt.to_string()));
                let cell = self.prompt_bounds.clone();
                let tracked = div()
                    .relative()
                    .child(popover(
                        cx,
                        "subagent-prompt-popover",
                        text.into_any_element(),
                        px(POPOVER_MAX_HEIGHT),
                        |this, _| this.subagents.close_prompt(),
                    ))
                    .child(
                        canvas(move |bounds, _, _| cell.set(Some(bounds)), |_, _, _, _| {})
                            .absolute()
                            .inset_0(),
                    );
                anchored_popover(
                    tracked.into_any_element(),
                    point(px(-(POPOVER_WIDTH + 8.)), px(0.)),
                )
            });
        if prompt.is_none() {
            self.prompt_bounds.set(None);
        }
        Some(
            div()
                .child(stats)
                .when_some(prompt, |this, prompt| this.child(prompt))
                .into_any_element(),
        )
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
        let body = status_lines(&self.lines, cx);
        Some(anchored_popover(
            popover(
                cx,
                "todos-popover",
                body,
                px(POPOVER_MAX_HEIGHT),
                |this, _| this.todos.close(),
            ),
            point(px(0.), px(0.)),
        ))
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
        assert_eq!(subagents.count(), 2);
        subagents.apply(&json!({ "widgetKey": "subagents:w1", "widgetLines": [] }));
        subagents.apply(&json!({
            "widgetKey": "subagents-done:w1",
            "widgetLines": ["w1 done", "result:all good"]
        }));
        assert_eq!(subagents.count(), 1);
        assert_eq!(subagents.runs.len(), 2);
        assert_eq!(subagents.runs[1].key, "subagents-done:w1");
        assert!(subagents.runs[1].done);
        assert_eq!(subagents.runs[1].result.as_deref(), Some("all good"));
        subagents.apply(&json!({ "widgetKey": "subagents-done:w1", "widgetLines": [] }));
        assert_eq!(subagents.runs.len(), 1);
        assert_eq!(subagents.runs[0].key, "subagents:w2");
    }

    #[test]
    fn done_runs_keep_history_and_result_popup() {
        let mut subagents = Subagents::default();
        subagents.apply(&json!({
            "widgetKey": "subagents-done:w1",
            "widgetLines": ["w1 done", "result:verdict"]
        }));
        assert_eq!(subagents.count(), 0);
        assert_eq!(subagents.runs.len(), 1);
        subagents.toggle();
        subagents.prompt_open = Some("subagents-done:w1".to_string());
        assert_eq!(subagents.runs[0].detail(), Some("verdict"));
        subagents.apply(&json!({ "widgetKey": "subagents-done:w1", "widgetLines": ["w1 done"] }));
        assert!(subagents.prompt_open.is_none());
        assert!(subagents.open);
    }

    #[test]
    fn prompt_popup_follows_its_run() {
        let mut subagents = Subagents::default();
        subagents.apply(&json!({
            "widgetKey": "subagents:w1",
            "widgetLines": ["w1 running", "prompt:do it"]
        }));
        subagents.toggle();
        subagents.prompt_open = Some("subagents:w1".to_string());
        subagents.apply(&json!({ "widgetKey": "subagents:w1", "widgetLines": ["w1 running"] }));
        assert!(subagents.prompt_open.is_none());
        subagents.prompt_open = Some("subagents:w1".to_string());
        subagents.apply(&json!({ "widgetKey": "subagents:w1", "widgetLines": [] }));
        assert!(subagents.prompt_open.is_none());
        assert!(!subagents.open);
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
