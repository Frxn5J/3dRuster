use std::{
    collections::VecDeque,
    io::{BufRead, BufReader, ErrorKind, Seek},
    path::PathBuf,
    sync::{
        Arc,
        mpsc::{self, Receiver, TryRecvError},
    },
};

use eframe::egui::{
    self, Align2, Button, Color32, Frame, Pos2, Rect, RichText, ScrollArea, Sense, Stroke,
    StrokeKind, TextEdit, Ui, Vec2, WidgetInfo, vec2,
};
use image::{ImageReader, Limits};

use crate::{
    app::{BACKGROUND, BORDER, ERROR, MUTED, PANEL, focus_ring, number},
    bed::{AMBER, Camera, Design, Dimensions, Placed, SURFACE, View, available_position},
    keychain::{Generated, Hole, Mask, Settings, Side, generate},
};

#[derive(Clone, Copy, PartialEq)]
enum Tool {
    Color,
    Erase,
    Restore,
}

struct Photo {
    name: String,
    width: usize,
    height: usize,
    pixels: Vec<[u8; 4]>,
    seeds: Vec<usize>,
    background: Vec<bool>,
    retouch: Vec<Option<bool>>,
    texture: Option<egui::TextureHandle>,
}

impl Photo {
    fn decode(reader: impl BufRead + Seek, name: String) -> Result<Self, String> {
        let mut reader = ImageReader::new(reader)
            .with_guessed_format()
            .map_err(|error| format!("No se pudo leer la imagen: {error}"))?;
        let mut limits = Limits::default();
        limits.max_image_width = Some(12_000);
        limits.max_image_height = Some(12_000);
        limits.max_alloc = Some(160 * 1024 * 1024);
        reader.limits(limits);
        let image = reader
            .decode()
            .map_err(|error| format!("No se pudo abrir la imagen: {error}"))?;
        let image = if image.width().max(image.height()) > 640 {
            image.thumbnail(640, 640).to_rgba8()
        } else {
            image.into_rgba8()
        };
        let (width, height) = (image.width() as usize, image.height() as usize);
        if width == 0 || height == 0 {
            return Err("La imagen no contiene píxeles.".into());
        }
        let pixels = image.pixels().map(|pixel| pixel.0).collect();
        Ok(Self {
            name,
            width,
            height,
            pixels,
            seeds: Vec::new(),
            background: vec![false; width * height],
            retouch: vec![None; width * height],
            texture: None,
        })
    }

    fn is_foreground(&self, index: usize) -> bool {
        self.pixels[index][3] >= 96 && self.retouch[index].unwrap_or(!self.background[index])
    }

    fn mask(&self) -> Mask {
        Mask {
            width: self.width,
            height: self.height,
            cells: (0..self.pixels.len())
                .map(|i| self.is_foreground(i))
                .collect(),
        }
    }

    fn update_background(&mut self, tolerance: u8) {
        self.background.fill(false);
        let raster = Mask::empty(self.width, self.height);
        let mut visited = vec![0; self.pixels.len()];
        let mut queue = VecDeque::new();
        for (seed_number, &seed) in self.seeds.iter().enumerate() {
            if self.pixels[seed][3] < 96 {
                continue;
            }
            let pass = seed_number + 1;
            let target = self.pixels[seed];
            visited[seed] = pass;
            queue.push_back(seed);
            while let Some(index) = queue.pop_front() {
                self.background[index] = true;
                for next in raster.adjacent(index) {
                    if visited[next] == pass {
                        continue;
                    }
                    visited[next] = pass;
                    let pixel = self.pixels[next];
                    if pixel[..3]
                        .iter()
                        .zip(target)
                        .all(|(&a, b)| a.abs_diff(b) <= tolerance)
                    {
                        queue.push_back(next);
                    }
                }
            }
        }
        self.texture = None;
    }

