use super::*;
use gpui::Entity;
use gpui_base::input::{InputEvent, InputState};

const PAGE: usize = 8;

#[derive(IntoElement)]
pub(super) struct Table {
    pub key: String,
    pub spec: Arc<Value>,
    pub t: Tokens,
    pub reduced: bool,
    pub col_w: f32,
}

#[derive(Default, Clone, PartialEq)]
struct Selection {
    tab: Option<String>,
    filter: Option<String>,
    sort: Option<(usize, bool)>,
    page: usize,
}

struct State {
    search: Entity<InputState>,
    selection: Selection,
    menu: bool,
    change: Option<Change>,
}

// Keep the headers and hit targets fixed. Only pointer navigation gets a
// directional cue. A sort/filter replaces the results in place.
#[derive(Clone, Copy)]
struct Change {
    at: Instant,
    offset: f32,
    tab: bool,
}

impl Change {
    fn between(old: &Selection, new: &Selection, instant: bool) -> Option<Self> {
        if instant || old == new {
            return None;
        }
        let tab = old.tab != new.tab;
        let direction = if tab {
            new.tab.cmp(&old.tab)
        } else if old.filter == new.filter && old.sort == new.sort {
            new.page.cmp(&old.page)
        } else {
            std::cmp::Ordering::Equal
        };
        Some(Self {
            at: Instant::now(),
            offset: match direction {
                std::cmp::Ordering::Greater => 5.,
                std::cmp::Ordering::Less => -5.,
                std::cmp::Ordering::Equal => 0.,
            },
            tab,
        })
    }
}

fn cell(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "—".into(),
        _ => v.to_string(),
    }
}

fn facet(s: &Value, key: &str, skip: Option<usize>) -> Option<(usize, Vec<String>)> {
    let cols = list(&s["columns"]);
    let rows = list(&s["rows"]);
    let explicit = s.get(key);
    let mut choices = Vec::new();
    for (i, col) in cols.iter().enumerate() {
        if Some(i) == skip || explicit.is_some_and(|name| name != col) {
            continue;
        }
        let values = rows
            .iter()
            .map(|row| cell(&row[i]))
            .collect::<std::collections::BTreeSet<_>>();
        if values.len() > 1 && (explicit.is_some() || values.len() <= 12) {
            let categorical = values.len() < rows.len() && rows.iter().all(|r| r[i].is_string());
            choices.push((!categorical, values.len(), i, values.into_iter().collect()));
        }
    }
    choices
        .into_iter()
        .min_by_key(|v| (v.0, v.1))
        .map(|(_, _, i, values)| (i, values))
}

fn matching_rows<'a>(
    rows: &'a [Value],
    query: &str,
    state: &Selection,
    filter: Option<usize>,
) -> Vec<&'a Value> {
    let q = query.trim().to_lowercase();
    let mut result = rows
        .iter()
        .filter(|row| {
            filter
                .zip(state.filter.as_ref())
                .is_none_or(|(i, v)| cell(&row[i]) == *v)
                && (q.is_empty()
                    || list(row)
                        .iter()
                        .any(|v| cell(v).to_lowercase().contains(&q)))
        })
        .collect::<Vec<_>>();
    if let Some((i, desc)) = state.sort {
        result.sort_by(|a, b| {
            let order = match (a[i].as_f64(), b[i].as_f64()) {
                (Some(x), Some(y)) => x.total_cmp(&y),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                _ => cell(&a[i]).to_lowercase().cmp(&cell(&b[i]).to_lowercase()),
            };
            if desc { order.reverse() } else { order }
        });
    }
    result
}

fn retain_tab(rows: &mut Vec<&Value>, tab: Option<usize>, sel: &Selection) {
    if let Some((i, choice)) = tab.zip(sel.tab.as_ref()) {
        rows.retain(|r| cell(&r[i]) == *choice);
    }
}

