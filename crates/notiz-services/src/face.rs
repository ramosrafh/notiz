//! Agent mascot faces, in the GrokBot style: a flat, solid body shape (circle,
//! tilted squircle, cloud, ghost…) with small dark eyes and no outline.
//!
//! Faces are produced as SVG so they stay crisp at any size and UI zoom: the UI
//! hands the markup to iced's `svg` widget (rasterised by resvg at the real
//! pixel size) and desktop notifications rasterise the very same markup, so the
//! two can never drift apart.

/// Number of distinct face styles. Stored agent icons are "0".."N-1".
pub const FACE_STYLES: u8 = 8;

/// Parses the stored icon seed ("0".."7") into a style index.
pub fn seed_from(icon: &str) -> u8 {
    icon.trim()
        .parse::<u8>()
        .unwrap_or(0)
        .rem_euclid(FACE_STYLES)
}

/// Parses `#rrggbb` into RGB bytes; falls back to the app's default accent.
pub fn parse_hex(hex: &str) -> [u8; 3] {
    let hex = hex.trim().trim_start_matches('#');
    if hex.len() == 6
        && let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&hex[0..2], 16),
            u8::from_str_radix(&hex[2..4], 16),
            u8::from_str_radix(&hex[4..6], 16),
        )
    {
        return [r, g, b];
    }
    [0x63, 0x66, 0xf1]
}

/// Eye treatments.
#[derive(Clone, Copy)]
enum Eyes {
    /// Tall rounded pills, slightly tilted — the signature look.
    Pills,
    /// Round dots.
    Dots,
    /// Happy closed arcs (^ ^).
    Happy,
    /// Relaxed horizontal lines (- -).
    Sleepy,
}

/// The SVG markup (100×100 viewBox, transparent background) for a face.
pub fn face_svg(seed: u8, rgb: [u8; 3]) -> String {
    let style = seed % FACE_STYLES;
    let body = body_color(rgb);
    let fill = format!("#{:02x}{:02x}{:02x}", body[0], body[1], body[2]);

    // Body shape, eye style, eye centres and eye tilt per style. Eyes sit a bit
    // up and to one side so each face "looks" somewhere, like the reference.
    let (shape, eyes, left, right, tilt): (String, Eyes, (f32, f32), (f32, f32), f32) = match style
    {
        0 => (
            r#"<circle cx="50" cy="50" r="45"/>"#.into(),
            Eyes::Pills,
            (38.0, 42.0),
            (58.0, 39.0),
            -12.0,
        ),
        1 => (
            r#"<rect x="11" y="11" width="78" height="78" rx="24" transform="rotate(-14 50 50)"/>"#
                .into(),
            Eyes::Pills,
            (39.0, 45.0),
            (59.0, 41.0),
            -14.0,
        ),
        2 => (
            // A soft cloud: overlapping circles over a rounded base.
            concat!(
                r#"<circle cx="33" cy="55" r="25"/>"#,
                r#"<circle cx="56" cy="40" r="29"/>"#,
                r#"<circle cx="70" cy="60" r="22"/>"#,
                r#"<rect x="12" y="52" width="78" height="32" rx="16"/>"#,
            )
            .into(),
            Eyes::Pills,
            (44.0, 52.0),
            (62.0, 49.0),
            -10.0,
        ),
        3 => (
            r#"<rect x="11" y="11" width="78" height="78" rx="24" transform="rotate(16 50 50)"/>"#
                .into(),
            Eyes::Dots,
            (40.0, 44.0),
            (60.0, 47.0),
            0.0,
        ),
        4 => (
            r#"<circle cx="50" cy="50" r="45"/>"#.into(),
            Eyes::Happy,
            (37.0, 45.0),
            (63.0, 45.0),
            0.0,
        ),
        5 => (
            // Ghost: dome top, scalloped hem.
            r#"<path d="M14 50a36 36 0 0 1 72 0v32q-6 9-12 0t-12 0-12 0-12 0-12 0-12 0z"/>"#.into(),
            Eyes::Pills,
            (40.0, 46.0),
            (60.0, 46.0),
            0.0,
        ),
        6 => (
            // Rounded hexagon: a polygon with a fat round-joined stroke.
            r#"<polygon points="50,12 83,31 83,69 50,88 17,69 17,31" stroke-width="14" stroke-linejoin="round"/>"#
                .into(),
            Eyes::Dots,
            (38.0, 47.0),
            (58.0, 44.0),
            0.0,
        ),
        _ => (
            r#"<ellipse cx="50" cy="51" rx="38" ry="44" transform="rotate(18 50 50)"/>"#.into(),
            Eyes::Sleepy,
            (38.0, 47.0),
            (60.0, 52.0),
            18.0,
        ),
    };

    let ink = "#141418";
    let eye = |(x, y): (f32, f32)| match eyes {
        Eyes::Pills => format!(
            r#"<rect x="{}" y="{}" width="9.5" height="18" rx="4.75" fill="{ink}" transform="rotate({tilt} {x} {y})"/>"#,
            x - 4.75,
            y - 9.0,
        ),
        Eyes::Dots => format!(r#"<circle cx="{x}" cy="{y}" r="6" fill="{ink}"/>"#),
        Eyes::Happy => format!(
            r#"<path d="M{} {}q7-10 14 0" fill="none" stroke="{ink}" stroke-width="5.5" stroke-linecap="round"/>"#,
            x - 7.0,
            y + 3.0,
        ),
        Eyes::Sleepy => format!(
            r#"<path d="M{} {y}h12" fill="none" stroke="{ink}" stroke-width="5.5" stroke-linecap="round" transform="rotate({tilt} {x} {y})"/>"#,
            x - 6.0,
        ),
    };
    // A small smile on the dot-eyed faces keeps them friendly.
    let mouth = match eyes {
        Eyes::Dots => {
            let mx = (left.0 + right.0) / 2.0;
            let my = left.1.max(right.1) + 13.0;
            format!(
                r#"<path d="M{} {my}q6 6 12 0" fill="none" stroke="{ink}" stroke-width="5" stroke-linecap="round"/>"#,
                mx - 6.0
            )
        }
        _ => String::new(),
    };

    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><g fill="{fill}" stroke="{fill}" stroke-width="0">{shape}</g>{}{}{mouth}</svg>"#,
        eye(left),
        eye(right),
    )
}

