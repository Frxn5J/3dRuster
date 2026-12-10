//! 3MF export: two plates, the L marks first and the keychains second.
//!
//! The plate layout follows Bambu Studio / OrcaSlicer: plates sit side by side
//! with a 20 % gap and the assignment is stored in `Metadata/model_settings.config`.

use std::{
    collections::HashMap,
    fmt::Write as _,
    io::{self, Write},
};

use flate2::{Compression, Crc, write::DeflateEncoder};

use crate::{
    bed::{Dimensions, Placed},
    transfer::Sheet,
};

const SCALE: f64 = 10_000.0;
/// Width and height of the printed L marks.
const MARK_WIDTH: f32 = 1.2;
const MARK_HEIGHT: f32 = 0.6;
/// Space between plates, as a fraction of the bed width.
const PLATE_GAP: f32 = 1.2;

/// `[x0, y0, x1, y1]` in units of 0.0001 mm.
type Rect = [i64; 4];

fn quantize(mm: f32) -> i64 {
    (f64::from(mm) * SCALE).round() as i64
}

fn millimeters(units: i64) -> f32 {
    (units as f64 / SCALE) as f32
}

#[derive(Default)]
struct Mesh {
    vertices: Vec<[f32; 3]>,
    triangles: Vec<[u32; 3]>,
    lookup: HashMap<[i64; 3], u32>,
}

impl Mesh {
    fn vertex(&mut self, [x, y, z]: [i64; 3], place: &impl Fn([f32; 2]) -> [f32; 2]) -> u32 {
        *self.lookup.entry([x, y, z]).or_insert_with(|| {
            let [px, py] = place([millimeters(x), millimeters(y)]);
            self.vertices.push([px, py, millimeters(z)]);
            (self.vertices.len() - 1) as u32
        })
    }

    fn triangle(
        &mut self,
        points: [[i64; 3]; 3],
        flip: bool,
        place: &impl Fn([f32; 2]) -> [f32; 2],
    ) {
        let [a, b, c] = points.map(|point| self.vertex(point, place));
        self.triangles.push(if flip { [a, c, b] } else { [a, b, c] });
    }

    /// Moves the mesh so its footprint is centred on the origin; returns the old centre.
    fn recenter(&mut self) -> [f32; 2] {
        let mut low = [f32::MAX; 2];
        let mut high = [f32::MIN; 2];
        for vertex in &self.vertices {
            for axis in 0..2 {
                low[axis] = low[axis].min(vertex[axis]);
                high[axis] = high[axis].max(vertex[axis]);
            }
        }
        if self.vertices.is_empty() {
            return [0.0; 2];
        }
        let center = [(low[0] + high[0]) / 2.0, (low[1] + high[1]) / 2.0];
        for vertex in &mut self.vertices {
            vertex[0] -= center[0];
            vertex[1] -= center[1];
        }
        center
    }

    /// Vertical wall from `a` to `b`; the outside faces to the right of the direction of travel.
    fn wall(
        &mut self,
        a: [i64; 2],
        b: [i64; 2],
        height: i64,
        place: &impl Fn([f32; 2]) -> [f32; 2],
    ) {
        let low = |[x, y]: [i64; 2]| [x, y, 0];
        let high = |[x, y]: [i64; 2]| [x, y, height];
        self.triangle([low(a), low(b), high(b)], false, place);
        self.triangle([low(a), high(b), high(a)], false, place);
    }
}

/// Splits points on the shared edge so that neighbouring rows meet vertex to vertex.
fn breaks(x0: i64, x1: i64, neighbors: &[Rect]) -> Vec<i64> {
    let mut xs = vec![x0, x1];
    xs.extend(
        neighbors
            .iter()
            .flat_map(|n| [n[0], n[2]])
            .filter(|x| x0 < *x && *x < x1),
    );
    xs.sort_unstable();
    xs.dedup();
    xs
}