    fn brush(&mut self, from: Pos2, to: Pos2, radius: f32, keep: bool) {
        let distance = from.distance(to);
        let stamps = (distance / (radius * 0.45)).ceil().max(1.0) as usize;
        for stamp in 0..=stamps {
            let center = from.lerp(to, stamp as f32 / stamps as f32);
            let left = (center.x - radius).floor().max(0.0) as usize;
            let right = (center.x + radius).ceil().max(0.0) as usize;
            let top = (center.y - radius).floor().max(0.0) as usize;
            let bottom = (center.y + radius).ceil().max(0.0) as usize;
            for y in top..=bottom.min(self.height - 1) {
                for x in left..=right.min(self.width - 1) {
                    if center.distance_sq(egui::pos2(x as f32, y as f32)) <= radius * radius {
                        self.retouch[y * self.width + x] = Some(keep);
                    }
                }
            }
        }
        self.texture = None;
    }

    fn refresh_texture(&mut self, ctx: &egui::Context) {
        if self.texture.is_some() {
            return;
        }
        let pixels: Vec<_> = self
            .pixels
            .iter()
            .enumerate()
            .map(|(i, &[r, g, b, a])| {
                if self.is_foreground(i) {
                    Color32::from_rgba_unmultiplied(r, g, b, a)
                } else {
                    Color32::TRANSPARENT
                }
            })
            .collect();
        self.texture = Some(ctx.load_texture(
            "keychain-source",
            egui::ColorImage::new([self.width, self.height], pixels),
            egui::TextureOptions::LINEAR,
        ));
    }
}

#[derive(Default)]
pub struct Editor {
    path: String,
    photo: Option<Photo>,
    loading: Option<Receiver<Result<Option<Photo>, String>>>,
    error: Option<String>,
    settings: Settings,
    source: Option<Mask>,
    source_origin: [usize; 2],
    largest: Option<Mask>,
    largest_origin: [usize; 2],
    largest_only: bool,
    preview: Option<Generated>,
    islands: usize,
    tool: Option<Tool>,
    tolerance: Option<u8>,
    brush: Option<f32>,
    brush_previous: Option<Pos2>,
    selection: Option<Pos2>,
    camera: Camera,
    pub closed: bool,
}

impl Editor {
    fn load(
        &mut self,
        ctx: &egui::Context,
        read: impl FnOnce() -> Result<Option<Photo>, String> + Send + 'static,
    ) {
        let (send, receive) = mpsc::channel();
        let ctx = ctx.clone();
        self.error = None;
        self.loading = Some(receive);
        std::thread::spawn(move || {
            let _ = send.send(read());
            ctx.request_repaint();
        });
    }

    pub fn load_path(&mut self, ctx: &egui::Context, path: PathBuf) {
        self.load(ctx, move || open_path(path).map(Some));
    }

