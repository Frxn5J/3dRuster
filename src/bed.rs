use std::{f32::consts::TAU, sync::Arc};

use eframe::egui::{self, Align2, Color32, FontId, Painter, Pos2, Rect, Shape, Stroke, Vec2};
use serde::{Deserialize, Serialize};

use crate::{
    keychain::{Artwork, Solid},
    transfer::Sheet,
};

pub const DIMENSION_RANGE: std::ops::RangeInclusive<f32> = 1.0..=2000.0;
pub const SURFACE: Color32 = Color32::from_rgb(23, 25, 25);
pub const AMBER: Color32 = Color32::from_rgb(238, 180, 106);

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Dimensions(pub [f32; 3]);

impl Default for Dimensions {
    fn default() -> Self {
        Self([220.0, 220.0, 250.0])
    }
}

impl Dimensions {
    pub fn is_valid(self) -> bool {
        self.0
            .into_iter()
            .all(|value| DIMENSION_RANGE.contains(&value))
    }

    pub fn grid_step(self) -> f32 {
        let [width, depth, _] = self.0;
        let target = width.max(depth) / 24.0;
        [1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0]
            .into_iter()
            .find(|step| *step >= target)
            .unwrap_or(100.0)
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum View {
    Orbit,
    Top,
}

pub struct Camera {
    view: View,
    yaw: f32,
    pitch: f32,
    zoom: f32,
}

#[derive(Clone)]
pub struct Placed {
    pub design: Arc<Design>,
    pub origin: [f32; 2],
    pub turns: u8,
}

pub struct Design {
    pub name: String,
    pub solid: Solid,
    pub artwork: Artwork,
    pub texture: egui::TextureHandle,
}

impl Placed {
    pub fn size(&self) -> [f32; 3] {
        rotated_size(self.design.solid.size, self.turns)
    }

    pub fn point(&self, [x, y]: [f32; 2]) -> [f32; 2] {
        let [w, d, _] = self.design.solid.size;
        let [x, y] = match self.turns % 4 {
            0 => [x, y],
            1 => [d - y, x],
            2 => [w - x, d - y],
            _ => [y, w - x],
        };
        [self.origin[0] + x, self.origin[1] + y]
    }

    pub fn fits(&self, dimensions: Dimensions) -> bool {
        fits_bed(self.origin, self.size(), dimensions)
    }

    pub fn contains(&self, [x, y]: [f32; 2]) -> bool {
        let [left, front] = self.origin;
        let [w, d, _] = self.size();
        (left..=left + w).contains(&x) && (front..=front + d).contains(&y)
    }
}

pub fn rotated_size([w, d, h]: [f32; 3], turns: u8) -> [f32; 3] {
    if turns.is_multiple_of(2) {
        [w, d, h]
    } else {
        [d, w, h]
    }
}

fn fits_bed([x, y]: [f32; 2], [w, d, h]: [f32; 3], dimensions: Dimensions) -> bool {
    let [width, depth, height] = dimensions.0;
    x >= 0.0
        && y >= 0.0
        && x + w <= width + 0.0001
        && y + d <= depth + 0.0001
        && h <= height + 0.0001
}

const GAP: f32 = 2.0;

pub fn position_is_free(
    [x, y]: [f32; 2],
    size: [f32; 3],
    dimensions: Dimensions,
    placed: &[Placed],
    skip: Option<usize>,
) -> bool {
    let [w, d, _] = size;
    fits_bed([x, y], size, dimensions)
        && placed.iter().enumerate().all(|(index, other)| {
            let [ox, oy] = other.origin;
            let [ow, od, _] = other.size();
            Some(index) == skip
                || x + w + GAP <= ox + 0.0001
                || ox + ow + GAP <= x + 0.0001
                || y + d + GAP <= oy + 0.0001
                || oy + od + GAP <= y + 0.0001
        })
}

pub fn available_position(
    size: [f32; 3],
    dimensions: Dimensions,
    placed: &[Placed],
) -> Option<[f32; 2]> {
    let [w, d, h] = size;
    let [width, depth, height] = dimensions.0;
    if w > width || d > depth || h > height {
        return None;
    }
    let free = |point| position_is_free(point, size, dimensions, placed, None);
    let centered = [(width - w) * 0.5, (depth - d) * 0.5];
    if free(centered) {
        return Some(centered);
    }
    let mut columns = vec![0.0, centered[0]];
    let mut rows = vec![0.0, centered[1]];
    for other in placed {
        let [ow, od, _] = other.size();
        columns.extend([
            other.origin[0] + ow + GAP,
            (other.origin[0] - w - GAP).max(0.0),
        ]);
        rows.extend([
            other.origin[1] + od + GAP,
            (other.origin[1] - d - GAP).max(0.0),
        ]);
    }
    columns.sort_by(|a, b| (a - centered[0]).abs().total_cmp(&(b - centered[0]).abs()));
    rows.sort_by(|a, b| (a - centered[1]).abs().total_cmp(&(b - centered[1]).abs()));
    for y in rows {
        for &x in &columns {
            if free([x, y]) {
                return Some([x, y]);
            }
        }
    }
    None
}

pub struct Scene<'a> {
    pub dimensions: Dimensions,
    pub volume: bool,
    pub placed: &'a [Placed],
    pub selected: Option<usize>,
    pub sheet: Option<Sheet>,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            view: View::Orbit,
            yaw: -0.62,
            pitch: 0.58,
            zoom: 1.0,
        }
    }
}