fn covered(a: i64, b: i64, neighbors: &[Rect]) -> bool {
    neighbors.iter().any(|n| n[0] <= a && b <= n[2])
}

/// Extrudes rectangles into a closed mesh. Rectangles must not overlap, and the
/// ones that touch must share horizontal edges at the same `y`.
fn prism(rects: &[Rect], height: i64, place: impl Fn([f32; 2]) -> [f32; 2]) -> Mesh {
    let mut starts: HashMap<i64, Vec<Rect>> = HashMap::new();
    let mut ends: HashMap<i64, Vec<Rect>> = HashMap::new();
    for &rect in rects {
        starts.entry(rect[1]).or_default().push(rect);
        ends.entry(rect[3]).or_default().push(rect);
    }
    let mut mesh = Mesh::default();
    for &[x0, y0, x1, y1] in rects {
        let below = ends.get(&y0).map_or(&[][..], Vec::as_slice);
        let above = starts.get(&y1).map_or(&[][..], Vec::as_slice);
        let bottom = breaks(x0, x1, below);
        let top = breaks(x0, x1, above);

        let (mut i, mut j) = (0, 0);
        while i + 1 < bottom.len() || j + 1 < top.len() {
            let advance_bottom =
                i + 1 < bottom.len() && (j + 1 >= top.len() || bottom[i + 1] <= top[j + 1]);
            let corners = if advance_bottom {
                let corners = [[bottom[i], y0], [bottom[i + 1], y0], [top[j], y1]];
                i += 1;
                corners
            } else {
                let corners = [[bottom[i], y0], [top[j + 1], y1], [top[j], y1]];
                j += 1;
                corners
            };
            mesh.triangle(corners.map(|[x, y]| [x, y, height]), false, &place);
            mesh.triangle(corners.map(|[x, y]| [x, y, 0]), true, &place);
        }

        mesh.wall([x0, y1], [x0, y0], height, &place);
        mesh.wall([x1, y0], [x1, y1], height, &place);
        for pair in bottom.windows(2) {
            if !covered(pair[0], pair[1], below) {
                mesh.wall([pair[0], y0], [pair[1], y0], height, &place);
            }
        }
        for pair in top.windows(2) {
            if !covered(pair[0], pair[1], above) {
                mesh.wall([pair[1], y1], [pair[0], y1], height, &place);
            }
        }
    }
    mesh
}

/// The two L marks in bed coordinates, each as two rectangles.
pub fn mark_rects(bed: Dimensions, sheet: Sheet) -> Result<Vec<Vec<Rect>>, String> {
    let half = MARK_WIDTH / 2.0;
    let [ox, oy] = sheet.origin;
    let [width, depth, _] = bed.0;
    let limits = [0, 0, quantize(width), quantize(depth)];
    let mut marks = Vec::new();
    for [end_x, corner, end_y] in sheet.marks() {
        let [cx, cy] = [corner[0] + ox, corner[1] + oy];
        let dx = end_x[0] - corner[0];
        let dy = end_y[1] - corner[1];
        let (x_low, x_high) = if dx > 0.0 {
            (cx - half, cx + dx)
        } else {
            (cx + dx, cx + half)
        };
        let (arm_low, arm_high) = if dy > 0.0 {
            (cy + half, cy + dy)
        } else {
            (cy + dy, cy - half)
        };
        let rects = vec![
            [
                quantize(x_low),
                quantize(cy - half),
                quantize(x_high),
                quantize(cy + half),
            ],
            [
                quantize(cx - half),
                quantize(arm_low),
                quantize(cx + half),
                quantize(arm_high),
            ],
        ];
        if rects.iter().any(|r| {
            r[0] < limits[0] || r[1] < limits[1] || r[2] > limits[2] || r[3] > limits[3]
        }) {
            return Err("Las marcas en L quedan fuera de la cama.".into());
        }
        marks.push(rects);
    }
    Ok(marks)
}

