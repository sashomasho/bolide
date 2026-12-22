//! The saved-search editor: creating, editing, deleting and reordering saved searches.

use crate::keymap;
use crate::{
    config::{self, AppConfig, SavedSearch},
    icons::{effective_search_icon, lucide_icon, search_icons, total_icon_count},
};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::{
    AppContext, Context, Entity, Focusable, FontWeight, InteractiveElement, IntoElement,
    MouseButton, ParentElement, StatefulInteractiveElement, Styled, Subscription, Window,
    component::{
        ActiveTheme, Sizable,
        button::{Button, ButtonVariants},
        tooltip::Tooltip,
    },
    div,
    prelude::FluentBuilder,
    rems, rgba, transparent_black,
};

use super::*;

pub(super) struct SearchEditorState {
    /// Original name when editing an existing saved search; `None` when creating a new one.
    old_name: Option<String>,
    name_input: Entity<InputState>,
    query_input: Entity<InputState>,
    group_input: Entity<InputState>,
    icon_filter_input: Entity<InputState>,
    selected_icon: Option<String>,
    _subs: Vec<Subscription>,
}

impl AppView {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn open_search_editor(
        &mut self,
        old_name: Option<String>,
        initial_name: String,
        initial_query: String,
        initial_icon: Option<String>,
        initial_group: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.help_open = false;
        self.undo_confirm_open = false;
        self.tag_prompt = None;
        self.context_menu = None;
        self.delete_confirm_target = None;
        self.bulk_confirm = None;
        self.attachment_confirm = None;
        self.attachment_modal = None;

        let name_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Display name (e.g. Alerts, Receipts)")
                .default_value(initial_name)
        });
        let query_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Notmuch query (e.g. tag:alerts and date:7d..)")
                .default_value(initial_query)
        });
        let group_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Optional sidebar group (e.g. Work)")
                .default_value(initial_group.unwrap_or_default())
        });
        let icon_filter_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(format!(
                "Filter {} Lucide icons (e.g. mail, bell, bug, work)…",
                total_icon_count()
            ))
        });

        let name_focus = name_input.read(cx).focus_handle(cx);
        window.focus(&name_focus, cx);

        let sub_name = cx.subscribe_in(
            &name_input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.submit_search_editor(window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            },
        );
        let sub_query = cx.subscribe_in(
            &query_input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.submit_search_editor(window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            },
        );
        let sub_group = cx.subscribe_in(
            &group_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.submit_search_editor(window, cx)
                }
            },
        );
        let sub_icon = cx.subscribe_in(
            &icon_filter_input,
            window,
            |_, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            },
        );

        self.search_editor = Some(SearchEditorState {
            old_name,
            name_input,
            query_input,
            group_input,
            icon_filter_input,
            selected_icon: initial_icon,
            _subs: vec![sub_name, sub_query, sub_group, sub_icon],
        });
        cx.notify();
    }

    pub(super) fn open_save_current_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = match self.tabs.get(self.active_tab).map(|t| &t.kind) {
            Some(TabKind::Search { query, .. }) => query.clone(),
            _ => return,
        };
        let suggested = query
            .trim()
            .strip_prefix("tag:")
            .unwrap_or(query.trim())
            .to_string();
        self.open_search_editor(None, suggested, query, None, None, window, cx);
    }

    fn close_search_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search_editor.take().is_some() {
            self.restore_focus(window, cx);
            cx.notify();
        }
    }

    fn submit_search_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &self.search_editor else {
            return;
        };
        let name = editor.name_input.read(cx).value().trim().to_string();
        let query = editor.query_input.read(cx).value().trim().to_string();
        let group_raw = editor.group_input.read(cx).value().trim().to_string();
        if name.is_empty() || query.is_empty() {
            self.show_toast("Name and query are required".to_string(), true, cx);
            return;
        }
        let old_name = editor.old_name.clone();
        let cfg = AppConfig::global(cx);
        // The editor has no key field: keep the one set in config.toml.
        let key = old_name.as_deref().and_then(|old| {
            cfg.searches
                .iter()
                .find(|s| s.name == old)
                .and_then(|s| s.key.clone())
        });
        let entry = SavedSearch {
            name: name.clone(),
            query,
            icon: editor.selected_icon.clone(),
            group: if group_raw.is_empty() {
                None
            } else {
                Some(group_raw)
            },
            key,
        };
        let path = cfg.path.clone();
        let seed = if cfg.searches.is_empty() {
            cfg.effective_searches()
        } else {
            Vec::new()
        };

        match config::upsert_saved_search_on_disk(&path, old_name.as_deref(), &entry, &seed) {
            Ok(()) => {
                self.search_editor = None;
                self.reload_config_and_notify(cx);
                self.restore_focus(window, cx);
                self.show_toast(format!("Saved search \"{name}\""), false, cx);
            }
            Err(err) => {
                self.show_toast(format!("Could not save search: {err:#}"), true, cx);
            }
        }
    }

    fn delete_saved_search(&mut self, name: &str, cx: &mut Context<Self>) {
        let cfg = AppConfig::global(cx);
        let path = cfg.path.clone();
        let seed = if cfg.searches.is_empty() {
            cfg.effective_searches()
        } else {
            Vec::new()
        };
        match config::delete_saved_search_on_disk(&path, name, &seed) {
            Ok(()) => {
                self.reload_config_and_notify(cx);
                self.show_toast(format!("Deleted search \"{name}\""), false, cx);
            }
            Err(err) => {
                self.show_toast(format!("Could not delete search: {err:#}"), true, cx);
            }
        }
    }

    pub(super) fn reorder_saved_searches(
        &mut self,
        ordered_names: &[String],
        cx: &mut Context<Self>,
    ) {
        let cfg = AppConfig::global(cx);
        let path = cfg.path.clone();
        let seed = if cfg.searches.is_empty() {
            cfg.effective_searches()
        } else {
            Vec::new()
        };
        match config::reorder_saved_searches_on_disk(&path, ordered_names, &seed) {
            Ok(()) => {
                self.reload_config_and_notify(cx);
            }
            Err(err) => {
                self.show_toast(format!("Could not reorder searches: {err:#}"), true, cx);
            }
        }
    }

    pub(super) fn request_delete_saved_search(
        &mut self,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.help_open = false;
        self.undo_confirm_open = false;
        self.tag_prompt = None;
        self.search_editor = None;
        self.context_menu = None;
        self.bulk_confirm = None;
        self.attachment_confirm = None;
        self.attachment_modal = None;
        self.delete_confirm_target = Some(name);
        window.focus(&self.delete_confirm_focus, cx);
        cx.notify();
    }

    fn close_delete_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.delete_confirm_target.take().is_some() {
            self.restore_focus(window, cx);
            cx.notify();
        }
    }

    fn confirm_delete_saved_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(name) = self.delete_confirm_target.take() {
            self.delete_saved_search(&name, cx);
            self.restore_focus(window, cx);
            cx.notify();
        }
    }

    pub(super) fn render_search_editor_overlay(
        &self,
        editor: &SearchEditorState,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let bg = theme.background;
        let secondary = theme.secondary;
        let border = theme.border;
        let fg = theme.foreground;
        let muted_fg = theme.muted_foreground;
        let hover_bg = theme.list_hover;
        let active_bg = theme.list_active;
        let accent = theme.list_active_border;

        let filter = editor.icon_filter_input.read(cx).value().to_string();
        let preview_name = editor.name_input.read(cx).value().to_string();
        let preview_query = editor.query_input.read(cx).value().to_string();
        let active_icon = effective_search_icon(
            editor.selected_icon.as_deref(),
            &preview_name,
            &preview_query,
        );
        let icon_choices = search_icons(&filter, 96);

        let mut icon_grid = div()
            .id("search-editor-icon-grid")
            .max_h(rems(12.5))
            .overflow_y_scroll()
            .p_2()
            .rounded_md()
            .bg(secondary)
            .border_1()
            .border_color(border)
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_1();

        if icon_choices.is_empty() {
            icon_grid = icon_grid.child(
                div()
                    .w_full()
                    .py_3()
                    .text_center()
                    .text_xs()
                    .text_color(muted_fg)
                    .child("No matching Lucide icons"),
            );
        } else {
            for (ix, icon_name) in icon_choices.into_iter().enumerate() {
                let is_selected = editor.selected_icon.as_deref() == Some(icon_name);
                let chosen = icon_name.to_string();
                let tip_label = icon_name.to_string();
                icon_grid = icon_grid.child(
                    div()
                        .id(("icon-pick", ix))
                        .w_8()
                        .h_8()
                        .rounded_md()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .bg(if is_selected {
                            active_bg
                        } else {
                            transparent_black()
                        })
                        .hover(move |s| s.bg(if is_selected { active_bg } else { hover_bg }))
                        .tooltip(move |window, cx| {
                            Tooltip::new(tip_label.clone()).build(window, cx)
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(ed) = &mut this.search_editor {
                                ed.selected_icon = Some(chosen.clone());
                                cx.notify();
                            }
                        }))
                        .child(lucide_icon(icon_name).size_4().text_color(if is_selected {
                            fg
                        } else {
                            muted_fg
                        })),
                );
            }
        }

        let title = match &editor.old_name {
            Some(old) => format!("Edit Saved Search — {old}"),
            None => "New Saved Search".to_string(),
        };
        let delete_name = editor.old_name.clone();

        div()
            .id("search-editor-backdrop")
            .occlude()
            .key_context("SearchEditor")
            .on_action(cx.listener(|this, _: &keymap::DismissOverlay, window, cx| {
                this.close_search_editor(window, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.close_search_editor(window, cx);
                }),
            )
            .absolute()
            .inset_0()
            .bg(rgba(0x00000088))
            .flex()
            .items_center()
            .justify_center()
            .p_6()
            .child(
                div()
                    .id("search-editor-card")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .w(rems(34.0))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_5()
                    .rounded_lg()
                    .bg(bg)
                    .border_1()
                    .border_color(border)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_2()
                                    .child(lucide_icon(active_icon).size_4().text_color(accent))
                                    .child(
                                        div()
                                            .text_base()
                                            .font_weight(FontWeight::BOLD)
                                            .child(title),
                                    ),
                            )
                            .child(div().text_xs().text_color(muted_fg).child(
                                match &editor.selected_icon {
                                    Some(ic) => format!("icon: {ic}"),
                                    None => format!("icon: auto ({active_icon})"),
                                },
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(div().text_xs().text_color(muted_fg).child("Name"))
                            .child(Input::new(&editor.name_input).small().cleanable(true)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(div().text_xs().text_color(muted_fg).child("Notmuch query"))
                            .child(Input::new(&editor.query_input).small().cleanable(true)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(muted_fg)
                                    .child("Group (optional)"),
                            )
                            .child(Input::new(&editor.group_input).small().cleanable(true)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(muted_fg)
                                            .child("Icon (click to pick):"),
                                    )
                                    .when(editor.selected_icon.is_some(), |el| {
                                        el.child(
                                            Button::new("search-editor-icon-auto")
                                                .xsmall()
                                                .outline()
                                                .label("Reset to auto")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    if let Some(ed) = &mut this.search_editor {
                                                        ed.selected_icon = None;
                                                        cx.notify();
                                                    }
                                                })),
                                        )
                                    }),
                            )
                            .child(
                                Input::new(&editor.icon_filter_input)
                                    .small()
                                    .cleanable(true),
                            )
                            .child(icon_grid),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(div().when_some(delete_name, |el, del_name| {
                                el.child(
                                    Button::new("search-editor-delete")
                                        .small()
                                        .danger()
                                        .label("Delete")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.request_delete_saved_search(
                                                del_name.clone(),
                                                window,
                                                cx,
                                            );
                                        })),
                                )
                            }))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        Button::new("search-editor-cancel")
                                            .small()
                                            .outline()
                                            .label("Cancel (Esc)")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.close_search_editor(window, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("search-editor-save")
                                            .small()
                                            .primary()
                                            .label("Save (Enter)")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.submit_search_editor(window, cx);
                                            })),
                                    ),
                            ),
                    ),
            )
    }

    pub(super) fn render_delete_confirm_overlay(
        &self,
        name: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let matched_query = AppConfig::global(cx)
            .effective_searches()
            .into_iter()
            .find(|s| s.name == name)
            .map(|s| s.query);

        div()
            .id("delete-confirm-backdrop")
            .occlude()
            .track_focus(&self.delete_confirm_focus)
            .key_context("ConfirmDelete")
            .on_action(cx.listener(|this, _: &keymap::ConfirmOverlay, window, cx| {
                this.confirm_delete_saved_search(window, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::DismissOverlay, window, cx| {
                this.close_delete_confirm(window, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.close_delete_confirm(window, cx);
                }),
            )
            .absolute()
            .inset_0()
            .bg(rgba(0x00000088))
            .flex()
            .items_center()
            .justify_center()
            .p_6()
            .child(
                div()
                    .id("delete-confirm-card")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .w(rems(26.0))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_5()
                    .rounded_lg()
                    .bg(theme.background)
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(lucide_icon("trash").size_4().text_color(theme.danger))
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::BOLD)
                                    .child("Delete saved search?"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(theme.foreground)
                                    .child(format!("Remove \"{name}\" from your saved searches?")),
                            )
                            .when_some(matched_query, |el, query| {
                                el.child(
                                    div()
                                        .px_2()
                                        .py_1()
                                        .rounded_sm()
                                        .bg(theme.secondary)
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .truncate()
                                        .child(query),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("delete-confirm-cancel")
                                    .small()
                                    .outline()
                                    .label("Cancel (Esc / n)")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_delete_confirm(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("delete-confirm-ok")
                                    .small()
                                    .danger()
                                    .label("Delete (Enter / y)")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.confirm_delete_saved_search(window, cx);
                                    })),
                            ),
                    ),
            )
    }
}
