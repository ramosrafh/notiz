use iced::widget::pick_list::Style as PickListStyle;
use iced::widget::scrollable::{Rail, Scroller, Status as ScrollStatus, Style as ScrollStyle};
use iced::widget::{button, container, pick_list::Status as PickListStatus, text_input};
use iced::{Background, Border, Color, Shadow, Theme};

pub const BACKGROUND: Color = Color::from_rgb8(0x10, 0x10, 0x10);
pub const SIDEBAR: Color = SURFACE;
pub const SURFACE: Color = Color::from_rgb8(0x16, 0x16, 0x16);
pub const SURFACE_HOVER: Color = Color::from_rgb8(0x23, 0x23, 0x23);
pub const SURFACE_ACTIVE: Color = Color::from_rgb8(0x28, 0x28, 0x28);
pub const BORDER: Color = Color::from_rgb8(0x34, 0x34, 0x34);
pub const TEXT: Color = Color::from_rgb8(0xFF, 0xFF, 0xFF);
pub const MUTED: Color = Color::from_rgb8(0xA0, 0xA0, 0xA0);
pub const DIM: Color = Color::from_rgb8(0x80, 0x80, 0x80);
pub const DISABLED: Color = Color::from_rgb8(0x50, 0x50, 0x50);
pub const INDIGO: Color = Color::from_rgb8(0xFF, 0xC7, 0x99);
pub const INDIGO_LIGHT: Color = INDIGO;
pub const SUCCESS: Color = Color::from_rgb8(0x99, 0xFF, 0xE4);
pub const DANGER: Color = Color::from_rgb8(0xFF, 0x80, 0x80);

pub fn panel(background: Color, border: Color, radius: f32) -> container::Style {
    container::Style {
        text_color: Some(TEXT),
        background: Some(Background::Color(background)),
        border: Border {
            color: border,
            width: if border == Color::TRANSPARENT {
                0.0
            } else {
                1.0
            },
            radius: radius.into(),
        },
        shadow: Shadow::default(),
        snap: true,
    }
}

/// Dropdown style for source/model pickers, matching the dark text inputs.
pub fn pick_list(_theme: &Theme, status: PickListStatus) -> PickListStyle {
    let border_color = match status {
        PickListStatus::Hovered | PickListStatus::Opened { .. } => INDIGO,
        PickListStatus::Active => BORDER,
    };
    PickListStyle {
        text_color: TEXT,
        placeholder_color: DIM,
        handle_color: MUTED,
        background: Background::Color(SURFACE),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: 9.0.into(),
        },
    }
}

/// The dropped-open menu for [`pick_list`], styled to match the app's dark
/// panels (rounded surface, subtle border, soft selection) instead of the stock
/// opaque list with a jarring solid-accent highlight.
pub fn pick_list_menu(_theme: &Theme) -> iced::widget::overlay::menu::Style {
    iced::widget::overlay::menu::Style {
        background: Background::Color(SURFACE),
        border: Border {
            color: BORDER,
            width: 1.0,
            radius: 10.0.into(),
        },
        text_color: TEXT,
        selected_text_color: TEXT,
        selected_background: Background::Color(SURFACE_HOVER),
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.35),
            offset: iced::Vector::new(0.0, 6.0),
            blur_radius: 18.0,
        },
    }
}

pub fn note_button(active: bool, status: button::Status) -> button::Style {
    let background = if active {
        Color::from_rgba(1.0, 0.78, 0.60, 0.09)
    } else if matches!(status, button::Status::Hovered) {
        SURFACE_HOVER
    } else {
        Color::TRANSPARENT
    };
    button::Style {
        background: Some(Background::Color(background)),
        text_color: if active { TEXT } else { MUTED },
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 6.0.into(),
        },
        shadow: Shadow::default(),
        snap: true,
    }
}

