use super::{Workbench, icons::icon, view::Theme};
use gpui::{
    Context, CursorStyle, Decorations, Div, FontWeight, MouseButton, Render, ResizeEdge, Stateful,
    Window, div, prelude::*, px, rgb,
};
use vela_editor::APP_NAME;

const TITLE_HEIGHT: f32 = 36.;
pub(super) const HEADER_HEIGHT: f32 = 52. + TITLE_HEIGHT;

pub(super) fn titlebar(
    window: &Window,
    theme: Theme,
    mark: Div,
    cx: &mut Context<Workbench>,
) -> Div {
    let actions = window.window_controls();
    let maximized = window.is_maximized();
    let fullscreen = window.is_fullscreen();
    let active = window.is_window_active();
    div()
        .relative()
        .h(px(TITLE_HEIGHT))
        .flex_shrink_0()
        .border_b_1()
        .border_color(theme.border.opacity(0.65))
        .child(
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .gap_2()
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(mark)
                .child(APP_NAME),
        )
        .child(
            div()
                .id("window-drag")
                .absolute()
                .inset_0()
                .left(px(92.))
                .occlude()
                .when(!cfg!(target_os = "macos"), |area| {
                    area.on_mouse_down(MouseButton::Left, move |event, window, _| {
                        if fullscreen {
                            return;
                        }
                        if event.click_count == 2 && actions.maximize {
                            window.zoom_window();
                        } else {
                            start_titlebar_move(window);
                        }
                    })
                }),
        )
        .when(!cfg!(target_os = "macos"), |bar| {
            let button = |id, label, glyph, color, enabled| {
                window_button(id, label, glyph, color, enabled, active, theme)
            };
            let zoom_label = match (fullscreen, actions.maximize, maximized) {
                (true, _, _) => "Exit full screen",
                (false, true, true) => "Restore window",
                (false, true, false) => "Maximize window",
                _ => "Enter full screen",
            };
            bar.child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(13.))
                    .flex()
                    .items_center()
                    .group("window-buttons")
                    .child(
                        button("window-close", "Close window", "close.svg", 0xff5f57, true)
                            .on_click(cx.listener(|this, _, window, _| {
                                this.persist_session_now();
                                window.remove_window();
                            })),
                    )
                    .child(
                        button(
                            "window-minimize",
                            "Minimize window",
                            "minus.svg",
                            0xffbd2e,
                            actions.minimize,
                        )
                        .when(actions.minimize, |button| {
                            button.on_click(|_, window, _| window.minimize_window())
                        }),
                    )
                    .child(
                        button(
                            "window-zoom",
                            zoom_label,
                            if maximized || fullscreen {
                                "restore.svg"
                            } else {
                                "expand.svg"
                            },
                            0x28c840,
                            actions.maximize || actions.fullscreen,
                        )
                        .when(
                            actions.maximize || actions.fullscreen,
                            |button| {
                                button.on_click(move |_, window, _| {
                                    if window.is_fullscreen() || !actions.maximize {
                                        window.toggle_fullscreen();
                                    } else {
                                        window.zoom_window();
                                    }
                                })
                            },
                        ),
                    ),
            )
        })
}

#[cfg(not(windows))]
fn start_titlebar_move(window: &mut Window) {
    window.start_window_move();
}

#[cfg(windows)]
fn start_titlebar_move(window: &mut Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::{
        Foundation::POINT,
        UI::{
            Input::KeyboardAndMouse::ReleaseCapture,
            WindowsAndMessaging::{GetCursorPos, HTCAPTION, PostMessageW, SC_MOVE, WM_SYSCOMMAND},
        },
    };

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let mut cursor = POINT { x: 0, y: 0 };
    // GPUI captured the mouse for the client-area press. Let Windows start
    // its normal window move once the current input callback returns.
    unsafe {
        if GetCursorPos(&mut cursor) != 0 {
            ReleaseCapture();
            let packed = u32::from(cursor.x as u16) | (u32::from(cursor.y as u16) << 16);
            PostMessageW(
                handle.hwnd.get() as _,
                WM_SYSCOMMAND,
                (SC_MOVE | HTCAPTION) as usize,
                packed as isize,
            );
        }
    }
}

fn window_button(
    id: &'static str,
    label: &'static str,
    glyph: &'static str,
    color: u32,
    enabled: bool,
    active: bool,
    theme: Theme,
) -> Stateful<Div> {
    let tint = if enabled {
        rgb(color).into()
    } else {
        theme.subtle
    };
    div()
        .id(id)
        .w(px(22.))
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .when(enabled, |button| {
            button
                .cursor_pointer()
                .tooltip(move |_, cx| cx.new(|_| ControlTooltip { label, theme }).into())
        })
        .child(
            div()
                .size(px(12.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(if active {
                    tint
                } else {
                    theme.subtle.opacity(0.72)
                })
                .when(enabled, |dot| {
                    dot.group_hover("window-buttons", |dot| dot.bg(tint)).child(
                        icon(glyph, 10., rgb(0x211b20).into())
                            .opacity(0.)
                            .group_hover("window-buttons", |glyph| glyph.opacity(1.)),
                    )
                }),
        )
}

struct ControlTooltip {
    label: &'static str,
    theme: Theme,
}

impl Render for ControlTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded(px(5.))
            .border_1()
            .border_color(self.theme.border)
            .bg(self.theme.surface)
            .text_color(self.theme.text)
            .text_size(px(12.))
            .shadow_md()
            .child(self.label)
    }
}

pub(super) fn resize_handles(window: &Window) -> Vec<Stateful<Div>> {
    let Decorations::Client { tiling } = window.window_decorations() else {
        return Vec::new();
    };
    if window.is_fullscreen() {
        return Vec::new();
    }
    use ResizeEdge::*;
    [
        (Top, tiling.top, CursorStyle::ResizeUpDown),
        (Bottom, tiling.bottom, CursorStyle::ResizeUpDown),
        (Left, tiling.left, CursorStyle::ResizeLeftRight),
        (Right, tiling.right, CursorStyle::ResizeLeftRight),
        (
            TopLeft,
            tiling.top || tiling.left,
            CursorStyle::ResizeUpLeftDownRight,
        ),
        (
            TopRight,
            tiling.top || tiling.right,
            CursorStyle::ResizeUpRightDownLeft,
        ),
        (
            BottomLeft,
            tiling.bottom || tiling.left,
            CursorStyle::ResizeUpRightDownLeft,
        ),
        (
            BottomRight,
            tiling.bottom || tiling.right,
            CursorStyle::ResizeUpLeftDownRight,
        ),
    ]
    .into_iter()
    .filter(|(_, tiled, _)| !tiled)
    .map(|(edge, _, cursor)| {
        let inset = px(5.);
        let strip = div()
            .id(("window-resize", edge as usize))
            .absolute()
            .occlude()
            .cursor(cursor)
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                window.start_window_resize(edge);
            });
        match edge {
            Top => strip.top_0().left(inset).right(inset).h(inset),
            Bottom => strip.bottom_0().left(inset).right(inset).h(inset),
            Left => strip.left_0().top(inset).bottom(inset).w(inset),
            Right => strip.right_0().top(inset).bottom(inset).w(inset),
            TopLeft => strip.top_0().left_0().size(inset),
            TopRight => strip.top_0().right_0().size(inset),
            BottomLeft => strip.bottom_0().left_0().size(inset),
            BottomRight => strip.bottom_0().right_0().size(inset),
        }
    })
    .collect()
}
