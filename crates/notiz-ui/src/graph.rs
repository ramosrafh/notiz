use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use iced::advanced::text;
use iced::mouse;
use iced::widget::canvas;
use iced::{Color, Element, Font, Length, Point, Rectangle, Renderer, Theme, Vector, alignment};
use notiz_core::{GraphNode, KnowledgeGraph};
use uuid::Uuid;

use crate::theme::{BACKGROUND, DIM, INDIGO, MUTED, TEXT};

#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    SelectNode(Uuid),
    OpenNote(Uuid),
    NodeMoved(Uuid, f32, f32),
}

#[derive(Debug, Clone, Copy)]
struct NodeDrag {
    id: Uuid,
    origin: Point,
    grab_offset: Vector,
    position: Point,
    moved: bool,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct State {
    /// Toolbar zoom steps already folded into `scale`.
    applied_steps: i32,
    scale: f32,
    offset: Vector,
    panning: bool,
    last_cursor: Option<Point>,
    node_drag: Option<NodeDrag>,
    last_click: Option<(Uuid, Instant)>,
    view_revision: u64,
}

/// What the graph view shows on top of the raw graph.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Case-insensitive title/tag filter; matches are highlighted.
    pub query: String,
    /// Hide notes without any resolved link.
    pub hide_orphans: bool,
    /// Zoom requested from the toolbar, applied on top of the wheel zoom.
    pub zoom_steps: i32,
}

pub fn view<'a>(
    graph: &'a KnowledgeGraph,
    selected: Option<Uuid>,
    view_revision: u64,
    options: &'a Options,
) -> Element<'a, Message> {
    canvas(GraphProgram {
        graph,
        selected,
        view_revision,
        options,
    })
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

struct GraphProgram<'a> {
    graph: &'a KnowledgeGraph,
    selected: Option<Uuid>,
    view_revision: u64,
    options: &'a Options,
}

impl State {
    /// Resets on a new view revision, fits a fresh view to the notes and
    /// applies pending toolbar zoom (around the canvas centre).
    fn synchronize(
        &mut self,
        revision: u64,
        graph: &KnowledgeGraph,
        options: &Options,
        bounds: Rectangle,
    ) {
        if self.view_revision != revision {
            *self = Self {
                view_revision: revision,
                ..Self::default()
            };
        }
        if self.scale == 0.0 {
            let (scale, offset) = fit(graph, options, bounds);
            self.scale = scale;
            self.offset = offset;
        }
        if self.applied_steps != options.zoom_steps {
            let ratio = ZOOM_STEP.powi(options.zoom_steps - self.applied_steps);
            let new_scale = (self.scale * ratio).clamp(MIN_SCALE, MAX_SCALE);
            self.offset *= new_scale / self.scale;
            self.scale = new_scale;
            self.applied_steps = options.zoom_steps;
        }
    }

    fn scale(&self) -> f32 {
        if self.scale == 0.0 { 1.0 } else { self.scale }
    }
}