pub fn note_surface(
    active: bool,
    nested: bool,
    hovered: bool,
    dragging: bool,
    drag_progress: f32,
) -> container::Style {
    panel(
        if dragging {
            Color::from_rgba(1.0, 0.78, 0.60, 0.10 + drag_progress * 0.14)
        } else if active {
            SURFACE_ACTIVE
        } else if hovered {
            SURFACE_HOVER
        } else if nested {
            SURFACE
        } else {
            Color::TRANSPARENT
        },
        if dragging {
            Color {
                a: 0.35 + drag_progress * 0.65,
                ..INDIGO_LIGHT
            }
        } else {
            Color::TRANSPARENT
        },
        8.0,
    )
}

pub fn folder_surface(
    selected: bool,
    expanded: bool,
    hovered: bool,
    dragging: bool,
    drag_progress: f32,
) -> container::Style {
    panel(
        if dragging {
            Color::from_rgba(1.0, 0.78, 0.60, 0.08 + drag_progress * 0.12)
        } else if hovered {
            SURFACE_HOVER
        } else if selected {
            SURFACE_ACTIVE
        } else if expanded {
            SURFACE
        } else {
            Color::TRANSPARENT
        },
        if dragging {
            Color {
                a: 0.30 + drag_progress * 0.60,
                ..INDIGO_LIGHT
            }
        } else {
            Color::TRANSPARENT
        },
        7.0,
    )
}

pub fn tab_surface(active: bool, dragging: bool) -> container::Style {
    panel(
        if active || dragging {
            SURFACE
        } else {
            BACKGROUND
        },
        if dragging {
            INDIGO_LIGHT
        } else if active {
            BORDER
        } else {
            Color::TRANSPARENT
        },
        12.0,
    )
}

pub fn transparent_button(_theme: &Theme, status: button::Status) -> button::Style {
    button::Style {
        background: Some(Background::Color(
            if matches!(status, button::Status::Hovered) {
                SURFACE_HOVER
            } else {
                Color::TRANSPARENT
            },
        )),
        text_color: MUTED,
        border: Border::default(),
        shadow: Shadow::default(),
        snap: true,
    }
}

pub fn palette_item(active: bool, status: button::Status) -> button::Style {
    button::Style {
        background: Some(Background::Color(if active {
            SURFACE
        } else if matches!(status, button::Status::Hovered) {
            SURFACE_HOVER
        } else {
            Color::TRANSPARENT
        })),
        text_color: TEXT,
        border: Border {
            color: if active {
                SURFACE_ACTIVE
            } else {
                Color::TRANSPARENT
            },
            width: if active { 1.0 } else { 0.0 },
            radius: 8.0.into(),
        },
        shadow: Shadow::default(),
        snap: true,
    }
}

/// One segment of a Notes/Agents toggle: active reads as a solid indigo pill,
/// inactive stays quiet and only brightens on hover.
/// The Agents/Notes switch: a neutral raised chip for the active side (never
/// the accent colour, which would swallow an indigo agent face), plain muted
/// text for the other, lifting on hover.
pub fn view_segment(active: bool, status: button::Status) -> button::Style {
    let hovered = matches!(status, button::Status::Hovered);
    button::Style {
        background: (active || hovered).then_some(Background::Color(if active {
            SURFACE_ACTIVE
        } else {
            SURFACE_HOVER
        })),
        text_color: if active || hovered { TEXT } else { MUTED },
        border: Border {
            radius: 8.0.into(),
            ..Border::default()
        },
        shadow: Shadow::default(),
        snap: true,
    }
}

pub fn segment_button(active: bool) -> button::Style {
    button::Style {
        background: Some(Background::Color(if active { INDIGO } else { SURFACE })),
        text_color: if active { BACKGROUND } else { MUTED },
        border: Border {
            radius: 8.0.into(),
            ..Border::default()
        },
        shadow: Shadow::default(),
        snap: true,
    }
}