    fn check_load(&mut self) {
        let Some(loading) = &self.loading else { return };
        let result = match loading.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                Err("Se interrumpió la lectura de la imagen.".into())
            }
        };
        self.loading = None;
        match result {
            Ok(Some(photo)) => {
                self.photo = Some(photo);
                self.source = None;
                self.largest = None;
                self.largest_only = false;
                self.preview = None;
                self.brush_previous = None;
                self.selection = None;
                self.settings = Settings::default();
                self.camera = Camera::default();
            }
            Ok(None) => {}
            Err(error) => self.error = Some(error),
        }
    }

    pub fn show(&mut self, ui: &mut Ui, bed: Dimensions, placed: &[Placed]) -> Option<Placed> {
        self.check_load();
        let narrow = ui.available_width() < 790.0;
        let step = if self.source.is_some() {
            "2 · Configura el llavero"
        } else {
            "1 · Prepara la imagen"
        };
        egui::Panel::top("editor-title")
            .frame(
                Frame::new()
                    .fill(BACKGROUND)
                    .inner_margin(egui::Margin::symmetric(18, 10)),
            )
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.heading(RichText::new(step).size(24.0));
                    if action(ui, "Cancelar").clicked() {
                        self.closed = true;
                    }
                });
            });

        let mut placement = None;
        let frame = Frame::new().fill(BACKGROUND).inner_margin(16);
        if narrow {
            egui::CentralPanel::default().frame(frame).show(ui, |ui| {
                ScrollArea::vertical()
                    .id_salt("keychain-editor")
                    .auto_shrink([false; 2])
                    .show(ui, |ui| {
                        self.canvas(ui, 320.0, true);
                        ui.add_space(8.0);
                        placement = self.controls(ui, bed, placed);
                    });
            });
        } else {
            egui::Panel::right("editor-controls")
                .resizable(false)
                .exact_size(350.0)
                .frame(frame.fill(PANEL))
                .show(ui, |ui| {
                    ScrollArea::vertical()
                        .auto_shrink([false; 2])
                        .show(ui, |ui| {
                            placement = self.controls(ui, bed, placed);
                        });
                });
            egui::CentralPanel::default().frame(frame).show(ui, |ui| {
                let height = (ui.available_height() - 81.0).max(200.0);
                self.canvas(ui, height, false);
            });
        }
        placement
    }

    fn controls(&mut self, ui: &mut Ui, bed: Dimensions, placed: &[Placed]) -> Option<Placed> {
        if self.source.is_some() {
            return self.model_controls(ui, bed, placed);
        }
        ui.heading("Imagen de origen");
        if let Some(photo) = &self.photo {
            ui.label(RichText::new(&photo.name).color(MUTED));
        } else {
            ui.label("Abre o arrastra un archivo PNG, JPG, WebP o BMP.");
        }
        let active = self.loading.is_none();
        let picker = ui.add_enabled(active, control("Elegir imagen…"));
        focus_ring(ui, &picker, 5);
        if picker.clicked() {
            self.load(ui.ctx(), || {
                rfd::FileDialog::new()
                    .add_filter("Imágenes", &["png", "jpg", "jpeg", "webp", "bmp"])
                    .pick_file()
                    .map(open_path)
                    .transpose()
            });
        }
        let label = ui.label(RichText::new("Ruta del archivo").color(MUTED));
        let path = ui
            .add(
                TextEdit::singleline(&mut self.path)
                    .desired_width(f32::INFINITY)
                    .hint_text("Pega la ruta completa de la imagen")
                    .min_size(vec2(0.0, 40.0)),
            )
            .labelled_by(label.id);
        focus_ring(ui, &path, 5);
        let enter = path.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        let open = ui.add_enabled(
            active && !self.path.trim().is_empty(),
            control("Abrir ruta"),
        );
        focus_ring(ui, &open, 5);
        if active && !self.path.trim().is_empty() && (open.clicked() || enter) {
            self.load_path(ui.ctx(), PathBuf::from(self.path.trim().trim_matches('"')));
        }
        if !active {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Esperando la imagen…");
            });
        }
        if let Some(error) = &self.error {
            ui.label(RichText::new(error).color(ERROR));
        }

        let Some(photo) = &mut self.photo else {
            return None;
        };
        ui.separator();
        ui.heading("Quitar fondo");
        ui.label(RichText::new("La cuadrícula indica las zonas transparentes.").color(MUTED));
        let tool = self.tool.get_or_insert(Tool::Color);
        ui.horizontal_wrapped(|ui| {
            for (mode, label) in [
                (Tool::Color, "Color"),
                (Tool::Erase, "Borrar"),
                (Tool::Restore, "Restaurar"),
            ] {
                let response = ui.add(
                    Button::selectable(*tool == mode, label)
                        .frame_when_inactive(true)
                        .min_size(vec2(58.0, 40.0)),
                );
                focus_ring(ui, &response, 5);
                if response.clicked() {
                    *tool = mode;
                }
            }
        });
        let tolerance = self.tolerance.get_or_insert(30);
        if *tool == Tool::Color {
            ui.label("Haz clic en un área del fondo. Puedes seleccionar varias zonas.");
            if slider(ui, tolerance, 0..=150, "Tolerancia RGB", "").changed() {
                photo.update_background(*tolerance);
            }
            if action(ui, "Quitar por las esquinas").clicked() {
                for index in [
                    0,
                    photo.width - 1,
                    photo.width * (photo.height - 1),
                    photo.pixels.len() - 1,
                ] {
                    if !photo.seeds.contains(&index) {
                        photo.seeds.push(index);
                    }
                }
                photo.update_background(*tolerance);
            }
        } else {
            ui.label("Arrastra el pincel sobre la imagen para retocar el recorte.");
            slider(
                ui,
                self.brush.get_or_insert(18.0),
                2.0..=96.0,
                "Radio del pincel",
                " px",
            );
        }
        if action(ui, "Restablecer recorte").clicked() {
            photo.seeds.clear();
            photo.retouch.fill(None);
            photo.update_background(*tolerance);
            self.error = None;
        }
        ui.separator();
        if primary(ui, "Configurar llavero").clicked() {
            let mask = photo.mask();
            if let Some([x, y, _, _]) = mask.bounds()
                && let Some(cropped) = mask.cropped()
            {
                let (largest, islands) = cropped.largest_component();
                self.source_origin = [x, y];
                if let Some([left, top, _, _]) = largest.bounds() {
                    self.largest_origin = [x + left, y + top];
                }
                self.largest = largest.cropped();
                self.largest_only &= islands > 1;
                self.source = Some(cropped);
                self.islands = islands;
                self.rebuild();
                self.error = None;
            } else {
                self.error = Some(
                    "El recorte está vacío. Restaura parte de la imagen para continuar.".into(),
                );
            }
        }
        None
    }

    fn model_controls(
        &mut self,
        ui: &mut Ui,
        bed: Dimensions,
        placed: &[Placed],
    ) -> Option<Placed> {
        ui.heading("Dimensiones de la pieza");
        let previous = self.settings;
        let mut changed_mask = false;
        if self.islands > 1 {
            let choice = ui.checkbox(&mut self.largest_only, "Usar solo la región más grande");
            focus_ring(ui, &choice, 5);
            changed_mask = choice.changed();
        }
        let s = &mut self.settings;
        slider(
            ui,
            &mut s.size,
            5.0..=150.0,
            "Lado mayor de la silueta",
            " mm",
        );
        slider(ui, &mut s.thickness, 0.6..=30.0, "Grosor", " mm");
        slider(ui, &mut s.border, 0.0..=8.0, "Borde exterior", " mm");
        let mirror = ui.checkbox(&mut s.mirror, "Espejo horizontal");
        focus_ring(ui, &mirror, 5);
        ui.separator();
        ui.heading("Agujero para la argolla");
        let response = egui::ComboBox::from_label("Ubicación")
            .selected_text(match s.hole {
                Hole::None => "Sin agujero",
                Hole::Inside => "En la pieza",
                Hole::Tab => "Pestaña exterior",
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut s.hole, Hole::None, "Sin agujero");
                ui.selectable_value(&mut s.hole, Hole::Inside, "En la pieza");
                ui.selectable_value(&mut s.hole, Hole::Tab, "Pestaña exterior");
            });
        focus_ring(ui, &response.response, 5);
        if s.hole != Hole::None {
            slider(ui, &mut s.diameter, 2.0..=12.0, "Diámetro", " mm");
            slider(ui, &mut s.rim, 0.8..=5.0, "Material alrededor", " mm");
        }
        match s.hole {
            Hole::None => {}
            Hole::Inside => {
                slider(ui, &mut s.position[0], 0.0..=100.0, "Posición X", " %");
                slider(ui, &mut s.position[1], 0.0..=100.0, "Posición Y", " %");
            }
            Hole::Tab => {
                let response = egui::ComboBox::from_label("Lado de la pestaña")
                    .selected_text(s.side.label())
                    .show_ui(ui, |ui| {
                        for side in Side::ALL {
                            ui.selectable_value(&mut s.side, side, side.label());
                        }
                    });
                focus_ring(ui, &response.response, 5);
                slider(
                    ui,
                    &mut s.tab_position,
                    0.0..=100.0,
                    "Posición en el lado",
                    " %",
                );
            }
        }
        if self.settings != previous || changed_mask {
            self.rebuild();
            ui.ctx().request_repaint();
        }
        ui.separator();
        let mut origin = None;
        if let Some(result) = &self.preview {
            let [x, y, z] = result
                .solid
                .size
                .map(|value| number((value * 100.0).round() / 100.0));
            ui.label(format!("Medida final: {x} × {y} × {z} mm"));
            if let Some(issue) = result.issue {
                ui.label(RichText::new(issue).color(ERROR));
            } else {
                origin = available_position(result.solid.size, bed, placed);
                if origin.is_none() {
                    ui.label(RichText::new("No hay espacio en la cama para esta pieza. Reduce sus medidas o libera espacio.").color(ERROR));
                }
            }
        } else {
            ui.label(
                RichText::new("El recorte es demasiado fino a este tamaño. Aumenta el lado mayor.")
                    .color(ERROR),
            );
        }
        let confirm = ui.add_enabled(origin.is_some(), primary_control("Colocar en la cama"));
        focus_ring(ui, &confirm, 5);
        if confirm.clicked() {
            let generated = self.preview.take()?;
            let photo = self.photo.as_ref()?;
            let (mask, [x0, y0]) = if self.largest_only {
                (self.largest.as_ref()?, self.largest_origin)
            } else {
                (self.source.as_ref()?, self.source_origin)
            };
            let artwork = generated.artwork(mask, self.settings.mirror, |x, y| {
                photo.pixels[(y0 + y) * photo.width + x0 + x]
            });
            let texture = ui.ctx().load_texture(
                "Estampa",
                egui::ColorImage::from_rgba_unmultiplied(
                    [
                        artwork.image.width() as usize,
                        artwork.image.height() as usize,
                    ],
                    artwork.image.as_raw(),
                ),
                egui::TextureOptions::LINEAR,
            );
            return Some(Placed {
                design: Arc::new(Design {
                    name: photo.name.clone(),
                    solid: generated.solid,
                    artwork,
                    texture,
                }),
                origin: origin?,
                turns: 0,
            });
        }
        if action(ui, "Volver al recorte").clicked() {
            self.source = None;
            self.preview = None;
            ui.ctx().request_repaint();
        }
        None
    }

    fn rebuild(&mut self) {
        let mask = if self.largest_only {
            &self.largest
        } else {
            &self.source
        };
        self.preview = mask
            .as_ref()
            .and_then(|source| generate(source, self.settings));
    }

    fn canvas(&mut self, ui: &mut Ui, height: f32, narrow: bool) {
        if self.source.is_some() {
            ui.horizontal_wrapped(|ui| {
                for (view, text) in [(View::Orbit, "Orbital"), (View::Top, "Superior")] {
                    let response = ui.add(
                        Button::selectable(self.camera.view() == view, text)
                            .frame_when_inactive(true)
                            .min_size(vec2(70.0, 40.0)),
                    );
                    focus_ring(ui, &response, 5);
                    if response.clicked() {
                        self.camera.set_view(view);
                    }
                }
                if action(ui, "Encuadrar").clicked() {
                    self.camera.fit();
                }
            });
            let (response, painter) =
                ui.allocate_painter(vec2(ui.available_width(), height), Sense::click_and_drag());
            let rect = response.rect;
            painter.rect(
                rect,
                8,
                SURFACE,
                Stroke::new(1.0, BORDER),
                StrokeKind::Inside,
            );
            response.widget_info(|| {
                WidgetInfo::labeled(egui::Role::Pane, true, "Vista previa 3D del llavero")
            });
            self.camera.interact(ui, &response, narrow);
            if let Some(model) = &self.preview {
                self.camera.paint_preview(
                    &painter.with_clip_rect(rect.shrink(2.0)),
                    rect,
                    &model.solid,
                );
            }
            focus_ring(ui, &response, 8);
            ui.label(RichText::new("Arrastra o usa las flechas para girar la pieza.").color(MUTED));
            return;
        }

        let Some(photo) = &mut self.photo else {
            let (_, painter) = ui.allocate_painter(
                vec2(ui.available_width(), height.min(420.0)),
                Sense::hover(),
            );
            let rect = painter.clip_rect();
            painter.rect(
                rect,
                8,
                SURFACE,
                Stroke::new(1.0, BORDER),
                StrokeKind::Inside,
            );
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                "Arrastra una imagen aquí",
                egui::FontId::proportional(17.0),
                MUTED,
            );
            return;
        };
        let (outer, painter) =
            ui.allocate_painter(vec2(ui.available_width(), height), Sense::hover());
        painter.rect(
            outer.rect,
            8,
            SURFACE,
            Stroke::new(1.0, BORDER),
            StrokeKind::Inside,
        );
        let available = outer.rect.shrink(14.0);
        let scale =
            (available.width() / photo.width as f32).min(available.height() / photo.height as f32);
        let rect = Rect::from_center_size(
            available.center(),
            vec2(photo.width as f32, photo.height as f32) * scale,
        );
        let response = ui.interact(rect, ui.scope_id().with("recorte"), Sense::click_and_drag());
        response.widget_info(|| WidgetInfo::labeled(egui::Role::Pane, true, "Recorte de imagen. Usa las flechas para mover el cursor y Espacio para aplicar la herramienta."));
        let tool = self.tool.unwrap_or(Tool::Color);
        let brush = self.brush.unwrap_or(18.0);
        let selection = self
            .selection
            .get_or_insert_with(|| egui::pos2(photo.width as f32 / 2.0, photo.height as f32 / 2.0));
        let pointer_action = response.clicked_by(egui::PointerButton::Primary)
            || (response.dragged_by(egui::PointerButton::Primary) && tool != Tool::Color);
        let pointer = response.interact_pointer_pos().filter(|_| pointer_action);
        if let Some(position) = pointer {
            response.request_focus();
            *selection = ((position - rect.min) / scale).to_pos2();
        }
        let keyboard_action = response.has_focus()
            && ui.input_mut(|input| {
                use egui::{Key, Modifiers};
                let step = (3.0 / scale).max(1.0);
                for (key, direction) in [
                    (Key::ArrowLeft, vec2(-1.0, 0.0)),
                    (Key::ArrowRight, vec2(1.0, 0.0)),
                    (Key::ArrowUp, vec2(0.0, -1.0)),
                    (Key::ArrowDown, vec2(0.0, 1.0)),
                ] {
                    if input.consume_key(Modifiers::NONE, key) {
                        *selection += direction * step;
                    }
                }
                input.consume_key(Modifiers::NONE, Key::Space)
                    || input.consume_key(Modifiers::NONE, Key::Enter)
            });
        selection.x = selection.x.clamp(0.0, photo.width as f32 - 1.0);
        selection.y = selection.y.clamp(0.0, photo.height as f32 - 1.0);
        if keyboard_action || pointer.is_some() {
            if tool == Tool::Color {
                let index = selection.y as usize * photo.width + selection.x as usize;
                if !photo.seeds.contains(&index) && photo.pixels[index][3] >= 96 {
                    photo.seeds.push(index);
                    photo.update_background(self.tolerance.unwrap_or(30));
                }
            } else {
                photo.brush(
                    self.brush_previous.unwrap_or(*selection),
                    *selection,
                    brush,
                    tool == Tool::Restore,
                );
                self.brush_previous = response.dragged().then_some(*selection);
            }
        }
        if !response.dragged() {
            self.brush_previous = None;
        }
        checkerboard(&painter, rect);
        photo.refresh_texture(ui.ctx());
        if let Some(texture) = &photo.texture {
            painter.image(
                texture.id(),
                rect,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        let hover = response.hover_pos();
        if response.has_focus() || (tool != Tool::Color && hover.is_some()) {
            let cursor = hover.unwrap_or(rect.min + selection.to_vec2() * scale);
            let radius = if tool == Tool::Color {
                5.0
            } else {
                brush * scale
            };
            let overlay = painter.with_clip_rect(rect);
            overlay.circle_stroke(cursor, radius, Stroke::new(3.0, SURFACE));
            overlay.circle_stroke(cursor, radius, Stroke::new(1.5, AMBER));
        }
        focus_ring(ui, &response, 2);
        response.on_hover_and_drag_cursor(egui::CursorIcon::Crosshair);
        ui.label(
            RichText::new("Usa el ratón o las flechas y Espacio para retocar el recorte.")
                .color(MUTED),
        );
    }
}

