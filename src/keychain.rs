use std::collections::VecDeque;

#[derive(Clone)]
pub struct Mask {
    pub width: usize,
    pub height: usize,
    pub cells: Vec<bool>,
}

impl Mask {
    pub fn empty(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            cells: vec![false; width * height],
        }
    }

    pub fn adjacent(&self, index: usize) -> impl Iterator<Item = usize> + use<> {
        let x = index % self.width;
        let y = index / self.width;
        [
            (x > 0).then(|| index - 1),
            (x + 1 < self.width).then(|| index + 1),
            (y > 0).then(|| index - self.width),
            (y + 1 < self.height).then(|| index + self.width),
        ]
        .into_iter()
        .flatten()
    }

    pub fn largest_component(&self) -> (Self, usize) {
        let mut visited = vec![false; self.cells.len()];
        let mut largest = Vec::new();
        let mut component = Vec::new();
        let mut queue = VecDeque::new();
        let mut count = 0;
        for start in 0..self.cells.len() {
            if !self.cells[start] || visited[start] {
                continue;
            }
            count += 1;
            visited[start] = true;
            queue.push_back(start);
            while let Some(index) = queue.pop_front() {
                component.push(index);
                for next in self.adjacent(index) {
                    if self.cells[next] && !visited[next] {
                        visited[next] = true;
                        queue.push_back(next);
                    }
                }
            }
            if component.len() > largest.len() {
                std::mem::swap(&mut component, &mut largest);
            }
            component.clear();
        }
        let mut mask = Self::empty(self.width, self.height);
        for index in largest {
            mask.cells[index] = true;
        }
        (mask, count)
    }

    pub fn cropped(&self) -> Option<Self> {
        Some(self.region(self.bounds()?))
    }

    fn region(&self, [left, bottom, right, top]: [usize; 4]) -> Self {
        let mut result = Self::empty(right - left, top - bottom);
        for y in bottom..top {
            let row = y * self.width;
            let target = (y - bottom) * result.width;
            result.cells[target..target + result.width]
                .copy_from_slice(&self.cells[row + left..row + right]);
        }
        result
    }

    pub fn bounds(&self) -> Option<[usize; 4]> {
        let (mut left, mut bottom, mut right, mut top) = (self.width, self.height, 0, 0);
        for (index, &solid) in self.cells.iter().enumerate() {
            if solid {
                let (x, y) = (index % self.width, index / self.width);
                left = left.min(x);
                bottom = bottom.min(y);
                right = right.max(x + 1);
                top = top.max(y + 1);
            }
        }
        (right > 0).then_some([left, bottom, right, top])
    }

    fn get(&self, x: usize, y: usize) -> bool {
        x < self.width && y < self.height && self.cells[y * self.width + x]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hole {
    None,
    Inside,
    Tab,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Top,
    Right,
    Bottom,
    Left,
}

impl Side {
    pub const ALL: [Self; 4] = [Self::Top, Self::Right, Self::Bottom, Self::Left];

    pub fn label(self) -> &'static str {
        match self {
            Self::Top => "Arriba",
            Self::Right => "Derecha",
            Self::Bottom => "Abajo",
            Self::Left => "Izquierda",
        }
    }

    fn direction(self) -> [f32; 2] {
        match self {
            Self::Top => [0.0, 1.0],
            Self::Right => [1.0, 0.0],
            Self::Bottom => [0.0, -1.0],
            Self::Left => [-1.0, 0.0],
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub struct Settings {
    pub size: f32,
    pub thickness: f32,
    pub border: f32,
    pub mirror: bool,
    pub hole: Hole,
    pub diameter: f32,
    pub rim: f32,
    pub position: [f32; 2],
    pub side: Side,
    pub tab_position: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            size: 45.0,
            thickness: 3.0,
            border: 0.0,
            mirror: false,
            hole: Hole::None,
            diameter: 4.0,
            rim: 1.5,
            position: [50.0, 75.0],
            side: Side::Top,
            tab_position: 50.0,
        }
    }
}

pub struct Solid {
    pub size: [f32; 3],
    pub cap: Vec<[f32; 4]>,
    pub edges: Vec<[[f32; 2]; 2]>,
}

pub struct Generated {
    pub solid: Solid,
    pub issue: Option<&'static str>,
    artwork: ArtworkMap,
}

pub struct Artwork {
    pub image: image::RgbaImage,
    pub origin: [f32; 2],
    pub size: [f32; 2],
}

struct ArtworkMap {
    surface: Mask,
    origin: [f32; 2],
    pitch: f32,
}

impl Generated {
    pub fn artwork(
        &self,
        source: &Mask,
        mirror: bool,
        sample: impl Fn(usize, usize) -> [u8; 4],
    ) -> Artwork {
        let ArtworkMap {
            surface,
            origin,
            pitch,
        } = &self.artwork;
        let width = source.width.max(surface.width * 2);
        let height = source.height.max(surface.height * 2);
        let image = image::RgbaImage::from_fn(width as u32, height as u32, |x, y| {
            let source_at = |position: usize, count: usize, samples: usize| {
                (2 * position + 1) * count / (2 * samples)
            };
            let x = x as usize;
            let y = y as usize;
            let gx = source_at(x, surface.width, width);
            let gy = surface.height - 1 - source_at(y, surface.height, height);
            let sx = source_at(x, source.width, width);
            let sx = if mirror { source.width - 1 - sx } else { sx };
            let sy = source_at(y, source.height, height);
            image::Rgba(if surface.get(gx, gy) && source.get(sx, sy) {
                sample(sx, sy)
            } else {
                [0; 4]
            })
        });
        Artwork {
            image,
            origin: *origin,
            size: [surface.width as f32 * pitch, surface.height as f32 * pitch],
        }
    }
}

pub fn generate(source: &Mask, settings: Settings) -> Option<Generated> {
    let longest = source.width.max(source.height) as f32;
    let samples = (settings.size / 0.16).ceil().clamp(24.0, 360.0);
    let pitch = settings.size / samples;
    let scaled = |length: usize| ((length as f32 / longest * samples).round() as usize).max(1);
    let [width, height] = [scaled(source.width), scaled(source.height)];
    let radius = settings.diameter / (2.0 * pitch);
    let rim = settings.rim / pitch;
    let border = settings.border / pitch;
    let tab_space = if settings.hole == Hole::Tab {
        2.0 * (radius + rim)
    } else {
        0.0
    };
    let padding = (border + tab_space).ceil() as usize + 3;
    let mut mask = Mask::empty(width + 2 * padding, height + 2 * padding);
    for y in 0..height {
        let source_y = source.height - 1 - (2 * y + 1) * source.height / (2 * height);
        for x in 0..width {
            let original_x = (2 * x + 1) * source.width / (2 * width);
            let source_x = if settings.mirror {
                source.width - 1 - original_x
            } else {
                original_x
            };
            let index = (y + padding) * mask.width + x + padding;
            mask.cells[index] = source.get(source_x, source_y);
        }
    }

    mask.bounds()?;
    if border > 0.0 {
        let distances = squared_distances(&mask, true);
        for (solid, distance) in mask.cells.iter_mut().zip(distances) {
            *solid = distance <= border * border;
        }
    }
    let mut issue = None;
    let [left, bottom, right, top] = mask.bounds()?;
    let hole = if mask.largest_component().1 == 1 {
        settings.hole
    } else {
        issue = Some("La silueta quedó separada. Aumenta el tamaño o el borde para unirla.");
        Hole::None
    };
    let center = match hole {
        Hole::None => None,
        Hole::Inside => {
            let x =
                left + ((right - left - 1) as f32 * settings.position[0] / 100.0).round() as usize;
            let y = bottom
                + ((top - bottom - 1) as f32 * settings.position[1] / 100.0).round() as usize;
            let clearance = squared_distances(&mask, false)[y * mask.width + x].sqrt();
            if clearance >= radius + rim + 0.5 {
                Some([x as f32, y as f32])
            } else {
                issue = Some("Mueve el agujero hacia una zona más ancha o reduce su diámetro.");
                None
            }
        }
        Hole::Tab => {
            let direction = settings.side.direction();
            let is_horizontal = direction[0] != 0.0;
            let (start, end) = if is_horizontal {
                (bottom, top)
            } else {
                (left, right)
            };
            let target = start as f32 + (end - start - 1) as f32 * settings.tab_position / 100.0;
            let anchor = mask
                .cells
                .iter()
                .enumerate()
                .filter(|(_, solid)| **solid)
                .map(|(i, _)| [(i % mask.width) as f32, (i / mask.width) as f32])
                .min_by(|a, b| {
                    let parallel = usize::from(is_horizontal);
                    let normal = 1 - parallel;
                    (a[parallel] - target)
                        .abs()
                        .total_cmp(&(b[parallel] - target).abs())
                        .then_with(|| {
                            (b[normal] * direction[normal])
                                .total_cmp(&(a[normal] * direction[normal]))
                        })
                })?;
            let offset = radius + rim * 0.65;
            let center = [
                anchor[0] + direction[0] * offset,
                anchor[1] + direction[1] * offset,
            ];
            fill_capsule(&mut mask, anchor, center, radius + rim, true);
            Some(center)
        }
    };
    if let Some(center) = center {
        let mut drilled = mask.clone();
        fill_capsule(&mut drilled, center, center, radius, false);
        if drilled.largest_component().1 == 1 {
            mask = drilled;
        } else {
            issue = Some("El agujero separaría la pieza. Ajusta su posición o tamaño.");
        }
    }
    let bounds = mask.bounds()?;
    let [left, bottom, _, _] = bounds;
    Some(Generated {
        solid: extrude(&mask.region(bounds), pitch, settings.thickness),
        issue,
        artwork: ArtworkMap {
            surface: mask.region([padding, padding, padding + width, padding + height]),
            origin: [
                (padding as f32 - left as f32) * pitch,
                (padding as f32 - bottom as f32) * pitch,
            ],
            pitch,
        },
    })
}

fn fill_capsule(mask: &mut Mask, from: [f32; 2], to: [f32; 2], radius: f32, solid: bool) {
    let range = |axis: usize, limit: usize| {
        let low = (from[axis].min(to[axis]) - radius).floor().max(0.0) as usize;
        let high = (from[axis].max(to[axis]) + radius).ceil() as usize;
        low..high.saturating_add(1).min(limit)
    };
    let direction = [to[0] - from[0], to[1] - from[1]];
    let length_squared = direction[0].powi(2) + direction[1].powi(2);
    for y in range(1, mask.height) {
        for x in range(0, mask.width) {
            let [dx, dy] = [x as f32 - from[0], y as f32 - from[1]];
            let t = ((dx * direction[0] + dy * direction[1]) / length_squared.max(f32::EPSILON))
                .clamp(0.0, 1.0);
            if (dx - t * direction[0]).powi(2) + (dy - t * direction[1]).powi(2) <= radius.powi(2) {
                mask.cells[y * mask.width + x] = solid;
            }
        }
    }
}

fn extrude(mask: &Mask, pitch: f32, thickness: f32) -> Solid {
    let mut cap = Vec::new();
    let mut edges = Vec::new();
    let point = |x, y| [x as f32 * pitch, y as f32 * pitch];
    for y in 0..mask.height {
        for (start, end) in runs(mask.width, |x| mask.get(x, y)) {
            let [x0, y0] = point(start, y);
            let [x1, y1] = point(end, y + 1);
            cap.push([x0, y0, x1, y1]);
        }
        for (start, end) in runs(mask.width, |x| {
            mask.get(x, y) && !mask.get(x, y.wrapping_sub(1))
        }) {
            edges.push([point(start, y), point(end, y)]);
        }
        for (start, end) in runs(mask.width, |x| mask.get(x, y) && !mask.get(x, y + 1)) {
            edges.push([point(end, y + 1), point(start, y + 1)]);
        }
    }
    for x in 0..mask.width {
        for (start, end) in runs(mask.height, |y| {
            mask.get(x, y) && !mask.get(x.wrapping_sub(1), y)
        }) {
            edges.push([point(x, end), point(x, start)]);
        }
        for (start, end) in runs(mask.height, |y| mask.get(x, y) && !mask.get(x + 1, y)) {
            edges.push([point(x + 1, start), point(x + 1, end)]);
        }
    }
    Solid {
        size: [
            mask.width as f32 * pitch,
            mask.height as f32 * pitch,
            thickness,
        ],
        cap,
        edges,
    }
}

fn runs(length: usize, on: impl Fn(usize) -> bool) -> impl Iterator<Item = (usize, usize)> {
    let mut cursor = 0;
    std::iter::from_fn(move || {
        while cursor < length && !on(cursor) {
            cursor += 1;
        }
        let start = cursor;
        while cursor < length && on(cursor) {
            cursor += 1;
        }
        (start < cursor).then_some((start, cursor))
    })
}

fn squared_distances(mask: &Mask, target: bool) -> Vec<f32> {
    let mut distances: Vec<_> = mask
        .cells
        .iter()
        .map(|&cell| if cell == target { 0.0 } else { 1.0e8 })
        .collect();
    let length = mask.width.max(mask.height);
    let mut line = vec![0.0; length];
    let mut sites = vec![0; length];
    let mut breaks = vec![0.0; length + 1];
    for row in distances.chunks_exact_mut(mask.width) {
        line[..row.len()].copy_from_slice(row);
        distance_line(&line[..row.len()], &mut sites, &mut breaks, row.iter_mut());
    }
    for x in 0..mask.width {
        let column = &mut distances[x..];
        for (y, &value) in column.iter().step_by(mask.width).enumerate() {
            line[y] = value;
        }
        distance_line(
            &line[..mask.height],
            &mut sites,
            &mut breaks,
            column.iter_mut().step_by(mask.width),
        );
    }
    distances
}

// The breakpoints form the lower envelope of the squared-distance parabolas.
fn distance_line<'a>(
    line: &[f32],
    sites: &mut [usize],
    breaks: &mut [f32],
    output: impl Iterator<Item = &'a mut f32>,
) {
    let mut k = 0;
    sites[0] = 0;
    breaks[0] = f32::NEG_INFINITY;
    breaks[1] = f32::INFINITY;
    for i in 1..line.len() {
        let mut j = sites[k];
        let intersection =
            |j| (line[i] - line[j] + (i * i) as f32 - (j * j) as f32) / (2.0 * (i - j) as f32);
        let mut at = intersection(j);
        while at <= breaks[k] {
            k -= 1;
            j = sites[k];
            at = intersection(j);
        }
        k += 1;
        sites[k] = i;
        breaks[k] = at;
        breaks[k + 1] = f32::INFINITY;
    }
    k = 0;
    for (i, value) in output.enumerate() {
        while breaks[k + 1] < i as f32 {
            k += 1;
        }
        *value = (i as f32 - sites[k] as f32).powi(2) + line[sites[k]];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mask(rows: &[&str]) -> Mask {
        Mask {
            width: rows[0].len(),
            height: rows.len(),
            cells: rows
                .iter()
                .flat_map(|row| row.bytes().map(|byte| byte == b'#'))
                .collect(),
        }
    }

    fn contains(solid: &Solid, [x, y]: [f32; 2]) -> bool {
        solid
            .cap
            .iter()
            .any(|&[l, b, r, t]| x >= l && x < r && y >= b && y < t)
    }

    #[test]
    fn follows_the_silhouette_and_mirrors_without_resizing() {
        let input = mask(&["#...", "###.", "####"]);
        let settings = Settings {
            thickness: 4.25,
            ..Settings::default()
        };
        let original = generate(&input, settings).unwrap().solid;
        let reflected = generate(
            &input,
            Settings {
                mirror: true,
                ..settings
            },
        )
        .unwrap()
        .solid;
        assert_eq!(original.size, reflected.size);
        assert!((original.size[0] - 45.0).abs() < 0.001);
        assert_eq!(original.size[2], 4.25);
        let y = original.size[1] - 1.0;
        assert!(contains(&original, [1.0, y]));
        assert!(!contains(&original, [44.0, y]));
        assert!(contains(&reflected, [44.0, y]));
        assert!(!contains(&reflected, [1.0, y]));
    }

    #[test]
    fn internal_hole_cuts_the_cap_and_rejects_an_edge_position() {
        let input = mask(&["##", "##"]);
        let settings = Settings {
            hole: Hole::Inside,
            position: [50.0, 50.0],
            ..Settings::default()
        };
        let result = generate(&input, settings).unwrap();
        assert!(result.issue.is_none());
        assert!(!contains(&result.solid, [22.5, 22.5]));
        assert!(contains(&result.solid, [25.5, 22.5]));
        assert!(
            result.solid.edges.len() > 4,
            "the through-hole needs internal walls"
        );
        let invalid = generate(
            &input,
            Settings {
                position: [0.0, 50.0],
                ..settings
            },
        )
        .unwrap();
        assert!(invalid.issue.is_some());
        assert!(contains(&invalid.solid, [1.0, 22.5]));
    }

    #[test]
    fn ring_tab_extends_and_connects_on_each_side() {
        let input = mask(&["##", "##"]);
        for side in Side::ALL {
            let settings = Settings {
                hole: Hole::Tab,
                side,
                ..Settings::default()
            };
            let result = generate(&input, settings).unwrap();
            assert!(result.issue.is_none(), "{side:?}: {:?}", result.issue);
            let [width, depth, _] = result.solid.size;
            let [hole_x, hole_y] = match side {
                Side::Top => [width / 2.0, depth - 3.5],
                Side::Right => [width - 3.5, depth / 2.0],
                Side::Bottom => [width / 2.0, 3.5],
                Side::Left => [3.5, depth / 2.0],
            };
            assert!(width.max(depth) > 50.0, "{side:?}");
            assert!(!contains(&result.solid, [hole_x, hole_y]), "{side:?}");
        }
    }

    #[test]
    fn border_grows_outward_and_can_join_components() {
        let input = mask(&["##.##", "##.##"]);
        let settings = Settings {
            size: 20.0,
            ..Settings::default()
        };
        assert!(generate(&input, settings).unwrap().issue.is_some());
        let result = generate(
            &input,
            Settings {
                border: 2.5,
                ..settings
            },
        )
        .unwrap();
        assert!(result.issue.is_none());
        assert!((result.solid.size[0] - 25.0).abs() < 0.4);
        assert!(contains(&result.solid, [12.5, 6.5]));
    }

    #[test]
    fn offset_distance_matches_the_nearest_pixel() {
        let input = mask(&["......", "..#...", "......", "....#.", "......"]);
        let distances = squared_distances(&input, true);
        for y in 0..input.height {
            for x in 0..input.width {
                let squared =
                    |sx: i32, sy: i32| ((x as i32 - sx).pow(2) + (y as i32 - sy).pow(2)) as f32;
                assert_eq!(
                    distances[y * input.width + x],
                    squared(2, 1).min(squared(4, 3))
                );
            }
        }
    }

    #[test]
    fn artwork_follows_mirror_and_hole_and_leaves_added_border_uncolored() {
        let input = mask(&["##", "##"]);
        let settings = Settings {
            border: 2.0,
            hole: Hole::Inside,
            position: [50.0, 50.0],
            mirror: true,
            ..Settings::default()
        };
        let chain = generate(&input, settings).unwrap();
        let art = chain.artwork(&input, true, |x, _| {
            if x == 0 {
                [255, 0, 0, 255]
            } else {
                [0, 0, 255, 255]
            }
        });
        assert!(
            art.origin
                .into_iter()
                .all(|origin| (origin - 2.0).abs() < 0.2)
        );
        assert!((art.size[0] - 45.0).abs() < 0.001);
        assert_eq!(art.image.get_pixel(0, 0).0, [0, 0, 255, 255]);
        assert_eq!(
            art.image.get_pixel(art.image.width() - 1, 0).0,
            [255, 0, 0, 255]
        );
        assert_eq!(
            art.image
                .get_pixel(art.image.width() / 2, art.image.height() / 2)
                .0[3],
            0
        );
    }
}
