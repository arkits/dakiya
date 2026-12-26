//! Drawing the main window.

use dakiya_core::{Account, AttachmentInfo, Body, Folder, Role};
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Div, FontWeight, Pixels, SharedString, Stateful, Svg, Window, canvas, div, px, relative, uniform_list,
};
use gpuikit::DefaultIcons as Icons;
use gpuikit::elements::input::input;
use gpuikit::elements::tooltip::tooltip;
use gpuikit::input::bindings::{Copy, SelectAll};
use gpuikit::markdown::{MarkdownElement, MarkdownStyle};

use super::{Answer, Content, Mailbox, PRIMARY, Reader, Root, Tab, View, narrowed};
use crate::menu::*;
use crate::theme::{Palette, PaletteExt, alpha, icon, tool};
use crate::ui;

/// Height of the strip that holds the window buttons and the toolbars.
const TOP: f32 = 52.;
const ROW: f32 = 56.;
pub const SIDEBAR: f32 = 236.;
/// Room for the window buttons.
const LIGHTS: f32 = 84.;

impl Render for Root {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette();
        match self {
            Root::Mailbox(m) => div().size_full().child(m.clone()),
            Root::Failed(e) => {
                div().size_full().flex().flex_col().items_center().justify_center().gap(px(8.)).bg(p.page).text_color(p.text).children([
                    div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child("Dakiya can't open its local data"),
                    div().max_w(px(520.)).text_size(px(13.)).text_color(p.muted).child(e.clone()),
                ])
            }
        }
    }
}

fn folder_icon(role: Role) -> Svg {
    match role {
        Role::Inbox => Icons::envelope_closed(),
        Role::Flagged => Icons::star(),
        Role::Drafts => Icons::file_text(),
        Role::Sent => Icons::paper_plane(),
        Role::Archive => Icons::archive(),
        Role::All => Icons::card_stack(),
        Role::Junk => Icons::circle_backslash(),
        Role::Trash => Icons::trash(),
        Role::Other | Role::Category => Icons::bookmark(),
    }
}

fn folder_name(f: &Folder) -> SharedString {
    match f.role {
        Role::Inbox => "Inbox".into(),
        // `[Gmail]/Sent Mail`
        Role::Other => f.name.clone().into(),
        _ => f.name.rsplit('/').next().unwrap_or(&f.name).to_owned().into(),
    }
}

/// Centered text for panes with nothing to show.
fn blank(text: impl Into<SharedString>, p: Palette) -> Div {
    div().size_full().flex().items_center().justify_center().px(px(24.)).text_color(p.dim).child(text.into())
}

