use std::{cell::Cell, collections::HashMap, ops::Range, rc::Rc, sync::Arc, time::Duration};

use gpui::{
    Anchor, Animation, AnimationExt, AnyElement, Bounds, Context, Div, ElementId, FontWeight,
    Image, ImageFormat, MouseDownEvent, ObjectFit, Render, SharedString, Stateful, UniformList,
    Window, anchored, canvas, deferred, div, img, point, prelude::*, px, rgb, uniform_list,
};

use super::*;

// Palette: cool neutral window, white grouped lists, one deep blue accent.
const GROUND: u32 = 0xF7F7F8;
const SIDEBAR: u32 = 0xEEEEF0;
const SURFACE: u32 = 0xFFFFFF;
const HAIRLINE: u32 = 0xE4E4E8;
const BORDER: u32 = 0xD4D4DA;
const INK: u32 = 0x1C1C1F;
const SECONDARY: u32 = 0x5F5F68;
const TERTIARY: u32 = 0x76767E;
const ACCENT: u32 = 0x0B63D6;
const ACCENT_HOVER: u32 = 0x0A56BB;
const ACCENT_SOFT: u32 = 0xE8F0FC;
const HOVER: u32 = 0xF3F3F5;
const SIDEBAR_HOVER: u32 = 0xE3E3E7;
const GREEN: u32 = 0x1E7F45;
const AMBER: u32 = 0xA25C00;
const RED: u32 = 0xC4313A;
const WHITE: u32 = 0xFFFFFF;

pub(super) const ORG_COLORS: [(&str, u32); 8] = [
    ("Azul", 0x2563D9),
    ("Índigo", 0x5B4FD6),
    ("Violeta", 0x8B3FC4),
    ("Frambuesa", 0xC23768),
    ("Naranja", 0xC25414),
    ("Ámbar", 0xA87405),
    ("Verde", 0x1F8A55),
    ("Grafito", 0x4F5560),
];

const ICON_COLORS: [u32; 5] = [SECONDARY, WHITE, INK, ACCENT, RED];

const ICONS: [(&str, &str); 17] = [
    (
        "search",
        r#"<circle cx="11" cy="11" r="6.5"/><path d="M16 16l4.5 4.5"/>"#,
    ),
    ("plus", r#"<path d="M12 5v14M5 12h14"/>"#),
    (
        "more",
        r#"<circle cx="5.5" cy="12" r="1.4" fill="C"/><circle cx="12" cy="12" r="1.4" fill="C"/><circle cx="18.5" cy="12" r="1.4" fill="C"/>"#,
    ),
    (
        "tray",
        r#"<path d="M3.5 13.5l2.4-7h12.2l2.4 7v5h-17z"/><path d="M3.5 13.5h5l1.5 2.5h4l1.5-2.5h5"/>"#,
    ),
    (
        "link",
        r#"<path d="M10.5 13.5a3.8 3.8 0 0 0 5.4 0l2.8-2.8a3.8 3.8 0 0 0-5.4-5.4l-1 1"/><path d="M13.5 10.5a3.8 3.8 0 0 0-5.4 0l-2.8 2.8a3.8 3.8 0 0 0 5.4 5.4l1-1"/>"#,
    ),
    (
        "file",
        r#"<path d="M14 3.5H7.5a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2h9a2 2 0 0 0 2-2V8z"/><path d="M14 3.5V8h4.5M9 12.5h6M9 16h4"/>"#,
    ),
    (
        "sliders",
        r#"<path d="M4 7.5h9M19 7.5h1M4 16.5h3M13 16.5h7"/><circle cx="16" cy="7.5" r="2.5"/><circle cx="10" cy="16.5" r="2.5"/>"#,
    ),
    ("check", r#"<path d="M5.5 12.5l4 4 9-9.5"/>"#),
    ("chevron", r#"<path d="M9.5 6l6 6-6 6"/>"#),
    ("back", r#"<path d="M14.5 6l-6 6 6 6"/>"#),
    ("down", r#"<path d="M6 9.5l6 6 6-6"/>"#),
    (
        "alert",
        r#"<circle cx="12" cy="12" r="8.5"/><path d="M12 7.8v5"/><path d="M12 16.2v.1"/>"#,
    ),
    (
        "copy",
        r#"<rect x="8.5" y="8.5" width="11" height="11" rx="2"/><path d="M15.5 8.5v-2a2 2 0 0 0-2-2h-7a2 2 0 0 0-2 2v7a2 2 0 0 0 2 2h2"/>"#,
    ),
    (
        "refresh",
        r#"<path d="M19.5 12a7.5 7.5 0 1 1-2.2-5.3"/><path d="M19.5 4.5v4h-4"/>"#,
    ),
    (
        "terminal",
        r#"<rect x="3.5" y="5" width="17" height="14" rx="2.5"/><path d="M7.5 10l2.5 2-2.5 2"/><path d="M12.5 14.5h4"/>"#,
    ),
    (
        "sparkle",
        r#"<path d="M12 3.5l1.9 5.1 5.1 1.9-5.1 1.9-1.9 5.1-1.9-5.1-5.1-1.9 5.1-1.9z"/><path d="M18.5 15.5l.8 2.2 2.2.8-2.2.8-.8 2.2-.8-2.2-2.2-.8 2.2-.8z"/>"#,
    ),
    (
        "external",
        r#"<path d="M13.5 4.5h6v6"/><path d="M19.5 4.5l-8 8"/><path d="M17.5 13.5v4a2 2 0 0 1-2 2h-9a2 2 0 0 1-2-2v-9a2 2 0 0 1 2-2h4"/>"#,
    ),
];

/// Line icons drawn once as SVG, one copy per color the interface uses.
pub(super) struct Icons {
    images: HashMap<(&'static str, u32), Arc<Image>>,
    aws: Arc<Image>,
    logo: Arc<Image>,
}

impl Icons {
    pub(super) fn new() -> Self {
        let mut images = HashMap::new();
        for (name, body) in ICONS {
            for color in ICON_COLORS {
                let hex = format!("#{color:06X}");
                let svg = format!(
                    r#"<svg xmlns="http://www.w3.org/2000/svg" width="48" height="48" viewBox="0 0 24 24" fill="none" stroke="{hex}" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round">{}</svg>"#,
                    body.replace("\"C\"", &format!("\"{hex}\""))
                );
                images.insert(
                    (name, color),
                    Arc::new(Image::from_bytes(ImageFormat::Svg, svg.into_bytes())),
                );
            }
        }
        Self {
            images,
            aws: Arc::new(Image::from_bytes(
                ImageFormat::Svg,
                include_bytes!("../../assets/aws.svg").to_vec(),
            )),
            logo: Arc::new(Image::from_bytes(
                ImageFormat::Svg,
                include_bytes!("../../assets/logo/grant-horizontal.svg").to_vec(),
            )),
        }
    }

    fn get(&self, name: &'static str, color: u32, size: f32) -> impl IntoElement + use<> {
        let image = self
            .images
            .get(&(name, color))
            .or_else(|| self.images.get(&(name, SECONDARY)))
            .cloned()
            .expect("every icon is drawn in the secondary color");
        img(image)
            .size(px(size))
            .flex_none()
            .object_fit(ObjectFit::Contain)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Primary,
    Secondary,
    Ghost,
    Danger,
}

fn stack() -> Div {
    div().flex().flex_col()
}
fn row() -> Div {
    div().flex().items_center().gap_2()
}
fn heading(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(20.))
        .line_height(px(26.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(INK))
        .child(text.into())
}
fn strong(text: impl Into<SharedString>) -> Div {
    div()
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(INK))
        .child(text.into())
}
fn quiet(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.))
        .line_height(px(17.))
        .text_color(rgb(SECONDARY))
        .child(text.into())
}
fn mono(text: impl Into<SharedString>) -> Div {
    div()
        .font_family("Menlo")
        .text_size(px(11.5))
        .child(text.into())
}
fn section_label(text: impl Into<SharedString>) -> Div {
    div()
        .px_2()
        .pt_4()
        .pb_1()
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(TERTIARY))
        .child(text.into())
}
fn group() -> Div {
    stack()
        .w_full()
        .rounded(px(10.))
        .border_1()
        .border_color(rgb(HAIRLINE))
        .bg(rgb(SURFACE))
        .overflow_hidden()
}
fn group_title(text: impl Into<SharedString>) -> Div {
    div()
        .px_1()
        .pb(px(6.))
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(SECONDARY))
        .child(text.into())
}
fn dot(color: u32) -> Div {
    div().size(px(7.)).rounded_full().bg(rgb(color)).flex_none()
}

fn emblem(name: &str, color: u32, size: f32) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(size))
        .rounded(px(size * 0.28))
        .bg(rgb(color))
        .text_color(rgb(WHITE))
        .text_size(px(size * 0.56))
        .font_weight(FontWeight::SEMIBOLD)
        .child(monogram(name))
}

fn status_meta(status: Option<SessionStatus>) -> (u32, &'static str) {
    match status {
        Some(SessionStatus::Ready) => (GREEN, "Sesión activa"),
        Some(SessionStatus::Missing) => (TERTIARY, "Sin sesión"),
        Some(SessionStatus::Expired) => (AMBER, "Sesión vencida"),
        Some(SessionStatus::Unavailable) => (TERTIARY, "Sin verificar"),
        Some(SessionStatus::Managed) => (ACCENT, "Gestionada por AWS"),
        None => (TERTIARY, "Comprobando…"),
    }
}

fn status_label(status: Option<SessionStatus>) -> Div {
    let (color, text) = status_meta(status);
    row()
        .gap(px(7.))
        .text_size(px(12.))
        .text_color(rgb(if color == TERTIARY { SECONDARY } else { color }))
        .child(dot(color))
        .child(text)
}

/// `111122223333` → `1111 2222 3333`, easier to compare at a glance.
fn account_groups(id: &str) -> String {
    if id.len() == 12 && id.bytes().all(|b| b.is_ascii_digit()) {
        format!("{} {} {}", &id[..4], &id[4..8], &id[8..])
    } else {
        id.into()
    }
}

fn picker_row(content: impl IntoElement) -> Div {
    div().w_full().h(px(44.)).pb(px(2.)).child(content)
}

fn scrollable_picker(
    list: UniformList,
    count: usize,
    handle: &UniformListScrollHandle,
) -> UniformList {
    let scroll = handle.0.borrow().base_handle.clone();
    list.track_scroll(handle)
        .w_full()
        .h(px(44. * count.min(6) as f32))
        .flex_none()
        .overflow_hidden()
        .on_scroll(move |event, window, cx| {
            let offset = scroll.offset();
            let delta = event.delta.pixel_delta(window.line_height()).y;
            let next = (offset.y + delta).clamp(-scroll.max_offset().y, px(0.));
            // Let the page scroll only after this list reaches its edge.
            if next != offset.y {
                scroll.set_offset(point(offset.x, next));
                window.refresh();
                cx.stop_propagation();
            }
        })
}

