//! Procedural "mascot" avatars for agents, à la GrokBot: a soft rounded blob
//! with two eyes and a smile, tinted by the agent's accent color. The exact
//! face is chosen deterministically from a small style seed so each agent keeps
//! a stable, recognizable little face without shipping any image assets.

use iced::widget::canvas;
use iced::{Color, Element, Point, Rectangle, Renderer, Theme, mouse};

/// Number of distinct face styles.
pub const FACE_STYLES: usize = 8;

/// A face avatar widget sized to a square of `size` points.
pub fn face<'a, Message: 'a>(seed: u8, color: Color, size: f32) -> Element<'a, Message> {
    canvas(FaceProgram { seed, color })
        .width(size)
        .height(size)
        .into()
}

/// Parses the stored icon seed ("0".."7") into a style index.
pub fn seed_from(icon: &str) -> u8 {
    icon.trim()
        .parse::<u8>()
        .unwrap_or(0)
        .rem_euclid(FACE_STYLES as u8)
}

struct FaceProgram {
    seed: u8,
    color: Color,
}

impl<Message> canvas::Program<Message> for FaceProgram {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let w = bounds.width;
        let h = bounds.height;
        let cx = w / 2.0;
        let cy = h / 2.0;
        let r = w.min(h) * 0.46;
        let style = self.seed % FACE_STYLES as u8;

        // Keep the face readable whatever accent the user picked: lift very dark
        // colors toward a mid tone so the eyes/mouth always have contrast.
        let luma = 0.299 * self.color.r + 0.587 * self.color.g + 0.114 * self.color.b;
        let body_color = if luma < 0.32 {
            let k = 0.32 - luma;
            Color::from_rgb(
                (self.color.r + k).min(1.0),
                (self.color.g + k).min(1.0),
                (self.color.b + k).min(1.0),
            )
        } else {
            self.color
        };

        // Body: a full circle with a soft ring so it pops on any background.
        // A dark translucent ring reads both on the dark sidebar and on the
        // light accent of a selected segment (where a white ring vanished).
        frame.fill(&canvas::Path::circle(Point::new(cx, cy), r), body_color);
        let mut ring = Color::from_rgb(0.0, 0.0, 0.0);
        ring.a = 0.28;
        frame.stroke(
            &canvas::Path::circle(Point::new(cx, cy), r),
            canvas::Stroke::default()
                .with_color(ring)
                .with_width((r * 0.07).max(1.5)),
        );

        // A glossy highlight dome on the upper half.
        let mut highlight = Color::WHITE;
        highlight.a = 0.18;
        frame.fill(
            &canvas::Path::circle(Point::new(cx, cy - r * 0.32), r * 0.62),
            highlight,
        );

        // Eyes: big white sclera + dark pupils, so the face reads even at 16px.
        let eye_dx = r * (0.38 + 0.04 * (style % 2) as f32);
        let eye_y = cy - r * 0.08;
        let eye_r = r * (0.24 + 0.03 * ((style / 2) % 2) as f32);
        let white = Color::from_rgb(0.98, 0.98, 1.0);
        let pupil = Color::from_rgb(0.10, 0.10, 0.14);
        for sign in [-1.0_f32, 1.0] {
            let ex = cx + sign * eye_dx;
            frame.fill(&canvas::Path::circle(Point::new(ex, eye_y), eye_r), white);
            // Pupil looks slightly toward center for a bit of character.
            let look = r * 0.04 * -sign;
            frame.fill(
                &canvas::Path::circle(Point::new(ex + look, eye_y + r * 0.02), eye_r * 0.58),
                pupil,
            );
            // Catchlight.
            frame.fill(
                &canvas::Path::circle(
                    Point::new(ex + look - eye_r * 0.22, eye_y - eye_r * 0.22),
                    eye_r * 0.22,
                ),
                white,
            );
        }

        // Mouth: a smile arc; a couple of styles get an open "o" or a grin.
        let mouth_y = cy + r * 0.40;
        match style % 4 {
            0 | 1 => {
                frame.stroke(
                    &canvas::Path::new(|p| {
                        p.move_to(Point::new(cx - r * 0.34, mouth_y));
                        p.quadratic_curve_to(
                            Point::new(cx, mouth_y + r * 0.34),
                            Point::new(cx + r * 0.34, mouth_y),
                        );
                    }),
                    canvas::Stroke::default()
                        .with_color(pupil)
                        .with_width((r * 0.13).max(1.5)),
                );
            }
            2 => {
                frame.fill(
                    &canvas::Path::circle(Point::new(cx, mouth_y), r * 0.16),
                    pupil,
                );
            }
            _ => {
                frame.fill(
                    &canvas::Path::new(|p| {
                        p.rounded_rectangle(
                            Point::new(cx - r * 0.30, mouth_y - r * 0.05),
                            iced::Size::new(r * 0.60, r * 0.20),
                            (r * 0.10).into(),
                        );
                    }),
                    pupil,
                );
            }
        }

        vec![frame.into_geometry()]
    }
}