impl Camera {
    pub fn view(&self) -> View {
        self.view
    }

    pub fn set_view(&mut self, view: View) {
        if self.view != view {
            self.view = view;
            self.fit();
        }
    }

    pub fn fit(&mut self) {
        self.zoom = 1.0;
    }

    pub fn zoom_by(&mut self, factor: f32) {
        self.zoom = (self.zoom * factor).clamp(0.3, 5.0);
    }

    pub fn orbit(&mut self, delta: Vec2) {
        if delta == Vec2::ZERO {
            return;
        }
        self.view = View::Orbit;
        self.yaw = (self.yaw + delta.x * 0.009).rem_euclid(TAU);
        self.pitch = (self.pitch + delta.y * 0.009).clamp(0.16, 1.49);
    }

    pub fn interact(&mut self, ui: &egui::Ui, response: &egui::Response, stacked: bool) {
        if response.clicked() {
            response.request_focus();
        }
        if response.dragged() {
            self.orbit(response.drag_delta());
        }
        self.wheel(ui, response, stacked);
        if response.has_focus() {
            let delta = arrow_delta(ui);
            self.orbit(delta * 12.0);
        }
        if response.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        } else if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
    }

    pub fn wheel(&mut self, ui: &egui::Ui, response: &egui::Response, stacked: bool) {
        if response.hovered() {
            let factor = ui.input(|input| {
                let pinch = input.zoom_delta();
                if stacked || pinch != 1.0 {
                    pinch
                } else {
                    (input.smooth_scroll_delta.y * 0.003).exp()
                }
            });
            self.zoom_by(factor);
        }
    }

    pub fn bed_point(
        &self,
        viewport: Rect,
        dimensions: Dimensions,
        sheet: Option<Sheet>,
        point: Pos2,
    ) -> [f32; 2] {
        let projection = self.bed_projection(viewport, dimensions.0, 0.0, sheet);
        let point = (point - projection.offset) / projection.scale;
        [point.x, -point.y]
    }

    fn bed_projection(
        &self,
        viewport: Rect,
        [width, depth, height]: [f32; 3],
        bottom: f32,
        sheet: Option<Sheet>,
    ) -> Projection {
        let points = rectangle(width, depth, bottom)
            .into_iter()
            .chain(rectangle(width, depth, height))
            .chain(sheet.into_iter().flat_map(Sheet::corners));
        Projection::new(self, work_area(viewport), points)
    }

    pub fn paint_preview(&self, painter: &Painter, viewport: Rect, solid: &Solid) {
        let [width, depth, height] = solid.size;
        let points = rectangle(width, depth, 0.0)
            .into_iter()
            .chain(rectangle(width, depth, height));
        let projection = Projection::new(self, viewport.shrink(32.0), points);
        paint_solid(painter, &projection, solid, |[x, y], z| [x, y, z], AMBER);
    }

    pub fn paint(&self, painter: &Painter, viewport: Rect, scene: Scene<'_>) {
        let Scene {
            dimensions,
            volume,
            placed,
            selected,
            sheet,
        } = scene;
        let volume = volume && self.view == View::Orbit;
        let [width, depth, height] = dimensions.0;
        let bed = rectangle(width, depth, 0.0);
        let roof = rectangle(width, depth, height);
        let bottom = -(width.min(depth) * 0.03).min(5.0);
        let underside = rectangle(width, depth, bottom);
        let model_height = placed
            .iter()
            .map(|model| model.size()[2])
            .fold(0.0, f32::max);
        let projection = self.bed_projection(
            viewport,
            [
                width,
                depth,
                if volume {
                    height.max(model_height)
                } else {
                    model_height
                },
            ],
            bottom,
            sheet,
        );
        let project = |point| projection.point(point);

        let bed = bed.map(project);
        let underside = underside.map(project);
        for edge in 0..4 {
            let next = (edge + 1) % 4;
            let side = [bed[edge], bed[next], underside[next], underside[edge]];
            let along = side[1] - side[0];
            let down = side[3] - side[0];
            if along.x * down.y > 0.0 {
                painter.add(Shape::convex_polygon(
                    side.to_vec(),
                    Color32::from_rgb(88, 66, 43),
                    Stroke::NONE,
                ));
            }
        }
        painter.add(Shape::convex_polygon(
            bed.into_iter().rev().collect(),
            Color32::from_rgb(46, 44, 37),
            Stroke::NONE,
        ));

        let grid_step = dimensions.grid_step();
        for (axis, length) in [width, depth].into_iter().enumerate() {
            for line in 1.. {
                let coordinate = line as f32 * grid_step;
                if coordinate >= length {
                    break;
                }
                let mut start = [0.0; 3];
                let mut end = [width, depth, 0.0];
                start[axis] = coordinate;
                end[axis] = coordinate;
                let color = if line % 5 == 0 {
                    Color32::from_rgb(118, 108, 87)
                } else {
                    Color32::from_rgb(79, 75, 63)
                };
                painter.line_segment([project(start), project(end)], Stroke::new(1.0, color));
            }
        }
        painter.add(Shape::closed_line(bed.to_vec(), Stroke::new(1.6, AMBER)));

        if let Some(sheet) = sheet {
            let corners = sheet.corners().map(project);
            painter.extend(Shape::dashed_line(
                &[corners[0], corners[1], corners[2], corners[3], corners[0]],
                Stroke::new(1.0, Color32::LIGHT_GRAY),
                5.0,
                4.0,
            ));
            for mark in sheet.marks() {
                painter.add(Shape::line(
                    mark.map(|[x, y]| project([x + sheet.origin[0], y + sheet.origin[1], 0.0]))
                        .to_vec(),
                    Stroke::new(2.0, Color32::WHITE),
                ));
            }
        }

        let mut models: Vec<_> = placed.iter().enumerate().collect();
        models.sort_by(|(_, a), (_, b)| {
            let depth = |model: &Placed| {
                let [w, d, h] = model.size();
                projection.orientation.depth([
                    model.origin[0] + w * 0.5,
                    model.origin[1] + d * 0.5,
                    h * 0.5,
                ])
            };
            depth(a).total_cmp(&depth(b))
        });
        for (index, model) in models {
            let valid = if selected == Some(index) {
                position_is_free(model.origin, model.size(), dimensions, placed, Some(index))
            } else {
                model.fits(dimensions)
            };
            let color = if valid {
                AMBER
            } else {
                Color32::from_rgb(255, 171, 155)
            };
            let world = |point, z| {
                let [x, y] = model.point(point);
                [x, y, z]
            };
            let solid = &model.design.solid;
            paint_solid(painter, &projection, solid, world, color);
            if valid {
                paint_art(painter, &projection, model, world);
            }
            if selected == Some(index) {
                let [w, d, h] = model.size();
                let [x, y] = model.origin;
                let corners = rectangle(w, d, h).map(|[dx, dy, z]| project([x + dx, y + dy, z]));
                painter.add(Shape::closed_line(
                    corners.to_vec(),
                    Stroke::new(1.4, Color32::WHITE),
                ));
            }
        }

        if volume {
            let roof = roof.map(project);
            let stroke = Stroke::new(1.1, Color32::from_rgb(135, 122, 102));
            let mut lines = Vec::new();
            for corner in 0..4 {
                Shape::dashed_line_many(&[bed[corner], roof[corner]], stroke, 5.0, 5.0, &mut lines);
                Shape::dashed_line_many(
                    &[roof[corner], roof[(corner + 1) % 4]],
                    stroke,
                    5.0,
                    5.0,
                    &mut lines,
                );
            }
            painter.extend(lines);
        }

        paint_axes(painter, viewport, &projection.orientation, self.view);
    }
}

