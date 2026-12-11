//! WinGlide design tokens and reusable GPUI Kit primitives (modeled on tez-app's
//! token-only palette and WCAG-checked light/dark surfaces).

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::rc::Rc;

pub const BODY: f32 = 14.0;
pub const MONO: &str = "JetBrains Mono";

pub fn sans() -> &'static str {
    static F: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    F.get_or_init(|| {
        let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
        if std::path::Path::new(&windir)
            .join("Fonts")
            .join("SegUIVar.ttf")
            .exists()
        {
            "Segoe UI Variable Text"
        } else {
            "Segoe UI"
        }
    })
}

pub fn window_material() -> bool {
    static M: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *M.get_or_init(|| windows_build() >= 22621)
}

#[cfg(windows)]
fn windows_build() -> u32 {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new("reg")
        .args([
            "query",
            r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion",
            "/v",
            "CurrentBuildNumber",
        ])
        .creation_flags(0x0800_0000)
        .output();
    out.ok()
        .and_then(|o| {
            String::from_utf8_lossy(&o.stdout)
                .split_whitespace()
                .last()
                .and_then(|v| v.parse().ok())
        })
        .unwrap_or(0)
}

#[cfg(not(windows))]
fn windows_build() -> u32 {
    0
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Tone {
    Ok,
    Warn,
    Err,
    Info,
    Accent,
    Neutral,
}

#[derive(Clone, Copy)]
pub struct Pal {
    pub dark: bool,
    pub bg: Hsla,
    pub side: Hsla,
    pub surface: Hsla,
    pub surface2: Hsla,
    pub surface3: Hsla,
    pub line: Hsla,
    pub line2: Hsla,
    pub text: Hsla,
    pub text2: Hsla,
    pub text3: Hsla,
    pub accent: Hsla,
    pub accent_fg: Hsla,
    pub accent_hi: Hsla,
    pub accent_text: Hsla,
    pub accent_soft: Hsla,
    pub green: Hsla,
    pub green_soft: Hsla,
    pub amber: Hsla,
    pub amber_soft: Hsla,
    pub red: Hsla,
    pub red_soft: Hsla,
    pub blue: Hsla,
    pub blue_soft: Hsla,
    pub code: Hsla,
    pub card: Hsla,
    pub cardline: Hsla,
    pub shadow1: Hsla,
    pub shadow2: Hsla,
    pub highlight: Hsla,
    pub toggle: Hsla,
    pub glass: Hsla,
    pub rail: Hsla,
    pub rail_line: Hsla,
    pub rail_on: Hsla,
    pub rail_hover: Hsla,
}

fn c(x: u32) -> Hsla {
    rgb(x).into()
}
fn ca(x: u32) -> Hsla {
    rgba(x).into()
}

impl Pal {
    pub fn dark() -> Self {
        Self {
            dark: true,
            bg: c(0x181c24),
            side: c(0x11151c),
            surface: c(0x1d232e),
            surface2: c(0x252c3a),
            surface3: c(0x2e3748),
            line: c(0x28303e),
            line2: c(0x364154),
            text: c(0xf1f5f9),
            text2: c(0xcbd5e1),
            text3: c(0x94a3b8),
            accent: c(0x38bdf8),
            accent_fg: c(0x08131f),
            accent_hi: c(0x7dd3fc),
            accent_text: c(0x7dd3fc),
            accent_soft: ca(0x38bdf824),
            green: c(0x4ade80),
            green_soft: ca(0x4ade8022),
            amber: c(0xfbbf24),
            amber_soft: ca(0xfbbf2422),
            red: c(0xf87171),
            red_soft: ca(0xf8717122),
            blue: c(0x60a5fa),
            blue_soft: ca(0x60a5fa22),
            code: c(0x10141b),
            card: c(0x1e2430),
            cardline: c(0x2d3748),
            shadow1: ca(0x00000080),
            shadow2: ca(0x00000045),
            highlight: ca(0xffffff0c),
            toggle: c(0x0ea5e9),
            glass: ca(0x10141cc8),
            rail: ca(0x090d14b8),
            rail_line: ca(0xffffff10),
            rail_on: c(0x242e3f),
            rail_hover: ca(0xffffff12),
        }
    }

    pub fn light() -> Self {
        Self {
            dark: false,
            bg: c(0xffffff),
            side: c(0xf1f5f9),
            surface: c(0xffffff),
            surface2: c(0xf1f5f9),
            surface3: c(0xe2e8f0),
            line: c(0xe2e8f0),
            line2: c(0xcbd5e1),
            text: c(0x0f172a),
            text2: c(0x334155),
            text3: c(0x64748b),
            accent: c(0x0284c7),
            accent_fg: c(0xffffff),
            accent_hi: c(0x0369a1),
            accent_text: c(0x0369a1),
            accent_soft: ca(0x0284c716),
            green: c(0x15803d),
            green_soft: ca(0x15803d16),
            amber: c(0xb45309),
            amber_soft: ca(0xd9770618),
            red: c(0xdc2626),
            red_soft: ca(0xdc262614),
            blue: c(0x2563eb),
            blue_soft: ca(0x2563eb14),
            code: c(0xf8fafc),
            card: c(0xffffff),
            cardline: ca(0x0f172a16),
            shadow1: ca(0x0f172a0f),
            shadow2: ca(0x0f172a1a),
            highlight: ca(0x00000000),
            toggle: c(0x0284c7),
            glass: ca(0xf1f5f9cc),
            rail: ca(0x0f172a0a),
            rail_line: ca(0x0f172a12),
            rail_on: c(0xffffff),
            rail_hover: ca(0xffffffa0),
        }
    }

    pub fn tone(&self, t: Tone) -> (Hsla, Hsla) {
        match t {
            Tone::Ok => (self.green, self.green_soft),
            Tone::Warn => (self.amber, self.amber_soft),
            Tone::Err => (self.red, self.red_soft),
            Tone::Info => (self.blue, self.blue_soft),
            Tone::Accent => (self.accent_text, self.accent_soft),
            Tone::Neutral => (self.text2, self.surface3),
        }
    }
}

pub struct PalHolder(pub Pal);
impl Global for PalHolder {}

pub fn pal(cx: &App) -> Pal {
    cx.try_global::<PalHolder>()
        .map(|p| p.0)
        .unwrap_or_else(Pal::dark)
}

pub fn sid(s: impl Into<String>) -> ElementId {
    ElementId::Name(SharedString::from(s.into()))
}

pub fn icon(name: &str, size: f32, color: Hsla) -> Svg {
    svg()
        .path(SharedString::from(format!("icons/{name}.svg")))
        .size(px(size))
        .flex_none()
        .text_color(color)
}

pub fn h1(p: &Pal, s: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(22.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(p.text)
        .child(s.into())
}

pub fn h2(p: &Pal, s: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(15.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(p.text)
        .child(s.into())
}

pub fn sub(p: &Pal, s: impl Into<SharedString>) -> Div {
    div().text_size(px(13.5)).text_color(p.text3).child(s.into())
}

pub fn muted(p: &Pal, s: impl Into<SharedString>) -> Div {
    div().text_size(px(12.5)).text_color(p.text3).child(s.into())
}

pub fn dot(color: Hsla) -> Div {
    div().size(px(7.)).rounded_full().bg(color).flex_none()
}

pub fn pill(p: &Pal, tone: Tone, label: impl Into<SharedString>, with_dot: bool) -> Div {
    let (fg, bg) = p.tone(tone);
    div()
        .flex()
        .flex_row()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .h(px(22.))
        .px(px(8.5))
        .rounded_full()
        .bg(bg)
        .text_color(fg)
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .when(with_dot, |d| d.child(dot(fg)))
        .child(label.into())
}

pub fn pill_icon(
    p: &Pal,
    tone: Tone,
    icon_name: &str,
    label: impl Into<SharedString>,
) -> Div {
    let (fg, bg) = p.tone(tone);
    div()
        .flex()
        .flex_row()
        .flex_none()
        .items_center()
        .gap(px(5.))
        .h(px(22.))
        .px(px(8.5))
        .rounded_full()
        .bg(bg)
        .text_color(fg)
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .child(icon(icon_name, 11.5, fg))
        .child(label.into())
}

pub fn chip(p: &Pal, label: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .h(px(23.))
        .px(px(8.))
        .rounded(px(6.))
        .border_1()
        .border_color(p.line2)
        .bg(p.surface2)
        .font_family(MONO)
        .text_size(px(12.))
        .text_color(p.text2)
        .whitespace_nowrap()
        .child(label.into())
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Primary,
    Secondary,
    Ghost,
    Danger,
}

pub fn button(
    id: impl Into<ElementId>,
    p: &Pal,
    kind: Kind,
    small: bool,
    icon_name: Option<&str>,
    label: Option<&str>,
) -> Stateful<Div> {
    let clear = gpui_kit::transparent_black();
    let (bg, fg, border, hover) = match kind {
        Kind::Primary => (p.accent, p.accent_fg, clear, p.accent_hi),
        Kind::Secondary => (p.surface2, p.text, p.line2, p.surface3),
        Kind::Ghost => (clear, p.text2, clear, p.surface2),
        Kind::Danger => (p.surface, p.red, p.line2, p.red_soft),
    };
    let h = if small { 28. } else { 32. };
    let mut d = div()
        .id(id)
        .cursor_pointer()
        .flex()
        .flex_row()
        .flex_none()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .h(px(h))
        .rounded(px(7.))
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(fg)
        .text_size(px(if small { 12.5 } else { BODY }))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .hover(move |s| s.bg(hover));
    d = if label.is_some() {
        d.px(px(if small { 10. } else { 14. }))
    } else {
        d.w(px(h))
    };
    if let Some(i) = icon_name {
        d = d.child(icon(i, 14., fg));
    }
    if let Some(l) = label {
        d = d.child(SharedString::from(l.to_string()));
    }
    d
}

pub fn switch(id: impl Into<ElementId>, p: &Pal, on: bool) -> Stateful<Div> {
    let knob = div()
        .size(px(16.))
        .flex_none()
        .rounded_full()
        .bg(white())
        .shadow_sm();
    div()
        .id(id)
        .cursor_pointer()
        .w(px(40.))
        .h(px(22.))
        .flex_none()
        .rounded_full()
        .p(px(3.))
        .flex()
        .flex_row()
        .items_center()
        .bg(if on { p.toggle } else { p.line2 })
        .when(on, |d| d.justify_end())
        .child(knob)
}

pub fn seg(
    id: &str,
    p: &Pal,
    options: &[(&str, &str)],
    current: &str,
    on_pick: Rc<dyn Fn(String, &mut App)>,
) -> Div {
    seg_sized(id, p, options, current, on_pick, false)
}

pub fn seg_compact(
    id: &str,
    p: &Pal,
    options: &[(&str, &str)],
    current: &str,
    on_pick: Rc<dyn Fn(String, &mut App)>,
) -> Div {
    seg_sized(id, p, options, current, on_pick, true)
}

fn seg_sized(
    id: &str,
    p: &Pal,
    options: &[(&str, &str)],
    current: &str,
    on_pick: Rc<dyn Fn(String, &mut App)>,
    compact: bool,
) -> Div {
    let pp = *p;
    let item_h = if compact { 22. } else { 26. };
    let item_px = if compact { 9. } else { 11. };
    let active_bg = if pp.dark { pp.surface2 } else { pp.surface };
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .p(px(2.))
        .rounded(px(8.))
        .bg(p.code)
        .border_1()
        .border_color(p.line)
        .gap(px(2.))
        .children(options.iter().map(move |(value, label)| {
            let on = *value == current;
            let v = (*value).to_string();
            let pick = on_pick.clone();
            div()
                .id(sid(format!("{id}-{value}")))
                .cursor_pointer()
                .h(px(item_h))
                .px(px(item_px))
                .rounded(px(6.))
                .border_1()
                .border_color(if on {
                    pp.line2
                } else {
                    gpui_kit::transparent_black()
                })
                .flex()
                .items_center()
                .text_size(px(if compact { 12. } else { 12.5 }))
                .font_weight(if on {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(if on { pp.text } else { pp.text3 })
                .when(on, |d| d.bg(active_bg).shadow_sm())
                .hover(move |s| s.text_color(pp.text))
                .child((*label).to_string())
                .on_click(move |_, _, cx| pick(v.clone(), cx))
        }))
}

pub fn card_shadow(p: &Pal) -> Vec<BoxShadow> {
    let s = |color: Hsla, y: f32, blur: f32, spread: f32, inset: bool| BoxShadow {
        color,
        offset: point(px(0.), px(y)),
        blur_radius: px(blur),
        spread_radius: px(spread),
        inset,
    };
    let mut v = vec![
        s(p.shadow1, 1., 2., 0., false),
        s(
            p.shadow2,
            if p.dark { 6. } else { 3. },
            if p.dark { 20. } else { 12. },
            -2.,
            false,
        ),
    ];
    if p.dark {
        v.push(s(p.highlight, 1., 0., 0., true));
    }
    v
}

pub fn cardbox(p: &Pal) -> Div {
    div()
        .flex()
        .flex_col()
        .bg(p.card)
        .border_1()
        .border_color(p.cardline)
        .rounded(px(10.))
        .shadow(card_shadow(p))
        .overflow_hidden()
}

pub fn field(
    p: &Pal,
    label: &str,
    help: Option<&str>,
    control: impl IntoElement,
) -> Div {
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(16.))
        .px(px(18.))
        .py(px(13.))
        .child(
            div()
                .flex_1()
                .min_w(px(220.))
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(BODY))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.text)
                        .child(label.to_string()),
                )
                .when_some(help, |d, h| d.child(muted(p, h.to_string()))),
        )
        .child(div().flex_none().flex().flex_row().items_center().child(control))
}

pub fn rows(p: &Pal, items: Vec<AnyElement>) -> Div {
    let line = p.line;
    div()
        .flex()
        .flex_col()
        .children(items.into_iter().enumerate().map(move |(i, el)| {
            div()
                .when(i > 0, |d| d.border_t_1().border_color(line))
                .child(el)
        }))
}

pub fn banner(p: &Pal, tone: Tone, icon_name: &str, title: &str, body: &str) -> Div {
    let (fg, bg) = p.tone(tone);
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(12.))
        .px(px(16.))
        .py(px(12.))
        .rounded(px(9.))
        .border_1()
        .border_color(p.line2)
        .bg(p.surface)
        .child(
            div()
                .size(px(32.))
                .flex_none()
                .rounded(px(8.))
                .bg(bg)
                .flex()
                .items_center()
                .justify_center()
                .child(icon(icon_name, 16., fg)),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(13.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.text)
                        .child(title.to_string()),
                )
                .child(div().text_size(px(12.5)).text_color(p.text3).child(body.to_string())),
        )
}

