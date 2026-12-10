use std::{
    collections::HashMap,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{self, Receiver, TryRecvError},
    },
};

use eframe::egui::{self, RichText, TextEdit, Ui, vec2};
use flate2::{Compression, write::ZlibEncoder};
use pdf_writer::{Content, Filter, Finish, Name, Pdf, Rect, Ref};

use crate::{
    app::{ERROR, MUTED, action, focus_ring, measurement, primary_button},
    bed::{Dimensions, Placed, position_is_free},
    threemf,
};

const POINTS_PER_MM: f32 = 72.0 / 25.4;
const MARK_STROKE: f32 = 0.4;
/// Distance from the paper edge to the L corner. Most printers cannot print
/// within ~6 mm of the edge, and the marks frame the sheet, so they must land
/// inside the printable area.
const PRINTABLE_INSET: f32 = 10.0;

#[derive(Clone, Copy, PartialEq)]
pub struct Sheet {
    pub size: [f32; 2],
    pub origin: [f32; 2],
    pub mirrored: bool,
    marks_on_far_edge: bool,
}

impl Sheet {
    pub fn corners(self) -> [[f32; 3]; 4] {
        let [x, y] = self.origin;
        let [w, h] = self.size;
        [
            [x, y, 0.0],
            [x + w, y, 0.0],
            [x + w, y + h, 0.0],
            [x, y + h, 0.0],
        ]
    }

    pub fn marks(self) -> [[[f32; 2]; 3]; 2] {
        let [w, h] = self.size;
        let short = w.min(h);
        let inset = (short * 0.15).min(PRINTABLE_INSET);
        let arm = (short * 0.22).min(7.0);
        let mark = |x, y, dx, dy| [[x + dx, y], [x, y], [x, y + dy]];
        let (offset, inward) = if self.marks_on_far_edge {
            (w.max(h) - inset, -arm)
        } else {
            (inset, arm)
        };
        if w <= h {
            [
                mark(inset, offset, arm, inward),
                mark(w - inset, offset, -arm, inward),
            ]
        } else {
            [
                mark(offset, inset, inward, arm),
                mark(offset, h - inset, inward, -arm),
            ]
        }
    }

    fn print_point(self, [x, y]: [f32; 2]) -> [f32; 2] {
        [if self.mirrored { self.size[0] - x } else { x }, y]
    }

    fn artwork_transform(self, model: &Placed) -> [f32; 6] {
        let art = &model.design.artwork;
        let [x, y] = art.origin;
        let [w, h] = art.size;
        let project = |point| {
            let [x, y] = model.point(point);
            self.print_point([x - self.origin[0], y - self.origin[1]])
        };
        let [x0, y0] = project([x, y]);
        let [x1, y1] = project([x + w, y]);
        let [x2, y2] = project([x, y + h]);
        [x1 - x0, y1 - y0, x2 - x0, y2 - y0, x0, y0].map(|mm| mm * POINTS_PER_MM)
    }

    fn validate(self, bed: Dimensions, models: &[Placed]) -> Result<(), String> {
        let [w, h] = self.size;
        let [x, y] = self.origin;
        if w.min(h) < 20.0 {
            return Err("La hoja debe medir al menos 20 mm en cada lado.".into());
        }
        if models.is_empty() {
            return Err("Coloca al menos un llavero en la cama para exportar.".into());
        }
        for (index, model) in models.iter().enumerate() {
            let name = &model.design.name;
            let [mx, my] = model.origin;
            let [mw, mh, _] = model.size();
            if !position_is_free(model.origin, model.size(), bed, models, Some(index)) {
                return Err(format!("«{name}» no tiene una posición válida en la cama."));
            }
            if mx < x - 0.0001
                || my < y - 0.0001
                || mx + mw > x + w + 0.0001
                || my + mh > y + h + 0.0001
            {
                return Err(format!(
                    "«{name}» queda fuera de la hoja. Muévelo o cambia el papel."
                ));
            }
            for mark in self.marks() {
                for segment in mark.windows(2) {
                    let [a, b] = [segment[0], segment[1]];
                    let min_x = x + a[0].min(b[0]) - MARK_STROKE;
                    let max_x = x + a[0].max(b[0]) + MARK_STROKE;
                    let min_y = y + a[1].min(b[1]) - MARK_STROKE;
                    let max_y = y + a[1].max(b[1]) + MARK_STROKE;
                    if mx < max_x && mx + mw > min_x && my < max_y && my + mh > min_y {
                        return Err(format!("Mueve «{name}» para dejar libre la marca en L."));
                    }
                }
            }
        }
        Ok(())
    }
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Paper {
    #[default]
    Bed,
    A4,
    Letter,
    Custom,
}

impl Paper {
    fn label(self) -> &'static str {
        match self {
            Self::Bed => "Igual a la cama",
            Self::A4 => "A4",
            Self::Letter => "Carta",
            Self::Custom => "Personalizado",
        }
    }
}