fn work_area(viewport: Rect) -> Rect {
    Rect::from_min_max(
        viewport.min + egui::vec2(34.0, 47.0),
        viewport.max - egui::vec2(34.0, 58.0),
    )
}

pub fn arrow_delta(ui: &egui::Ui) -> Vec2 {
    ui.input_mut(|input| {
        let mut delta = Vec2::ZERO;
        for (key, direction) in [
            (egui::Key::ArrowLeft, egui::vec2(-1.0, 0.0)),
            (egui::Key::ArrowRight, egui::vec2(1.0, 0.0)),
            (egui::Key::ArrowUp, egui::vec2(0.0, 1.0)),
            (egui::Key::ArrowDown, egui::vec2(0.0, -1.0)),
        ] {
            if input.consume_key(egui::Modifiers::NONE, key) {
                delta += direction;
            }
        }
        delta
    })
}

struct Projection {
    orientation: Orientation,
    offset: Pos2,
    scale: f32,
}

impl Projection {
    fn new(camera: &Camera, area: Rect, points: impl IntoIterator<Item = [f32; 3]>) -> Self {
        let orientation = Orientation::from(camera);
        let mut bounds = Rect::NOTHING;
        for point in points {
            bounds.extend_with(orientation.project(point).to_pos2());
        }
        let scale =
            (area.width() / bounds.width()).min(area.height() / bounds.height()) * camera.zoom;
        Self {
            orientation,
            offset: area.center() - bounds.center().to_vec2() * scale,
            scale,
        }
    }

