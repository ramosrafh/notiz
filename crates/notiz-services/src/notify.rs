//! Desktop notifications for agents.
//!
//! Agents can surface a message on the user's desktop via the freedesktop
//! `org.freedesktop.Notifications` D-Bus service (works with SwayNC, dunst,
//! mako, GNOME, KDE, …). The notification icon is the agent's own procedural
//! face, rasterised to a PNG and cached on disk so each agent's alerts are
//! recognisable at a glance — matching the little faces shown in the app.
//!
//! The render here is a self-contained port of the UI's `agent_face` canvas
//! (same seed → style mapping, same accent handling) so the two stay visually
//! in sync without the services crate depending on iced.

use std::io::Write;
use std::path::PathBuf;

use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Stroke, Transform};

/// Number of distinct face styles — must match `agent_face::FACE_STYLES`.
const FACE_STYLES: u8 = 8;

/// Sends a desktop notification whose icon is `agent`'s face.
///
/// `icon_seed` is the agent's stored icon string ("0".."7"); `color_hex` is its
/// accent ("#rrggbb"). Rendering/transport errors are returned so the caller can
/// fold them into the tool result, but a missing notification daemon is not
/// fatal to the app.
pub async fn notify_agent(
    agent_name: &str,
    icon_seed: &str,
    color_hex: &str,
    summary: &str,
    body: &str,
) -> Result<(), String> {
    let seed = seed_from(icon_seed);
    let color = parse_hex(color_hex);
    let icon_path = render_face_icon(seed, color).map_err(|e| e.to_string())?;
    send(agent_name, &icon_path, summary, body)
        .await
        .map_err(|e| e.to_string())
}

/// The freedesktop Notifications service proxy (generated from the standard
/// interface). We only need `Notify`.
#[zbus::proxy(
    interface = "org.freedesktop.Notifications",
    default_service = "org.freedesktop.Notifications",
    default_path = "/org/freedesktop/Notifications"
)]
trait Notifications {
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: &str,
        replaces_id: u32,
        app_icon: &str,
        summary: &str,
        body: &str,
        actions: &[&str],
        hints: std::collections::HashMap<&str, zbus::zvariant::Value<'_>>,
        expire_timeout: i32,
    ) -> zbus::Result<u32>;
}

async fn send(agent_name: &str, icon_path: &str, summary: &str, body: &str) -> zbus::Result<()> {
    let connection = zbus::Connection::session().await?;
    let proxy = NotificationsProxy::new(&connection).await?;
    let mut hints = std::collections::HashMap::new();
    // `image-path` points the daemon at our rendered face; `desktop-entry`
    // helps it group/attribute the notification to Notiz.
    hints.insert("image-path", zbus::zvariant::Value::from(icon_path));
    hints.insert(
        "desktop-entry",
        zbus::zvariant::Value::from("dev.notiz.Notiz"),
    );
    proxy
        .notify(
            agent_name, // app_name — shows the agent's name as the source
            0,          // replaces_id — always a fresh notification
            icon_path,  // app_icon — fallback for daemons ignoring image-path
            summary,
            body,
            &[],
            hints,
            5000, // expire after 5s; daemon may override
        )
        .await?;
    Ok(())
}

/// Parses the stored icon seed ("0".."7") into a style index.
fn seed_from(icon: &str) -> u8 {
    icon.trim()
        .parse::<u8>()
        .unwrap_or(0)
        .rem_euclid(FACE_STYLES)
}

/// Parses a "#rrggbb" accent; falls back to the app's indigo on anything else.
fn parse_hex(hex: &str) -> Color {
    let hex = hex.trim().trim_start_matches('#');
    if hex.len() == 6
        && let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&hex[0..2], 16),
            u8::from_str_radix(&hex[2..4], 16),
            u8::from_str_radix(&hex[4..6], 16),
        )
    {
        return Color::from_rgba8(r, g, b, 255);
    }
    // INDIGO (#6366f1) — matches the UI's default accent.
    Color::from_rgba8(0x63, 0x66, 0xf1, 255)
}

/// Renders the agent's face to a cached PNG and returns its path. The file is
/// keyed by (seed, rgb) so repeated notifications reuse one render.
fn render_face_icon(seed: u8, color: Color) -> std::io::Result<String> {
    let dir = cache_dir();
    std::fs::create_dir_all(&dir)?;
    let key = format!(
        "face-{seed}-{:02x}{:02x}{:02x}.png",
        (color.red() * 255.0) as u8,
        (color.green() * 255.0) as u8,
        (color.blue() * 255.0) as u8,
    );
    let path = dir.join(key);
    if !path.exists() {
        let pixmap = draw_face(seed, color, 128);
        let png = pixmap
            .encode_png()
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        let mut file = std::fs::File::create(&path)?;
        file.write_all(&png)?;
    }
    Ok(path.to_string_lossy().into_owned())
}

fn cache_dir() -> PathBuf {
    // Mirror where the rest of Notiz keeps caches; fall back to the temp dir.
    directories::ProjectDirs::from("dev", "notiz", "Notiz")
        .map(|dirs| dirs.cache_dir().join("agent-faces"))
        .unwrap_or_else(|| std::env::temp_dir().join("notiz-agent-faces"))
}