pub struct Transfer {
    paper: Paper,
    custom: [f32; 2],
    origin: [f32; 2],
    landscape: bool,
    mirrored: bool,
    marks_on_far_edge: bool,
    path: String,
    saving: Option<Receiver<Result<Option<Saved>, String>>>,
    message: Option<Result<Saved, String>>,
}

struct Saved {
    pdf: PathBuf,
    three_mf: Result<PathBuf, String>,
}

impl Default for Transfer {
    fn default() -> Self {
        Self {
            paper: Paper::Bed,
            custom: [210.0, 200.0],
            origin: [0.0; 2],
            landscape: false,
            mirrored: true,
            marks_on_far_edge: false,
            path: String::new(),
            saving: None,
            message: None,
        }
    }
}

impl Transfer {
    pub fn sheet(&self, bed: Dimensions) -> Sheet {
        let mut size = match self.paper {
            Paper::Bed => [bed.0[0], bed.0[1]],
            Paper::A4 => [210.0, 297.0],
            Paper::Letter => [215.9, 279.4],
            Paper::Custom => self.custom,
        };
        if matches!(self.paper, Paper::A4 | Paper::Letter) && self.landscape {
            size.swap(0, 1);
        }
        Sheet {
            size,
            origin: if self.paper == Paper::Bed {
                [0.0; 2]
            } else {
                self.origin
            },
            mirrored: self.mirrored,
            marks_on_far_edge: self.marks_on_far_edge,
        }
    }