fn open_path(path: PathBuf) -> Result<Photo, String> {
    #[cfg(target_os = "linux")]
    let path = resolve_wsl_path(path)?;

    let name = path
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or("Llavero")
        .to_owned();
    let file = std::fs::File::open(&path).map_err(|error| match error.kind() {
        ErrorKind::NotFound => format!(
            "No se encontró la imagen en «{}». Comprueba la ruta completa, incluida la extensión.",
            path.display()
        ),
        ErrorKind::PermissionDenied => {
            format!("No tienes permiso para leer «{}».", path.display())
        }
        _ => format!("No se pudo abrir el archivo: {error}"),
    })?;
    Photo::decode(BufReader::new(file), name)
}

#[cfg(target_os = "linux")]
pub(crate) fn resolve_wsl_path(path: PathBuf) -> Result<PathBuf, String> {
    let Some(text) = path.to_str() else {
        return Ok(path);
    };
    let windows_drive = matches!(
        text.as_bytes(),
        [drive, b':', b'\\' | b'/', ..] if drive.is_ascii_alphabetic()
    );
    if !windows_drive || std::env::var_os("WSL_DISTRO_NAME").is_none() {
        return Ok(path);
    }

    let output = std::process::Command::new("wslpath")
        .arg("-u")
        .arg(text.replace('\\', "/"))
        .output();
    if let Ok(output) = output
        && output.status.success()
        && let Ok(translated) = std::str::from_utf8(&output.stdout)
    {
        let translated = PathBuf::from(translated.trim_end_matches(['\n', '\r']));
        if translated.is_absolute() {
            return Ok(translated);
        }
    }
    Err(format!(
        "WSL no pudo convertir «{text}». Usa la ruta de Ubuntu, por ejemplo /mnt/c/Users/…"
    ))
}