const ROW_H: f32 = 38.;
const TABS_H: f32 = 36.;
const TOOLBAR_H: f32 = 52.;
const HEADER_H: f32 = 32.;
const FOOTER_H: f32 = 42.;

pub(super) fn height(s: &Value) -> Pixels {
    let n = list(&s["rows"]).len().min(PAGE);
    let reserved = list(&s["columns"]).iter().position(|c| c == &s["filter"]);
    let tabs = if facet(s, "tabs", reserved).is_some() {
        TABS_H
    } else {
        0.
    };
    zpx(10. + TOOLBAR_H + tabs + HEADER_H + ROW_H * n as f32 + FOOTER_H)
}

// Only infer meaning for explicitly named status fields. Other strings stay literal.
fn status_tone(column: &str, value: &str, t: Tokens) -> Option<u32> {
    if !matches!(
        column.trim().to_ascii_lowercase().as_str(),
        "status" | "state" | "health"
    ) {
        return None;
    }
    Some(match value.trim().to_ascii_lowercase().as_str() {
        "healthy" | "ok" | "success" | "succeeded" | "active" | "ready" | "online" | "complete"
        | "completed" | "passed" => t.success,
        "pending" | "warning" | "delayed" | "degraded" | "blocked" | "paused" => t.warning,
        "failed" | "error" | "critical" | "down" | "offline" => t.danger,
        "running" | "in progress" | "processing" => t.info,
        _ => t.text_muted,
    })
}

fn action(id: impl Into<SharedString>, t: Tokens) -> gpui::Stateful<Div> {
    div()
        .id(id.into())
        .role(gpui::Role::Button)
        .focusable()
        .tab_stop(true)
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .gap_1p5()
        .h(zpx(28.))
        .rounded(zpx(6.))
        .cursor_pointer()
        .text_color(c(t.text_muted))
        .hover(move |el| el.bg(c(t.hover)).text_color(c(t.text)))
        .active(move |el| el.bg(c(t.selected)))
        .focus_visible(move |el| el.bg(c(t.selected)).text_color(c(t.text)))
}

fn select(
    id: impl Into<SharedString>,
    t: Tokens,
    state: &Entity<State>,
    change: impl Fn(&mut Selection) + 'static,
) -> gpui::Stateful<Div> {
    let state = state.clone();
    action(id, t).on_click(move |_, window, cx| {
        state.update(cx, |v, cx| {
            v.menu = false;
            let old = v.selection.clone();
            change(&mut v.selection);
            v.change = Change::between(
                &old,
                &v.selection,
                cx.reduce_motion() || window.last_input_was_keyboard(),
            );
            cx.notify();
        })
    })
}

fn search_box(state: &Entity<State>, t: Tokens, cx: &App) -> Div {
    let input = state.read(cx).search.clone();
    let filled = !input.read(cx).value().is_empty();
    let focus = input.clone();
    div()
        .flex()
        .items_center()
        .gap_1p5()
        .w(zpx(168.))
        .min_w(zpx(86.))
        .h(zpx(29.))
        .px_2()
        .bg(crate::style::ink(t, 0.024))
        .border_1()
        .border_color(c(t.border))
        .rounded(zpx(7.))
        .text_color(c(t.text_muted))
        .cursor_text()
        .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
            focus.update(cx, |s, cx| s.focus(window, cx));
        })
        .child(Icon::Search.el(zpx(13.)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_color(c(t.text))
                .child(input.clone()),
        )
        .when(filled, |e| {
            e.child(
                action("clear-search", t)
                    .size(zpx(17.))
                    .aria_label("Clear search")
                    .child(Icon::Close.el(zpx(12.)))
                    .on_click(move |_, window, cx| {
                        input.update(cx, |input, cx| {
                            input.set_value("", window, cx);
                            input.focus(window, cx);
                        });
                    }),
            )
        })
}