    pub fn show(&mut self, ui: &mut Ui, bed: Dimensions, models: &[Placed]) {
        if let Some(receiver) = &self.saving {
            match receiver.try_recv() {
                Ok(result) => {
                    self.saving = None;
                    self.message = result.transpose();
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.saving = None;
                    self.message = Some(Err("La exportación se interrumpió.".into()));
                }
            }
        }
        ui.heading("Hoja de transfer");
        ui.label(
            RichText::new(
                "El PDF imprime las dos marcas en L en un mismo lado corto. \
                 El 3MF trae dos placas: las marcas en L primero y los llaveros después.",
            )
            .color(MUTED),
        );
        let response = egui::ComboBox::from_label("Papel")
            .selected_text(self.paper.label())
            .show_ui(ui, |ui| {
                for paper in [Paper::Bed, Paper::A4, Paper::Letter, Paper::Custom] {
                    ui.selectable_value(&mut self.paper, paper, paper.label());
                }
            });
        focus_ring(ui, &response.response, 5);
        if matches!(self.paper, Paper::A4 | Paper::Letter) {
            let response = ui.checkbox(&mut self.landscape, "Apaisado");
            focus_ring(ui, &response, 5);
        }
        let current = self.sheet(bed);
        let [mut width, mut depth] = current.size;
        let width_changed = measurement(ui, "Ancho de hoja", &mut width, 20.0..=2000.0);
        let depth_changed = measurement(ui, "Fondo de hoja", &mut depth, 20.0..=2000.0);
        if width_changed || depth_changed {
            self.paper = Paper::Custom;
            self.custom = [width, depth];
            self.origin = current.origin;
        }
        if self.paper != Paper::Bed {
            measurement(ui, "Origen X", &mut self.origin[0], -2000.0..=2000.0);
            measurement(ui, "Origen Y", &mut self.origin[1], -2000.0..=2000.0);
            ui.label(RichText::new("La hoja puede sobresalir de la cama.").color(MUTED));
        }
        let [near, far] = if width <= depth {
            ["Frente", "Fondo"]
        } else {
            ["Izquierda", "Derecha"]
        };
        let side = egui::ComboBox::from_label("Lado de las marcas")
            .selected_text(if self.marks_on_far_edge { far } else { near })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.marks_on_far_edge, false, near);
                ui.selectable_value(&mut self.marks_on_far_edge, true, far);
            });
        focus_ring(ui, &side.response, 5);
        let mirror = ui.checkbox(&mut self.mirrored, "Espejo de toda la hoja");
        focus_ring(ui, &mirror, 5);
        if self.mirrored {
            ui.label(RichText::new("Voltea el papel de izquierda a derecha al colocar la cara impresa sobre la cama.").color(MUTED));
        }
        let sheet = self.sheet(bed);
        ui.separator();
        let validation = sheet.validate(bed, models);
        if let Err(error) = &validation {
            ui.label(RichText::new(error).color(ERROR));
        }
        if validation.is_ok()
            && let Err(error) = threemf::mark_rects(bed, sheet)
        {
            ui.label(
                RichText::new(format!("{error} Se exportará el PDF, pero no el 3MF.")).color(ERROR),
            );
        }
        let enabled = self.saving.is_none() && validation.is_ok();
        let save = ui.add_enabled(enabled, primary_button("Exportar PDF y 3MF…"));
        focus_ring(ui, &save, 5);
        if save.clicked() {
            self.export(ui.ctx(), bed, sheet, models.to_vec(), None);
        }
        let label = ui.label(RichText::new("O guarda en una ruta").color(MUTED));
        let field = ui
            .add(
                TextEdit::singleline(&mut self.path)
                    .hint_text("Ruta completa del PDF (el 3MF usa el mismo nombre)")
                    .desired_width(f32::INFINITY)
                    .min_size(vec2(0.0, 40.0)),
            )
            .labelled_by(label.id);
        focus_ring(ui, &field, 5);
        let save_path = ui.add_enabled(
            enabled && !self.path.trim().is_empty(),
            action("Guardar en esta ruta"),
        );
        focus_ring(ui, &save_path, 5);
        let enter = field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        if enabled && !self.path.trim().is_empty() && (save_path.clicked() || enter) {
            let path = PathBuf::from(self.path.trim().trim_matches('"'));
            self.export(ui.ctx(), bed, sheet, models.to_vec(), Some(path));
        }
        if self.saving.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Preparando el PDF y el 3MF…");
            });
        }
        if let Some(message) = &self.message {
            match message {
                Ok(saved) => {
                    ui.label(format!("PDF guardado en {}", saved.pdf.display()));
                    match &saved.three_mf {
                        Ok(path) => {
                            ui.label(format!("3MF guardado en {}", path.display()));
                        }
                        Err(error) => {
                            ui.label(RichText::new(format!("Sin 3MF: {error}")).color(ERROR));
                        }
                    }
                }
                Err(error) => {
                    ui.label(RichText::new(error).color(ERROR));
                }
            }
        }
        ui.label(
            RichText::new("Imprime a tamaño real (100 %), sin ajustar a página.").color(MUTED),
        );
    }

    fn export(
        &mut self,
        ctx: &egui::Context,
        bed: Dimensions,
        sheet: Sheet,
        models: Vec<Placed>,
        path: Option<PathBuf>,
    ) {
        let (send, receive) = mpsc::channel();
        self.saving = Some(receive);
        self.message = None;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = send.send(save_pdf(bed, sheet, &models, path));
            ctx.request_repaint();
        });
    }
}

fn write_file(path: &Path, data: &[u8], overwrite: bool) -> io::Result<()> {
    let folder = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    file.write_all(data)?;
    if overwrite {
        file.persist(path)?;
    } else {
        file.persist_noclobber(path)?;
    }
    Ok(())
}

fn save_pdf(
    bed: Dimensions,
    sheet: Sheet,
    models: &[Placed],
    path: Option<PathBuf>,
) -> Result<Option<Saved>, String> {
    let overwrite = path.is_none();
    let Some(path) = path.or_else(|| {
        rfd::FileDialog::new()
            .set_file_name("llaveros-transfer.pdf")
            .add_filter("PDF", &["pdf"])
            .save_file()
    }) else {
        return Ok(None);
    };
    #[cfg(target_os = "linux")]
    let path = crate::editor::resolve_wsl_path(path)?;
    let path = if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
    {
        path
    } else {
        path.with_extension("pdf")
    };
    let write = || -> io::Result<()> { write_file(&path, &pdf(sheet, models)?, overwrite) };
    write().map_err(|error| {
        if error.kind() == io::ErrorKind::AlreadyExists {
            "Ya existe un PDF en esa ruta. Escribe otro nombre o usa el diálogo de exportación."
                .into()
        } else {
            format!("No se pudo guardar el PDF: {error}")
        }
    })?;
    let three_mf_path = path.with_extension("3mf");
    let three_mf = threemf::build(bed, sheet, models).and_then(|data| {
        write_file(&three_mf_path, &data, overwrite)
            .map(|()| three_mf_path.clone())
            .map_err(|error| {
                if error.kind() == io::ErrorKind::AlreadyExists {
                    "ya existe un 3MF con ese nombre.".into()
                } else {
                    format!("no se pudo guardar el 3MF: {error}")
                }
            })
    });
    Ok(Some(Saved {
        pdf: path,
        three_mf,
    }))
}