pub fn ghost_button(_theme: &Theme, status: button::Status) -> button::Style {
    button::Style {
        background: matches!(status, button::Status::Hovered)
            .then_some(Background::Color(SURFACE_HOVER)),
        text_color: if matches!(status, button::Status::Hovered) {
            TEXT
        } else {
            MUTED
        },
        border: Border {
            radius: 10.0.into(),
            ..Border::default()
        },
        shadow: Shadow::default(),
        snap: true,
    }
}

/// A borderless, bubble-less icon button: just the glyph, with a faint tint on
/// hover. For secondary controls (e.g. collapse panel) that shouldn't carry the
/// filled square the primary rail icons use.
pub fn ghost_icon_button(_theme: &Theme, status: button::Status) -> button::Style {
    button::Style {
        background: matches!(status, button::Status::Hovered)
            .then_some(Background::Color(SURFACE_HOVER)),
        text_color: if matches!(status, button::Status::Hovered) {
            TEXT
        } else {
            MUTED
        },
        border: Border {
            radius: 9.0.into(),
            ..Border::default()
        },
        shadow: Shadow::default(),
        snap: true,
    }
}

/// A minimal, overlay-style scrollbar: the rail (track) is fully transparent and
/// the thumb is invisible at rest, fading in to a faint pill only while the
/// pointer is over the scrollbar or dragging it. Keeps content clean.
pub fn scrollbar(theme: &Theme, status: ScrollStatus) -> ScrollStyle {
    // Thumb opacity by interaction: hidden at rest, faint on hover, clearer
    // while dragging. The rail is always transparent.
    let thumb_alpha = match status {
        ScrollStatus::Active { .. } => 0.0,
        ScrollStatus::Hovered {
            is_vertical_scrollbar_hovered,
            is_horizontal_scrollbar_hovered,
            ..
        } => {
            if is_vertical_scrollbar_hovered || is_horizontal_scrollbar_hovered {
                0.32
            } else {
                0.14
            }
        }
        ScrollStatus::Dragged { .. } => 0.45,
    };
    let rail = Rail {
        background: None,
        border: Border::default(),
        scroller: Scroller {
            background: Background::Color(Color {
                a: thumb_alpha,
                ..TEXT
            }),
            border: Border {
                radius: 4.0.into(),
                ..Border::default()
            },
        },
    };
    ScrollStyle {
        container: container::Style::default(),
        vertical_rail: rail,
        horizontal_rail: rail,
        gap: None,
        auto_scroll: iced::widget::scrollable::default(theme, status).auto_scroll,
    }
}

/// A pill/circular icon button with a persistent soft background, matching the
/// calm, roomy look of the reference sidebar's search/add controls.
pub fn soft_icon_button(_theme: &Theme, status: button::Status) -> button::Style {
    button::Style {
        background: Some(Background::Color(
            if matches!(status, button::Status::Hovered) {
                SURFACE_ACTIVE
            } else {
                SURFACE_HOVER
            },
        )),
        text_color: if matches!(status, button::Status::Hovered) {
            TEXT
        } else {
            MUTED
        },
        border: Border {
            radius: 9.0.into(),
            ..Border::default()
        },
        shadow: Shadow::default(),
        snap: true,
    }
}

pub fn primary_button(_theme: &Theme, status: button::Status) -> button::Style {
    button::Style {
        background: Some(Background::Color(
            if matches!(status, button::Status::Hovered) {
                INDIGO_LIGHT
            } else {
                INDIGO
            },
        )),
        text_color: BACKGROUND,
        border: Border {
            radius: 8.0.into(),
            ..Border::default()
        },
        shadow: Shadow::default(),
        snap: true,
    }
}

pub fn danger_button(_theme: &Theme, status: button::Status) -> button::Style {
    button::Style {
        background: Some(Background::Color(
            if matches!(status, button::Status::Hovered) {
                Color::from_rgba(1.0, 0.50, 0.50, 0.20)
            } else {
                Color::TRANSPARENT
            },
        )),
        text_color: DANGER,
        border: Border {
            color: Color::from_rgba(1.0, 0.50, 0.50, 0.45),
            width: 1.0,
            radius: 8.0.into(),
        },
        shadow: Shadow::default(),
        snap: true,
    }
}