fn checkerboard(painter: &egui::Painter, rect: Rect) {
    let cell = 14.0;
    let painter = painter.with_clip_rect(rect);
    painter.rect_filled(rect, 0, Color32::from_rgb(51, 54, 52));
    for y in 0..(rect.height() / cell).ceil() as usize {
        for x in (y % 2..(rect.width() / cell).ceil() as usize).step_by(2) {
            let corner = rect.min + vec2(x as f32 * cell, y as f32 * cell);
            painter.rect_filled(
                Rect::from_min_size(corner, Vec2::splat(cell)),
                0,
                Color32::from_rgb(66, 70, 67),
            );
        }
    }
}

fn control(text: &str) -> Button<'_> {
    Button::new(text).min_size(vec2(0.0, 40.0))
}

fn primary_control(text: &str) -> Button<'_> {
    control(text)
        .fill(Color32::from_rgb(106, 74, 39))
        .stroke(Stroke::new(1.0, AMBER))
}

fn action(ui: &mut Ui, text: &str) -> egui::Response {
    let response = ui.add(control(text));
    focus_ring(ui, &response, 5);
    response
}

fn primary(ui: &mut Ui, text: &str) -> egui::Response {
    let response = ui.add(primary_control(text));
    focus_ring(ui, &response, 5);
    response
}