fn fade_in(id: impl Into<ElementId>, element: Div) -> impl IntoElement {
    element.with_animation(
        id,
        Animation::new(Duration::from_millis(180)).with_easing(gpui::ease_out_quint()),
        |this, delta| this.opacity(delta).mt(px(6. * (1. - delta))),
    )
}

impl Grant {
    /// Launch screen while the catalog opens: the logo, and what Grant is doing below it.
    fn splash(&self) -> impl IntoElement {
        let label = self.busy.as_ref().map_or("", |busy| busy.label);
        stack()
            .size_full()
            .items_center()
            .justify_center()
            .gap(px(18.))
            .child(
                img(self.icons.logo.clone())
                    // The horizontal lockup is 853 × 256.
                    .w(px(160.))
                    .h(px(48.))
                    .flex_none()
                    .object_fit(ObjectFit::Contain),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(TERTIARY))
                    .child(label)
                    .with_animation(
                        "splash-status",
                        Animation::new(Duration::from_millis(1400))
                            .repeat()
                            .with_easing(gpui::pulsating_between(0.45, 1.)),
                        |this, delta| this.opacity(delta),
                    ),
            )
            .with_animation(
                "splash",
                Animation::new(Duration::from_millis(240)).with_easing(gpui::ease_out_quint()),
                |this, delta| this.opacity(delta),
            )
    }

    pub(super) fn available(&self) -> bool {
        self.loaded && self.busy.is_none()
    }

    pub(super) fn editable(&self) -> bool {
        self.available() && !self.pending
    }

    fn icon(&self, name: &'static str, color: u32, size: f32) -> impl IntoElement + use<> {
        self.icons.get(name, color, size)
    }

    /// Base for anything clickable: focus, hover and click wiring.
    fn pressable(
        &self,
        id: impl Into<ElementId>,
        enabled: bool,
        hover: u32,
        cx: &Context<Self>,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let element = div()
            .id(id)
            .role(gpui::Role::Button)
            .flex()
            .items_center()
            .border_1()
            .border_color(gpui::transparent_black());
        if enabled {
            element
                .tab_index(0)
                .tab_stop(true)
                .cursor_pointer()
                .hover(move |style| style.bg(rgb(hover)))
                .focus_visible(|style| style.border_color(rgb(ACCENT)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    action(this, window, cx);
                    cx.notify();
                }))
        } else {
            element.opacity(0.45)
        }
    }

    fn button(
        &self,
        id: impl Into<ElementId>,
        content: impl IntoElement,
        kind: Kind,
        enabled: bool,
        cx: &Context<Self>,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let (background, border, text, hover) = match kind {
            Kind::Primary => (ACCENT, ACCENT, WHITE, ACCENT_HOVER),
            Kind::Secondary => (SURFACE, BORDER, INK, HOVER),
            Kind::Ghost => (0, 0, INK, SIDEBAR_HOVER),
            Kind::Danger => (0, 0, RED, 0xFBEDEE),
        };
        let button = self
            .pressable(id, enabled, hover, cx, action)
            .flex_none()
            .justify_center()
            .gap(px(6.))
            .h(px(28.))
            .px(px(11.))
            .rounded(px(7.))
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(text))
            .child(content);
        match kind {
            Kind::Primary | Kind::Secondary => button
                .bg(rgb(background))
                .border_color(rgb(border))
                .when(kind == Kind::Secondary, |this| this.shadow_xs()),
            Kind::Ghost | Kind::Danger => button,
        }
    }

    fn icon_button(
        &self,
        id: impl Into<ElementId>,
        icon: &'static str,
        label: impl Into<SharedString>,
        enabled: bool,
        cx: &Context<Self>,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let label: SharedString = label.into();
        let tip = label.clone();
        self.pressable(id, enabled, SIDEBAR_HOVER, cx, action)
            .flex_none()
            .justify_center()
            .size(px(28.))
            .rounded(px(7.))
            .child(self.icon(icon, SECONDARY, 16.))
            .aria_label(label)
            .tooltip(move |_, cx| cx.new(|_| TextTooltip(tip.to_string())).into())
    }

    // ----- Sidebar -----

    fn sidebar(&self, cx: &Context<Self>) -> Div {
        let browsing = !matches!(
            self.page,
            Page::Setup | Page::Organization | Page::NewConnection | Page::Profile
        );
        let enabled = self.available() && browsing;
        let count = |org: Option<&str>| {
            self.catalog
                .profiles
                .iter()
                .filter(|profile| self.catalog.organization_for(profile) == org)
                .count()
        };
        let on_profiles = self.page == Page::Profiles && self.query(cx).is_empty();
        let scope_id = self.active().map(|org| org.id.as_str());
        let orgs = self.catalog.organizations.iter().map(|org| {
            let id = org.id.clone();
            let selected = on_profiles && scope_id == Some(org.id.as_str());
            self.nav_item(
                SharedString::from(format!("org-{id}")),
                emblem(&org.name, org.color, 18.).into_any_element(),
                org.name.clone(),
                Some(count(Some(&org.id))),
                selected,
                enabled,
                cx,
                move |this, _, cx| this.select_scope(Scope::Org(id.clone()), cx),
            )
        });
        let unsorted_selected = on_profiles && scope_id.is_none();
        stack()
            .w(px(232.))
            .flex_none()
            .h_full()
            .bg(rgb(SIDEBAR))
            .border_r_1()
            .border_color(rgb(HAIRLINE))
            .child(div().h(px(38.)).flex_none())
            .child(
                stack()
                    .id("sidebar")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_2()
                    .gap(px(1.))
                    .child(
                        row()
                            .justify_between()
                            .pr_1()
                            .child(section_label("Organizaciones"))
                            .child(
                                self.icon_button(
                                    "add-org",
                                    "plus",
                                    "Nueva organización",
                                    self.editable() && browsing,
                                    cx,
                                    |this, window, cx| this.edit_org(None, window, cx),
                                )
                                .size(px(22.))
                                .mt_3(),
                            ),
                    )
                    .children(orgs)
                    .child(
                        self.nav_item(
                            "org-unsorted",
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .size(px(18.))
                                .child(self.icon(
                                    "tray",
                                    if unsorted_selected { WHITE } else { SECONDARY },
                                    16.,
                                ))
                                .into_any_element(),
                            "Sin organizar".to_string(),
                            Some(count(None)),
                            unsorted_selected,
                            enabled,
                            cx,
                            |this, _, cx| this.select_scope(Scope::Unsorted, cx),
                        ),
                    )
                    .child(section_label("Configuración"))
                    .child(
                        self.nav_item(
                            "nav-connections",
                            self.icon(
                                "link",
                                if self.page == Page::Connections {
                                    WHITE
                                } else {
                                    SECONDARY
                                },
                                17.,
                            )
                            .into_any_element(),
                            "Conexiones".to_string(),
                            Some(self.catalog.connections.len()),
                            self.page == Page::Connections,
                            enabled,
                            cx,
                            |this, _, _| this.navigate(Page::Connections),
                        ),
                    ),
            )
            .child(
                div().p_2().border_t_1().border_color(rgb(HAIRLINE)).child(
                    self.nav_item(
                        "nav-settings",
                        self.icon(
                            "sliders",
                            if self.page == Page::Settings {
                                WHITE
                            } else {
                                SECONDARY
                            },
                            17.,
                        )
                        .into_any_element(),
                        "Ajustes".to_string(),
                        None,
                        self.page == Page::Settings,
                        enabled,
                        cx,
                        |this, _, _| this.navigate(Page::Settings),
                    ),
                ),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn nav_item(
        &self,
        id: impl Into<ElementId>,
        leading: AnyElement,
        name: String,
        count: Option<usize>,
        selected: bool,
        enabled: bool,
        cx: &Context<Self>,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        self.pressable(
            id,
            enabled || selected,
            if selected { ACCENT } else { SIDEBAR_HOVER },
            cx,
            action,
        )
        .w_full()
        .h(px(30.))
        .gap(px(9.))
        .px(px(7.))
        .rounded(px(7.))
        .opacity(1.)
        .when(selected, |this| this.bg(rgb(ACCENT)))
        .text_color(rgb(if selected { WHITE } else { INK }))
        .child(leading)
        .child(div().flex_1().min_w_0().text_ellipsis().child(name))
        .when_some(count, |this, count| {
            this.child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(if selected { 0xDCE8FB } else { TERTIARY }))
                    .child(count.to_string()),
            )
        })
    }

    // ----- Feedback -----

    fn toast(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let form = matches!(
            self.page,
            Page::Organization | Page::NewConnection | Page::Profile
        );
        if let Some(busy) = &self.busy {
            let waiting = busy.waiting.load(Ordering::Acquire);
            let text = if waiting {
                "Completa el acceso en el navegador…"
            } else {
                busy.label
            };
            let spinner = div()
                .size(px(8.))
                .rounded_full()
                .bg(rgb(ACCENT))
                .with_animation(
                    "busy-pulse",
                    Animation::new(Duration::from_millis(900)).repeat(),
                    |this, delta| this.opacity(0.35 + 0.65 * (1. - (2. * delta - 1.).abs())),
                );
            return Some(
                self.toast_shell(
                    "toast-busy",
                    row().gap_3().child(spinner).child(strong(text)).when(
                        busy.cancel.is_some(),
                        |this| {
                            this.child(self.button(
                                "cancel-task",
                                "Cancelar",
                                Kind::Secondary,
                                true,
                                cx,
                                |this, _, cx| this.cancel(cx),
                            ))
                        },
                    ),
                )
                .into_any_element(),
            );
        }
        let notice = self.notice.clone()?;
        match notice {
            Err(_) if form => None,
            Ok(text) => {
                if self.flashed.as_ref() != Some(&text) {
                    self.flashed = Some(text.clone());
                    let shown = text.clone();
                    let executor = cx.background_executor().clone();
                    cx.spawn_in(window, async move |weak, cx| {
                        executor.timer(Duration::from_millis(4200)).await;
                        let _ = weak.update(cx, |this, cx| {
                            if this.notice.as_ref() == Some(&Ok(shown.clone())) {
                                this.notice = None;
                                cx.notify();
                            }
                        });
                    })
                    .detach();
                }
                Some(
                    self.toast_shell(
                        SharedString::from(format!("toast-{text}")),
                        row()
                            .gap(px(10.))
                            .child(self.icon("check", ACCENT, 16.))
                            .child(strong(text)),
                    )
                    .into_any_element(),
                )
            }
            Err(text) => Some(
                self.toast_shell(
                    SharedString::from(format!("toast-{text}")),
                    row()
                        .gap(px(10.))
                        .items_start()
                        .child(self.icon("alert", RED, 16.))
                        .child(div().max_w(px(440.)).text_color(rgb(INK)).child(text))
                        .child(
                            self.button(
                                "dismiss",
                                "Cerrar",
                                Kind::Ghost,
                                true,
                                cx,
                                |this, _, _| this.notice = None,
                            )
                            .h(px(22.)),
                        ),
                )
                .into_any_element(),
            ),
        }
    }

    fn toast_shell(&self, id: impl Into<ElementId>, content: Div) -> impl IntoElement {
        div()
            .rounded(px(10.))
            .border_1()
            .border_color(rgb(BORDER))
            .bg(rgb(SURFACE))
            .shadow_lg()
            .px(px(14.))
            .py(px(10.))
            .text_size(px(13.))
            .child(content)
            .with_animation(
                id,
                Animation::new(Duration::from_millis(200)).with_easing(gpui::ease_out_quint()),
                |this, delta| this.opacity(delta).mb(px(10. * (1. - delta))),
            )
    }

    fn banner(&self, cx: &Context<Self>) -> Option<Div> {
        if self.pending {
            Some(
                row()
                    .justify_between()
                    .gap_3()
                    .mx_8()
                    .mt_2()
                    .px_4()
                    .py_2()
                    .rounded(px(9.))
                    .bg(rgb(0xFDF3E6))
                    .border_1()
                    .border_color(rgb(0xF1D6AE))
                    .child(strong(
                        "Hay cambios del config de AWS pendientes de publicar.",
                    ))
                    .child(self.button(
                        "recover",
                        "Reintentar",
                        Kind::Secondary,
                        self.available(),
                        cx,
                        |this, _, cx| this.recover(cx),
                    )),
            )
        } else if !self.loaded && self.busy.is_none() {
            Some(row().mx_8().mt_2().child(self.button(
                "retry-open",
                "Volver a abrir el catálogo",
                Kind::Secondary,
                true,
                cx,
                |this, _, cx| this.boot(cx),
            )))
        } else {
            None
        }
    }

    // ----- Page scaffolding -----

    fn page_header(&self, title: Div, subtitle: Option<Div>, actions: Div) -> Div {
        row()
            .w_full()
            .justify_between()
            .items_start()
            .gap_4()
            .pb_5()
            .child(
                stack()
                    .gap(px(2.))
                    .min_w_0()
                    .child(title)
                    .children(subtitle),
            )
            .child(actions.flex_none())
    }

    fn empty_state(
        &self,
        title: &'static str,
        body: impl Into<SharedString>,
        action: Option<Stateful<Div>>,
    ) -> Div {
        stack()
            .w_full()
            .items_center()
            .gap_2()
            .py(px(56.))
            .rounded(px(10.))
            .border_1()
            .border_color(rgb(HAIRLINE))
            .bg(rgb(SURFACE))
            .child(strong(title))
            .child(quiet(body).max_w(px(380.)).text_center())
            .children(action.map(|action| div().pt_2().child(action)))
    }

    fn list_row(&self, id: impl Into<ElementId>, first: bool) -> Stateful<Div> {
        div()
            .id(id)
            .group("row")
            .flex()
            .items_center()
            .gap(px(12.))
            .min_h(px(54.))
            .px(px(12.))
            .py(px(8.))
            .when(!first, |this| this.border_t_1().border_color(rgb(HAIRLINE)))
            .hover(|style| style.bg(rgb(0xFAFAFB)))
    }

    fn aws_tile(&self) -> Div {
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(32.))
            .rounded(px(8.))
            .bg(rgb(0xFFF4E6))
            .child(
                img(self.icons.aws.clone())
                    .w(px(24.))
                    .h(px(15.))
                    .object_fit(ObjectFit::Contain),
            )
    }

    fn icon_tile(&self, icon: &'static str) -> Div {
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(32.))
            .rounded(px(8.))
            .bg(rgb(0xF0F0F3))
            .child(self.icon(icon, SECONDARY, 17.))
    }

    // ----- Profiles -----

    fn search_field(&self) -> Div {
        div()
            .relative()
            .w(px(280.))
            .child(self.search.clone())
            .child(
                row()
                    .absolute()
                    .right(px(9.))
                    .top(px(7.))
                    .text_size(px(11.))
                    .text_color(rgb(TERTIARY))
                    .child("⌘K"),
            )
    }

    fn profiles(&self, cx: &Context<Self>) -> Div {
        let query = self.query(cx);
        let searching = !query.is_empty();
        let org = self.active().cloned();
        let profiles = self.visible_profiles(cx);
        let title = if searching {
            heading(format!(
                "{} resultado{}",
                profiles.len(),
                if profiles.len() == 1 { "" } else { "s" }
            ))
        } else {
            row()
                .gap(px(10.))
                .when_some(org.as_ref(), |this, org| {
                    this.child(emblem(&org.name, org.color, 24.))
                })
                .child(heading(
                    self.scope_name(org.as_ref().map(|org| org.id.as_str())),
                ))
        };
        let subtitle = if searching {
            quiet("En todas las organizaciones. Enter ejecuta la acción del primero.")
        } else if org.is_some() {
            quiet(match profiles.len() {
                0 => "Sin perfiles".into(),
                1 => "1 perfil".into(),
                n => format!("{n} perfiles"),
            })
        } else {
            quiet("Perfiles que aún no pertenecen a ninguna organización.")
        };
        let header = self.page_header(
            title,
            Some(subtitle),
            row()
                .gap_2()
                .child(self.search_field())
                .when_some(org.clone().filter(|_| !searching), |this, org| {
                    this.child(self.icon_button(
                        "edit-org",
                        "more",
                        "Editar organización",
                        self.editable(),
                        cx,
                        move |this, window, cx| this.edit_org(Some(&org), window, cx),
                    ))
                })
                .child(
                    self.button(
                        "new-profile",
                        row()
                            .gap(px(5.))
                            .child(self.icon("plus", WHITE, 14.))
                            .child("Nuevo perfil"),
                        Kind::Primary,
                        self.editable(),
                        cx,
                        |this, _, cx| this.edit_profile(None, cx),
                    ),
                ),
        );
        let body = if profiles.is_empty() {
            if searching {
                self.empty_state(
                    "Nada coincide",
                    "Busca por nombre, nombre CLI, cuenta, rol u organización.",
                    None,
                )
            } else if org.is_some() {
                self.empty_state(
                    "Esta organización está vacía",
                    "Crea un perfil aquí o mueve uno existente desde su menú ⋯.",
                    Some(self.button(
                        "first",
                        "Nuevo perfil",
                        Kind::Primary,
                        self.editable(),
                        cx,
                        |this, _, cx| this.edit_profile(None, cx),
                    )),
                )
            } else {
                self.empty_state(
                    "Todo está organizado",
                    "Los perfiles sin organización y los que Grant encuentre en tu config de AWS aparecen aquí.",
                    None,
                )
            }
        } else if searching {
            stack().child(self.profile_group(None, &profiles, true, cx))
        } else {
            let mut groups: Vec<(String, Vec<&Profile>)> = Vec::new();
            for profile in profiles {
                let name = match &profile.access {
                    Access::Sso if profile.external_session.is_some() => {
                        "Pendientes de importar".to_string()
                    }
                    Access::Cli { .. } => "Perfiles de AWS CLI".into(),
                    Access::Sso => self.connection(&profile.connection).map_or_else(
                        || "Identity Center".to_string(),
                        |connection| connection.name.clone(),
                    ),
                    Access::Assume { .. } => "AssumeRole".into(),
                    Access::Iam => "IAM web".into(),
                };
                match groups.iter_mut().find(|(group, _)| *group == name) {
                    Some((_, items)) => items.push(profile),
                    None => groups.push((name, vec![profile])),
                }
            }
            stack().gap_5().children(
                groups
                    .into_iter()
                    .map(|(name, items)| self.profile_group(Some(name), &items, false, cx)),
            )
        };
        stack().w_full().child(header).child(body)
    }

    fn profile_group(
        &self,
        title: Option<String>,
        profiles: &[&Profile],
        searching: bool,
        cx: &Context<Self>,
    ) -> Div {
        stack()
            .children(title.map(group_title))
            .child(
                group().children(profiles.iter().enumerate().map(|(index, profile)| {
                    self.profile_row(profile, index == 0, searching && index == 0, searching, cx)
                })),
            )
    }

    fn profile_row(
        &self,
        profile: &Profile,
        first: bool,
        top_match: bool,
        searching: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let state = self.profile_state(profile);
        let primary = self.primary(profile);
        let mut details = Vec::new();
        if !profile.account_id.is_empty() {
            details.push(account_groups(&profile.account_id));
        }
        if !profile.role.is_empty() && profile.role != profile.alias {
            details.push(profile.role.clone());
        }
        if searching {
            details.push(self.scope_name(self.catalog.organization_for(profile)));
        } else if let Some(name) = profile.cli_name() {
            details.push(name.to_string());
        }
        let run = profile.clone();
        let needs_cli = matches!(primary, Primary::SignIn | Primary::Renew | Primary::Test);
        self.list_row(SharedString::from(format!("row-{}", profile.id)), first)
            .when(top_match, |this| this.bg(rgb(ACCENT_SOFT)))
            .child(self.aws_tile())
            .child(
                stack()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.))
                    .child(strong(profile.alias.clone()).text_ellipsis())
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(SECONDARY))
                            .text_ellipsis()
                            .child(details.join("  ·  ")),
                    ),
            )
            .child(
                div().w(px(150.)).flex_none().child(match state {
                    Some(_) => status_label(state),
                    None => row()
                        .gap(px(7.))
                        .text_size(px(12.))
                        .text_color(rgb(SECONDARY))
                        .child(dot(BORDER))
                        .child(match &profile.access {
                            Access::Cli { mechanism } => mechanism.clone(),
                            _ => "Inicio en Firefox".into(),
                        }),
                }),
            )
            .child(
                self.button(
                    SharedString::from(format!("primary-{}", profile.id)),
                    row()
                        .gap(px(6.))
                        .child(primary.label())
                        .when(top_match, |this| {
                            this.child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(0xCFE0FA))
                                    .child("↵"),
                            )
                        }),
                    if top_match || primary != Primary::Console {
                        Kind::Primary
                    } else {
                        Kind::Secondary
                    },
                    self.editable() && (!needs_cli || self.cli.is_some()),
                    cx,
                    move |this, _, cx| this.run_primary(run.clone(), cx),
                )
                .min_w(px(122.)),
            )
            .child(self.profile_menu(profile, state, cx))
    }

    #[allow(clippy::too_many_arguments)]
    fn menu_item(
        &self,
        id: impl Into<ElementId>,
        icon: Option<&'static str>,
        text: impl Into<SharedString>,
        danger: bool,
        enabled: bool,
        cx: &Context<Self>,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        self.pressable(
            id,
            enabled,
            if danger { 0xFBEDEE } else { HOVER },
            cx,
            action,
        )
        .w_full()
        .h(px(28.))
        .gap(px(8.))
        .px(px(8.))
        .rounded(px(6.))
        .text_size(px(13.))
        .text_color(rgb(if danger { RED } else { INK }))
        .child(
            div().size(px(16.)).flex_none().children(
                icon.map(|icon| self.icon(icon, if danger { RED } else { SECONDARY }, 16.)),
            ),
        )
        .child(div().flex_1().min_w_0().text_ellipsis().child(text.into()))
    }

    fn popover(
        &self,
        trigger_id: impl Into<ElementId>,
        key: String,
        label: String,
        width: f32,
        items: Vec<AnyElement>,
        cx: &Context<Self>,
    ) -> Div {
        let expanded = self.menu.as_ref() == Some(&key);
        let toggle = key.clone();
        div()
            .relative()
            .flex_none()
            .child(
                self.icon_button(
                    trigger_id,
                    "more",
                    label,
                    self.editable(),
                    cx,
                    move |this, window, cx| {
                        this.moving = false;
                        if this.menu.as_ref() == Some(&toggle) {
                            this.menu = None;
                        } else {
                            this.menu = Some(toggle.clone());
                            let focus = this.menu_focus.clone();
                            window.defer(cx, move |window, cx| window.focus(&focus, cx));
                        }
                    },
                )
                .when(expanded, |this| this.bg(rgb(SIDEBAR_HOVER))),
            )
            .when(expanded, |this| {
                let trigger = Rc::new(Cell::new(Bounds::default()));
                let measure = trigger.clone();
                this.child(div().absolute().inset_0().child(
                    canvas(move |bounds, _, _| measure.set(bounds), |_, _, _, _| ()).size_full(),
                ))
                .child(
                    div().absolute().top(px(32.)).right_0().child(
                        deferred(
                            anchored()
                                .anchor(Anchor::TopRight)
                                .snap_to_window_with_margin(px(10.))
                                .child(
                                    stack()
                                        .id("menu")
                                        .track_focus(&self.menu_focus)
                                        .w(px(width))
                                        .gap(px(1.))
                                        .p(px(5.))
                                        .rounded(px(10.))
                                        .border_1()
                                        .border_color(rgb(BORDER))
                                        .bg(rgb(SURFACE))
                                        .shadow_lg()
                                        .occlude()
                                        .on_mouse_down_out(cx.listener(
                                            move |this, event: &MouseDownEvent, _, cx| {
                                                if !trigger.get().contains(&event.position) {
                                                    this.menu = None;
                                                    this.moving = false;
                                                    cx.notify();
                                                }
                                            },
                                        ))
                                        .children(items)
                                        .with_animation(
                                            "menu-in",
                                            Animation::new(Duration::from_millis(140))
                                                .with_easing(gpui::ease_out_quint()),
                                            |this, delta| {
                                                this.opacity(delta).mt(px(-4. * (1. - delta)))
                                            },
                                        ),
                                ),
                        )
                        .priority(1),
                    ),
                )
            })
    }

    fn separator() -> AnyElement {
        div()
            .h(px(1.))
            .mx(px(4.))
            .my(px(4.))
            .bg(rgb(HAIRLINE))
            .into_any_element()
    }

    fn profile_menu(
        &self,
        profile: &Profile,
        state: Option<SessionStatus>,
        cx: &Context<Self>,
    ) -> Div {
        let mut items: Vec<AnyElement> = Vec::new();
        if self.menu.as_ref() == Some(&profile.id) {
            let current = self.catalog.organization_for(profile).map(str::to_owned);
            if self.moving {
                items.push(
                    div()
                        .px(px(8.))
                        .py(px(4.))
                        .text_size(px(11.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(TERTIARY))
                        .child("Mover a")
                        .into_any_element(),
                );
                let targets = self
                    .catalog
                    .organizations
                    .iter()
                    .map(|org| (Some(org.id.clone()), org.name.clone(), Some(org.color)))
                    .chain([(None, "Sin organizar".to_string(), None)]);
                for (index, (target, name, color)) in targets.enumerate() {
                    let id = profile.id.clone();
                    let here = target == current;
                    let goal = target.clone();
                    items.push(
                        self.menu_item(
                            ("move-to", index),
                            None,
                            name.clone(),
                            false,
                            self.editable() && !here,
                            cx,
                            move |this, _, cx| this.move_profile(&id, goal.clone(), cx),
                        )
                        .child(match (here, color) {
                            (true, _) => self.icon("check", ACCENT, 14.).into_any_element(),
                            (false, Some(color)) => emblem(&name, color, 14.).into_any_element(),
                            (false, None) => self.icon("tray", SECONDARY, 14.).into_any_element(),
                        })
                        .into_any_element(),
                    );
                }
            } else {
                if !matches!(profile.access, Access::Iam) {
                    let test = profile.clone();
                    let label = match state {
                        Some(SessionStatus::Missing) => "Iniciar sesión",
                        Some(SessionStatus::Expired) => "Renovar sesión",
                        _ => "Probar perfil",
                    };
                    items.push(
                        self.menu_item(
                            "menu-test",
                            Some("refresh"),
                            label,
                            false,
                            self.editable() && self.cli.is_some(),
                            cx,
                            move |this, _, cx| this.renew_profile(test.clone(), cx),
                        )
                        .into_any_element(),
                    );
                    if matches!(profile.access, Access::Assume { .. } | Access::Cli { .. }) {
                        let id = profile.id.clone();
                        items.push(
                            self.menu_item(
                                "menu-console",
                                Some("external"),
                                "Abrir consola",
                                false,
                                self.editable() && self.cli.is_some(),
                                cx,
                                move |this, _, cx| this.open_console(id.clone(), cx),
                            )
                            .into_any_element(),
                        );
                    }
                    let copy = profile.clone();
                    items.push(
                        self.menu_item(
                            "menu-copy",
                            Some("copy"),
                            "Copiar --profile",
                            false,
                            true,
                            cx,
                            move |this, _, cx| this.copy_cli(&copy, cx),
                        )
                        .into_any_element(),
                    );
                }
                items.push(
                    self.menu_item(
                        "menu-move",
                        Some("chevron"),
                        "Mover a…",
                        false,
                        self.editable(),
                        cx,
                        |this, _, _| this.moving = true,
                    )
                    .into_any_element(),
                );
                let edit = profile.clone();
                items.push(
                    self.menu_item(
                        "menu-edit",
                        Some("sliders"),
                        "Editar",
                        false,
                        self.editable(),
                        cx,
                        move |this, window, cx| {
                            this.edit_profile(Some(&edit), cx);
                            this.first_input("alias", window, cx);
                        },
                    )
                    .into_any_element(),
                );
                items.push(Self::separator());
                let delete = profile.clone();
                items.push(
                    self.menu_item(
                        "menu-delete",
                        None,
                        "Eliminar perfil",
                        true,
                        self.editable(),
                        cx,
                        move |this, window, cx| this.confirm_delete(delete.clone(), window, cx),
                    )
                    .into_any_element(),
                );
            }
        }
        self.popover(
            SharedString::from(format!("options-{}", profile.id)),
            profile.id.clone(),
            format!("Opciones de {}", profile.alias),
            208.,
            items,
            cx,
        )
    }

    // ----- Connections -----

    fn connections(&self, cx: &Context<Self>) -> Div {
        let header = self.page_header(
            heading("Conexiones"),
            Some(quiet(
                "Portales de IAM Identity Center. Cualquier perfil, de cualquier organización, puede usarlos.",
            )),
            row().child(self.button(
                "add-connection",
                row().gap(px(5.)).child(self.icon("plus", WHITE, 14.)).child("Nueva conexión"),
                Kind::Primary,
                self.editable(),
                cx,
                |this, window, cx| this.new_connection(false, None, window, cx),
            )),
        );
        if self.catalog.connections.is_empty() {
            return stack().w_full().child(header).child(self.empty_state(
                "Sin conexiones",
                "Añade la URL del portal de acceso de tu Identity Center para cargar cuentas y roles.",
                Some(self.button(
                    "first-connection",
                    "Nueva conexión",
                    Kind::Primary,
                    self.editable(),
                    cx,
                    |this, window, cx| this.new_connection(false, None, window, cx),
                )),
            ));
        }
        let mut connections: Vec<_> = self.catalog.connections.iter().collect();
        connections.sort_by_cached_key(|connection| connection.name.to_lowercase());
        stack().w_full().child(header).child(
            group().children(
                connections
                    .into_iter()
                    .enumerate()
                    .map(|(index, connection)| {
                        let state = self.status.get(&connection.id).copied();
                        let used = self
                            .catalog
                            .profiles
                            .iter()
                            .filter(|profile| profile.connection == connection.id)
                            .count();
                        let login = connection.clone();
                        let ready = state == Some(SessionStatus::Ready);
                        self.list_row(
                            SharedString::from(format!("conn-{}", connection.id)),
                            index == 0,
                        )
                        .child(self.icon_tile("link"))
                        .child(
                            stack()
                                .flex_1()
                                .min_w_0()
                                .gap(px(1.))
                                .child(strong(connection.name.clone()).text_ellipsis())
                                .child(
                                    quiet(format!(
                                        "{}  ·  {}  ·  {}",
                                        connection.start_url,
                                        connection.region,
                                        match used {
                                            0 => "sin perfiles".to_string(),
                                            1 => "1 perfil".to_string(),
                                            n => format!("{n} perfiles"),
                                        }
                                    ))
                                    .text_ellipsis(),
                                ),
                        )
                        .child(div().w(px(150.)).flex_none().child(status_label(state)))
                        .child(
                            self.button(
                                SharedString::from(format!("connect-{}", connection.id)),
                                if state == Some(SessionStatus::Expired) {
                                    "Renovar sesión"
                                } else {
                                    "Iniciar sesión"
                                },
                                if ready {
                                    Kind::Secondary
                                } else {
                                    Kind::Primary
                                },
                                self.editable() && self.cli.is_some(),
                                cx,
                                move |this, _, cx| this.connect(login.clone(), cx),
                            )
                            .min_w(px(122.)),
                        )
                        .child(self.connection_menu(connection, cx))
                    }),
            ),
        )
    }

    fn connection_menu(&self, connection: &Connection, cx: &Context<Self>) -> Div {
        let key = format!("conn:{}", connection.id);
        let mut items = Vec::new();
        if self.menu.as_ref() == Some(&key) {
            let edit = connection.clone();
            items.push(
                self.menu_item(
                    "conn-edit",
                    Some("sliders"),
                    "Editar",
                    false,
                    self.editable(),
                    cx,
                    move |this, window, cx| this.edit_connection(&edit, window, cx),
                )
                .into_any_element(),
            );
            items.push(Self::separator());
            let delete = connection.clone();
            items.push(
                self.menu_item(
                    "conn-delete",
                    None,
                    "Eliminar conexión",
                    true,
                    self.editable(),
                    cx,
                    move |this, window, cx| {
                        this.menu = None;
                        this.confirm_delete_connection(delete.clone(), window, cx)
                    },
                )
                .into_any_element(),
            );
        }
        self.popover(
            SharedString::from(format!("conn-options-{}", connection.id)),
            key,
            format!("Opciones de {}", connection.name),
            196.,
            items,
            cx,
        )
    }

    // ----- Settings and setup -----

    fn settings(&self, setup: bool, cx: &Context<Self>) -> Div {
        let (cli_color, cli_text) = match &self.cli {
            Some(cli) if cli.supports_pkce() => (GREEN, cli.version.clone()),
            Some(cli) => (
                AMBER,
                format!("{} · actualiza a 2.22 o posterior", cli.version),
            ),
            None => (
                RED,
                "No encontrada · necesaria para cargar cuentas y usar la terminal".into(),
            ),
        };
        let firefox = self.browsers.contains(&Browser::Firefox);
        let tools = group()
            .child(
                self.list_row("tool-cli", true)
                    .child(self.aws_tile())
                    .child(
                        stack()
                            .flex_1()
                            .child(strong("AWS CLI v2"))
                            .child(quiet(cli_text)),
                    )
                    .child(dot(cli_color)),
            )
            .child(
                self.list_row("tool-firefox", false)
                    .child(self.browser_icon(Browser::Firefox))
                    .child(
                        stack()
                            .flex_1()
                            .child(strong("Firefox"))
                            .child(quiet(if firefox {
                                "Instalado · abre las consolas de AWS"
                            } else {
                                "No encontrado · necesario para abrir consolas"
                            })),
                    )
                    .child(dot(if firefox { GREEN } else { RED })),
            );
        let content = stack()
            .w_full()
            .max_w(px(620.))
            .gap_6()
            .child(
                stack()
                    .gap_2()
                    .child(row().justify_between().child(group_title("Herramientas")).child(
                        self.button(
                            "detect",
                            "Volver a comprobar",
                            Kind::Ghost,
                            self.available(),
                            cx,
                            |this, _, cx| this.detect(cx),
                        ),
                    ))
                    .child(tools),
            )
            .child(
                stack()
                    .gap_2()
                    .child(group_title("Navegador para iniciar sesión en AWS"))
                    .child(self.browser_choices(cx))
                    .child(quiet(
                        "Cada perfil puede usar otro navegador desde sus opciones. Las consolas siempre se abren en Firefox.",
                    )),
            )
            .when(!setup, |this| this.child(self.terminal_settings(cx)))
            .when(!setup, |this| this.child(self.agents_settings(cx)))
            .when_some(self.paths.as_ref().filter(|_| !setup), |this, paths| {
                this.child(
                    stack()
                        .gap_2()
                        .child(group_title("Archivos"))
                        .child(
                            group()
                                .child(
                                    self.list_row("path-catalog", true)
                                        .child(stack().flex_1().min_w_0().child(strong("Catálogo de Grant")).child(
                                            mono(paths.catalog().display().to_string())
                                                .text_color(rgb(SECONDARY))
                                                .text_ellipsis(),
                                        )),
                                )
                                .child(
                                    self.list_row("path-config", false)
                                        .child(stack().flex_1().min_w_0().child(strong("AWS config")).child(
                                            mono(paths.config.display().to_string())
                                                .text_color(rgb(SECONDARY))
                                                .text_ellipsis(),
                                        ))
                                        .child(self.button(
                                            "reload-config",
                                            row().gap(px(6.)).child(self.icon("refresh", SECONDARY, 14.)).child("Volver a leer"),
                                            Kind::Secondary,
                                            self.editable(),
                                            cx,
                                            |this, _, cx| this.sync_config(false, true, cx),
                                        )),
                                )
                                .child(div().px_3().py_2().child(quiet(
                                    "Al abrir Grant, las sso-session nuevas de tu config se vuelven conexiones y los perfiles nuevos llegan a Sin organizar.",
                                ))),
                        ),
                )
            });
        if setup {
            stack()
                .w_full()
                .max_w(px(620.))
                .gap_6()
                .child(
                    stack()
                        .gap_2()
                        .child(div().size(px(48.)).child(self.aws_tile().size(px(48.)).rounded(px(12.))))
                        .child(heading("Bienvenido a Grant"))
                        .child(quiet(
                            "Organiza tus accesos de AWS por cliente y úsalos desde la consola o la terminal. Comprueba las herramientas y elige el navegador para iniciar sesión.",
                        )),
                )
                .child(content)
                .children(self.config_preview())
                .child(row().justify_end().child(self.button(
                    "continue",
                    "Empezar",
                    Kind::Primary,
                    self.editable(),
                    cx,
                    |this, _, cx| this.finish_setup(cx),
                )))
        } else {
            stack()
                .w_full()
                .child(self.page_header(heading("Ajustes"), None, row()))
                .child(content)
        }
    }

    /// Grant's MCP server in the coding agents.
    fn agents_settings(&self, cx: &Context<Self>) -> Div {
        use crate::cli::install::State;

        let enabled = self.available() && self.agents_layout().is_some();
        let rows = self.agents.iter().enumerate().map(|(index, status)| {
            let agent = status.agent;
            let (color, text) = match (status.found, status.state) {
                (_, State::Installed) => (GREEN, "Registrado".to_string()),
                (_, State::Outdated) => (
                    AMBER,
                    "Apunta a otra copia de Grant · reinstala para usar esta".to_string(),
                ),
                (true, State::Missing) => (SECONDARY, "No registrado".to_string()),
                (false, State::Missing) => (TERTIARY, "No encontrado en este Mac".to_string()),
            };
            let key = agent.name().to_lowercase().replace(' ', "-");
            let actions = row()
                .flex_none()
                .when(status.state != State::Missing, |this| {
                    this.child(self.button(
                        format!("mcp-uninstall-{key}"),
                        "Quitar",
                        Kind::Ghost,
                        enabled,
                        cx,
                        move |this, _, cx| this.set_agent(agent, false, cx),
                    ))
                })
                .when(status.found, |this| {
                    this.child(self.button(
                        format!("mcp-install-{key}"),
                        match status.state {
                            State::Missing => "Registrar",
                            _ => "Reinstalar",
                        },
                        if status.state == State::Installed {
                            Kind::Secondary
                        } else {
                            Kind::Primary
                        },
                        enabled,
                        cx,
                        move |this, _, cx| this.set_agent(agent, true, cx),
                    ))
                });
            self.list_row(format!("tool-mcp-{key}"), index == 0)
                .child(self.icon_tile("sparkle"))
                .child(
                    stack()
                        .flex_1()
                        .min_w_0()
                        .child(row().child(strong(agent.name())).child(dot(color)))
                        .child(quiet(text)),
                )
                .child(actions)
        });
        stack()
            .gap_2()
            .child(group_title("Agentes (MCP)"))
            .child(group().children(rows))
            .child(
                stack().gap_1().px_1().child(quiet(
                    "Los agentes pueden listar perfiles, comprobar e iniciar sesiones y abrir páginas de la consola en Firefox. Nunca reciben credenciales.",
                )),
            )
    }

    /// The `grant` command for the terminal.
    fn terminal_settings(&self, cx: &Context<Self>) -> Div {
        use crate::cli::install::State;

        let status = self.terminal.as_ref();
        let state = status.map_or(State::Missing, |status| status.state);
        let shells = status
            .map(|status| {
                status
                    .shells
                    .iter()
                    .map(|shell| shell.name())
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        let (color, text) = match state {
            State::Installed => (GREEN, format!("Instalada · {shells}")),
            State::Outdated => (
                AMBER,
                "Apunta a otra copia de Grant · reinstala para usar esta".to_string(),
            ),
            State::Missing => (
                SECONDARY,
                "No instalada · añade el comando grant a zsh, bash y fish".to_string(),
            ),
        };
        let layout = self.terminal_layout();
        // Shown so a wrong ZDOTDIR guess is visible before it bites.
        let zshrc = layout.as_ref().map(|layout| {
            let path = layout.zshrc();
            let path = path.strip_prefix(&layout.home).map_or_else(
                |_| path.display().to_string(),
                |rest| format!("~/{}", rest.display()),
            );
            format!("zsh: {path}")
        });
        let enabled = self.available() && layout.is_some();
        let actions = row()
            .flex_none()
            .when(state != State::Missing, |this| {
                this.child(self.button(
                    "cli-uninstall",
                    "Desinstalar",
                    Kind::Ghost,
                    enabled,
                    cx,
                    |this, _, cx| this.set_terminal(false, cx),
                ))
            })
            .child(self.button(
                "cli-install",
                match state {
                    State::Missing => "Instalar",
                    _ => "Reinstalar",
                },
                if state == State::Installed {
                    Kind::Secondary
                } else {
                    Kind::Primary
                },
                enabled,
                cx,
                |this, _, cx| this.set_terminal(true, cx),
            ));
        stack()
            .gap_2()
            .child(group_title("Terminal"))
            .child(
                group().child(
                    self.list_row("tool-grant-cli", true)
                        .child(self.icon_tile("terminal"))
                        .child(
                            stack()
                                .flex_1()
                                .min_w_0()
                                .child(row().child(strong("CLI de Grant")).child(dot(color)))
                                .child(quiet(text))
                                .when_some(zshrc, |this, zshrc| this.child(quiet(zshrc))),
                        )
                        .child(actions),
                ),
            )
            .child(
                stack()
                    .gap_1()
                    .px_1()
                    .child(
                        row()
                            .child(mono("grant <perfil>").text_color(rgb(INK)))
                            .child(quiet("carga sus credenciales temporales en la terminal")),
                    )
                    .child(
                        row()
                            .child(mono("grant -b <perfil>").text_color(rgb(INK)))
                            .child(quiet("abre su consola en Firefox")),
                    )
                    .child(quiet(
                        "Sin perfil muestra la lista por organización. Si la sesión venció, inicia sesión con el navegador configurado y continúa.",
                    )),
            )
    }

    /// What onboarding will import from the AWS config.
    fn config_preview(&self) -> Option<Div> {
        let body = match self.found.as_ref()? {
            Err(error) => quiet(format!("No se pudo leer tu config de AWS: {error}")),
            Ok(found) if found.is_empty() && found.skipped.is_empty() => return None,
            Ok(found) => {
                let mut rows: Vec<(String, String)> = found
                    .connections
                    .iter()
                    .map(|name| (name.clone(), "Conexión".to_string()))
                    .collect();
                rows.extend(found.profiles.iter().cloned());
                let summary = match (found.connections.len(), found.profiles.len()) {
                    (0, 0) => "Nada que importar.".to_string(),
                    (c, p) => format!(
                        "{} · {} irán a Sin organizar.",
                        match c {
                            1 => "1 conexión".to_string(),
                            c => format!("{c} conexiones"),
                        },
                        match p {
                            1 => "1 perfil".to_string(),
                            p => format!("{p} perfiles"),
                        },
                    ),
                };
                stack()
                    .gap_2()
                    .child(quiet(summary))
                    .when(!rows.is_empty(), |this| {
                        this.child(group().children(rows.into_iter().enumerate().map(
                            |(index, (name, kind))| {
                                self.list_row(("found", index), index == 0)
                                    .child(mono(name).text_color(rgb(INK)).flex_1().min_w_0().text_ellipsis())
                                    .child(quiet(kind).flex_none())
                            },
                        )))
                    })
                    .when(!found.skipped.is_empty(), |this| {
                        this.child(quiet(format!(
                            "Se quedan fuera: {}.",
                            found
                                .skipped
                                .iter()
                                .map(|(name, reason)| format!("{name} ({})", reason.trim_end_matches('.')))
                                .collect::<Vec<_>>()
                                .join(", ")
                        )))
                    })
                    .child(quiet(
                        "Grant marcará estas secciones como suyas: editarlas o eliminarlas en Grant cambia tu config de AWS.",
                    ))
            }
        };
        Some(
            stack()
                .gap_2()
                .child(group_title("Encontrado en tu config de AWS"))
                .child(body),
        )
    }

    fn browser_icon(&self, browser: Browser) -> AnyElement {
        match self.browser_icons.get(&browser) {
            Some(icon) => img(icon.clone())
                .size(px(32.))
                .flex_none()
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
            None => self.icon_tile("link").into_any_element(),
        }
    }

    fn browser_choices(&self, cx: &Context<Self>) -> Div {
        if self.browsers.is_empty() {
            return self.empty_state(
                "No hay navegadores compatibles",
                "Instala Firefox, Chrome o Safari para iniciar sesión.",
                None,
            );
        }
        group().children(
            self.browsers
                .iter()
                .copied()
                .enumerate()
                .map(|(index, browser)| {
                    let selected = self.catalog.browser == Some(browser);
                    self.option_row(
                        browser.bundle(),
                        index == 0,
                        selected,
                        self.editable(),
                        cx,
                        move |this, _, cx| this.browser_default(browser, cx),
                    )
                    .child(self.browser_icon(browser).into_any_element())
                    .child(strong(browser.name()).flex_1())
                }),
        )
    }

    /// A list row that behaves as one option of a single choice.
    fn option_row(
        &self,
        id: impl Into<ElementId>,
        first: bool,
        selected: bool,
        enabled: bool,
        cx: &Context<Self>,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let check = self.icon("check", ACCENT, 16.);
        self.pressable(id, enabled, HOVER, cx, action)
            .w_full()
            .gap(px(12.))
            .min_h(px(46.))
            .px(px(12.))
            .py(px(7.))
            .relative()
            .pr(px(38.))
            .when(!first, |this| this.border_t_1().border_color(rgb(HAIRLINE)))
            .when(selected, |this| this.bg(rgb(ACCENT_SOFT)))
            .child(
                div()
                    .absolute()
                    .right(px(12.))
                    .top_0()
                    .bottom_0()
                    .flex()
                    .items_center()
                    .when(selected, |this| this.child(check)),
            )
    }

    // ----- Forms -----

    fn form_frame(
        &self,
        title: &'static str,
        subtitle: Option<&'static str>,
        body: Div,
        footer: Div,
        cx: &Context<Self>,
    ) -> Div {
        let back = self
            .button(
                "back-form",
                row()
                    .gap(px(4.))
                    .child(self.icon("back", SECONDARY, 14.))
                    .child("Volver"),
                Kind::Ghost,
                self.available(),
                cx,
                |this, _, cx| this.cancel(cx),
            )
            .ml(px(-8.))
            .text_color(rgb(SECONDARY));
        stack()
            .w_full()
            .max_w(px(640.))
            .gap_5()
            .child(
                stack()
                    .gap(px(6.))
                    .child(row().child(back))
                    .child(heading(title))
                    .children(subtitle.map(quiet)),
            )
            .child(body)
            .children(self.inline_error())
            .child(footer)
    }

    fn inline_error(&self) -> Option<Div> {
        let Some(Err(text)) = &self.notice else {
            return None;
        };
        Some(
            row()
                .items_start()
                .gap(px(10.))
                .px_3()
                .py(px(10.))
                .rounded(px(9.))
                .bg(rgb(0xFBEDEE))
                .border_1()
                .border_color(rgb(0xF0C9CC))
                .child(self.icon("alert", RED, 16.))
                .child(div().flex_1().text_color(rgb(INK)).child(text.clone())),
        )
    }

    fn footer(
        &self,
        save: &'static str,
        leading: Option<Stateful<Div>>,
        cx: &Context<Self>,
        action: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> Div {
        row()
            .justify_between()
            .pt_4()
            .border_t_1()
            .border_color(rgb(HAIRLINE))
            .child(div().children(leading))
            .child(
                row()
                    .gap_2()
                    .child(self.button(
                        "cancel-form",
                        "Cancelar",
                        Kind::Secondary,
                        self.available(),
                        cx,
                        |this, _, cx| this.cancel(cx),
                    ))
                    .child(self.button(
                        "save",
                        save,
                        Kind::Primary,
                        self.editable(),
                        cx,
                        move |this, _, cx| action(this, cx),
                    )),
            )
    }

    /// A labelled step of a form: what to provide, and the control for it.
    fn step(
        &self,
        title: impl Into<SharedString>,
        hint: Option<SharedString>,
        content: impl IntoElement,
    ) -> Div {
        stack()
            .gap(px(8.))
            .child(
                stack()
                    .gap(px(1.))
                    .child(strong(title.into()))
                    .children(hint.map(quiet)),
            )
            .child(content)
    }

    fn field(&self, name: &str, caption: &'static str, hint: Option<&'static str>) -> Div {
        stack()
            .gap(px(5.))
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(SECONDARY))
                    .child(caption),
            )
            .children(self.fields.get(name).cloned())
            .children(hint.map(|hint| quiet(hint).text_color(rgb(TERTIARY))))
    }

    fn organization_form(&self, cx: &Context<Self>) -> Div {
        let editing = self.draft.original.is_some();
        let name = self.text("name", cx);
        let mut colors: Vec<(&str, u32)> = ORG_COLORS.to_vec();
        if self.draft.custom_color {
            colors.push(("Actual", self.draft.color));
        }
        let body =
            stack()
                .gap_5()
                .child(
                    row()
                        .gap_4()
                        .items_end()
                        .child(emblem(
                            if name.is_empty() { "?" } else { &name },
                            self.draft.color,
                            38.,
                        ))
                        .child(self.field("name", "Nombre", None)),
                )
                .child(
                    self.step(
                        "Color",
                        Some("Identifica la organización en la barra lateral.".into()),
                        row().gap(px(10.)).flex_wrap().children(
                            colors
                                .into_iter()
                                .enumerate()
                                .map(|(index, (label, color))| {
                                    let selected = self.draft.color == color;
                                    self.pressable(
                                        ("color", index),
                                        self.editable(),
                                        SURFACE,
                                        cx,
                                        move |this, _, _| this.draft.color = color,
                                    )
                                    .size(px(30.))
                                    .justify_center()
                                    .rounded_full()
                                    .border_2()
                                    .border_color(if selected {
                                        rgb(color)
                                    } else {
                                        gpui::transparent_black().into()
                                    })
                                    .child(div().size(px(20.)).rounded_full().bg(rgb(color)))
                                    .aria_label(label)
                                    .tooltip(move |_, cx| {
                                        cx.new(|_| TextTooltip(label.into())).into()
                                    })
                                }),
                        ),
                    ),
                );
        let delete = editing.then(|| {
            self.button(
                "delete-org",
                "Eliminar organización",
                Kind::Danger,
                self.editable(),
                cx,
                |this, window, cx| this.confirm_delete_org(window, cx),
            )
        });
        self.form_frame(
            if editing {
                "Editar organización"
            } else {
                "Nueva organización"
            },
            Some("Agrupa los perfiles de un cliente, empresa o proyecto."),
            body,
            self.footer(
                if editing {
                    "Guardar cambios"
                } else {
                    "Crear organización"
                },
                delete,
                cx,
                Self::save_org,
            ),
            cx,
        )
    }

    fn connection_form(&self, cx: &Context<Self>) -> Div {
        let editing = self.draft.original.is_some();
        let body = stack()
            .gap_4()
            .child(self.field(
                "url",
                "URL del portal de acceso",
                Some("La encuentras en IAM Identity Center → Configuración → URL del portal de acceso de AWS."),
            ))
            .child(self.field(
                "region",
                "Región de Identity Center",
                Some("Donde está configurado Identity Center, no donde trabajan tus cuentas."),
            ))
            .child(self.field("name", "Nombre", Some("Opcional. Así aparece en los perfiles.")));
        self.form_frame(
            if editing { "Editar conexión" } else { "Nueva conexión" },
            Some("Conecta un portal de IAM Identity Center. Grant lo guarda como sso-session en el config de AWS."),
            body,
            self.footer(
                if editing { "Guardar cambios" } else { "Añadir conexión" },
                None,
                cx,
                Self::save_connection,
            ),
            cx,
        )
    }

    fn segmented(&self, cx: &Context<Self>) -> Div {
        row()
            .gap(px(2.))
            .p(px(2.))
            .rounded(px(8.))
            .bg(rgb(0xE9E9EC))
            .children(
                [
                    (ProfileType::Sso, "Identity Center"),
                    (ProfileType::Assume, "AssumeRole"),
                    (ProfileType::Iam, "IAM web"),
                ]
                .map(|(kind, name)| {
                    let selected = self.draft.profile_type == kind;
                    self.pressable(
                        name,
                        self.editable(),
                        if selected { SURFACE } else { 0xDFDFE3 },
                        cx,
                        move |this, _, cx| this.choose_profile_type(kind, cx),
                    )
                    .flex_1()
                    .justify_center()
                    .h(px(26.))
                    .px_3()
                    .rounded(px(6.))
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(if selected { INK } else { SECONDARY }))
                    .when(selected, |this| this.bg(rgb(SURFACE)).shadow_xs())
                    .child(name)
                }),
            )
    }

    fn organization_choices(&self, cx: &Context<Self>) -> Div {
        let targets: Vec<(Option<String>, String, Option<u32>)> = self
            .catalog
            .organizations
            .iter()
            .map(|org| (Some(org.id.clone()), org.name.clone(), Some(org.color)))
            .chain([(None, "Sin organizar".to_string(), None)])
            .collect();
        let selected = self
            .draft
            .organization
            .clone()
            .filter(|id| self.catalog.organization(id).is_some());
        row()
            .gap_2()
            .flex_wrap()
            .children(
                targets
                    .into_iter()
                    .enumerate()
                    .map(|(index, (id, name, color))| {
                        let on = id == selected;
                        let pick = id.clone();
                        self.pressable(
                            ("org-choice", index),
                            self.editable(),
                            if on { ACCENT_SOFT } else { HOVER },
                            cx,
                            move |this, _, _| this.draft.organization = pick.clone(),
                        )
                        .h(px(30.))
                        .gap(px(7.))
                        .px(px(9.))
                        .rounded(px(7.))
                        .border_color(rgb(if on { ACCENT } else { BORDER }))
                        .bg(rgb(if on { ACCENT_SOFT } else { SURFACE }))
                        .child(match color {
                            Some(color) => emblem(&name, color, 16.).into_any_element(),
                            None => self.icon("tray", SECONDARY, 15.).into_any_element(),
                        })
                        .child(name)
                    }),
            )
    }

    fn disclosure(&self, cx: &Context<Self>) -> Stateful<Div> {
        let open = self.draft.advanced;
        self.pressable("more-options", self.editable(), HOVER, cx, |this, _, _| {
            this.draft.advanced = !this.draft.advanced
        })
        .gap(px(6.))
        .h(px(28.))
        .px(px(6.))
        .ml(px(-6.))
        .rounded(px(6.))
        .text_color(rgb(SECONDARY))
        .font_weight(FontWeight::MEDIUM)
        .child(self.icon(if open { "down" } else { "chevron" }, SECONDARY, 14.))
        .child("Más opciones")
    }

    fn profile_browser_picker(&self, cx: &Context<Self>) -> Div {
        let inherited = self.catalog.browser;
        let options = std::iter::once(None).chain(self.browsers.iter().copied().map(Some));
        row()
            .gap_2()
            .flex_wrap()
            .children(options.enumerate().map(|(index, browser)| {
                let on = self.draft.browser == browser;
                let label = match browser {
                    None => inherited.map_or_else(
                        || "Predeterminado".to_string(),
                        |default| format!("Predeterminado ({})", default.name()),
                    ),
                    Some(browser) => browser.name().to_string(),
                };
                let icon = browser
                    .or(inherited)
                    .and_then(|browser| self.browser_icons.get(&browser))
                    .cloned();
                self.pressable(
                    ("profile-browser", index),
                    self.editable(),
                    HOVER,
                    cx,
                    move |this, _, _| this.draft.browser = browser,
                )
                .h(px(30.))
                .gap(px(7.))
                .px(px(9.))
                .rounded(px(7.))
                .border_color(rgb(if on { ACCENT } else { BORDER }))
                .bg(rgb(if on { ACCENT_SOFT } else { SURFACE }))
                .when_some(icon, |this, icon| {
                    this.child(img(icon).size(px(16.)).object_fit(ObjectFit::Contain))
                })
                .child(label)
            }))
    }

    fn details_section(&self, editing: bool, cli_editable: bool, cx: &Context<Self>) -> Div {
        stack()
            .gap_4()
            .pt_4()
            .border_t_1()
            .border_color(rgb(HAIRLINE))
            .child(self.field("alias", "Nombre del perfil", None))
            .child(self.step("Organización", None, self.organization_choices(cx)))
            .child(self.disclosure(cx))
            .when(self.draft.advanced, |this| {
                let suggested = if self.draft.profile_type == ProfileType::Sso {
                    self.suggested_cli_name()
                } else {
                    String::new()
                };
                this.child(
                    stack()
                        .gap_4()
                        .child(
                            row()
                                .gap_3()
                                .items_start()
                                .when(cli_editable && !editing, |this| {
                                    this.child(self.field(
                                        "cli",
                                        "Nombre para AWS CLI",
                                        Some(if suggested.is_empty() {
                                            "Vacío: Grant lo genera a partir del nombre."
                                        } else {
                                            "Vacío: Grant usa el sugerido."
                                        }),
                                    ))
                                })
                                .when(cli_editable && editing, |this| {
                                    this.child(
                                        stack()
                                            .gap(px(5.))
                                            .flex_1()
                                            .child(
                                                div()
                                                    .text_size(px(12.))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(rgb(SECONDARY))
                                                    .child("Nombre para AWS CLI"),
                                            )
                                            .child(mono(self.text("cli", cx)).py(px(7.))),
                                    )
                                })
                                .when(!self.draft.reference, |this| {
                                    this.child(self.field(
                                        "region",
                                        "Región por defecto",
                                        Some("Opcional, p. ej. us-east-1."),
                                    ))
                                }),
                        )
                        .when(cli_editable && !editing && !suggested.is_empty(), |this| {
                            this.child(quiet(format!("Sugerido: --profile {suggested}")))
                        })
                        .when(self.draft.profile_type == ProfileType::Assume, |this| {
                            this.child(self.field(
                                "role-path",
                                "Ruta del rol o ARN completo",
                                Some("Solo si el rol tiene ruta, p. ej. /equipo/."),
                            ))
                        })
                        .child(self.step(
                            "Navegador para iniciar sesión",
                            None,
                            self.profile_browser_picker(cx),
                        )),
                )
            })
    }

    fn profile_form(&self, cx: &Context<Self>) -> Div {
        let editing = self.draft.original.is_some();
        let body = match self.draft.profile_type {
            _ if self.draft.reference => stack()
                .gap_4()
                .child(
                    row()
                        .gap_3()
                        .px_3()
                        .py(px(10.))
                        .rounded(px(9.))
                        .bg(rgb(HOVER))
                        .child(self.icon("file", SECONDARY, 16.))
                        .child(quiet("Grant administra esta sección de tu config de AWS tal como está: su contenido se edita desde la terminal.")),
                )
                .child(self.details_section(editing, false, cx)),
            ProfileType::Sso => self.sso_body(editing, cx),
            ProfileType::Iam => stack()
                .gap_5()
                .child(self.field(
                    "account-id",
                    "ID de cuenta",
                    Some("12 dígitos. La consola se abre en Firefox y AWS pide usuario, contraseña y MFA."),
                ))
                .child(self.details_section(editing, false, cx)),
            ProfileType::Assume => stack()
                .gap_5()
                .child(self.source_picker(cx))
                .child(
                    row()
                        .gap_3()
                        .items_start()
                        .child(self.field("account-id", "ID de cuenta destino", None))
                        .child(self.field("role-name", "Rol a asumir", None)),
                )
                .child(self.details_section(editing, true, cx)),
        };
        stack().w_full().items_center().child(
            self.form_frame(
                if editing {
                    "Editar perfil"
                } else {
                    "Nuevo perfil"
                },
                None,
                stack()
                    .gap_5()
                    .when(!editing, |this| this.child(self.segmented(cx)))
                    .child(body),
                self.footer("Guardar perfil", None, cx, Self::save_profile),
                cx,
            ),
        )
    }

    fn sso_body(&self, editing: bool, cx: &Context<Self>) -> Div {
        let connections: Vec<_> = {
            let mut list: Vec<_> = self.catalog.connections.iter().collect();
            list.sort_by_cached_key(|connection| connection.name.to_lowercase());
            list
        };
        if connections.is_empty() {
            return self.empty_state(
                "Primero conecta Identity Center",
                "Grant usa la conexión para encontrar tus cuentas y roles.",
                Some(self.button(
                    "form-new-connection",
                    "Nueva conexión",
                    Kind::Primary,
                    self.editable(),
                    cx,
                    |this, window, cx| this.new_connection(true, None, window, cx),
                )),
            );
        }
        let ready = self.draft.role.is_some();
        stack()
            .gap_5()
            .child(self.connection_picker(&connections, editing, cx))
            .when(self.draft_connection().is_some(), |this| {
                this.child(self.assignments(cx))
            })
            .when(ready || editing, |this| {
                this.child(self.details_section(editing, true, cx))
            })
    }

    fn connection_picker(
        &self,
        connections: &[&Connection],
        editing: bool,
        cx: &Context<Self>,
    ) -> Div {
        let selected = self.draft_connection().cloned();
        let expanded = !editing && (self.draft.picking_connection || selected.is_none());
        let change = (!editing && connections.len() > 1 && selected.is_some()).then(|| {
            self.button(
                "change-connection",
                if expanded { "Listo" } else { "Cambiar" },
                Kind::Ghost,
                self.editable(),
                cx,
                |this, _, _| this.draft.picking_connection = !this.draft.picking_connection,
            )
        });
        let summary = selected.as_ref().filter(|_| !expanded).map(|connection| {
            group().child(
                self.list_row("selected-connection", true)
                    .child(self.icon_tile("link"))
                    .child(
                        stack()
                            .flex_1()
                            .min_w_0()
                            .child(strong(connection.name.clone()))
                            .child(
                                quiet(format!("{} · {}", connection.start_url, connection.region))
                                    .text_ellipsis(),
                            ),
                    )
                    .child(status_label(self.status.get(&connection.id).copied()))
                    .children(change),
            )
        });
        let list = expanded.then(|| {
            group().children(connections.iter().enumerate().map(|(index, connection)| {
                let id = connection.id.clone();
                self.option_row(
                    SharedString::from(format!("choose-{id}")),
                    index == 0,
                    selected
                        .as_ref()
                        .is_some_and(|current| current.id == connection.id),
                    self.editable(),
                    cx,
                    move |this, _, cx| this.choose_connection(id.clone(), cx),
                )
                .child(self.icon_tile("link"))
                .child(
                    stack()
                        .flex_1()
                        .min_w_0()
                        .child(strong(connection.name.clone()))
                        .child(
                            quiet(format!("{} · {}", connection.start_url, connection.region))
                                .text_ellipsis(),
                        ),
                )
                .child(status_label(self.status.get(&connection.id).copied()))
            }))
        });
        self.step(
            "Conexión",
            None,
            stack()
                .gap_2()
                .children(summary)
                .children(list)
                .when(expanded, |this| {
                    this.child(
                        row().child(
                            self.button(
                                "picker-new-connection",
                                row()
                                    .gap(px(5.))
                                    .child(self.icon("plus", SECONDARY, 14.))
                                    .child("Nueva conexión"),
                                Kind::Ghost,
                                self.editable(),
                                cx,
                                |this, window, cx| this.new_connection(true, None, window, cx),
                            ),
                        ),
                    )
                }),
        )
    }

    fn assignments(&self, cx: &Context<Self>) -> Div {
        let remote = self.editable() && self.cli.is_some();
        let loading_accounts = self
            .busy
            .as_ref()
            .is_some_and(|busy| busy.label.starts_with("Cargando cuentas"));
        let Some(accounts) = self.draft.accounts.as_deref() else {
            let state = self
                .draft
                .connection
                .as_ref()
                .and_then(|id| self.status.get(id))
                .copied();
            let saved = self.draft.account.as_ref().map(|account| {
                format!(
                    "{} · {}",
                    if account.account_name.is_empty() {
                        account.account_id.clone()
                    } else {
                        account.account_name.clone()
                    },
                    self.draft.role.clone().unwrap_or_default()
                )
            });
            return self.step(
                "Cuenta y rol",
                saved.map(SharedString::from),
                group().child(
                    row()
                        .justify_between()
                        .gap_3()
                        .px_4()
                        .py_3()
                        .child(quiet(if self.cli.is_none() {
                            "Instala AWS CLI v2 para cargar las cuentas."
                        } else if loading_accounts {
                            "Cargando cuentas…"
                        } else if state == Some(SessionStatus::Ready) {
                            "La sesión está activa."
                        } else {
                            "Inicia sesión en el portal para ver tus cuentas."
                        }))
                        .child(self.button(
                            "load-accounts",
                            if state == Some(SessionStatus::Ready) {
                                "Cargar cuentas"
                            } else {
                                "Iniciar sesión y cargar"
                            },
                            Kind::Primary,
                            remote,
                            cx,
                            |this, _, cx| this.load_assignments(false, cx),
                        )),
                ),
            );
        };
        let account = self.draft.account.as_ref();
        self.step(
            "Cuenta y rol",
            None,
            row()
                .items_start()
                .gap_3()
                .child(
                    stack()
                        .flex_1()
                        .min_w_0()
                        .gap_2()
                        .child(self.account_options(accounts, cx)),
                )
                .child(
                    stack().flex_1().min_w_0().gap_2().child(
                        match (account, self.draft.roles.as_deref()) {
                            (None, _) => group().child(
                                div()
                                    .px_4()
                                    .py(px(14.))
                                    .child(quiet("Elige una cuenta para ver sus roles.")),
                            ),
                            (Some(_), Some(roles)) => self.role_options(roles, cx),
                            (Some(_), None) => group().child(
                                row()
                                    .justify_between()
                                    .px_4()
                                    .py(px(10.))
                                    .child(quiet(
                                        if self
                                            .busy
                                            .as_ref()
                                            .is_some_and(|busy| busy.label == LOADING_ROLES)
                                        {
                                            "Cargando roles…"
                                        } else {
                                            "No se pudieron cargar los roles."
                                        },
                                    ))
                                    .when(self.busy.is_none(), |this| {
                                        this.child(self.button(
                                            "retry-roles",
                                            "Reintentar",
                                            Kind::Ghost,
                                            remote,
                                            cx,
                                            |this, _, cx| this.load_assignments(true, cx),
                                        ))
                                    }),
                            ),
                        },
                    ),
                ),
        )
    }

    fn account_options(&self, accounts: &[Account], cx: &Context<Self>) -> Div {
        if accounts.is_empty() {
            return group().child(
                div()
                    .px_4()
                    .py(px(14.))
                    .child(quiet("Esta conexión no tiene cuentas asignadas.")),
            );
        }
        let query = self.text("find-account", cx).to_lowercase();
        let accounts: Vec<_> = accounts
            .iter()
            .filter(|account| {
                account.account_id.contains(&query)
                    || account.account_name.to_lowercase().contains(&query)
            })
            .cloned()
            .collect();
        let count = accounts.len();
        stack()
            .gap_2()
            .when(
                self.draft
                    .accounts
                    .as_ref()
                    .is_some_and(|all| all.len() > 6),
                |this| this.children(self.fields.get("find-account").cloned()),
            )
            .child(
                group()
                    .p(px(4.))
                    .when(count == 0, |this| {
                        this.child(
                            div()
                                .px_3()
                                .py_2()
                                .child(quiet("No hay cuentas que coincidan.")),
                        )
                    })
                    .when(count > 0, |this| {
                        this.child(scrollable_picker(
                            uniform_list(
                                "account-options",
                                count,
                                cx.processor(move |this, range: Range<usize>, _, cx| {
                                    accounts[range]
                                        .iter()
                                        .map(|account| {
                                            let selected = this.draft.account.as_ref().is_some_and(
                                                |current| current.account_id == account.account_id,
                                            );
                                            let account = account.clone();
                                            picker_row(this.choice(
                                                SharedString::from(format!(
                                                    "account-{}",
                                                    account.account_id
                                                )),
                                                if account.account_name.is_empty() {
                                                    "Cuenta AWS".into()
                                                } else {
                                                    account.account_name.clone()
                                                },
                                                Some(account_groups(&account.account_id)),
                                                selected,
                                                this.editable() && this.cli.is_some(),
                                                cx,
                                                move |this, _, cx| {
                                                    this.select_account(account.clone(), cx)
                                                },
                                            ))
                                        })
                                        .collect::<Vec<_>>()
                                }),
                            ),
                            count,
                            &self.draft.account_scroll,
                        ))
                    }),
            )
    }

    fn role_options(&self, roles: &[Role], cx: &Context<Self>) -> Div {
        if roles.is_empty() {
            return group().child(
                div()
                    .px_4()
                    .py(px(14.))
                    .child(quiet("Esta cuenta no tiene roles asignados.")),
            );
        }
        let names: Vec<_> = roles.iter().map(|role| role.role_name.clone()).collect();
        let count = names.len();
        group().p(px(4.)).child(scrollable_picker(
            uniform_list(
                "role-options",
                count,
                cx.processor(move |this, range: Range<usize>, _, cx| {
                    names[range]
                        .iter()
                        .map(|name| {
                            let name = name.clone();
                            let selected = this.draft.role.as_ref() == Some(&name);
                            let pick = name.clone();
                            picker_row(this.choice(
                                SharedString::from(format!("role-{name}")),
                                name,
                                None,
                                selected,
                                this.editable(),
                                cx,
                                move |this, _, cx| this.select_role(pick.clone(), cx),
                            ))
                        })
                        .collect::<Vec<_>>()
                }),
            ),
            count,
            &self.draft.role_scroll,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn choice(
        &self,
        id: impl Into<ElementId>,
        title: String,
        detail: Option<String>,
        selected: bool,
        enabled: bool,
        cx: &Context<Self>,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let tip = title.clone();
        self.pressable(id, enabled, HOVER, cx, action)
            .size_full()
            .gap_2()
            .px(px(10.))
            .rounded(px(7.))
            .when(selected, |this| this.bg(rgb(ACCENT_SOFT)))
            .child(
                stack()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_ellipsis().text_color(rgb(INK)).child(title))
                    .children(detail.map(|detail| mono(detail).text_color(rgb(SECONDARY)))),
            )
            .when(selected, |this| this.child(self.icon("check", ACCENT, 15.)))
            .tooltip(move |_, cx| cx.new(|_| TextTooltip(tip.clone())).into())
    }

    fn source_picker(&self, cx: &Context<Self>) -> Div {
        let unavailable = self.draft.source.as_ref().filter(|selected| {
            !self
                .draft
                .sources
                .iter()
                .any(|choice| &choice.source == *selected)
        });
        let refresh = self.icon_button(
            "refresh-sources",
            "refresh",
            "Volver a leer orígenes",
            self.editable(),
            cx,
            |this, _, cx| this.refresh_sources(cx),
        );
        self.step(
            "Perfil de origen",
            Some("Las credenciales con las que AWS CLI asume el rol.".into()),
            stack()
                .gap_2()
                .when_some(unavailable, |this, source| {
                    let name =
                        access::source_name(&self.catalog, source).unwrap_or("perfil de Grant");
                    this.child(quiet(format!(
                        "El origen guardado «{name}» ya no está disponible. Elige otro."
                    )))
                })
                .child(if self.draft.sources.is_empty() {
                    group().child(
                        row()
                            .justify_between()
                            .px_4()
                            .py_3()
                            .child(quiet(
                                "No hay perfiles utilizables como origen en tu AWS config.",
                            ))
                            .child(refresh),
                    )
                } else {
                    group().children(self.draft.sources.iter().enumerate().map(
                        |(index, choice)| {
                            let source = choice.source.clone();
                            self.option_row(
                                SharedString::from(format!("source-{index}")),
                                index == 0,
                                self.draft.source.as_ref() == Some(&source),
                                self.editable(),
                                cx,
                                move |this, _, _| {
                                    this.draft.source = Some(source.clone());
                                    this.notice = None;
                                },
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_ellipsis()
                                    .child(choice.label.clone()),
                            )
                        },
                    ))
                }),
        )
    }
}

struct TextTooltip(String);
impl Render for TextTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .max_w(px(420.))
            .bg(rgb(INK))
            .text_color(rgb(WHITE))
            .text_size(px(12.))
            .rounded(px(6.))
            .px_2()
            .py_1()
            .child(self.0.clone())
    }
}