impl canvas::Program<Message> for GraphProgram<'_> {
    type State = State;

    fn update(
        &self,
        state: &mut State,
        event: &canvas::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        state.synchronize(self.view_revision, self.graph, self.options, bounds);
        let position = cursor.position_in(bounds);
        match event {
            canvas::Event::Mouse(mouse::Event::WheelScrolled { delta }) if position.is_some() => {
                // Do not change the transform halfway through a drag.
                if state.node_drag.is_some() || state.panning {
                    return Some(canvas::Action::capture());
                }
                let exponent = match delta {
                    mouse::ScrollDelta::Lines { y, .. } => *y * 0.14,
                    mouse::ScrollDelta::Pixels { y, .. } => *y * 0.004,
                };
                let old_scale = state.scale();
                let new_scale = (old_scale * exponent.exp()).clamp(MIN_SCALE, MAX_SCALE);
                let cursor = position?;
                let from_center = Vector::new(
                    cursor.x - bounds.width / 2.0,
                    cursor.y - bounds.height / 2.0,
                );
                state.offset = from_center - (from_center - state.offset) * (new_scale / old_scale);
                state.scale = new_scale;
                Some(canvas::Action::request_redraw().and_capture())
            }
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let position = position?;
                if let Some(id) = hit_node(self.graph, self.options, state, bounds, position) {
                    let node = self.graph.nodes.iter().find(|node| node.id == id)?;
                    let world = world_position(position, bounds, state.offset, state.scale());
                    state.node_drag = Some(NodeDrag {
                        id,
                        origin: position,
                        grab_offset: Point::new(node.x, node.y) - world,
                        position: Point::new(node.x, node.y),
                        moved: false,
                    });
                } else {
                    state.panning = true;
                    state.last_cursor = Some(position);
                    state.last_click = None;
                }
                Some(canvas::Action::request_redraw().and_capture())
            }
            canvas::Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                // position_from keeps a drag alive outside the canvas until release.
                let current = cursor.position_from(Point::new(bounds.x, bounds.y));
                if let Some(mut drag) = state.node_drag {
                    let current = current?;
                    drag.moved |= current.distance(drag.origin) > 4.0;
                    if drag.moved {
                        drag.position =
                            world_position(current, bounds, state.offset, state.scale())
                                + drag.grab_offset;
                    }
                    state.node_drag = Some(drag);
                    Some(canvas::Action::request_redraw().and_capture())
                } else if state.panning {
                    let current = current?;
                    if let Some(previous) = state.last_cursor {
                        state.offset += current - previous;
                    }
                    state.last_cursor = Some(current);
                    Some(canvas::Action::request_redraw().and_capture())
                } else if position.is_some() {
                    Some(canvas::Action::request_redraw())
                } else {
                    None
                }
            }
            canvas::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                if let Some(drag) = state.node_drag.take() {
                    if drag.moved {
                        state.last_click = None;
                        return Some(
                            canvas::Action::publish(Message::NodeMoved(
                                drag.id,
                                drag.position.x,
                                drag.position.y,
                            ))
                            .and_capture(),
                        );
                    }
                    let now = Instant::now();
                    let double_click = state.last_click.is_some_and(|(id, time)| {
                        id == drag.id && now.duration_since(time) < Duration::from_millis(400)
                    });
                    state.last_click = if double_click {
                        None
                    } else {
                        Some((drag.id, now))
                    };
                    return Some(
                        canvas::Action::publish(if double_click {
                            Message::OpenNote(drag.id)
                        } else {
                            Message::SelectNode(drag.id)
                        })
                        .and_capture(),
                    );
                }
                if state.panning {
                    state.panning = false;
                    state.last_cursor = None;
                    return Some(canvas::Action::request_redraw().and_capture());
                }
                None
            }
            canvas::Event::Window(iced::window::Event::Unfocused) => {
                state.panning = false;
                state.last_cursor = None;
                state.node_drag = None;
                state.last_click = None;
                Some(canvas::Action::request_redraw())
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        state: &State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut view = *state;
        view.synchronize(self.view_revision, self.graph, self.options, bounds);
        let state = &view;
        let visible = visible_nodes(self.graph, self.options);
        let query = self.options.query.trim().to_lowercase();
        let matches: HashSet<Uuid> = if query.is_empty() {
            HashSet::new()
        } else {
            self.graph
                .nodes
                .iter()
                .filter(|node| matches_query(node, &query))
                .map(|node| node.id)
                .collect()
        };
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        frame.fill_rectangle(Point::ORIGIN, bounds.size(), BACKGROUND);
        let positions = self
            .graph
            .nodes
            .iter()
            .filter(|node| visible.contains(&node.id))
            .map(|node| {
                let world = displayed_position(node, state);
                (
                    node.id,
                    node_position(world.x, world.y, bounds, state.offset, state.scale()),
                )
            })
            .collect::<HashMap<_, _>>();
        let hovered = state.node_drag.map(|drag| drag.id).or_else(|| {
            cursor
                .position_in(bounds)
                .and_then(|position| hit_node(self.graph, self.options, state, bounds, position))
        });
        let focus = hovered.or(self.selected);
        let neighbors = focus
            .map(|id| neighbors(self.graph, id))
            .unwrap_or_default();
        // Something is "lit": the hovered/selected note with its neighbours,
        // or the search matches. Everything else fades back.
        let searching = !matches.is_empty() || !query.is_empty();
        let lit = |id: Uuid| {
            if let Some(focus) = focus {
                id == focus || neighbors.contains(&id)
            } else if searching {
                matches.contains(&id)
            } else {
                true
            }
        };
        let dimming = focus.is_some() || searching;
        for edge in &self.graph.edges {
            let Some(target_id) = edge.target else {
                continue;
            };
            let (Some(source), Some(target)) =
                (positions.get(&edge.source), positions.get(&target_id))
            else {
                continue;
            };
            let highlighted = focus.is_some_and(|id| id == edge.source || id == target_id);
            let color = if highlighted {
                Color { a: 0.85, ..INDIGO }
            } else {
                Color {
                    a: if dimming { 0.08 } else { 0.32 },
                    ..MUTED
                }
            };
            frame.stroke(
                &canvas::Path::line(*source, *target),
                canvas::Stroke::default()
                    .with_color(color)
                    .with_width(if highlighted { 1.8 } else { 1.0 }),
            );
            // Arrowheads show the direction of a [[link]], stopping at the
            // target's rim so they stay visible on large nodes.
            if highlighted && source.distance(*target) > 30.0 {
                let delta = *target - *source;
                let length = (delta.x * delta.x + delta.y * delta.y).sqrt();
                let unit = delta * (1.0 / length);
                let rim = self
                    .graph
                    .nodes
                    .iter()
                    .find(|node| node.id == target_id)
                    .map_or(0.0, |node| node_radius(node, state.scale()));
                let tip = *target - unit * (rim + 3.0);
                let base = tip - unit * 8.0;
                let normal = Vector::new(-unit.y, unit.x) * 4.0;
                frame.fill(
                    &canvas::Path::new(|path| {
                        path.move_to(base + normal);
                        path.line_to(tip);
                        path.line_to(base - normal);
                        path.close();
                    }),
                    color,
                );
            }
        }
        let show_all_labels = state.scale() >= 0.75 || positions.len() <= 40;
        for node in &self.graph.nodes {
            let Some(&position) = positions.get(&node.id) else {
                continue;
            };
            let focused = focus == Some(node.id);
            let selected = self.selected == Some(node.id);
            let matched = matches.contains(&node.id);
            let radius = node_radius(node, state.scale());
            let is_lit = lit(node.id);
            let base = folder_color(&node.relative_path);
            if focused || selected || matched {
                frame.fill(
                    &canvas::Path::circle(position, radius + 5.0),
                    Color { a: 0.16, ..INDIGO },
                );
            }
            let color = if focused || selected {
                INDIGO
            } else if is_lit {
                base
            } else {
                Color { a: 0.22, ..base }
            };
            frame.fill(&canvas::Path::circle(position, radius), color);
            if focused || selected {
                frame.stroke(
                    &canvas::Path::circle(position, radius + 2.5),
                    canvas::Stroke::default()
                        .with_color(Color { a: 0.7, ..INDIGO })
                        .with_width(1.5),
                );
            }
            let emphasised = focused || selected || matched || (focus.is_some() && is_lit);
            if emphasised || (show_all_labels && is_lit) || (show_all_labels && !dimming) {
                frame.fill_text(canvas::Text {
                    content: node.title.clone(),
                    position: Point::new(position.x, position.y + radius + 6.0),
                    color: if emphasised {
                        TEXT
                    } else if is_lit {
                        Color { a: 0.82, ..TEXT }
                    } else {
                        DIM
                    },
                    size: (13.5 * state.scale().sqrt()).clamp(12.0, 18.0).into(),
                    line_height: text::LineHeight::default(),
                    font: if emphasised {
                        Font {
                            weight: iced::font::Weight::Medium,
                            ..Font::with_name("Inter")
                        }
                    } else {
                        Font::with_name("Inter")
                    },
                    align_x: text::Alignment::Center,
                    align_y: alignment::Vertical::Top,
                    shaping: text::Shaping::Advanced,
                    max_width: 180.0,
                });
            }
        }
        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        state: &State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if state.panning || state.node_drag.is_some() {
            return mouse::Interaction::Grabbing;
        }
        if cursor.position_in(bounds).is_some() {
            mouse::Interaction::Grab
        } else {
            mouse::Interaction::default()
        }
    }
}