pub fn build(bed: Dimensions, sheet: Sheet, models: &[Placed]) -> Result<Vec<u8>, String> {
    let marks = mark_rects(bed, sheet)?;
    let plate_width = bed.0[0] * PLATE_GAP;

    struct Part {
        name: String,
        mesh: Mesh,
        plate: usize,
        center: [f32; 2],
    }
    let mut parts = Vec::new();
    for (index, rects) in marks.iter().enumerate() {
        parts.push(Part {
            name: format!("Marca L {}", index + 1),
            mesh: prism(rects, quantize(MARK_HEIGHT), |point| point),
            plate: 0,
            center: [0.0; 2],
        });
    }
    for model in models {
        let solid = &model.design.solid;
        let rects: Vec<Rect> = solid
            .cap
            .iter()
            .map(|&[x0, y0, x1, y1]| [quantize(x0), quantize(y0), quantize(x1), quantize(y1)])
            .collect();
        parts.push(Part {
            name: model.design.name.clone(),
            mesh: prism(&rects, quantize(solid.size[2]), |point| model.point(point)),
            plate: 1,
            center: [0.0; 2],
        });
    }
    // Like Bambu's own files: the mesh is centred on its object and the item carries the position.
    for part in &mut parts {
        part.center = part.mesh.recenter();
    }

    let mut model_xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <model unit=\"millimeter\" xml:lang=\"en-US\" \
         xmlns=\"http://schemas.microsoft.com/3dmanufacturing/core/2015/02\">\n\
         <metadata name=\"Application\">BambuStudio-01.10.00.00</metadata>\n\
         <metadata name=\"BambuStudio:3mfVersion\">1</metadata>\n\
         <resources>\n",
    );
    for (index, part) in parts.iter().enumerate() {
        let _ = writeln!(
            model_xml,
            "<object id=\"{}\" name=\"{}\" type=\"model\"><mesh><vertices>",
            index + 1,
            escape(&part.name)
        );
        for [x, y, z] in &part.mesh.vertices {
            let _ = writeln!(model_xml, "<vertex x=\"{x:.4}\" y=\"{y:.4}\" z=\"{z:.4}\"/>");
        }
        model_xml.push_str("</vertices><triangles>\n");
        for [a, b, c] in &part.mesh.triangles {
            let _ = writeln!(
                model_xml,
                "<triangle v1=\"{a}\" v2=\"{b}\" v3=\"{c}\"/>"
            );
        }
        model_xml.push_str("</triangles></mesh></object>\n");
    }
    model_xml.push_str("</resources>\n<build>\n");
    for (index, part) in parts.iter().enumerate() {
        let x = part.center[0] + part.plate as f32 * plate_width;
        let y = part.center[1];
        let _ = writeln!(
            model_xml,
            "<item objectid=\"{}\" transform=\"1 0 0 0 1 0 0 0 1 {x:.4} {y:.4} 0\" printable=\"1\"/>",
            index + 1
        );
    }
    model_xml.push_str("</build>\n</model>\n");

    let mut settings = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<config>\n");
    for (index, part) in parts.iter().enumerate() {
        let _ = writeln!(
            settings,
            "<object id=\"{}\">\n<metadata key=\"name\" value=\"{}\"/>\n</object>",
            index + 1,
            escape(&part.name)
        );
    }
    for (plate, name) in ["Marcas L", "Llaveros"].into_iter().enumerate() {
        let _ = writeln!(
            settings,
            "<plate>\n<metadata key=\"plater_id\" value=\"{}\"/>\n\
             <metadata key=\"plater_name\" value=\"{name}\"/>\n\
             <metadata key=\"locked\" value=\"false\"/>",
            plate + 1
        );
        for (index, _) in parts.iter().enumerate().filter(|(_, p)| p.plate == plate) {
            let _ = writeln!(
                settings,
                "<model_instance>\n<metadata key=\"object_id\" value=\"{}\"/>\n\
                 <metadata key=\"instance_id\" value=\"0\"/>\n</model_instance>",
                index + 1
            );
        }
        settings.push_str("</plate>\n");
    }
    settings.push_str("</config>\n");

    const CONTENT_TYPES: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
        <Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\n\
        <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\n\
        <Default Extension=\"model\" ContentType=\"application/vnd.ms-package.3dmanufacturing-3dmodel+xml\"/>\n\
        <Default Extension=\"config\" ContentType=\"text/xml\"/>\n\
        </Types>\n";
    const RELATIONSHIPS: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
        <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n\
        <Relationship Target=\"/3D/3dmodel.model\" Id=\"rel0\" \
        Type=\"http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel\"/>\n\
        </Relationships>\n";
    // Without this file Bambu Studio loads the 3MF as plain geometry: it ignores the
    // plates and re-arranges the objects. It also fixes the bed size the plate gap is based on.
    let [width, depth, height] = bed.0;
    let project = format!(
        "{{\n  \"name\": \"project_settings\",\n  \"from\": \"project\",\n  \
         \"version\": \"01.10.00.00\",\n  \"printer_technology\": \"FFF\",\n  \
         \"printable_area\": [\"0x0\", \"{width}x0\", \"{width}x{depth}\", \"0x{depth}\"],\n  \
         \"printable_height\": \"{height}\",\n  \"filament_colour\": [\"#FFFFFF\"]\n}}\n"
    );
    zip(&[
        ("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
        ("_rels/.rels", RELATIONSHIPS.as_bytes()),
        ("3D/3dmodel.model", model_xml.as_bytes()),
        ("Metadata/model_settings.config", settings.as_bytes()),
        ("Metadata/project_settings.config", project.as_bytes()),
    ])
    .map_err(|error| format!("No se pudo preparar el 3MF: {error}"))
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn zip(entries: &[(&str, &[u8])]) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut directory = Vec::new();
    for &(name, data) in entries {
        let mut crc = Crc::new();
        crc.update(data);
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(data)?;
        let packed = encoder.finish()?;
        let offset = out.len() as u32;
        let name = name.as_bytes();
        // 1980-01-01, deflate, no flags.
        let common = |buffer: &mut Vec<u8>| {
            buffer.extend(20u16.to_le_bytes());
            buffer.extend(0u16.to_le_bytes());
            buffer.extend(8u16.to_le_bytes());
            buffer.extend(0u16.to_le_bytes());
            buffer.extend(0x21u16.to_le_bytes());
            buffer.extend(crc.sum().to_le_bytes());
            buffer.extend((packed.len() as u32).to_le_bytes());
            buffer.extend((data.len() as u32).to_le_bytes());
            buffer.extend((name.len() as u16).to_le_bytes());
            buffer.extend(0u16.to_le_bytes());
        };
        out.extend(0x0403_4b50u32.to_le_bytes());
        common(&mut out);
        out.extend(name);
        out.extend(&packed);

        directory.extend(0x0201_4b50u32.to_le_bytes());
        directory.extend(20u16.to_le_bytes());
        common(&mut directory);
        directory.extend(0u16.to_le_bytes());
        directory.extend(0u16.to_le_bytes());
        directory.extend(0u16.to_le_bytes());
        directory.extend(0u32.to_le_bytes());
        directory.extend(offset.to_le_bytes());
        directory.extend(name);
    }
    let start = out.len() as u32;
    out.extend(&directory);
    out.extend(0x0605_4b50u32.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out.extend((entries.len() as u16).to_le_bytes());
    out.extend((entries.len() as u16).to_le_bytes());
    out.extend((directory.len() as u32).to_le_bytes());
    out.extend(start.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::{
        bed::Design,
        keychain::{Artwork, Mask, Settings, Solid, generate},
    };

    fn assert_closed(mesh: &Mesh) {
        let mut edges: HashMap<(u32, u32), i32> = HashMap::new();
        for &[a, b, c] in &mesh.triangles {
            assert!(a != b && b != c && a != c, "degenerate triangle");
            for (from, to) in [(a, b), (b, c), (c, a)] {
                *edges.entry((from, to)).or_default() += 1;
            }
        }
        for (&(from, to), &count) in &edges {
            assert_eq!(count, 1, "edge {from}->{to} used {count} times");
            assert_eq!(
                edges.get(&(to, from)),
                Some(&1),
                "edge {from}->{to} has no opposite"
            );
        }
        let volume: f32 = mesh
            .triangles
            .iter()
            .map(|&[a, b, c]| {
                let [a, b, c] = [a, b, c].map(|i| mesh.vertices[i as usize]);
                (a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
                    + a[2] * (b[0] * c[1] - b[1] * c[0]))
                    / 6.0
            })
            .sum();
        assert!(volume > 0.0, "normals point inwards");
    }

    #[test]
    fn staggered_rows_make_a_closed_mesh() {
        let rects = [
            [0, 0, 100_000, 10_000],
            [50_000, 10_000, 150_000, 20_000],
            [0, 20_000, 30_000, 30_000],
            [60_000, 20_000, 70_000, 30_000],
        ];
        assert_closed(&prism(&rects, 30_000, |point| point));
    }

    #[test]
    fn keychain_with_a_hole_makes_a_closed_mesh() {
        let mask = Mask {
            width: 4,
            height: 4,
            cells: vec![true; 16],
        };
        let settings = Settings {
            hole: crate::keychain::Hole::Inside,
            position: [50.0, 50.0],
            ..Settings::default()
        };
        let solid = generate(&mask, settings).unwrap().solid;
        let rects: Vec<Rect> = solid
            .cap
            .iter()
            .map(|&[a, b, c, d]| [quantize(a), quantize(b), quantize(c), quantize(d)])
            .collect();
        assert_closed(&prism(&rects, quantize(solid.size[2]), |point| point));
    }

    fn fixture(origin: [f32; 2]) -> Placed {
        let ctx = eframe::egui::Context::default();
        let texture = ctx.load_texture(
            "prueba",
            eframe::egui::ColorImage::filled([1, 1], eframe::egui::Color32::WHITE),
            eframe::egui::TextureOptions::NEAREST,
        );
        Placed {
            origin,
            turns: 1,
            design: Arc::new(Design {
                name: "uno & <dos>".into(),
                solid: Solid {
                    size: [30.0, 20.0, 3.0],
                    cap: vec![[0.0, 0.0, 30.0, 20.0]],
                    edges: vec![],
                },
                artwork: Artwork {
                    image: image::RgbaImage::new(1, 1),
                    origin: [0.0; 2],
                    size: [30.0, 20.0],
                },
                texture,
            }),
        }
    }

    fn sheet(origin: [f32; 2]) -> Sheet {
        let mut sheet = crate::transfer::Transfer::default().sheet(Dimensions::default());
        sheet.origin = origin;
        sheet
    }

    #[test]
    fn two_plates_with_marks_first() {
        let bed = Dimensions([220.0, 220.0, 250.0]);
        let data = build(bed, sheet([0.0; 2]), &[fixture([60.0, 60.0])]).unwrap();
        assert_eq!(&data[..4], b"PK\x03\x04");
        assert_eq!(&data[data.len() - 22..][..4], b"PK\x05\x06");
        let name = b"Metadata/project_settings.config";
        assert!(data.windows(name.len()).any(|window| window == name));
        let marks = mark_rects(bed, sheet([0.0; 2])).unwrap();
        assert_eq!(marks.len(), 2);
        assert_closed(&prism(&marks[0], quantize(MARK_HEIGHT), |point| point));
    }

    #[test]
    fn marks_outside_the_bed_are_rejected() {
        let bed = Dimensions([220.0, 220.0, 250.0]);
        assert!(mark_rects(bed, sheet([-50.0, 0.0])).is_err());
    }
}