impl Render for Grant {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let toast = self.toast(window, cx);
        let launching = !self.loaded && self.busy.is_some();
        let content: AnyElement = if !self.loaded {
            div().into_any_element()
        } else {
            let page = match self.page {
                Page::Setup => self.settings(true, cx),
                Page::Settings => self.settings(false, cx),
                Page::Organization => stack()
                    .w_full()
                    .items_center()
                    .child(self.organization_form(cx)),
                Page::Connections => self.connections(cx),
                Page::NewConnection => stack()
                    .w_full()
                    .items_center()
                    .child(self.connection_form(cx)),
                Page::Profile => self.profile_form(cx),
                Page::Profiles => self.profiles(cx),
            };
            let key = match self.page {
                Page::Profiles => format!("page-profiles-{:?}", self.scope),
                _ => format!("page-{}", self.page as usize),
            };
            fade_in(SharedString::from(key), page).into_any_element()
        };
        div()
            .id("grant")
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &NextControl, window, cx| window.focus_next(cx)))
            .on_action(cx.listener(|_, _: &PreviousControl, window, cx| window.focus_prev(cx)))
            .on_action(cx.listener(|this, _: &CancelOperation, _, cx| {
                this.cancel(cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                this.focus_search(window, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &NewProfile, _, cx| {
                if this.editable() && this.page != Page::Setup {
                    this.edit_profile(None, cx);
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &RunFirstMatch, _, cx| {
                this.run_first_match(cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &Quit, _, cx| {
                if this.request_close(cx) {
                    cx.quit();
                }
            }))
            .size_full()
            .flex()
            .bg(rgb(GROUND))
            .text_color(rgb(INK))
            .text_size(px(13.))
            .when(launching, |this| this.child(self.splash()))
            .when(!launching && self.page != Page::Setup, |this| {
                this.child(self.sidebar(cx))
            })
            .when(!launching, |this| {
                this.child(
                    stack()
                        .relative()
                        .min_w_0()
                        .flex_1()
                        .h_full()
                        .child(div().h(px(28.)).flex_none())
                        .children(self.banner(cx))
                        .child(
                            stack()
                                .id(("page", self.page as usize))
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .px_8()
                                .pt_3()
                                .pb(px(72.))
                                .when(self.menu.is_some(), |this| {
                                    this.on_scroll(cx.listener(|this, _, _, cx| {
                                        this.menu = None;
                                        this.moving = false;
                                        cx.notify();
                                    }))
                                })
                                .when(self.page == Page::Setup, |this| {
                                    this.items_center().pt(px(56.))
                                })
                                .child(content),
                        )
                        .children(toast.map(|toast| {
                            div()
                                .absolute()
                                .bottom(px(20.))
                                .left_0()
                                .right_0()
                                .flex()
                                .justify_center()
                                .child(toast)
                        })),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_ids_group_in_fours() {
        assert_eq!(account_groups("111122223333"), "1111 2222 3333");
        assert_eq!(account_groups("abc"), "abc");
    }
}