pub fn neighbors(graph: &KnowledgeGraph, id: Uuid) -> HashSet<Uuid> {
    graph
        .edges
        .iter()
        .filter_map(|edge| {
            if edge.source == id {
                edge.target
            } else if edge.target == Some(id) {
                Some(edge.source)
            } else {
                None
            }
        })
        .collect()
}

fn displayed_position(node: &GraphNode, state: &State) -> Point {
    state
        .node_drag
        .filter(|drag| drag.id == node.id)
        .map(|drag| drag.position)
        .unwrap_or(Point::new(node.x, node.y))
}

const MIN_SCALE: f32 = 0.25;
const MAX_SCALE: f32 = 6.0;
/// One toolbar zoom click.
const ZOOM_STEP: f32 = 1.25;

/// Scale and offset that frame every visible note with a margin.
fn fit(graph: &KnowledgeGraph, options: &Options, bounds: Rectangle) -> (f32, Vector) {
    let visible = visible_nodes(graph, options);
    let nodes: Vec<&GraphNode> = graph
        .nodes
        .iter()
        .filter(|node| visible.contains(&node.id))
        .collect();
    if nodes.is_empty() || bounds.width < 1.0 || bounds.height < 1.0 {
        return (1.0, Vector::ZERO);
    }
    let (mut min_x, mut max_x, mut min_y, mut max_y) = (f32::MAX, f32::MIN, f32::MAX, f32::MIN);
    for node in &nodes {
        min_x = min_x.min(node.x);
        max_x = max_x.max(node.x);
        min_y = min_y.min(node.y);
        max_y = max_y.max(node.y);
    }
    let base = spread(bounds, 1.0);
    // Leave room for the node radius and the title under it.
    let usable_w = (bounds.width - 160.0).max(80.0);
    let usable_h = (bounds.height - 120.0).max(80.0);
    let width = ((max_x - min_x) * base).max(1.0);
    let height = ((max_y - min_y) * base).max(1.0);
    let scale = (usable_w / width)
        .min(usable_h / height)
        .clamp(MIN_SCALE, 1.6);
    let center = Vector::new((min_x + max_x) / 2.0, (min_y + max_y) / 2.0);
    (scale, center * (-base * scale))
}