pub fn input(_theme: &Theme, status: text_input::Status) -> text_input::Style {
    let focused = matches!(status, text_input::Status::Focused { .. });
    text_input::Style {
        background: Background::Color(BACKGROUND),
        border: Border {
            color: if focused { INDIGO } else { BORDER },
            width: 1.0,
            radius: 8.0.into(),
        },
        icon: MUTED,
        placeholder: DISABLED,
        value: TEXT,
        selection: Color::from_rgba(1.0, 0.78, 0.60, 0.45),
    }
}

/// Bordered multiline editor matching [`input`], for the agent role field.
pub fn text_editor(
    _theme: &Theme,
    status: iced::widget::text_editor::Status,
) -> iced::widget::text_editor::Style {
    let focused = matches!(status, iced::widget::text_editor::Status::Focused { .. });
    iced::widget::text_editor::Style {
        background: Background::Color(BACKGROUND),
        border: Border {
            color: if focused { INDIGO } else { BORDER },
            width: 1.0,
            radius: 8.0.into(),
        },
        placeholder: DISABLED,
        value: TEXT,
        selection: Color::from_rgba(1.0, 0.78, 0.60, 0.45),
    }
}

/// Draft fields in the email approval card: read like plain text, hint on hover,
/// and show a soft frame while editing — edit in place, no Edit button.
fn draft_frame(hovered: bool, focused: bool) -> (Background, Border) {
    let background = if focused || hovered {
        Color::from_rgba(1.0, 1.0, 1.0, 0.04)
    } else {
        Color::TRANSPARENT
    };
    let border = Border {
        color: if focused { BORDER } else { Color::TRANSPARENT },
        width: 1.0,
        radius: 6.0.into(),
    };
    (Background::Color(background), border)
}

pub fn draft_input(_theme: &Theme, status: text_input::Status) -> text_input::Style {
    let (background, border) = draft_frame(
        matches!(status, text_input::Status::Hovered),
        matches!(status, text_input::Status::Focused { .. }),
    );
    text_input::Style {
        background,
        border,
        icon: MUTED,
        placeholder: DISABLED,
        value: TEXT,
        selection: Color::from_rgba(1.0, 0.78, 0.60, 0.42),
    }
}

pub fn draft_editor(
    _theme: &Theme,
    status: iced::widget::text_editor::Status,
) -> iced::widget::text_editor::Style {
    use iced::widget::text_editor::Status;
    let (background, border) = draft_frame(
        matches!(status, Status::Hovered),
        matches!(status, Status::Focused { .. }),
    );
    iced::widget::text_editor::Style {
        background,
        border,
        placeholder: DISABLED,
        value: TEXT,
        selection: Color::from_rgba(1.0, 0.78, 0.60, 0.42),
    }
}

pub fn inline_input(_theme: &Theme, status: text_input::Status) -> text_input::Style {
    let focused = matches!(status, text_input::Status::Focused { .. });
    text_input::Style {
        background: Background::Color(Color::TRANSPARENT),
        border: Border {
            color: if focused { INDIGO } else { Color::TRANSPARENT },
            width: 1.0,
            radius: 7.0.into(),
        },
        icon: MUTED,
        placeholder: DISABLED,
        value: TEXT,
        selection: Color::from_rgba(1.0, 0.78, 0.60, 0.45),
    }
}

pub fn palette_input(_theme: &Theme, status: text_input::Status) -> text_input::Style {
    let focused = matches!(status, text_input::Status::Focused { .. });
    text_input::Style {
        background: Background::Color(BACKGROUND),
        border: Border {
            color: if focused {
                Color::from_rgb(0.30, 0.30, 0.36)
            } else {
                BORDER
            },
            width: 1.0,
            radius: 8.0.into(),
        },
        icon: MUTED,
        placeholder: DISABLED,
        value: TEXT,
        selection: Color::from_rgba(1.0, 0.78, 0.60, 0.40),
    }
}

