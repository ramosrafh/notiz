//! Agent face avatars for the UI.
//!
//! The geometry lives in [`notiz_services::face`] as SVG (shared with desktop
//! notifications). Here it is handed to iced's `svg` widget, which rasterises
//! it with resvg at the real on-screen pixel size, so faces stay crisp and
//! smooth at every size and UI zoom level.

use std::cell::RefCell;
use std::collections::HashMap;

use iced::widget::svg;
use iced::{Color, Element};

pub use notiz_services::face::{FACE_STYLES, seed_from};

thread_local! {
    /// Handles are cached so a face keeps a stable id (and thus a cached
    /// raster) across frames instead of being re-parsed on every view.
    static HANDLES: RefCell<HashMap<(u8, [u8; 3]), svg::Handle>> = RefCell::new(HashMap::new());
}

/// A face avatar sized to a square of `size` points.
pub fn face<'a, Message: 'a>(seed: u8, color: Color, size: f32) -> Element<'a, Message> {
    let rgb = [
        (color.r * 255.0).round() as u8,
        (color.g * 255.0).round() as u8,
        (color.b * 255.0).round() as u8,
    ];
    let seed = seed % FACE_STYLES;
    let handle = HANDLES.with(|cache| {
        cache
            .borrow_mut()
            .entry((seed, rgb))
            .or_insert_with(|| {
                svg::Handle::from_memory(notiz_services::face::face_svg(seed, rgb).into_bytes())
            })
            .clone()
    });
    svg(handle).width(size).height(size).into()
}