/// Lifts very dark accents toward a mid tone so the dark eyes keep contrast
/// and the face doesn't vanish on the dark sidebar.
fn body_color([r, g, b]: [u8; 3]) -> [u8; 3] {
    let luma = (0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32) / 255.0;
    const MIN: f32 = 0.42;
    if luma >= MIN {
        return [r, g, b];
    }
    let k = (MIN - luma) * 255.0;
    let lift = |c: u8| (c as f32 + k).min(255.0) as u8;
    [lift(r), lift(g), lift(b)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_style_is_valid_svg() {
        for seed in 0..FACE_STYLES {
            let svg = face_svg(seed, [0x20, 0x90, 0xff]);
            let tree = resvg::usvg::Tree::from_str(&svg, &resvg::usvg::Options::default());
            assert!(tree.is_ok(), "style {seed} produced invalid SVG: {svg}");
        }
        // Optional visual check: NOTIZ_FACE_PREVIEW=/tmp/dir writes every face.
        if let Ok(dir) = std::env::var("NOTIZ_FACE_PREVIEW") {
            for seed in 0..FACE_STYLES {
                for hex in ["#ffffff", "#ec4899", "#6366f1", "#10b981"] {
                    let svg = face_svg(seed, parse_hex(hex));
                    let _ = std::fs::write(format!("{dir}/f{seed}-{}.svg", &hex[1..]), svg);
                }
            }
        }
    }

    #[test]
    fn dark_accents_are_lifted_and_seeds_wrap() {
        let [r, g, b] = body_color([0, 0, 0]);
        assert!(r > 90 && g > 90 && b > 90);
        assert_eq!(body_color([255, 255, 255]), [255, 255, 255]);
        assert_eq!(seed_from("11"), 11 % FACE_STYLES);
        assert_eq!(seed_from("x"), 0);
        assert_eq!(parse_hex("#ff8800"), [0xff, 0x88, 0x00]);
        assert_eq!(parse_hex("nope"), [0x63, 0x66, 0xf1]);
    }
}