/// Notes drawn with the current options (orphans may be hidden).
fn visible_nodes(graph: &KnowledgeGraph, options: &Options) -> HashSet<Uuid> {
    if !options.hide_orphans {
        return graph.nodes.iter().map(|node| node.id).collect();
    }
    graph
        .edges
        .iter()
        .filter_map(|edge| edge.target.map(|target| [edge.source, target]))
        .flatten()
        .collect()
}

fn matches_query(node: &GraphNode, query: &str) -> bool {
    node.title.to_lowercase().contains(query)
        || node
            .tags
            .iter()
            .any(|tag| tag.to_lowercase().contains(query.trim_start_matches('#')))
}

/// Notes in the same top-level folder share a soft colour, so clusters read
/// at a glance; root notes stay neutral.
fn folder_color(path: &str) -> Color {
    const PALETTE: [Color; 6] = [
        Color::from_rgb8(0x8F, 0xB8, 0xFF),
        Color::from_rgb8(0x9D, 0xE0, 0xB8),
        Color::from_rgb8(0xE6, 0xB3, 0xFF),
        Color::from_rgb8(0xFF, 0xD3, 0x8A),
        Color::from_rgb8(0x8A, 0xE3, 0xE6),
        Color::from_rgb8(0xFF, 0xA8, 0xB8),
    ];
    let Some((folder, _)) = path.split_once('/') else {
        return MUTED;
    };
    let hash = folder.bytes().fold(0u32, |hash, byte| {
        hash.wrapping_mul(31).wrapping_add(byte as u32)
    });
    PALETTE[hash as usize % PALETTE.len()]
}