fn pdf(sheet: Sheet, models: &[Placed]) -> io::Result<Vec<u8>> {
    let mut pdf = Pdf::new();
    pdf.set_version(1, 7);
    let catalog = Ref::new(1);
    let pages = Ref::new(2);
    let page = Ref::new(3);
    let contents = Ref::new(4);
    pdf.catalog(catalog)
        .pages(pages)
        .viewer_preferences()
        .pair(Name(b"PrintScaling"), Name(b"None"));
    pdf.pages(pages).kids([page]).count(1);
    let mut objects = HashMap::new();
    let mut content = Content::new();
    for model in models {
        let key = Arc::as_ptr(&model.design);
        let index = if let Some(&index) = objects.get(&key) {
            index
        } else {
            let index = objects.len();
            objects.insert(key, index);
            let (image, mask) = refs(index);
            let rgba = &model.design.artwork.image;
            let rgb: Vec<_> = rgba.pixels().flat_map(|px| [px[0], px[1], px[2]]).collect();
            let alpha: Vec<_> = rgba.pixels().map(|px| px[3]).collect();
            let encoded = compress(&rgb)?;
            let mut writer = pdf.image_xobject(image, &encoded);
            writer.filter(Filter::FlateDecode);
            writer
                .width(rgba.width() as i32)
                .height(rgba.height() as i32)
                .bits_per_component(8);
            writer.color_space().device_rgb();
            writer.s_mask(mask);
            writer.finish();
            let encoded = compress(&alpha)?;
            let mut writer = pdf.image_xobject(mask, &encoded);
            writer.filter(Filter::FlateDecode);
            writer
                .width(rgba.width() as i32)
                .height(rgba.height() as i32)
                .bits_per_component(8);
            writer.color_space().device_gray();
            index
        };
        let name = format!("I{index}");
        content
            .save_state()
            .transform(sheet.artwork_transform(model))
            .x_object(Name(name.as_bytes()))
            .restore_state();
    }
    content
        .set_line_width(MARK_STROKE * POINTS_PER_MM)
        .set_stroke_gray(0.0);
    for [a, b, c] in sheet.marks() {
        let [ax, ay] = sheet.print_point(a).map(|mm| mm * POINTS_PER_MM);
        let [bx, by] = sheet.print_point(b).map(|mm| mm * POINTS_PER_MM);
        let [cx, cy] = sheet.print_point(c).map(|mm| mm * POINTS_PER_MM);
        content
            .move_to(ax, ay)
            .line_to(bx, by)
            .line_to(cx, cy)
            .stroke();
    }
    pdf.stream(contents, &content.finish());
    let [w, h] = sheet.size.map(|mm| mm * POINTS_PER_MM);
    let mut writer = pdf.page(page);
    writer
        .media_box(Rect::new(0.0, 0.0, w, h))
        .parent(pages)
        .contents(contents);
    let mut resource = writer.resources();
    let mut xobjects = resource.x_objects();
    for index in 0..objects.len() {
        xobjects.pair(Name(format!("I{index}").as_bytes()), refs(index).0);
    }
    xobjects.finish();
    resource.finish();
    writer.finish();
    Ok(pdf.finish())
}

fn refs(index: usize) -> (Ref, Ref) {
    let first = 5 + index as i32 * 2;
    (Ref::new(first), Ref::new(first + 1))
}