fn filter_control(
    state: &Entity<State>,
    column: String,
    values: Vec<String>,
    key: &str,
    t: Tokens,
    reduced: bool,
    cx: &App,
) -> Div {
    let view = state.read(cx);
    let open = view.menu;
    let filter = &view.selection.filter;
    let toggle = state.clone();
    let trigger = action("filter", t)
        .px_2()
        .h(zpx(29.))
        .border_1()
        .border_color(c(t.border))
        .when(open || filter.is_some(), |el| {
            el.bg(c(t.selected)).text_color(c(t.text))
        })
        .aria_label(format!("Filter by {column}"))
        .child(Icon::FilterLines.el(zpx(14.)))
        .child(
            div()
                .max_w(zpx(92.))
                .truncate()
                .child(filter.clone().unwrap_or_else(|| "Filter".into())),
        )
        .child(Icon::ChevronDown.el(zpx(11.)))
        .on_click(move |_, _, cx| {
            toggle.update(cx, |v, cx| {
                v.menu = !open;
                cx.notify();
            })
        });
    let wrap = div().relative().flex_none().child(trigger);
    if !open {
        return wrap;
    }
    let dismiss = state.clone();
    let mut menu = div()
        .id("table-filter-options")
        .occlude()
        .w(zpx(190.))
        .p_1()
        .floating_surface(t)
        .rounded(zpx(9.))
        .text_size(zpx(12.))
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down_out(move |_, _, cx| {
            dismiss.update(cx, |v, cx| {
                v.menu = false;
                cx.notify();
            })
        })
        .child(
            div()
                .px_2()
                .py_1()
                .truncate()
                .text_color(c(t.text_muted))
                .text_size(zpx(11.))
                .child(format!("Filter by {column}")),
        );
    let mut options = div()
        .id("filter-values")
        .max_h(zpx(224.))
        .overflow_y_scroll();
    for (i, value) in std::iter::once(None)
        .chain(values.into_iter().map(Some))
        .enumerate()
    {
        let checked = filter == &value;
        let label = value.clone().unwrap_or_else(|| "All".into());
        let tone = value.as_ref().and_then(|v| status_tone(&column, v, t));
        options = options.child(
            select(format!("filter-{i}"), t, state, move |sel| {
                sel.filter = value.clone();
                sel.page = 0;
            })
            .w_full()
            .px_2()
            .justify_start()
            .text_color(c(t.text))
            .when_some(tone, |el, color| el.child(dot(color)))
            .child(div().flex_1().truncate().child(label))
            .when(checked, |el| el.child(Icon::Check.el(zpx(13.)))),
        );
    }
    menu = menu.child(options);
    wrap.child(anchored_copy_dropdown(
        menu,
        &format!("records-filter-{key}"),
        zpx(34.),
        None,
        reduced,
        1,
    ))
}

fn dot(color: u32) -> Div {
    div().flex_none().size(zpx(6.)).rounded_full().bg(c(color))
}

fn tab_bar(
    state: &Entity<State>,
    rows: &[&Value],
    revealed: f32,
    column: usize,
    values: Vec<String>,
    t: Tokens,
    cx: &App,
) -> gpui::Stateful<Div> {
    let selection = &state.read(cx).selection;
    let mut counts = std::collections::HashMap::new();
    for r in rows {
        *counts.entry(cell(&r[column])).or_insert(0usize) += 1;
    }
    let mut bar = div()
        .id("tabs")
        .flex()
        .items_center()
        .gap_3()
        .px_3()
        .h(zpx(TABS_H))
        .overflow_x_scroll();
    for (i, choice) in std::iter::once(None)
        .chain(values.into_iter().map(Some))
        .enumerate()
    {
        let active = selection.tab == choice;
        let count = choice
            .as_ref()
            .map_or(rows.len(), |v| counts.get(v).copied().unwrap_or(0));
        let label = choice.clone().unwrap_or_else(|| "All".into());
        let tab = select(format!("tab-{i}"), t, state, move |v| {
            v.tab = choice.clone();
            v.page = 0;
        })
        .px_1()
        .h(zpx(26.))
        .font_weight(FontWeight::MEDIUM)
        .when(active, |e| e.text_color(c(t.text)))
        .child(div().max_w(zpx(138.)).truncate().child(label))
        .child(
            div()
                .text_size(zpx(10.5))
                .px_1()
                .rounded(zpx(4.))
                .bg(crate::style::ink(t, if active { 0.1 } else { 0.045 }))
                .child(count.to_string()),
        );
        bar = bar.child(
            div()
                .flex_none()
                .h_full()
                .flex()
                .items_center()
                .relative()
                .child(tab)
                .when(active, |el| {
                    el.child(
                        div()
                            .absolute()
                            .bottom_0()
                            .h(zpx(2.))
                            .left(relative((1. - revealed) * 0.5))
                            .w(relative(revealed))
                            .rounded_full()
                            .bg(c(t.text)),
                    )
                }),
        );
    }
    bar
}