fn node_zoom(scale: f32) -> f32 {
    scale.sqrt().clamp(0.9, 2.2)
}

fn node_radius(node: &GraphNode, scale: f32) -> f32 {
    // Hubs grow, but the size difference stays gentle.
    // Zooming grows nodes gently; a fitted (zoomed-out) graph keeps them
    // readable instead of shrinking them to dots.
    (9.0 + (node.degree as f32).sqrt() * 2.6).min(24.0) * node_zoom(scale)
}

fn spread(bounds: Rectangle, scale: f32) -> f32 {
    (bounds.width.min(bounds.height) * 0.60 * scale).max(1.0)
}

fn node_position(x: f32, y: f32, bounds: Rectangle, offset: Vector, scale: f32) -> Point {
    let spread = spread(bounds, scale);
    Point::new(
        bounds.width / 2.0 + offset.x + x * spread,
        bounds.height / 2.0 + offset.y + y * spread,
    )
}

fn world_position(point: Point, bounds: Rectangle, offset: Vector, scale: f32) -> Point {
    let spread = spread(bounds, scale);
    Point::new(
        (point.x - bounds.width / 2.0 - offset.x) / spread,
        (point.y - bounds.height / 2.0 - offset.y) / spread,
    )
}

fn hit_node(
    graph: &KnowledgeGraph,
    options: &Options,
    state: &State,
    bounds: Rectangle,
    position: Point,
) -> Option<Uuid> {
    let visible = visible_nodes(graph, options);
    graph
        .nodes
        .iter()
        .rev()
        .filter(|node| visible.contains(&node.id))
        .find_map(|node| {
            let world = displayed_position(node, state);
            let center = node_position(world.x, world.y, bounds, state.offset, state.scale());
            // Keep the extra hit tolerance in screen pixels at every zoom level.
            (center.distance(position) <= node_radius(node, state.scale()) + 5.0).then_some(node.id)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::widget::canvas::Program;
    use notiz_core::GraphEdge;

    fn fixture() -> KnowledgeGraph {
        let nodes = (0..3)
            .map(|index| GraphNode {
                id: Uuid::new_v4(),
                title: format!("Note {index}"),
                relative_path: format!("note-{index}.md"),
                tags: vec![],
                x: index as f32 * 0.5,
                y: 0.0,
                degree: 1,
            })
            .collect::<Vec<_>>();
        let edges = vec![
            GraphEdge {
                source: nodes[0].id,
                target: Some(nodes[1].id),
                unresolved_target: None,
            },
            GraphEdge {
                source: nodes[2].id,
                target: Some(nodes[0].id),
                unresolved_target: None,
            },
            GraphEdge {
                source: nodes[0].id,
                target: None,
                unresolved_target: Some("Missing".into()),
            },
        ];
        KnowledgeGraph { nodes, edges }
    }

    static NO_OPTIONS: Options = Options {
        query: String::new(),
        hide_orphans: false,
        zoom_steps: 0,
    };

    /// A view at 1:1 zoom (skips the automatic fit).
    fn unit_state() -> State {
        State {
            scale: 1.0,
            ..State::default()
        }
    }

    fn bounds() -> Rectangle {
        Rectangle {
            x: 20.0,
            y: 30.0,
            width: 800.0,
            height: 600.0,
        }
    }

    fn event(
        program: &GraphProgram<'_>,
        state: &mut State,
        event: mouse::Event,
        local: Point,
    ) -> Option<Message> {
        let bounds = bounds();
        let cursor = mouse::Cursor::Available(Point::new(local.x + bounds.x, local.y + bounds.y));
        program
            .update(state, &canvas::Event::Mouse(event), bounds, cursor)
            .and_then(|action| action.into_inner().0)
    }

    #[test]
    fn click_selects_on_release_and_double_click_opens_note() {
        let graph = fixture();
        let program = GraphProgram {
            graph: &graph,
            selected: None,
            view_revision: 0,
            options: &NO_OPTIONS,
        };
        let mut state = unit_state();
        let center = Point::new(400.0, 300.0);
        assert_eq!(
            event(
                &program,
                &mut state,
                mouse::Event::ButtonPressed(mouse::Button::Left),
                center
            ),
            None
        );
        assert_eq!(
            event(
                &program,
                &mut state,
                mouse::Event::ButtonReleased(mouse::Button::Left),
                center
            ),
            Some(Message::SelectNode(graph.nodes[0].id))
        );
        let _ = event(
            &program,
            &mut state,
            mouse::Event::ButtonPressed(mouse::Button::Left),
            center,
        );
        assert_eq!(
            event(
                &program,
                &mut state,
                mouse::Event::ButtonReleased(mouse::Button::Left),
                center
            ),
            Some(Message::OpenNote(graph.nodes[0].id))
        );
    }

    #[test]
    fn drag_moves_node_in_world_coordinates_without_opening_it() {
        let graph = fixture();
        let program = GraphProgram {
            graph: &graph,
            selected: None,
            view_revision: 0,
            options: &NO_OPTIONS,
        };
        let mut state = State {
            scale: 2.0,
            offset: Vector::new(30.0, -20.0),
            ..State::default()
        };
        let center = node_position(0.0, 0.0, bounds(), state.offset, state.scale());
        let _ = event(
            &program,
            &mut state,
            mouse::Event::ButtonPressed(mouse::Button::Left),
            center,
        );
        let destination = center + Vector::new(100.0, 50.0);
        let _ = event(
            &program,
            &mut state,
            mouse::Event::CursorMoved {
                position: destination,
            },
            destination,
        );
        assert_eq!(
            hit_node(&graph, &NO_OPTIONS, &state, bounds(), destination),
            Some(graph.nodes[0].id)
        );
        let message = event(
            &program,
            &mut state,
            mouse::Event::ButtonReleased(mouse::Button::Left),
            destination,
        );
        let Some(Message::NodeMoved(id, x, y)) = message else {
            panic!("drag must only publish a move")
        };
        assert_eq!(id, graph.nodes[0].id);
        assert!((x - 100.0 / 720.0).abs() < 0.0001);
        assert!((y - 50.0 / 720.0).abs() < 0.0001);
        assert!(state.node_drag.is_none());
        assert!(state.last_click.is_none());
    }

    #[test]
    fn panning_background_does_not_move_nodes_and_release_outside_stops_drag() {
        let graph = fixture();
        let program = GraphProgram {
            graph: &graph,
            selected: None,
            view_revision: 0,
            options: &NO_OPTIONS,
        };
        let mut state = unit_state();
        let _ = event(
            &program,
            &mut state,
            mouse::Event::ButtonPressed(mouse::Button::Left),
            Point::new(10.0, 10.0),
        );
        let _ = event(
            &program,
            &mut state,
            mouse::Event::CursorMoved {
                position: Point::ORIGIN,
            },
            Point::new(60.0, 30.0),
        );
        assert_eq!(state.offset, Vector::new(50.0, 20.0));
        assert!(state.node_drag.is_none());
        program.update(
            &mut state,
            &canvas::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
            bounds(),
            mouse::Cursor::Unavailable,
        );
        assert!(!state.panning);
    }

    #[test]
    fn zoom_keeps_world_point_under_cursor_and_reset_restores_view() {
        let graph = fixture();
        let mut program = GraphProgram {
            graph: &graph,
            selected: None,
            view_revision: 0,
            options: &NO_OPTIONS,
        };
        let mut state = unit_state();
        let cursor = Point::new(100.0, 90.0);
        let before = world_position(cursor, bounds(), state.offset, state.scale());
        let _ = event(
            &program,
            &mut state,
            mouse::Event::WheelScrolled {
                delta: mouse::ScrollDelta::Lines { x: 0.0, y: 2.0 },
            },
            cursor,
        );
        let after = world_position(cursor, bounds(), state.offset, state.scale());
        assert!(before.distance(after) < 0.0001);
        program.view_revision += 1;
        state.synchronize(program.view_revision, &graph, &NO_OPTIONS, bounds());
        // A reset re-fits the view to the notes.
        let (scale, offset) = fit(&graph, &NO_OPTIONS, bounds());
        assert_eq!(state.scale(), scale);
        assert_eq!(state.offset, offset);
    }

    #[test]
    fn node_radius_and_hit_area_follow_zoom_with_screen_pixel_tolerance() {
        let mut graph = fixture();
        graph.nodes.truncate(1);
        for degree in [1, 1000] {
            graph.nodes[0].degree = degree;
            let node = &graph.nodes[0];
            let base_radius = node_radius(node, 1.0);
            if degree == 1000 {
                assert_eq!(base_radius, 24.0);
            }
            for scale in [0.20, 0.5, 1.0, 2.0, 7.0] {
                let state = State {
                    scale,
                    offset: Vector::new(30.0, -20.0),
                    ..State::default()
                };
                let center = node_position(node.x, node.y, bounds(), state.offset, state.scale());
                let radius = node_radius(node, state.scale());
                assert!((radius - base_radius * node_zoom(scale)).abs() < 0.0001);
                for distance in [radius - 0.25, radius + 4.75] {
                    assert_eq!(
                        hit_node(
                            &graph,
                            &NO_OPTIONS,
                            &state,
                            bounds(),
                            center + Vector::new(distance, 0.0)
                        ),
                        Some(node.id),
                        "visible node and screen-pixel tolerance must hit at scale {scale}"
                    );
                }
                assert_eq!(
                    hit_node(
                        &graph,
                        &NO_OPTIONS,
                        &state,
                        bounds(),
                        center + Vector::new(radius + 5.25, 0.0)
                    ),
                    None,
                    "hit tolerance must stay at five screen pixels at scale {scale}"
                );
            }
        }
    }

    #[test]
    fn a_fresh_view_fits_every_note_inside_the_canvas() {
        let mut graph = fixture();
        graph.nodes[2].x = 3.0;
        graph.nodes[2].y = -2.0;
        let mut state = State::default();
        state.synchronize(0, &graph, &NO_OPTIONS, bounds());
        for node in &graph.nodes {
            let point = node_position(node.x, node.y, bounds(), state.offset, state.scale());
            assert!(
                point.x > 0.0 && point.x < bounds().width,
                "x inside at {point:?}"
            );
            assert!(
                point.y > 0.0 && point.y < bounds().height,
                "y inside at {point:?}"
            );
        }
        // Toolbar zoom steps scale around the centre.
        let options = Options {
            zoom_steps: 1,
            ..Options::default()
        };
        let before = state.scale();
        state.synchronize(0, &graph, &options, bounds());
        assert!((state.scale() - before * ZOOM_STEP).abs() < 0.0001);
    }

    #[test]
    fn neighbors_include_incoming_and_outgoing_but_not_unresolved_links() {
        let graph = fixture();
        assert_eq!(
            neighbors(&graph, graph.nodes[0].id),
            HashSet::from([graph.nodes[1].id, graph.nodes[2].id])
        );
    }
}