    fn point(&self, point: [f32; 3]) -> Pos2 {
        self.offset + self.orientation.project(point) * self.scale
    }
}

fn paint_solid(
    painter: &Painter,
    projection: &Projection,
    solid: &Solid,
    world: impl Fn([f32; 2], f32) -> [f32; 3],
    color: Color32,
) {
    let thickness = solid.size[2];
    let mut walls = Vec::new();
    for &[a, b] in &solid.edges {
        let points = [
            world(a, thickness),
            world(b, thickness),
            world(b, 0.0),
            world(a, 0.0),
        ];
        let screen = points.map(|point| projection.point(point));
        let edge = screen[1] - screen[0];
        let down = screen[3] - screen[0];
        if edge.x * down.y > 0.001 {
            let depth = (projection.orientation.depth(points[0])
                + projection.orientation.depth(points[2]))
                * 0.5;
            let shade = if a[0] == b[0] { 0.60 } else { 0.46 };
            let channel = |value: u8| (value as f32 * shade).round() as u8;
            let shaded =
                Color32::from_rgb(channel(color.r()), channel(color.g()), channel(color.b()));
            walls.push((depth, screen, shaded));
        }
    }
    walls.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    for (_, points, color) in walls {
        painter.add(Shape::convex_polygon(points.to_vec(), color, Stroke::NONE));
    }
    let mut cap = egui::Mesh::default();
    for &[x0, y0, x1, y1] in &solid.cap {
        let base = cap.vertices.len() as u32;
        for point in [[x0, y0], [x1, y0], [x1, y1], [x0, y1]] {
            cap.colored_vertex(projection.point(world(point, thickness)), color);
        }
        cap.add_triangle(base, base + 1, base + 2);
        cap.add_triangle(base, base + 2, base + 3);
    }
    painter.add(Shape::mesh(cap));
}