fn numeric_column(rows: &[Value], i: usize) -> bool {
    let mut found = false;
    for r in rows {
        if r[i].is_null() {
            continue;
        }
        if !r[i].is_number() {
            return false;
        }
        found = true;
    }
    found
}

fn grid(
    state: &Entity<State>,
    cols: &[Value],
    rows: &[Value],
    page_rows: &[&Value],
    transition: (f32, f32),
    t: Tokens,
    cx: &App,
) -> gpui::Stateful<Div> {
    let sort = state.read(cx).selection.sort;
    let numeric = (0..cols.len())
        .map(|i| numeric_column(rows, i))
        .collect::<Vec<_>>();
    let row = || {
        div()
            .flex()
            .w_full()
            .min_w(zpx(130. * cols.len() as f32))
            .items_center()
            .border_t_1()
            .border_color(crate::style::ink(t, 0.085))
    };
    let mut head = row()
        .h(zpx(HEADER_H))
        .bg(crate::style::ink(t, 0.035))
        .text_size(zpx(11.5))
        .font_weight(FontWeight::MEDIUM);
    for (i, col) in cols.iter().enumerate() {
        let active = sort.filter(|(j, _)| *j == i);
        let group = SharedString::from(format!("column-{i}"));
        let arrow = div()
            .flex_none()
            .when(active.is_none(), |el| {
                el.opacity(0.)
                    .group_hover(group.clone(), |el| el.opacity(1.))
            })
            .child(match active {
                Some((_, true)) => Icon::ArrowDown.el(zpx(12.)),
                Some(_) => Icon::ArrowDown
                    .el(zpx(12.))
                    .with_transformation(gpui::Transformation::rotate(gpui::radians(
                        std::f32::consts::PI,
                    ))),
                None => Icon::ArrowUpDown.el(zpx(12.)),
            });
        head = head.child(
            div().flex_1().min_w_0().child(
                select(format!("sort-{i}"), t, state, move |v| {
                    v.sort = Some((i, v.sort == Some((i, false))));
                    v.page = 0;
                })
                .group(group)
                .w_full()
                .px_3()
                .h(zpx(HEADER_H - 1.))
                .rounded_none()
                .aria_label(format!("Sort by {}", cell(col)))
                .when(active.is_some(), |e| e.text_color(c(t.text)))
                .when(!numeric[i], |e| e.justify_start())
                .when(numeric[i], |e| e.flex_row_reverse().justify_end())
                .child(div().truncate().child(cell(col)))
                .child(arrow),
            ),
        );
    }
    let mut body = div().id("records").overflow_x_scroll().child(head);
    for (row_index, r) in page_rows.iter().enumerate() {
        body = body.child(
            row()
                .h(zpx(ROW_H))
                .relative()
                .left(zpx(transition.0))
                .opacity(transition.1)
                .hover(move |e| e.bg(crate::style::ink(t, 0.035)))
                .children(cols.iter().enumerate().map(|(i, col)| {
                    let value = cell(&r[i]);
                    let tone = status_tone(text(col), &value, t);
                    let mut content = div()
                        .flex_1()
                        .min_w_0()
                        .px_3()
                        .flex()
                        .items_center()
                        .when(i == 0, |e| e.font_weight(FontWeight::MEDIUM))
                        .when(i != 0, |e| e.text_color(crate::style::ink(t, 0.80)))
                        .when(numeric[i], |e| {
                            e.justify_end().tabular_figures().text_size(zpx(11.5))
                        })
                        .when(r[i].is_null(), |e| e.text_color(c(t.text_faint)));
                    let label = div().min_w_0().truncate().child(value.clone());
                    content = if let Some(color) = tone {
                        content.child(
                            div()
                                .flex()
                                .min_w_0()
                                .items_center()
                                .gap_1p5()
                                .px_2()
                                .h(zpx(21.))
                                .rounded_full()
                                .bg(c(color).opacity(0.09))
                                .text_color(c(color))
                                .text_size(zpx(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .child(dot(color))
                                .child(label),
                        )
                    } else {
                        content.child(label)
                    };
                    let tip_value = value.clone();
                    let cell_el = content.id(("cell", row_index * 12 + i));
                    if tip_value.chars().count() > 16 {
                        cell_el.keel_tooltip(move |_, cx| {
                            cx.new(|_| crate::view::Tip::new(tip_value.clone(), t)).into()
                        })
                    } else {
                        cell_el
                    }
                })),
        );
    }
    body
}

fn footer(state: &Entity<State>, page: usize, total: usize, t: Tokens) -> Div {
    let pages = total.div_ceil(PAGE);
    let start = page * PAGE + 1;
    let end = ((page + 1) * PAGE).min(total);
    let mut footer = div()
        .flex()
        .items_center()
        .gap_1()
        .px_3()
        .h(zpx(FOOTER_H))
        .border_t_1()
        .border_color(crate::style::ink(t, 0.085))
        .text_color(c(t.text_muted))
        .text_size(zpx(11.5))
        .child(div().flex_1().child(if total == 1 {
            "1 row".into()
        } else if pages == 1 {
            format!("{total} rows")
        } else {
            format!("{start}–{end} of {total} rows")
        }));
    if pages > 1 {
        footer = footer.child(div().mr_2().child(format!("Page {} of {pages}", page + 1)));
        for (id, icon, target) in [
            ("Previous page", Icon::Back, page.checked_sub(1)),
            (
                "Next page",
                Icon::Forward,
                (page + 1 < pages).then_some(page + 1),
            ),
        ] {
            let wrap = div()
                .size(zpx(25.))
                .rounded(zpx(6.))
                .border_1()
                .border_color(c(t.border))
                .flex()
                .items_center()
                .justify_center();
            footer = footer.child(if let Some(to) = target {
                wrap.child(
                    select(id, t, state, move |v| v.page = to)
                        .size_full()
                        .aria_label(id)
                        .child(icon.el(zpx(13.))),
                )
            } else {
                wrap.opacity(0.4).child(icon.el(zpx(13.)))
            });
        }
    }
    footer
}

fn stacked_records(
    cols: &[Value],
    rows: &[Value],
    page_rows: &[&Value],
    t: Tokens,
) -> Div {
    let numeric = (0..cols.len())
        .map(|i| numeric_column(rows, i))
        .collect::<Vec<_>>();
    let mut list_el = div().w_full().flex().flex_col();
    for r in page_rows {
        let primary = cell(&r[0]);
        let primary_tone = status_tone(text(&cols[0]), &primary, t);
        let mut card = div()
            .w_full()
            .px_3()
            .py(zpx(9.))
            .border_t_1()
            .border_color(crate::style::ink(t, 0.085))
            .flex()
            .flex_col()
            .gap(zpx(5.));
        let mut head = div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(zpx(6.))
            .child(
                div()
                    .min_w_0()
                    .t_body()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(t.text))
                    .child(primary),
            );
        if let Some(color) = primary_tone {
            head = head.child(dot(color));
        }
        card = card.child(head);
        for (i, col) in cols.iter().enumerate().skip(1) {
            let value = cell(&r[i]);
            let tone = status_tone(text(col), &value, t);
            let mut kv = div()
                .w_full()
                .flex()
                .items_baseline()
                .justify_between()
                .gap(zpx(10.))
                .t_small()
                .child(
                    div()
                        .flex_none()
                        .text_color(c(t.text_muted))
                        .child(cell(col)),
                );
            let val_el = div()
                .min_w_0()
                .text_right()
                .when(numeric[i], |e| e.tabular_figures())
                .text_color(c(if r[i].is_null() {
                    t.text_faint
                } else {
                    t.text
                }))
                .child(value);
            if let Some(color) = tone {
                kv = kv.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .px(zpx(6.))
                        .h(zpx(19.))
                        .rounded_full()
                        .bg(c(color).opacity(0.09))
                        .text_color(c(color))
                        .t_caption()
                        .font_weight(FontWeight::MEDIUM)
                        .child(dot(color))
                        .child(cell(&r[i])),
                );
            } else {
                kv = kv.child(val_el);
            }
            card = card.child(kv);
        }
        list_el = list_el.child(card);
    }
    list_el
}