pub fn code_block(p: &Pal, lines: impl Iterator<Item = String>) -> Div {
    let items: Vec<String> = lines.collect();
    let pp = *p;
    div()
        .bg(p.code)
        .border_1()
        .border_color(p.line)
        .rounded(px(8.))
        .px(px(14.))
        .py(px(12.))
        .font_family(MONO)
        .text_size(px(12.))
        .line_height(px(19.))
        .text_color(p.text2)
        .flex()
        .flex_col()
        .when(items.is_empty(), |d| {
            d.child(div().text_color(pp.text3).child("No events recorded yet."))
        })
        .children(items.into_iter().map(move |l| {
            let low = l.to_ascii_lowercase();
            let col = if low.contains("failed") || low.contains("error") || low.contains("refused")
            {
                pp.red
            } else if low.contains("paired") || low.contains("connected") || low.contains("ready") {
                pp.green
            } else {
                pp.text2
            };
            div().text_color(col).child(l)
        }))
}

struct InputHolder {
    input: Entity<InputState>,
    last: String,
    _sub: Subscription,
}

pub fn text_input(
    window: &mut Window,
    cx: &mut App,
    key: &str,
    value: &str,
    placeholder: &str,
    on_change: Rc<dyn Fn(String, &mut App)>,
) -> Entity<InputState> {
    let initial = value.to_string();
    let ph = placeholder.to_string();
    let holder = window.use_keyed_state(
        SharedString::from(format!("wg-in:{key}")),
        cx,
        move |window, cx| {
            let start = initial.clone();
            let input = cx.new(|cx| InputState::new(window, cx).default_value(start).placeholder(ph));
            let sub = cx.subscribe(&input, move |_, input, event: &InputEvent, cx| {
                if let InputEvent::Change = event {
                    let v = input.read(cx).value().to_string();
                    on_change(v, cx);
                }
            });
            InputHolder {
                input,
                last: initial,
                _sub: sub,
            }
        },
    );
    let v = value.to_string();
    holder.update(cx, |h, cx| {
        if h.last != v {
            h.last = v.clone();
            if h.input.read(cx).value() != v.as_str() {
                h.input.update(cx, |i, cx| i.set_value(v.clone(), window, cx));
            }
        }
    });
    holder.read(cx).input.clone()
}

pub fn input_el(state: &Entity<InputState>, mono_font: bool) -> Input {
    let i = Input::new(state).h(px(32.)).focus_bordered(false);
    if mono_font { i.font_family(MONO) } else { i }
}