fn paint_art(
    painter: &Painter,
    projection: &Projection,
    model: &Placed,
    world: impl Fn([f32; 2], f32) -> [f32; 3],
) {
    let [x, y] = model.design.artwork.origin;
    let [w, d] = model.design.artwork.size;
    let height = model.design.solid.size[2];
    let mut mesh = egui::Mesh::with_texture(model.design.texture.id());
    for (point, uv) in [
        ([x, y], egui::pos2(0.0, 1.0)),
        ([x + w, y], egui::pos2(1.0, 1.0)),
        ([x + w, y + d], egui::pos2(1.0, 0.0)),
        ([x, y + d], egui::pos2(0.0, 0.0)),
    ] {
        mesh.vertices.push(egui::epaint::Vertex {
            pos: projection.point(world(point, height)),
            uv,
            color: Color32::WHITE,
        });
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(Shape::mesh(mesh));
}

struct Orientation {
    sin_yaw: f32,
    cos_yaw: f32,
    sin_pitch: f32,
    cos_pitch: f32,
}

impl From<&Camera> for Orientation {
    fn from(camera: &Camera) -> Self {
        if camera.view == View::Top {
            return Self {
                sin_yaw: 0.0,
                cos_yaw: 1.0,
                sin_pitch: 1.0,
                cos_pitch: 0.0,
            };
        }
        let (sin_yaw, cos_yaw) = camera.yaw.sin_cos();
        let (sin_pitch, cos_pitch) = camera.pitch.sin_cos();
        Self {
            sin_yaw,
            cos_yaw,
            sin_pitch,
            cos_pitch,
        }
    }
}

impl Orientation {
    fn project(&self, [x, y, z]: [f32; 3]) -> Vec2 {
        egui::vec2(
            x * self.cos_yaw - y * self.sin_yaw,
            -((x * self.sin_yaw + y * self.cos_yaw) * self.sin_pitch + z * self.cos_pitch),
        )
    }

    fn depth(&self, [x, y, z]: [f32; 3]) -> f32 {
        -(x * self.sin_yaw + y * self.cos_yaw) * self.cos_pitch + z * self.sin_pitch
    }
}

fn rectangle(width: f32, depth: f32, z: f32) -> [[f32; 3]; 4] {
    [
        [0.0, 0.0, z],
        [width, 0.0, z],
        [width, depth, z],
        [0.0, depth, z],
    ]
}

fn paint_axes(painter: &Painter, viewport: Rect, orientation: &Orientation, view: View) {
    let center = viewport.left_bottom() + egui::vec2(45.0, -40.0);
    painter.rect_filled(
        Rect::from_center_size(center, egui::vec2(84.0, 77.0)),
        4,
        SURFACE,
    );
    painter.circle_filled(center, 2.5, Color32::from_rgb(208, 206, 199));
    for (axis, direction, color) in [
        ("X", [1.0, 0.0, 0.0], Color32::from_rgb(243, 165, 147)),
        ("Y", [0.0, 1.0, 0.0], Color32::from_rgb(175, 215, 164)),
        ("Z", [0.0, 0.0, 1.0], Color32::from_rgb(159, 196, 232)),
    ] {
        if view == View::Top && axis == "Z" {
            continue;
        }
        let direction = orientation.project(direction);
        let tip: Pos2 = center + direction * 26.0;
        painter.line_segment([center, tip], Stroke::new(1.5, color));
        painter.text(
            tip + direction.normalized() * 8.0,
            Align2::CENTER_CENTER,
            axis,
            FontId::monospace(11.0),
            color,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transfer::Transfer;

    #[test]
    fn preview_and_drag_share_coordinates_for_an_overhanging_sheet() {
        let mut camera = Camera::default();
        camera.set_view(View::Top);
        let bed = Dimensions::default();
        let mut sheet = Transfer::default().sheet(bed);
        sheet.size = [210.0, 297.0];
        sheet.origin = [-20.0, -35.0];
        let viewport = Rect::from_min_size(Pos2::ZERO, egui::vec2(700.0, 500.0));
        let projection = camera.bed_projection(viewport, bed.0, -5.0, Some(sheet));

        for [x, y, z] in sheet
            .corners()
            .into_iter()
            .chain(rectangle(bed.0[0], bed.0[1], 0.0))
        {
            let screen = projection.point([x, y, z]);
            assert!(viewport.contains(screen));
            let [bed_x, bed_y] = camera.bed_point(viewport, bed, Some(sheet), screen);
            assert!((bed_x - x).abs() < 0.001 && (bed_y - y).abs() < 0.001);
        }
    }
}