fn compress(data: &[u8]) -> io::Result<Vec<u8>> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(data)?;
    encoder.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bed::Design,
        keychain::{Artwork, Solid},
    };

    fn fixture() -> Placed {
        let ctx = egui::Context::default();
        let texture = ctx.load_texture(
            "prueba",
            egui::ColorImage::filled([1, 1], egui::Color32::WHITE),
            egui::TextureOptions::NEAREST,
        );
        Placed {
            origin: [40.0, 55.0],
            turns: 1,
            design: Arc::new(Design {
                name: "prueba".into(),
                solid: Solid {
                    size: [30.0, 20.0, 3.0],
                    cap: vec![],
                    edges: vec![],
                },
                artwork: Artwork {
                    image: image::RgbaImage::from_pixel(3, 2, image::Rgba([123, 0, 255, 128])),
                    origin: [2.0, 3.0],
                    size: [26.0, 14.0],
                },
                texture,
            }),
        }
    }

    #[test]
    fn artwork_coordinates_preserve_rotation_offset_and_global_mirror() {
        let model = fixture();
        let mut sheet = Sheet {
            size: [160.0, 180.0],
            origin: [10.0, 20.0],
            mirrored: false,
            marks_on_far_edge: false,
        };
        let matrix = |sheet: Sheet| {
            sheet
                .artwork_transform(&model)
                .map(|pt| (pt / POINTS_PER_MM).round())
        };
        assert_eq!(matrix(sheet), [0.0, 26.0, -14.0, 0.0, 47.0, 37.0]);
        sheet.mirrored = true;
        assert_eq!(matrix(sheet), [0.0, 26.0, 14.0, 0.0, 113.0, 37.0]);
    }

    #[test]
    fn marks_share_one_short_edge_in_both_orientations() {
        let mut sheet = Sheet {
            size: [160.0, 180.0],
            origin: [0.0; 2],
            mirrored: false,
            marks_on_far_edge: false,
        };
        assert_eq!(
            sheet.marks().map(|mark| mark[1]),
            [[10.0, 10.0], [150.0, 10.0]]
        );
        sheet.marks_on_far_edge = true;
        assert_eq!(
            sheet.marks().map(|mark| mark[1]),
            [[10.0, 170.0], [150.0, 170.0]]
        );
        sheet.size.swap(0, 1);
        assert_eq!(
            sheet.marks().map(|mark| mark[1]),
            [[170.0, 10.0], [170.0, 150.0]]
        );
        sheet.marks_on_far_edge = false;
        assert_eq!(
            sheet.marks().map(|mark| mark[1]),
            [[10.0, 10.0], [10.0, 150.0]]
        );
        sheet.mirrored = true;
        assert_eq!(
            sheet.marks().map(|mark| sheet.print_point(mark[1])),
            [[170.0, 10.0], [170.0, 150.0]]
        );
    }

    #[test]
    fn pdf_reuses_duplicate_images_and_writes_only_two_marks() {
        let model = fixture();
        let sheet = Sheet {
            size: [160.0, 180.0],
            origin: [0.0, 0.0],
            mirrored: false,
            marks_on_far_edge: false,
        };
        let document = pdf(sheet, &[model.clone(), model]).unwrap();
        let text = String::from_utf8_lossy(&document);
        assert!(text.starts_with("%PDF-1.7"));
        assert!(text.contains("/PrintScaling /None"));
        assert_eq!(text.matches("/I0 Do").count(), 2);
        assert_eq!(text.matches("/SMask").count(), 1);
        assert_eq!(text.matches("\nS\n").count(), 2);
    }

    #[test]
    fn validation_rejects_pieces_outside_the_sheet_or_over_a_mark() {
        let bed = Dimensions([220.0, 220.0, 250.0]);
        let sheet = Sheet {
            size: [160.0, 180.0],
            origin: [0.0; 2],
            mirrored: true,
            marks_on_far_edge: false,
        };
        let mut model = fixture();
        assert!(sheet.validate(bed, &[model.clone()]).is_ok());
        model.origin = [155.0, 170.0];
        assert!(
            sheet
                .validate(bed, &[model.clone()])
                .unwrap_err()
                .contains("fuera de la hoja")
        );
        model.origin = [0.0, 0.0];
        assert!(
            sheet
                .validate(bed, &[model])
                .unwrap_err()
                .contains("marca en L")
        );
    }

    #[test]
    fn a4_can_extend_beyond_the_bed_and_its_marks_still_print() {
        let bed = Dimensions([220.0, 220.0, 250.0]);
        let sheet = Sheet {
            size: [210.0, 297.0],
            origin: [-12.0, -24.0],
            mirrored: false,
            marks_on_far_edge: true,
        };
        let model = fixture();
        assert!(sheet.validate(bed, std::slice::from_ref(&model)).is_ok());
        assert_eq!(
            sheet.marks().map(|mark| mark[1]),
            [[10.0, 287.0], [200.0, 287.0]]
        );
        let document = pdf(sheet, &[model]).unwrap();
        let text = String::from_utf8_lossy(&document);
        assert!(text.contains("\n0 G\n"));
        assert_eq!(text.matches("\nS\n").count(), 2);
    }
}