impl RenderOnce for Table {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            key,
            spec: s,
            t,
            reduced,
            col_w,
        } = self;
        let state = window.use_keyed_state(
            SharedString::from(format!("table-state-{key}")),
            cx,
            |window, cx| {
                let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search…"));
                cx.subscribe(&search, |v: &mut State, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        v.change = None;
                        v.selection.page = 0;
                        cx.notify();
                    }
                })
                .detach();
                State {
                    search,
                    selection: Selection::default(),
                    menu: false,
                    change: None,
                }
            },
        );
        let view = state.read(cx);
        let sel = &view.selection;
        let change = view
            .change
            .filter(|_| !reduced && !window.last_input_was_keyboard());
        let progress = progress(change.map(|c| c.at), Instant::now(), 0, motion::TAB_SWITCH);
        if progress < 1. {
            window.request_animation_frame();
        }
        let underline = if change.is_some_and(|c| c.tab) {
            progress
        } else {
            1.
        };
        let transition = (
            change.map_or(0., |c| c.offset) * (1. - progress),
            0.68 + 0.32 * progress,
        );
        let cols = list(&s["columns"]);
        let rows = list(&s["rows"]);
        let reserved = cols.iter().position(|c| c == &s["filter"]);
        let tabs = facet(&s, "tabs", reserved);
        let tab = tabs.as_ref().map(|v| v.0);
        let filters = facet(&s, "filter", tab);
        let mut data = matching_rows(
            rows,
            &view.search.read(cx).value(),
            sel,
            filters.as_ref().map(|v| v.0),
        );
        // Count matches before narrowing to one tab, so each badge predicts its result.
        let bar = tabs.map(|(i, values)| tab_bar(&state, &data, underline, i, values, t, cx));
        retain_tab(&mut data, tab, sel);
        let page = sel.page.min(data.len().saturating_sub(1) / PAGE);
        let start = page * PAGE;
        let end = (start + PAGE).min(data.len());
        let toolbar = div()
            .flex()
            .items_center()
            .h(zpx(TOOLBAR_H))
            .gap_2()
            .px_3()
            .child(Icon::TableGrid.el(zpx(16.)).text_color(c(t.text_muted)))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_size(zpx(13.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(s["title"].as_str().unwrap_or("Records").to_owned()),
            )
            .child(search_box(&state, t, cx))
            .when_some(filters, |e, (i, values)| {
                e.child(filter_control(
                    &state,
                    cell(&cols[i]),
                    values,
                    &key,
                    t,
                    reduced || window.last_input_was_keyboard(),
                    cx,
                ))
            });
        let escape = state.clone();
        let mut card = frame(t)
            .id(SharedString::from(key))
            .flex()
            .flex_col()
            .on_key_down(move |event, _, cx| {
                if event.keystroke.key == "escape" && escape.read(cx).menu {
                    escape.update(cx, |v, cx| {
                        v.menu = false;
                        cx.notify();
                        cx.stop_propagation();
                    });
                }
            })
            .child(toolbar)
            .children(bar)
            .child(if col_w < 420. && cols.len() <= 5 {
                stacked_records(cols, rows, &data[start..end], t).into_any_element()
            } else {
                let g = grid(
                    &state,
                    cols,
                    rows,
                    &data[start..end],
                    transition,
                    t,
                    cx,
                );
                if col_w < 130. * cols.len() as f32 {
                    div()
                        .relative()
                        .w_full()
                        .child(g)
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .right_0()
                                .w(zpx(24.))
                                .bg(gpui::linear_gradient(
                                    90.,
                                    gpui::linear_color_stop(c(t.floating).opacity(0.), 0.),
                                    gpui::linear_color_stop(c(t.floating), 1.),
                                )),
                        )
                        .into_any_element()
                } else {
                    g.into_any_element()
                }
            });
        if data.is_empty() {
            let reset = state.clone();
            card = card.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_2()
                    .py_5()
                    .text_color(c(t.text_muted))
                    .child(Icon::Search.el(zpx(18.)))
                    .child("No matching rows")
                    .child(
                        action("reset", t)
                            .border_1()
                            .border_color(c(t.border))
                            .px_2()
                            .text_color(c(t.text))
                            .child("Clear filters")
                            .on_click(move |_, window, cx| {
                                let input = reset.read(cx).search.clone();
                                input.update(cx, |s, cx| s.set_value("", window, cx));
                                reset.update(cx, |v, cx| {
                                    v.selection = Selection::default();
                                    cx.notify();
                                });
                            }),
                    ),
            );
        } else {
            card = card.child(footer(&state, page, data.len(), t));
        }
        card
    }
}