/// Draws the mascot face on a transparent square pixmap of `size` px. This is a
/// faithful port of the UI `agent_face` canvas geometry.
fn draw_face(seed: u8, accent: Color, size: u32) -> Pixmap {
    let mut pixmap = Pixmap::new(size, size).expect("valid pixmap size");
    let w = size as f32;
    let h = w;
    let cx = w / 2.0;
    let cy = h / 2.0;
    let r = w.min(h) * 0.46;
    let style = seed % FACE_STYLES;

    // Lift very dark accents toward a mid tone so eyes/mouth keep contrast.
    let luma = 0.299 * accent.red() + 0.587 * accent.green() + 0.114 * accent.blue();
    let body = if luma < 0.32 {
        let k = 0.32 - luma;
        Color::from_rgba(
            (accent.red() + k).min(1.0),
            (accent.green() + k).min(1.0),
            (accent.blue() + k).min(1.0),
            1.0,
        )
        .unwrap_or(accent)
    } else {
        accent
    };

    let fill = |pm: &mut Pixmap, path: &tiny_skia::Path, color: Color| {
        let mut paint = Paint::default();
        paint.set_color(color);
        paint.anti_alias = true;
        pm.fill_path(path, &paint, FillRule::Winding, Transform::identity(), None);
    };
    let stroke = |pm: &mut Pixmap, path: &tiny_skia::Path, color: Color, width: f32| {
        let mut paint = Paint::default();
        paint.set_color(color);
        paint.anti_alias = true;
        let s = Stroke {
            width,
            line_cap: tiny_skia::LineCap::Round,
            ..Stroke::default()
        };
        pm.stroke_path(path, &paint, &s, Transform::identity(), None);
    };

    // Body circle.
    if let Some(circle) = PathBuilder::from_circle(cx, cy, r) {
        fill(&mut pixmap, &circle, body);
    }
    // Soft dark ring.
    if let Some(circle) = PathBuilder::from_circle(cx, cy, r) {
        let ring = Color::from_rgba(0.0, 0.0, 0.0, 0.28).unwrap();
        stroke(&mut pixmap, &circle, ring, (r * 0.07).max(1.5));
    }
    // Glossy highlight dome.
    if let Some(dome) = PathBuilder::from_circle(cx, cy - r * 0.32, r * 0.62) {
        let hl = Color::from_rgba(1.0, 1.0, 1.0, 0.18).unwrap();
        fill(&mut pixmap, &dome, hl);
    }

    // Eyes.
    let eye_dx = r * (0.38 + 0.04 * (style % 2) as f32);
    let eye_y = cy - r * 0.08;
    let eye_r = r * (0.24 + 0.03 * ((style / 2) % 2) as f32);
    let white = Color::from_rgba(0.98, 0.98, 1.0, 1.0).unwrap();
    let pupil = Color::from_rgba(0.10, 0.10, 0.14, 1.0).unwrap();
    for sign in [-1.0_f32, 1.0] {
        let ex = cx + sign * eye_dx;
        if let Some(c) = PathBuilder::from_circle(ex, eye_y, eye_r) {
            fill(&mut pixmap, &c, white);
        }
        let look = r * 0.04 * -sign;
        if let Some(c) = PathBuilder::from_circle(ex + look, eye_y + r * 0.02, eye_r * 0.58) {
            fill(&mut pixmap, &c, pupil);
        }
        if let Some(c) =
            PathBuilder::from_circle(ex + look - eye_r * 0.22, eye_y - eye_r * 0.22, eye_r * 0.22)
        {
            fill(&mut pixmap, &c, white);
        }
    }

    // Mouth.
    let mouth_y = cy + r * 0.40;
    match style % 4 {
        0 | 1 => {
            let mut pb = PathBuilder::new();
            pb.move_to(cx - r * 0.34, mouth_y);
            pb.quad_to(cx, mouth_y + r * 0.34, cx + r * 0.34, mouth_y);
            if let Some(path) = pb.finish() {
                stroke(&mut pixmap, &path, pupil, (r * 0.13).max(1.5));
            }
        }
        2 => {
            if let Some(c) = PathBuilder::from_circle(cx, mouth_y, r * 0.16) {
                fill(&mut pixmap, &c, pupil);
            }
        }
        _ => {
            if let Some(rect) =
                tiny_skia::Rect::from_xywh(cx - r * 0.30, mouth_y - r * 0.05, r * 0.60, r * 0.20)
            {
                let path = PathBuilder::from_rect(rect);
                fill(&mut pixmap, &path, pupil);
            }
        }
    }

    pixmap
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seed_and_hex_parse_with_fallbacks() {
        assert_eq!(seed_from("3"), 3);
        assert_eq!(seed_from("99"), 99 % FACE_STYLES);
        assert_eq!(seed_from("x"), 0);
        // A valid hex round-trips; junk falls back to indigo.
        let c = parse_hex("#ff8800");
        assert_eq!(
            (
                (c.red() * 255.0).round() as u8,
                (c.green() * 255.0).round() as u8,
                (c.blue() * 255.0).round() as u8
            ),
            (0xff, 0x88, 0x00)
        );
        let fallback = parse_hex("nope");
        assert_eq!((fallback.red() * 255.0).round() as u8, 0x63);
    }

    #[test]
    fn renders_a_nonempty_face_for_every_style() {
        // Each style must draw something (no transparent-only output), proving
        // the geometry paths are valid across the match arms.
        for seed in 0..FACE_STYLES {
            let pm = draw_face(seed, Color::from_rgba8(0x20, 0x90, 0xff, 255), 64);
            let any_opaque = pm.pixels().iter().any(|px| px.alpha() > 0);
            assert!(any_opaque, "style {seed} produced an empty icon");
        }
    }
}