fn slider<T: egui::emath::Numeric>(
    ui: &mut Ui,
    value: &mut T,
    range: std::ops::RangeInclusive<T>,
    label: &str,
    suffix: &str,
) -> egui::Response {
    let label = ui.label(label);
    let response = ui
        .add(
            egui::Slider::new(value, range)
                .suffix(suffix)
                .custom_formatter(|value, _| {
                    let value = format!("{value:.2}");
                    value
                        .trim_end_matches('0')
                        .trim_end_matches('.')
                        .replace('.', ",")
                })
                .custom_parser(|text| {
                    text.replace(',', ".")
                        .parse::<f64>()
                        .ok()
                        .filter(|value| value.is_finite())
                })
                .max_decimals(2),
        )
        .labelled_by(label.id);
    focus_ring(ui, &response, 5);
    response
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn connected_removal_preserves_a_matching_color_behind_the_subject() {
        let red = image::Rgba([166, 40, 35, 255]);
        let white = image::Rgba([250, 250, 250, 255]);
        let transparent = image::Rgba([0, 0, 0, 0]);
        let image = image::RgbaImage::from_fn(7, 7, |x, y| match (x, y) {
            (3, 3) => white,
            (2..=4, 2..=4) => red,
            (6, 6) => transparent,
            _ => white,
        });
        let mut data = Cursor::new(Vec::new());
        image.write_to(&mut data, image::ImageFormat::Png).unwrap();
        data.set_position(0);
        let mut photo = Photo::decode(data, "muestra".into()).unwrap();
        assert!(!photo.is_foreground(48), "preserve PNG transparency");
        photo.seeds.push(0);
        photo.update_background(20);
        assert!(!photo.is_foreground(0));
        assert!(photo.is_foreground(24));
        photo.brush(egui::pos2(3.0, 3.0), egui::pos2(3.0, 3.0), 0.2, false);
        assert!(!photo.is_foreground(24));
        photo.brush(egui::pos2(3.0, 3.0), egui::pos2(3.0, 3.0), 0.2, true);
        assert!(photo.is_foreground(24));
    }
}