#[test]
fn numeric_alignment_skips_nulls_and_excludes_identifiers() {
    let rows = serde_json::json!([[1, "002", null], [null, "001", null], [8, "003", null]]);
    assert!(numeric_column(list(&rows), 0));
    assert!(!numeric_column(list(&rows), 1));
    assert!(!numeric_column(list(&rows), 2));
}
#[test]
fn rich_cards_filter_search_and_numeric_sort() {
    let s = serde_json::json!({"columns":["Team","Status","Name","Count"],"rows":[["A","OK","First",10],["A","OK","FIRST b",2],["A","Fail","First",1],["B","OK","First",0],["A","OK","Other",3]],"tabs":"Team","filter":"Status"});
    let sel = Selection {
        tab: Some("A".into()),
        filter: Some("OK".into()),
        sort: Some((3, false)),
        page: 0,
    };
    let tab = facet(&s, "tabs", None).unwrap().0;
    let filter = facet(&s, "filter", Some(tab)).unwrap().0;
    let mut rows = matching_rows(list(&s["rows"]), "first", &sel, Some(filter));
    assert_eq!(rows.len(), 3);
    retain_tab(&mut rows, Some(tab), &sel);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0][3], 2);
    assert_eq!(rows[1][3], 10);
}

#[test]
fn rich_cards_table_motion_is_directional_and_skips_keyboard_or_reduced() {
    let first = Selection::default();
    let second = Selection {
        page: 1,
        ..Default::default()
    };
    assert!(Change::between(&first, &first, false).is_none());
    assert!(Change::between(&first, &second, true).is_none());
    assert!(Change::between(&first, &second, false).unwrap().offset > 0.);
    assert!(Change::between(&second, &first, false).unwrap().offset < 0.);
    let sorted = Selection {
        sort: Some((1, true)),
        ..Default::default()
    };
    assert_eq!(Change::between(&second, &sorted, false).unwrap().offset, 0.);
}