/// Rounded "pill" input used by the chat composer.
pub fn pill_input(_theme: &Theme, status: text_input::Status) -> text_input::Style {
    let focused = matches!(status, text_input::Status::Focused { .. });
    text_input::Style {
        background: Background::Color(SURFACE),
        border: Border {
            color: if focused { INDIGO } else { BORDER },
            width: 1.0,
            radius: 22.0.into(),
        },
        icon: MUTED,
        placeholder: DISABLED,
        value: TEXT,
        selection: Color::from_rgba(1.0, 0.78, 0.60, 0.45),
    }
}

/// A pill-shaped container matching [`pill_input`], for non-text content shown
/// in the composer slot (e.g. the recording meter or a transcribing notice).
pub fn pill_input_container(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(SURFACE)),
        border: Border {
            color: BORDER,
            width: 1.0,
            radius: 22.0.into(),
        },
        ..container::Style::default()
    }
}

/// A round-ish color swatch; selected swatches get a bright ring.
pub fn swatch(color: Color, selected: bool) -> container::Style {
    container::Style {
        background: Some(Background::Color(color)),
        border: Border {
            color: if selected {
                TEXT
            } else {
                Color { a: 0.35, ..TEXT }
            },
            width: if selected { 2.0 } else { 1.0 },
            radius: 11.0.into(),
        },
        ..container::Style::default()
    }
}

/// A rail card for an agent. Selection is a soft neutral raised surface (as in
/// GrokBot) so the agent's colourful face carries the identity on its own.
pub fn agent_card(_accent: Color, selected: bool, status: button::Status) -> button::Style {
    let hovered = matches!(status, button::Status::Hovered);
    let background = if selected {
        SURFACE_ACTIVE
    } else if hovered {
        SURFACE_HOVER
    } else {
        Color::TRANSPARENT
    };
    button::Style {
        background: Some(Background::Color(background)),
        text_color: if selected { TEXT } else { MUTED },
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 12.0.into(),
        },
        shadow: Shadow::default(),
        snap: true,
    }
}

/// The lead agent's status dot.
pub const LEAD_DOT: Color = Color::from_rgb8(0x3B, 0x8B, 0xF6);

/// A small circular accent badge (e.g. the "lead agent" star), with a ring that
/// matches the sidebar so it reads as a cut-out over the avatar.
pub fn badge(color: Color) -> container::Style {
    container::Style {
        background: Some(Background::Color(color)),
        border: Border {
            color: SIDEBAR,
            width: 2.5,
            radius: 12.0.into(),
        },
        ..container::Style::default()
    }
}

/// Borderless input for fields that sit inside their own framed container.
pub fn bare_input(_theme: &Theme, _status: text_input::Status) -> text_input::Style {
    text_input::Style {
        background: Background::Color(Color::TRANSPARENT),
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 0.0.into(),
        },
        icon: MUTED,
        placeholder: DISABLED,
        value: TEXT,
        selection: Color::from_rgba(1.0, 0.78, 0.60, 0.45),
    }
}

/// The chat composer: the [`pill_input`] look for a multiline editor (a softer
/// radius so it still reads well once it grows to several lines).
pub fn composer_editor(
    _theme: &Theme,
    status: iced::widget::text_editor::Status,
) -> iced::widget::text_editor::Style {
    let focused = matches!(status, iced::widget::text_editor::Status::Focused { .. });
    iced::widget::text_editor::Style {
        background: Background::Color(SURFACE),
        border: Border {
            color: if focused { INDIGO } else { BORDER },
            width: 1.0,
            radius: 22.0.into(),
        },
        placeholder: DISABLED,
        value: TEXT,
        selection: Color::from_rgba(1.0, 0.78, 0.60, 0.45),
    }
}
