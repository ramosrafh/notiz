//! Desktop notifications for agents.
//!
//! Agents can surface a message on the user's desktop via the freedesktop
//! `org.freedesktop.Notifications` D-Bus service (works with SwayNC, dunst,
//! mako, GNOME, KDE, …). The notification icon is the agent's own face,
//! rasterised from the shared SVG in [`crate::face`] (the same markup the UI
//! draws) and cached on disk so each agent's alerts are recognisable at a glance.

use std::io::Write;
use std::path::PathBuf;

use tiny_skia::{Pixmap, Transform};

use crate::face::{face_svg, parse_hex, seed_from};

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
    let rgb = parse_hex(color_hex);
    let icon_path = render_face_icon(seed, rgb).map_err(|e| e.to_string())?;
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

/// Renders the agent's face to a cached PNG and returns its path. The file is
/// keyed by (design version, seed, rgb) so repeated notifications reuse one
/// render and a redesign never serves a stale icon.
fn render_face_icon(seed: u8, [r, g, b]: [u8; 3]) -> std::io::Result<String> {
    let dir = cache_dir();
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("face-v2-{seed}-{r:02x}{g:02x}{b:02x}.png"));
    if !path.exists() {
        let png = draw_face(seed, [r, g, b], 128)
            .encode_png()
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        std::fs::File::create(&path)?.write_all(&png)?;
    }
    Ok(path.to_string_lossy().into_owned())
}

fn cache_dir() -> PathBuf {
    // Mirror where the rest of Notiz keeps caches; fall back to the temp dir.
    directories::ProjectDirs::from("dev", "notiz", "Notiz")
        .map(|dirs| dirs.cache_dir().join("agent-faces"))
        .unwrap_or_else(|| std::env::temp_dir().join("notiz-agent-faces"))
}

/// Rasterises the shared SVG face to a `size`×`size` pixmap.
fn draw_face(seed: u8, rgb: [u8; 3], size: u32) -> Pixmap {
    let mut pixmap = Pixmap::new(size, size).expect("valid pixmap size");
    let svg = face_svg(seed, rgb);
    if let Ok(tree) = resvg::usvg::Tree::from_str(&svg, &resvg::usvg::Options::default()) {
        let scale = size as f32 / tree.size().width();
        resvg::render(
            &tree,
            Transform::from_scale(scale, scale),
            &mut pixmap.as_mut(),
        );
    }
    pixmap
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::face::FACE_STYLES;

    #[test]
    fn renders_a_nonempty_face_for_every_style() {
        for seed in 0..FACE_STYLES {
            let pm = draw_face(seed, [0x20, 0x90, 0xff], 64);
            let any_opaque = pm.pixels().iter().any(|px| px.alpha() > 0);
            assert!(any_opaque, "style {seed} produced an empty icon");
        }
    }
}