impl Mailbox {
    fn sidebar_row(
        &self,
        id: impl Into<gpui::ElementId>,
        svg: Svg,
        label: SharedString,
        unread: u32,
        view: View,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let p = cx.palette();
        let on = self.view == view && self.search.is_none();
        div()
            .id(id)
            .h(px(28.))
            .flex_none()
            .mx(px(8.))
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(8.))
            .rounded(px(6.))
            .cursor_pointer()
            .when(on, |d| d.bg(p.selected))
            .when(!on, |d| d.hover(move |s| s.bg(p.hover)))
            .child(icon(svg, 14., if on { p.accent } else { p.muted }))
            .child(div().flex_1().min_w_0().truncate().child(label))
            .when(unread > 0, |d| d.child(div().flex_none().text_size(px(11.5)).text_color(p.muted).child(unread.to_string())))
            .on_click(cx.listener(move |this, _, window, cx| this.open_view(view, window, cx)))
    }

    /// The heading above an account's folders, which hides and shows them.
    fn account_row(&self, i: usize, a: &Account, several: bool, collapsed: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = cx.palette();
        let inboxes = self.folders.iter().filter(|f| f.role == Role::Inbox && f.account == a.id);
        let unread: u32 = inboxes.map(|f| self.inbox_unread(f)).sum();
        // The open folder may be one of those that are hidden.
        let inside = matches!(self.view, View::Folder(id) if self.folder(id).is_some_and(|f| f.account == a.id));
        let on = collapsed && inside && self.search.is_none();
        let (id, toggled) = (a.id.clone(), a.id.clone());
        let settings = div()
            .id("settings")
            .flex_none()
            .child(match self.offline.get(&a.id) {
                Some(_) => icon(Icons::exclamation_triangle(), 12., p.accent),
                None => icon(Icons::gear(), 12., p.muted).invisible().group_hover("account", |s| s.visible()),
            })
            .tooltip(tooltip(self.offline.get(&a.id).cloned().unwrap_or_else(|| "Account settings".into())))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.open_account(&id, cx);
            }));
        div()
            .id(("account", i))
            .group("account")
            .flex_none()
            .mx(px(8.))
            .mt(px(if several { if i > 0 && collapsed { 2. } else { 12. } } else { 0. }))
            .mb(px(2.))
            .px(px(8.))
            .h(px(26.))
            .flex()
            .items_center()
            .gap(px(7.))
            .rounded(px(6.))
            .text_size(px(11.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(p.muted)
            .when(on, |d| d.bg(p.selected))
            .when(several, |d| {
                // As wide as the icons of the folders below.
                let dot = div().w(px(14.)).flex_none().flex().justify_center().child(ui::dot(p.account(a.color())));
                d.cursor_pointer().when(!on, |d| d.hover(move |s| s.bg(p.hover))).child(dot).on_click(cx.listener(move |this, _, _, cx| {
                    this.toggle_account(&toggled, cx);
                }))
            })
            .child(div().flex_1().min_w_0().truncate().child(SharedString::from(a.email.clone())))
            .child(settings)
            .when(collapsed && unread > 0, |d| d.child(div().flex_none().child(unread.to_string())))
            .when(several, |d| d.child(icon(if collapsed { Icons::chevron_right() } else { Icons::chevron_down() }, 12., p.dim)))
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let p = cx.palette();
        let mut rows: Vec<AnyElement> = Vec::new();
        if self.accounts.len() > 1 {
            let unread = self.folders.iter().filter(|f| f.role == Role::Inbox).map(|f| self.inbox_unread(f)).sum();
            rows.push(
                self.sidebar_row("all", Icons::envelope_open(), "All inboxes".into(), unread, View::AllInboxes, cx).into_any_element(),
            );
        }
        for (i, a) in self.accounts.iter().enumerate() {
            // With a single account there is nothing to make room for.
            let several = self.accounts.len() > 1;
            let collapsed = several && self.settings.collapsed.contains(&a.id);
            rows.push(self.account_row(i, a, several, collapsed, cx).into_any_element());
            if collapsed {
                continue;
            }
            for f in self.folders.iter().filter(|f| f.account == a.id && f.role != Role::Category) {
                // Only where it means "to do": not in Trash, Sent or All Mail.
                let unread = match f.role {
                    Role::Inbox => self.inbox_unread(f),
                    Role::Other | Role::Junk => f.unread,
                    _ => 0,
                };
                let view = if self.accounts.len() == 1 && f.role == Role::Inbox { View::AllInboxes } else { View::Folder(f.id) };
                rows.push(
                    self.sidebar_row(("folder", f.id as usize), folder_icon(f.role), folder_name(f), unread, view, cx).into_any_element(),
                );
            }
        }
        // No background and no border: both come from the system's sidebar below.
        div()
            .w(px(SIDEBAR))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(TOP))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(2.))
                    .pr(px(10.))
                    .child(self.sidebar_button(cx))
                    .child(
                        tool("new-message", Icons::plus(), "New message (c)", p.muted, p)
                            .on_click(cx.listener(|this, _, _, cx| this.new_message(cx))),
                    ),
            )
            .child(div().id("folders").flex_1().min_h_0().overflow_y_scroll().flex().flex_col().gap(px(1.)).pb(px(12.)).children(rows))
    }

    fn sidebar_button(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = cx.palette();
        let label = if self.settings.show_sidebar { "Hide sidebar (⌃⌘S)" } else { "Show sidebar (⌃⌘S)" };
        tool("sidebar", Icons::view_vertical(), label, p.muted, p).on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx)))
    }

    /// Like Gmail, count only what is in Primary.
    pub(super) fn inbox_unread(&self, inbox: &Folder) -> u32 {
        narrowed(&self.folders, inbox, PRIMARY).map_or(0, |f| f.unread)
    }

    fn tab_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let p = cx.palette();
        let tabs = self.tabs();
        (!tabs.is_empty() && self.search.is_none()).then(|| {
            div().id("tabs").flex_none().px(px(12.)).pb(px(8.)).flex().gap(px(2.)).overflow_x_scroll().children(tabs.into_iter().map(
                |tab| {
                    let (label, on) = (if let Tab::Category(name) = tab { name } else { "All" }, self.tab == tab);
                    let unread = self.unread_in(tab);
                    div()
                        .id(label)
                        .flex_none()
                        .h(px(24.))
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .rounded(px(6.))
                        .text_size(px(12.))
                        .cursor_pointer()
                        .when(on, |d| d.bg(p.selected).font_weight(FontWeight::MEDIUM))
                        .when(!on, |d| d.text_color(p.muted).hover(move |s| s.bg(p.hover)))
                        .child(label)
                        .tooltip(tooltip(if unread == 0 { "Nothing unread".into() } else { format!("{unread} unread") }))
                        .on_click(cx.listener(move |this, _, window, cx| this.open_tab(tab, window, cx)))
                },
            ))
        })
    }

    fn list_row(&self, i: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = cx.palette();
        let e = &self.rows()[i];
        let selected = self.selected.as_ref().is_some_and(|s| s.id == e.id);
        let folder = self.folder(e.folder_id);
        // In Sent and Drafts, who it went to is what tells messages apart.
        let outgoing = folder.is_some_and(|f| matches!(f.role, Role::Sent | Role::Drafts)) && !e.to.is_empty();
        let who = if outgoing { format!("To {}", e.to) } else { e.sender().to_owned() };
        let subject: SharedString = if e.subject.is_empty() { "(no subject)".into() } else { e.subject.clone().into() };
        // Where it is, when the list mixes places.
        let place = if self.search.is_some() {
            folder.map(folder_name)
        } else if self.view == View::AllInboxes && self.accounts.len() > 1 {
            Some(e.account.clone().into())
        } else {
            None
        };
        let color = self.account_color(&e.account).map_or(p.dim, |c| p.account(c));
        let row = e.clone();
        div()
            .id(("message", e.id as usize))
            .h(px(ROW))
            .w_full()
            .px(px(8.))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, window, cx| {
                window.focus(&this.focus, cx);
                this.select(row.clone(), cx);
            }))
            .child(
                div()
                    .size_full()
                    .pr(px(10.))
                    .flex()
                    .items_center()
                    .rounded(px(6.))
                    .when(selected, |d| d.bg(p.selected))
                    .when(!selected, |d| d.hover(move |s| s.bg(p.hover)))
                    .child(
                        div()
                            .w(px(20.))
                            .h_full()
                            .flex_none()
                            .flex()
                            .justify_center()
                            .pt(px(15.))
                            .when(e.unread, |d| d.child(div().size(px(7.)).rounded_full().bg(p.accent))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .child(
                                div()
                                    .flex()
                                    .items_baseline()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .font_weight(if e.unread { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                                            .child(SharedString::from(who)),
                                    )
                                    .child(div().flex_none().text_size(px(11.5)).text_color(p.dim).child(ui::short_date(e.date))),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .text_size(px(12.5))
                                    .text_color(p.muted)
                                    .child(div().flex_1().min_w_0().truncate().when(e.unread, |d| d.text_color(p.text)).child(subject))
                                    .children(place.map(|n| ui::tag(n, color)))
                                    .when(e.answered, |d| d.child(icon(Icons::arrow_left(), 11., p.dim)))
                                    .when(e.has_attachments, |d| d.child(icon(Icons::file(), 11., p.dim)))
                                    .when(e.flagged, |d| d.child(icon(Icons::star_filled(), 11., p.star))),
                            ),
                    ),
            )
    }

    fn list_pane(&self, width: Pixels, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let p = cx.palette();
        let shown = self.shown_folders();
        let busy = shown.iter().any(|f| self.syncing.contains(f) || self.loading_older.contains_key(f));
        let rows = self.rows().len();
        let (title, detail): (SharedString, SharedString) = match (&self.search, self.view) {
            (Some(s), _) => {
                let scope = self.search_scope().and_then(|id| self.accounts.iter().find(|a| a.id == id)).map(|a| a.email.clone());
                let title = match scope {
                    Some(email) if self.accounts.len() > 1 => format!("Search {email}"),
                    _ => "Search all mail".into(),
                };
                let detail = if s.running { "Searching…".into() } else { format!("{} found", s.hits.len()) };
                (title.into(), detail.into())
            }
            (None, view) => {
                let folders: Vec<&Folder> = shown.iter().filter_map(|id| self.folder(*id)).collect();
                let title = match (view, folders.as_slice()) {
                    (View::AllInboxes, _) if self.accounts.len() > 1 => "All inboxes".into(),
                    (_, [f, ..]) if f.role != Role::Category => folder_name(f),
                    _ => "Inbox".into(),
                };
                let total: u32 = folders.iter().map(|f| f.total).sum();
                let checking = busy || (rows == 0 && self.awaiting_mail(busy));
                (title, if checking { "Checking…".into() } else { format!("{total}").into() })
            }
        };
        let empty = match &self.search {
            Some(s) if s.running => None,
            Some(_) => Some("Nothing found"),
            None if self.reloading || self.awaiting_mail(busy) => None,
            None => Some("No messages"),
        };
        let note = self.search.as_ref().filter(|s| !s.notes.is_empty()).map(|s| s.notes.join("\n"));

        div()
            .w(width)
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(p.list)
            .border_r_1()
            .border_color(p.line)
            .child(
                div()
                    .h(px(TOP))
                    .flex_none()
                    .pl(px(18.))
                    .pr(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .when(!self.settings.show_sidebar, |d| d.pl(px(LIGHTS)).child(self.sidebar_button(cx)))
                    .child(div().min_w_0().truncate().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(div().flex_1().whitespace_nowrap().text_size(px(12.)).text_color(p.dim).child(detail))
                    .child(
                        tool("refresh", Icons::reload(), "Get new mail (⇧⌘N)", p.muted, p)
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .mx(px(12.))
                    .mb(px(8.))
                    .h(px(30.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .rounded(px(7.))
                    .bg(p.hover)
                    .border_1()
                    .border_color(p.line)
                    .child(icon(Icons::magnifying_glass(), 13., p.dim))
                    .child(div().flex_1().min_w_0().child(input(&self.search_input, cx).placeholder("Search all mail")))
                    .when(self.search.is_some(), |d| {
                        d.child(
                            div()
                                .id("clear-search")
                                .cursor_pointer()
                                .child(icon(Icons::cross_circled(), 13., p.dim))
                                .on_click(cx.listener(|this, _, window, cx| this.back(window, cx))),
                        )
                    }),
            )
            .children(self.tab_bar(cx))
            .children(note.map(|n| {
                div()
                    .flex_none()
                    .mx(px(12.))
                    .mb(px(8.))
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .bg(p.hover)
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(p.muted)
                    .child(n)
            }))
            .child(div().flex_1().min_h_0().map(|d| {
                if rows == 0 {
                    return match empty {
                        Some(text) => d.child(blank(text, p)),
                        None => d.overflow_hidden().child(waiting_rows(self.asked, p, cx)),
                    };
                }
                d.child(
                    uniform_list(
                        "messages",
                        rows,
                        cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                            this.scrolled(range.clone(), cx);
                            // The list may have shrunk since this frame was laid out.
                            let end = range.end.min(this.rows().len());
                            (range.start..end).map(|i| this.list_row(i, cx)).collect::<Vec<_>>()
                        }),
                    )
                    .track_scroll(&self.list_scroll)
                    .size_full(),
                )
            }))
            .children(self.notice.as_ref().map(|(text, _)| {
                div()
                    .flex_none()
                    .px(px(18.))
                    .py(px(9.))
                    .border_t_1()
                    .border_color(p.line)
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .child(text.clone())
            }))
    }

    /// Whether a list without rows is about to get some.
    fn awaiting_mail(&self, busy: bool) -> bool {
        if self.folders.is_empty() {
            return self.offline.is_empty();
        }
        let shown = self.shown_folders();
        shown.iter().filter_map(|id| self.folder(*id)).any(|f| {
            // An inbox is also checked without being asked for.
            let coming = busy || (f.role == Role::Inbox && !self.offline.contains_key(&f.account));
            coming && (f.total > 0 || f.uid_validity == 0)
        })
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let p = cx.palette();
        let bar = div().h(px(TOP)).flex_none().px(px(14.)).flex().items_center().gap(px(2.));
        let Some(e) = &self.selected else { return bar };
        bar.child(
            tool("reply", Icons::arrow_left(), "Reply (r)", p.muted, p)
                .on_click(cx.listener(|this, _, _, cx| this.answer(Answer::Reply, cx))),
        )
        .child(
            tool("reply-all", Icons::double_arrow_left(), "Reply all (a)", p.muted, p)
                .on_click(cx.listener(|this, _, _, cx| this.answer(Answer::ReplyAll, cx))),
        )
        .child(
            tool("forward", Icons::arrow_right(), "Forward (f)", p.muted, p)
                .on_click(cx.listener(|this, _, _, cx| this.answer(Answer::Forward, cx))),
        )
        .child(div().w(px(1.)).h(px(16.)).mx(px(6.)).bg(p.line))
        .child(tool("archive", Icons::archive(), "Archive (e)", p.muted, p).on_click(cx.listener(|this, _, _, cx| this.file(false, cx))))
        .child(tool("trash", Icons::trash(), "Move to Trash (⌫)", p.muted, p).on_click(cx.listener(|this, _, _, cx| this.file(true, cx))))
        .child(div().flex_1())
        .child(
            tool(
                "read",
                if e.unread { Icons::envelope_closed() } else { Icons::envelope_open() },
                if e.unread { "Mark as read (u)" } else { "Mark as unread (u)" },
                p.muted,
                p,
            )
            .on_click(cx.listener(|this, _, _, cx| this.toggle_read(cx))),
        )
        .child(
            tool(
                "star",
                if e.flagged { Icons::star_filled() } else { Icons::star() },
                if e.flagged { "Remove star (s)" } else { "Add star (s)" },
                if e.flagged { p.star } else { p.muted },
                p,
            )
            .on_click(cx.listener(|this, _, _, cx| this.toggle_star(cx))),
        )
    }

    fn reader_pane(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let p = cx.palette();
        let pane = div().flex_1().min_w_0().h_full().flex().flex_col().bg(p.page).child(self.toolbar(cx));
        let Some(e) = &self.selected else {
            return pane.child(div().flex_1().min_h_0().pb(px(TOP)).child(blank("No message selected", p)));
        };
        let subject: SharedString = if e.subject.is_empty() { "(no subject)".into() } else { e.subject.clone().into() };
        let address = (!e.from_name.is_empty()).then(|| SharedString::from(e.from_addr.clone()));
        let (to, cc) = match &self.reader {
            Reader::Ready { body, .. } => {
                let names = |list: &[dakiya_core::mime::Contact]| {
                    list.iter().map(|c| if c.name.is_empty() { c.addr.as_str() } else { c.name.as_str() }).collect::<Vec<_>>().join(", ")
                };
                (names(&body.to), names(&body.cc))
            }
            _ => (e.to.clone(), String::new()),
        };
        let line = |label: &'static str, value: String| {
            div()
                .flex()
                .gap(px(4.))
                .text_size(px(12.5))
                .text_color(p.muted)
                .child(div().flex_none().text_color(p.dim).child(label))
                .child(div().min_w_0().line_clamp(3).child(SharedString::from(value)))
        };
        let header = div()
            .flex()
            .flex_col()
            .gap(px(3.))
            .pb(px(14.))
            .border_b_1()
            .border_color(p.line)
            .child(div().pb(px(8.)).text_size(px(20.)).line_height(px(27.)).font_weight(FontWeight::SEMIBOLD).child(subject))
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_none()
                            .max_w(px(320.))
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(SharedString::from(e.sender().to_owned())),
                    )
                    .child(div().flex_1().min_w_0().truncate().text_size(px(12.5)).text_color(p.dim).children(address))
                    .child(div().flex_none().text_size(px(12.)).text_color(p.dim).child(ui::long_date(e.date)))
                    .children(self.account_color(&e.account).map(|c| ui::tag(e.account.clone(), p.account(c)))),
            )
            .when(!to.is_empty(), |d| d.child(line("To", to)))
            .when(!cc.is_empty(), |d| d.child(line("Cc", cc)));

        let mut above = div().px(px(28.)).pt(px(6.)).flex().flex_col().gap(px(14.)).child(header);
        let mut web = None;
        let content: AnyElement = match &self.reader {
            Reader::Empty => div().into_any_element(),
            Reader::Loading(since) => waiting_text(e.id, *since, p, cx).into_any_element(),
            Reader::Failed(e) => div()
                .flex()
                .flex_col()
                .items_start()
                .gap(px(12.))
                .child(div().text_color(p.muted).child(format!("Could not load this message: {e}")))
                .child(crate::theme::button("retry", "Try again", false, p).on_click(cx.listener(|this, _, _, cx| {
                    if let Some(e) = this.selected.clone() {
                        this.select(e, cx);
                    }
                })))
                .into_any_element(),
            Reader::Ready { body, content } => {
                above = above.children(self.attachments(body, cx));
                if body.truncated {
                    let note = "This message is very long. Only its beginning is shown.";
                    above = above.child(div().text_size(px(12.)).text_color(p.dim).child(note));
                }
                match content {
                    Content::None => div().text_color(p.dim).child("This message has no text.").into_any_element(),
                    Content::Text(text) => {
                        let text = MarkdownElement::new(text.clone()).style(reading_style(p, self.settings.text_size));
                        div().text_size(px(14.)).child(text).into_any_element()
                    }
                    Content::Web { page, images, .. } => {
                        let images = if *images { 0 } else { page.remote_images };
                        if images > 0 || !page.trackers.is_empty() {
                            above = above.child(self.privacy_note(images, &page.trackers, cx));
                        }
                        web = self.page().cloned();
                        div().into_any_element()
                    }
                }
            }
        };
        let is_web = matches!(self.reader, Reader::Ready { content: Content::Web { .. }, .. });
        if is_web {
            // The page scrolls by itself, below a header that stays.
            return pane.child(div().id("header").flex_none().max_h(relative(0.5)).overflow_y_scroll().pb(px(14.)).child(above)).child(
                div()
                    .flex_1()
                    .min_h_0()
                    .children(web.map(|web| canvas(move |bounds, _, _| web.place(bounds), |_, _, _, _| {}).size_full())),
            );
        }
        pane.child(
            div()
                .id("reader")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&self.reader_scroll)
                .child(above)
                .child(div().px(px(28.)).pt(px(18.)).pb(px(48.)).child(content)),
        )
    }

    /// What was kept from loading.
    fn privacy_note(&self, images: usize, trackers: &[String], cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let p = cx.palette();
        let blocked = (!trackers.is_empty()).then(|| {
            let mut who: Vec<&str> = trackers.iter().map(String::as_str).collect();
            who.sort_unstable();
            who.dedup();
            let count = if trackers.len() == 1 { "1 tracker blocked".to_owned() } else { format!("{} trackers blocked", trackers.len()) };
            div()
                .id("trackers")
                .flex()
                .items_center()
                .gap(px(5.))
                .child(icon(Icons::eye_none(), 13., p.dim))
                .child(count)
                .tooltip(tooltip(format!("Invisible images that report when you open this: {}", who.join(", "))))
        });
        let load = (images > 0).then(|| {
            let what = if images == 1 { "1 remote image not loaded.".to_owned() } else { format!("{images} remote images not loaded.") };
            div().flex().gap(px(8.)).child(what).child(
                div()
                    .id("load-images")
                    .text_color(p.text)
                    .cursor_pointer()
                    .hover(|s| s.underline())
                    .child("Load images")
                    .tooltip(tooltip("The sender may notice that you opened this (i)"))
                    .on_click(cx.listener(|this, _, _, cx| this.load_images(cx))),
            )
        });
        div().flex().flex_wrap().gap_x(px(16.)).gap_y(px(4.)).text_size(px(12.)).text_color(p.dim).children(blocked).children(load)
    }

    fn attachments(&self, body: &Body, cx: &mut Context<Self>) -> Option<Div> {
        let p = cx.palette();
        // Sizes are as transferred.
        let size = |a: &AttachmentInfo| if a.encoding.eq_ignore_ascii_case("base64") { a.size * 3 / 4 } else { a.size };
        let files: Vec<_> = body.files().map(|(i, a)| (i, a.name.clone(), size(a))).collect();
        let folder = self.attachments_folder();
        (!files.is_empty()).then(|| {
            div().flex().flex_wrap().gap(px(6.)).children(files.into_iter().map(|(i, name, size)| {
                div()
                    .id(("attachment", i))
                    .h(px(30.))
                    .max_w(px(320.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(p.line)
                    .text_size(px(12.5))
                    .cursor_pointer()
                    .hover(move |s| s.bg(p.hover))
                    .tooltip(tooltip(format!("Save to {folder}")))
                    .child(icon(Icons::download(), 13., p.muted))
                    .child(div().min_w_0().truncate().child(SharedString::from(name)))
                    .child(div().flex_none().text_color(p.dim).child(ui::size(size)))
                    .on_click(cx.listener(move |this, _, _, cx| this.save_attachment(i, cx)))
            }))
        })
    }
}

/// Where the text of a message will be.
fn waiting_text(message: i64, since: Instant, p: Palette, cx: &App) -> impl IntoElement + use<> {
    const PARAGRAPHS: [&[f32]; 3] = [&[0.96, 1., 0.92, 0.58], &[0.98, 0.94, 0.36], &[1., 0.93, 0.97, 0.7]];
    ui::waiting(("waiting", message as usize), since, p, cx, move |d, shade, waited| {
        let mut n = 0;
        let paragraphs = PARAGRAPHS.map(|widths| {
            let lines = widths.iter().map(|w| {
                n += 1;
                ui::line(*w, 10., shade(n))
            });
            div().flex().flex_col().gap(px(11.)).children(lines.collect::<Vec<_>>())
        });
        d.max_w(px(620.)).flex().flex_col().gap(px(28.)).children(paragraphs).when(waited > Duration::from_secs(6), |d| {
            d.child(div().text_size(px(12.)).text_color(p.dim).child("Still waiting for the server…"))
        })
    })
}

/// Where the messages of a list will be.
fn waiting_rows(since: Instant, p: Palette, cx: &App) -> impl IntoElement + use<> {
    const ROWS: [(f32, f32); 9] =
        [(0.34, 0.72), (0.5, 0.58), (0.28, 0.8), (0.42, 0.66), (0.36, 0.5), (0.46, 0.76), (0.3, 0.62), (0.4, 0.7), (0.33, 0.55)];
    ui::waiting("waiting-rows", since, p, cx, |d, shade, _| {
        d.children(ROWS.iter().enumerate().map(|(i, (who, subject))| {
            div()
                .h(px(ROW))
                .pl(px(28.))
                .pr(px(18.))
                .flex()
                .flex_col()
                .justify_center()
                .gap(px(9.))
                // Fading out, since nobody knows how many there will be.
                .opacity(1. - i as f32 / ROWS.len() as f32)
                .child(div().flex().justify_between().child(ui::line(*who, 9., shade(i))).child(ui::line(0.1, 7., shade(i))))
                .child(ui::line(*subject, 8., shade(i + 1)))
        }))
    })
}

/// `text_size` is in percent.
fn reading_style(p: Palette, text_size: u16) -> MarkdownStyle {
    let mut style = MarkdownStyle::new()
        .soft_break_as_hard_break(true)
        .link_color(p.accent)
        .rule_color(p.line)
        .block_quote_colors(p.line, p.muted)
        .code_colors(p.hover, p.line)
        .selection_background(alpha(p.accent, 0.22))
        .code_font("Menlo");
    style.body.size = 0.9375;
    style.code.size = 0.8125;
    let MarkdownStyle { body, h1, h2, h3, h4, h5, h6, code, .. } = &mut style;
    for text in [body, h1, h2, h3, h4, h5, h6, code] {
        text.size *= f32::from(text_size) / 100.;
    }
    style
}

impl Render for Mailbox {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.update_web(window, cx);
        // Longer subjects when there is room for them.
        let list_width = (window.viewport_size().width * 0.26).clamp(px(340.), px(520.));
        let p = cx.palette();
        let root = div()
            .id("mailbox")
            .key_context(MAILBOX)
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .flex()
            .text_size(px(13.))
            .text_color(p.text)
            .on_action(cx.listener(|_, _: &CloseWindow, window, _| window.remove_window()))
            .on_action(|_: &Minimize, window, _| window.minimize_window())
            .on_action(|_: &Zoom, window, _| window.zoom_window());

        // Nothing else to show without an account.
        if self.accounts.is_empty() {
            return root.bg(p.list).items_center().justify_center().py(px(40.)).children(self.welcome.clone());
        }

        root.on_action(cx.listener(|this, _: &NewMessage, _, cx| this.new_message(cx)))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| this.toggle_sidebar(cx)))
            .on_action(cx.listener(|this, _: &Refresh, _, cx| this.refresh(cx)))
            .on_action(cx.listener(|this, _: &Search, window, cx| this.focus_search(window, cx)))
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &SelectFirst, _, cx| this.go_to(0, cx)))
            .on_action(cx.listener(|this, _: &Reply, _, cx| this.answer(Answer::Reply, cx)))
            .on_action(cx.listener(|this, _: &ReplyAll, _, cx| this.answer(Answer::ReplyAll, cx)))
            .on_action(cx.listener(|this, _: &Forward, _, cx| this.answer(Answer::Forward, cx)))
            .on_action(cx.listener(|this, _: &Archive, _, cx| this.file(false, cx)))
            .on_action(cx.listener(|this, _: &Trash, _, cx| this.file(true, cx)))
            .on_action(cx.listener(|this, _: &ToggleRead, _, cx| this.toggle_read(cx)))
            .on_action(cx.listener(|this, _: &ToggleStar, _, cx| this.toggle_star(cx)))
            .on_action(cx.listener(|this, _: &ShowOriginal, _, cx| this.show_original(cx)))
            .on_action(cx.listener(|this, _: &LoadImages, _, cx| this.load_images(cx)))
            .on_action(cx.listener(|this, _: &Copy, _, cx| this.copy(cx)))
            .on_action(cx.listener(|this, _: &SelectAll, _, _| this.select_all()))
            .on_action(cx.listener(|this, _: &Back, window, cx| this.back(window, cx)))
            .when(self.settings.show_sidebar, |d| d.child(self.sidebar(cx)))
            .child(self.list_pane(list_width, cx))
            .child(self.reader_pane(cx))
    }
}
