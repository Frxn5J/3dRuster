use eframe::egui::{
    self, Button, Color32, Context, FontId, Frame, Response, RichText, ScrollArea, Sense, Stroke,
    StrokeKind, TextEdit, Ui, WidgetInfo, vec2,
};

use crate::{
    bed::{
        AMBER, Camera, DIMENSION_RANGE, Dimensions, Placed, SURFACE, Scene, View, arrow_delta,
        available_position, position_is_free, rotated_size,
    },
    editor::Editor,
    orca::{self, Library},
    transfer::{Sheet, Transfer},
};

pub(crate) const BACKGROUND: Color32 = Color32::from_rgb(27, 29, 29);
pub(crate) const PANEL: Color32 = Color32::from_rgb(35, 38, 37);
pub(crate) const BORDER: Color32 = Color32::from_rgb(60, 63, 60);
const CONTROL_BORDER: Color32 = Color32::from_rgb(151, 153, 145);
const TEXT: Color32 = Color32::from_rgb(245, 242, 233);
pub(crate) const MUTED: Color32 = Color32::from_rgb(181, 183, 174);
pub(crate) const ERROR: Color32 = Color32::from_rgb(255, 171, 155);
const STORAGE_KEY: &str = "bed-dimensions";

pub struct Ruster {
    dimensions: Dimensions,
    fields: [String; 3],
    camera: Camera,
    show_volume: bool,
    editor: Option<Editor>,
    models: Vec<Placed>,
    selected: Option<usize>,
    drag: Option<BedDrag>,
    placement_error: Option<&'static str>,
    transfer_open: bool,
    transfer: Transfer,
    orca: Library,
    orca_filter: String,
    orca_choice: Option<String>,
}

struct BedDrag {
    index: usize,
    origin: [f32; 2],
    anchor: [f32; 2],
}

impl Ruster {
    pub fn new(context: &eframe::CreationContext<'_>) -> Self {
        configure_style(&context.egui_ctx);
        let orca = orca::load();
        let active = orca
            .active()
            .map(|printer| (printer.name.clone(), printer.bed));
        // Measures saved in an earlier session win; on first launch use the printer
        // that is active in OrcaSlicer.
        let dimensions = context
            .storage
            .and_then(|storage| eframe::get_value::<Dimensions>(storage, STORAGE_KEY))
            .filter(|dimensions| dimensions.is_valid())
            .or_else(|| active.as_ref().map(|(_, bed)| Dimensions(*bed)))
            .unwrap_or_default();
        let orca_choice = active
            .filter(|(_, bed)| *bed == dimensions.0)
            .map(|(name, _)| name);
        Self {
            dimensions,
            fields: dimensions.0.map(number),
            camera: Camera::default(),
            show_volume: true,
            editor: None,
            models: Vec::new(),
            selected: None,
            drag: None,
            placement_error: None,
            transfer_open: false,
            transfer: Transfer::default(),
            orca,
            orca_filter: String::new(),
            orca_choice,
        }
    }

    fn use_printer(&mut self, name: String, bed: [f32; 3]) {
        self.orca_choice = Some(name);
        self.dimensions = Dimensions(bed);
        self.fields = bed.map(number);
        self.camera.fit();
    }

    fn orca_printers(&mut self, ui: &mut Ui) {
        ui.label(RichText::new("Impresora de OrcaSlicer").strong());
        if self.orca.printers.is_empty() {
            let note = if self.orca.folder.is_some() {
                "No se encontraron impresoras en la configuración de OrcaSlicer."
            } else {
                "No se encontró OrcaSlicer en este equipo."
            };
            ui.label(RichText::new(note).color(MUTED));
        } else {
            // The choice only counts while the measures still match it.
            let chosen = self
                .orca_choice
                .as_deref()
                .and_then(|name| self.orca.find(name))
                .filter(|printer| printer.bed == self.dimensions.0)
                .map(|printer| printer.name.as_str());
            let mut picked = None;
            ui.scope(|ui| {
                ui.spacing_mut().interact_size.y = 44.0;
                let combo = egui::ComboBox::from_id_salt("orca-printer")
                    .selected_text(chosen.unwrap_or("Elegir impresora…"))
                    .width(ui.available_width())
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .show_ui(ui, |ui| {
                        ui.add(
                            TextEdit::singleline(&mut self.orca_filter)
                                .hint_text("Buscar…")
                                .desired_width(f32::INFINITY),
                        );
                        let needle = self.orca_filter.to_lowercase();
                        ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                            for printer in self
                                .orca
                                .printers
                                .iter()
                                .filter(|printer| printer.name.to_lowercase().contains(&needle))
                            {
                                let [x, y, z] = printer.bed.map(number);
                                let label = format!("{} · {x} × {y} × {z}", printer.name);
                                let current = Some(printer.name.as_str()) == chosen;
                                if ui.selectable_label(current, label).clicked() {
                                    picked = Some((printer.name.clone(), printer.bed));
                                    ui.close();
                                }
                            }
                        });
                    });
                focus_ring(ui, &combo.response, 5);
            });
            if let Some((name, bed)) = picked {
                self.use_printer(name, bed);
                self.orca_filter.clear();
            }
            if let Some(active) = self
                .orca
                .active()
                .filter(|printer| printer.bed != self.dimensions.0)
            {
                let (name, bed) = (active.name.clone(), active.bed);
                let button = ui.add(
                    Button::new(format!("Usar la activa: {name}"))
                        .min_size(vec2(ui.available_width(), 44.0)),
                );
                focus_ring(ui, &button, 5);
                if button.clicked() {
                    self.use_printer(name, bed);
                }
            }
        }
        if !self.orca.unreadable.is_empty() {
            ui.label(
                RichText::new(format!(
                    "No se pudo leer: {}. Puede ser de otra versión de OrcaSlicer.",
                    self.orca.unreadable.join(", ")
                ))
                .color(ERROR),
            );
        }
    }

    fn workspace(&mut self, ui: &mut Ui, stacked: bool) {
        ui.heading(RichText::new("Cama de impresión").size(if stacked { 27.0 } else { 34.0 }));
        ui.label(RichText::new("Vista del área y del volumen de impresión").color(MUTED));
        ui.add_space(9.0);

        ui.horizontal_wrapped(|ui| {
            let import = ui.add(primary_button("Crear llavero").min_size(vec2(110.0, 44.0)));
            focus_ring(ui, &import, 5);
            if import.clicked() {
                self.editor = Some(Editor::default());
                ui.ctx().request_repaint();
            }
            for (view, label) in [(View::Orbit, "Orbital"), (View::Top, "Superior")] {
                let response = ui.add(
                    Button::selectable(self.camera.view() == view, label)
                        .frame_when_inactive(true)
                        .min_size(vec2(72.0, 44.0)),
                );
                focus_ring(ui, &response, 5);
                if response.clicked() {
                    self.camera.set_view(view);
                }
            }
            for (label, description, factor) in [("−", "Alejar", 0.8), ("+", "Acercar", 1.25)] {
                let response =
                    ui.add(Button::new(RichText::new(label).size(19.0)).min_size(vec2(44.0, 44.0)));
                response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, description));
                focus_ring(ui, &response, 5);
                if response.on_hover_text(description).clicked() {
                    self.camera.zoom_by(factor);
                }
            }
            let response = ui.add(Button::new("Encuadrar").min_size(vec2(87.0, 44.0)));
            focus_ring(ui, &response, 5);
            if response.clicked() {
                self.camera.fit();
            }
            let transfer = ui.add(
                Button::selectable(self.transfer_open, "Hoja de transfer")
                    .frame_when_inactive(true)
                    .min_size(vec2(115.0, 44.0)),
            );
            focus_ring(ui, &transfer, 5);
            if transfer.clicked() {
                self.transfer_open = !self.transfer_open;
                if self.transfer_open {
                    self.camera.set_view(View::Top);
                    self.camera.fit();
                }
            }
        });
        ui.add_space(5.0);

        let height = if stacked {
            (ui.available_width() * 0.89).clamp(280.0, 415.0)
        } else {
            (ui.available_height() - 42.0).max(240.0)
        };
        self.viewport(ui, height, stacked);
        ui.add_space(3.0);
        let hint = if self.camera.view() == View::Top {
            "Arrastra una pieza para moverla. Las flechas mueven la pieza seleccionada 1 mm."
        } else if stacked {
            "Arrastra o usa las flechas para girar. Usa + y − para acercar y alejar."
        } else {
            "Arrastra o usa las flechas para girar. Usa la rueda para acercar o alejar."
        };
        ui.label(
            RichText::new(self.placement_error.unwrap_or(hint))
                .color(if self.placement_error.is_some() {
                    ERROR
                } else {
                    MUTED
                })
                .size(13.0),
        );
    }

    fn viewport(&mut self, ui: &mut Ui, height: f32, stacked: bool) {
        let (response, painter) =
            ui.allocate_painter(vec2(ui.available_width(), height), Sense::click_and_drag());
        response.widget_info(|| {
            WidgetInfo::labeled(
                egui::Role::Pane,
                true,
                if self.camera.view() == View::Top {
                    "Cama de impresión. Usa las flechas para mover la pieza seleccionada."
                } else {
                    "Visor 3D. Usa las flechas para girar."
                },
            )
        });
        let sheet = self
            .transfer_open
            .then(|| self.transfer.sheet(self.dimensions));
        if self.camera.view() == View::Top {
            self.camera.wheel(ui, &response, stacked);
            self.move_on_bed(ui, &response, sheet);
        } else {
            self.camera.interact(ui, &response, stacked);
        }

        let rect = response.rect;
        painter.rect(
            rect,
            8,
            SURFACE,
            Stroke::new(1.0, BORDER),
            StrokeKind::Inside,
        );
        let scene = painter.with_clip_rect(rect.shrink(2.0));
        self.camera.paint(
            &scene,
            rect,
            Scene {
                dimensions: self.dimensions,
                volume: self.show_volume,
                placed: &self.models,
                selected: self.selected,
                sheet,
            },
        );
        let label = painter.layout_no_wrap(
            match self.camera.view() {
                View::Orbit => "Vista orbital".into(),
                View::Top => "Vista superior".into(),
            },
            FontId::proportional(14.0),
            TEXT,
        );
        let origin = rect.left_top() + vec2(16.0, 15.0);
        painter.rect_filled(
            egui::Rect::from_min_size(origin, label.size()).expand2(vec2(5.0, 3.0)),
            3,
            SURFACE,
        );
        painter.galley(origin, label, TEXT);
        focus_ring(ui, &response, 8);
    }

    fn move_on_bed(&mut self, ui: &Ui, response: &Response, sheet: Option<Sheet>) {
        use egui::PointerButton::Primary;
        let point = |screen| {
            self.camera
                .bed_point(response.rect, self.dimensions, sheet, screen)
        };
        if response.clicked_by(Primary) {
            response.request_focus();
            self.placement_error = None;
            self.selected = response.interact_pointer_pos().and_then(|pos| {
                self.models
                    .iter()
                    .rposition(|model| model.contains(point(pos)))
            });
        }
        if response.drag_started_by(Primary)
            && let Some(pos) = response.interact_pointer_pos()
            && let Some(delta) = response.total_drag_delta()
        {
            let anchor = point(pos - delta);
            self.selected = self.models.iter().rposition(|model| model.contains(anchor));
            self.drag = self.selected.map(|index| BedDrag {
                index,
                origin: self.models[index].origin,
                anchor,
            });
            self.placement_error = None;
            response.request_focus();
        }
        if let Some(drag) = &self.drag {
            if let Some(pointer) = ui.input(|input| input.pointer.latest_pos()) {
                let [x, y] = point(pointer);
                let [w, h, _] = self.models[drag.index].size();
                let x = (drag.origin[0] + x - drag.anchor[0])
                    .clamp(0.0, (self.dimensions.0[0] - w).max(0.0));
                let y = (drag.origin[1] + y - drag.anchor[1])
                    .clamp(0.0, (self.dimensions.0[1] - h).max(0.0));
                self.models[drag.index].origin = [x, y];
            }
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        } else if response
            .hover_pos()
            .is_some_and(|hover| self.models.iter().any(|model| model.contains(point(hover))))
        {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
        if let Some(drag) = self.drag.take() {
            if response.dragged_by(Primary) {
                self.drag = Some(drag);
            } else {
                let candidate = self.models[drag.index].origin;
                self.models[drag.index].origin = drag.origin;
                self.place(drag.index, candidate, self.models[drag.index].turns);
            }
        }
        if response.has_focus()
            && self.drag.is_none()
            && let Some(index) = self.selected
        {
            let delta = arrow_delta(ui);
            if delta != egui::Vec2::ZERO {
                let [x, y] = self.models[index].origin;
                self.place(index, [x + delta.x, y + delta.y], self.models[index].turns);
            }
        }
    }

    fn place(&mut self, index: usize, origin: [f32; 2], turns: u8) {
        let size = rotated_size(self.models[index].design.solid.size, turns);
        if position_is_free(origin, size, self.dimensions, &self.models, Some(index)) {
            self.models[index].origin = origin;
            self.models[index].turns = turns;
            self.placement_error = None;
        } else {
            self.placement_error =
                Some("La pieza debe caber en la cama y quedar a 2 mm de las demás.");
        }
    }

    fn settings(&mut self, ui: &mut Ui) {
        let previous = self.dimensions;
        Frame::new()
            .fill(PANEL)
            .stroke(Stroke::new(1.0, BORDER))
            .corner_radius(8)
            .inner_margin(19)
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.heading(RichText::new("Dimensiones").size(23.0));
                ui.label(RichText::new("Introduce las medidas de tu impresora.").color(MUTED));
                ui.add_space(13.0);
                self.orca_printers(ui);
                ui.add_space(13.0);
                ui.separator();
                ui.add_space(8.0);

                for (index, title) in ["Ancho (X)", "Fondo (Y)", "Altura útil (Z)"]
                    .into_iter()
                    .enumerate()
                {
                    let label = ui
                        .horizontal(|ui| {
                            let label = ui.label(RichText::new(title).strong());
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.label(RichText::new("mm").color(MUTED).monospace());
                                },
                            );
                            label
                        })
                        .inner;
                    let response = ui
                        .add(
                            TextEdit::singleline(&mut self.fields[index])
                                .id_salt(("dimension", index))
                                .font(FontId::monospace(17.0))
                                .desired_width(f32::INFINITY)
                                .align(egui::Align2::LEFT_CENTER)
                                .min_size(vec2(0.0, 44.0))
                                .char_limit(16)
                                .margin(egui::Margin::symmetric(11, 5)),
                        )
                        .labelled_by(label.id);

                    if let Some(value) = parse_dimension(&self.fields[index]) {
                        self.dimensions.0[index] = value;
                        focus_ring(ui, &response, 5);
                        if response.lost_focus() {
                            self.fields[index] = number(value);
                        }
                    } else {
                        let stroke =
                            Stroke::new(if response.has_focus() { 2.0 } else { 1.0 }, ERROR);
                        ui.painter()
                            .rect_stroke(response.rect, 5, stroke, StrokeKind::Inside);
                        ui.label(RichText::new("Escribe un número entre 1 y 2000.").color(ERROR));
                    }
                    ui.add_space(8.0);
                }

                ui.separator();
                let toggle = ui
                    .scope(|ui| {
                        ui.spacing_mut().interact_size.y = 44.0;
                        ui.checkbox(&mut self.show_volume, "Mostrar límites del volumen")
                    })
                    .inner;
                focus_ring(ui, &toggle, 5);
                if toggle.changed() {
                    ui.ctx().request_repaint();
                }
                let reset = ui.add(
                    Button::new("Restaurar medidas").min_size(vec2(ui.available_width(), 44.0)),
                );
                focus_ring(ui, &reset, 5);
                if reset.clicked() {
                    self.dimensions = Dimensions::default();
                    self.fields = self.dimensions.0.map(number);
                    self.camera.fit();
                    ui.ctx().request_repaint();
                }

                ui.add_space(8.0);
                ui.separator();
                ui.label(RichText::new("Medidas en el visor").color(MUTED));
                let [x, y, z] = self.dimensions.0.map(number);
                ui.label(RichText::new(format!("{x} × {y} × {z} mm")).monospace());
                let step = number(self.dimensions.grid_step());
                ui.label(RichText::new(format!("Cuadrícula: {step} mm entre líneas")).color(MUTED));
            });
        if previous != self.dimensions {
            ui.ctx().request_repaint();
        }
    }

    fn sidebar(&mut self, ui: &mut Ui) {
        if self.transfer_open {
            let before = self.transfer.sheet(self.dimensions);
            Frame::new()
                .fill(PANEL)
                .stroke(Stroke::new(1.0, BORDER))
                .corner_radius(8)
                .inner_margin(16)
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    self.transfer.show(ui, self.dimensions, &self.models);
                });
            if before != self.transfer.sheet(self.dimensions) {
                ui.ctx().request_repaint();
            }
            ui.add_space(12.0);
        }
        if !self.models.is_empty() {
            Frame::new()
                .fill(PANEL)
                .stroke(Stroke::new(1.0, BORDER))
                .corner_radius(8)
                .inner_margin(16)
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.heading("Llaveros en la cama");
                    for (index, model) in self.models.iter().enumerate() {
                        let text = format!("{}. {}", index + 1, model.design.name);
                        let button = ui.add(
                            Button::selectable(self.selected == Some(index), text)
                                .wrap()
                                .frame_when_inactive(true)
                                .min_size(vec2(ui.available_width(), 40.0)),
                        );
                        focus_ring(ui, &button, 5);
                        if button.clicked() {
                            self.selected = Some(index);
                            self.placement_error = None;
                            ui.ctx().request_repaint();
                        }
                    }
                    if let Some(index) = self.selected {
                        ui.separator();
                        self.selected_model(ui, index);
                    }
                });
            ui.add_space(12.0);
        }
        self.settings(ui);
    }

    fn selected_model(&mut self, ui: &mut Ui, index: usize) {
        let model = &self.models[index];
        let size = model.size();
        let [w, d, h] = size.map(|value| number((value * 100.0).round() / 100.0));
        ui.label(RichText::new(format!("{w} × {d} × {h} mm")).color(MUTED));
        if !model.fits(self.dimensions) {
            ui.label(RichText::new("Fuera del volumen de impresión").color(ERROR));
        }
        let [mut x, mut y] = model.origin;
        let turns = model.turns;
        let change_x = measurement(ui, "X", &mut x, 0.0..=2000.0);
        let change_y = measurement(ui, "Y", &mut y, 0.0..=2000.0);
        if change_x || change_y {
            self.place(index, [x, y], turns);
            ui.ctx().request_repaint();
        }
        ui.horizontal_wrapped(|ui| {
            let rotate = ui.add(action("Girar 90°"));
            focus_ring(ui, &rotate, 5);
            if rotate.clicked() {
                self.place(index, self.models[index].origin, (turns + 1) % 4);
                ui.ctx().request_repaint();
            }
            let duplicate = ui.add(action("Duplicar"));
            focus_ring(ui, &duplicate, 5);
            if duplicate.clicked() {
                if let Some(origin) =
                    available_position(self.models[index].size(), self.dimensions, &self.models)
                {
                    let mut copy = self.models[index].clone();
                    copy.origin = origin;
                    self.models.push(copy);
                    self.selected = Some(self.models.len() - 1);
                    self.placement_error = None;
                } else {
                    self.placement_error = Some("No hay espacio para otra copia en la cama.");
                }
                ui.ctx().request_repaint();
            }
        });
        let remove = ui.add(action("Quitar de la cama"));
        focus_ring(ui, &remove, 5);
        if remove.clicked() {
            self.models.remove(index);
            self.selected = self.models.len().checked_sub(1).map(|last| index.min(last));
            self.placement_error = None;
            ui.ctx().request_repaint();
        }
    }
}

impl eframe::App for Ruster {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let stacked = ui.available_width() < 790.0;
        egui::Panel::top("header")
            .frame(
                Frame::new()
                    .fill(PANEL)
                    .inner_margin(egui::Margin::symmetric(22, 12)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("3dRUSTER").size(19.0).strong());
                    ui.add_space(8.0);
                    ui.label(RichText::new("Preparación de impresión").color(MUTED));
                });
            });

        if let Some(file) = ui.input_mut(|input| {
            std::mem::take(&mut input.raw.dropped_files)
                .into_iter()
                .next()
        }) {
            self.editor
                .get_or_insert_with(Editor::default)
                .load_path(ui.ctx(), file.path().to_owned());
        }
        if let Some(editor) = &mut self.editor {
            if let Some(piece) = editor.show(ui, self.dimensions, &self.models) {
                self.models.push(piece);
                self.selected = Some(self.models.len() - 1);
                self.placement_error = None;
                self.camera.set_view(View::Top);
                self.camera.fit();
                editor.closed = true;
            }
            if editor.closed {
                self.editor = None;
                ui.ctx().request_repaint();
            }
            return;
        }

        if stacked {
            egui::CentralPanel::default()
                .frame(Frame::new().fill(BACKGROUND).inner_margin(15))
                .show(ui, |ui| {
                    ScrollArea::vertical()
                        .id_salt("bed-workspace")
                        .auto_shrink([false; 2])
                        .show(ui, |ui| {
                            self.workspace(ui, true);
                            ui.add_space(15.0);
                            self.sidebar(ui);
                        });
                });
        } else {
            let viewport_width = ui.available_width() - 312.0;
            egui::Panel::left("workspace")
                .resizable(false)
                .exact_size(viewport_width)
                .frame(Frame::new().fill(BACKGROUND).inner_margin(22))
                .show(ui, |ui| self.workspace(ui, false));
            egui::CentralPanel::default()
                .frame(Frame::new().fill(BACKGROUND).inner_margin(egui::Margin {
                    left: 0,
                    right: 22,
                    top: 22,
                    bottom: 22,
                }))
                .show(ui, |ui| {
                    ScrollArea::vertical()
                        .id_salt(("bed-sidebar", self.transfer_open))
                        .auto_shrink([false; 2])
                        .show(ui, |ui| self.sidebar(ui));
                });
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, STORAGE_KEY, &self.dimensions);
    }
}

pub(crate) fn number(value: f32) -> String {
    value.to_string().replace('.', ",")
}

pub(crate) fn action(text: &str) -> Button<'_> {
    Button::new(text).min_size(vec2(0.0, 40.0))
}

pub(crate) fn primary_button(text: &str) -> Button<'_> {
    action(text)
        .fill(Color32::from_rgb(106, 74, 39))
        .stroke(Stroke::new(1.0, AMBER))
}

pub(crate) fn measurement(
    ui: &mut Ui,
    label: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
) -> bool {
    ui.horizontal_wrapped(|ui| {
        let label = ui.label(label);
        let response = ui
            .add(
                egui::DragValue::new(value)
                    .range(range)
                    .speed(0.2)
                    .max_decimals(2)
                    .fixed_decimals(2)
                    .clamp_existing_to_range(false)
                    .update_while_editing(false)
                    .custom_formatter(|value, _| format!("{value:.2}").replace('.', ","))
                    .custom_parser(|value| {
                        value
                            .replace(',', ".")
                            .parse::<f64>()
                            .ok()
                            .filter(|value| value.is_finite())
                    })
                    .suffix(" mm"),
            )
            .labelled_by(label.id);
        focus_ring(ui, &response, 5);
        response.changed()
    })
    .inner
}

fn parse_dimension(text: &str) -> Option<f32> {
    let value = text.trim().replace(',', ".").parse::<f32>().ok()?;
    DIMENSION_RANGE.contains(&value).then_some(value)
}

pub(crate) fn focus_ring(ui: &Ui, response: &Response, radius: u8) {
    if response.has_focus() {
        ui.painter().rect_stroke(
            response.rect,
            radius,
            Stroke::new(2.0, AMBER),
            StrokeKind::Inside,
        );
    }
}

fn configure_style(ctx: &Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.style_mut_of(egui::Theme::Dark, |style| {
        let visuals = &mut style.visuals;
        visuals.override_text_color = Some(TEXT);
        visuals.weak_text_color = Some(MUTED);
        visuals.panel_fill = BACKGROUND;
        visuals.extreme_bg_color = SURFACE;
        visuals.selection.bg_fill = Color32::from_rgb(105, 76, 43);
        visuals.selection.stroke = Stroke::new(1.0, AMBER);
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
        for (widget, fill) in [
            (&mut visuals.widgets.inactive, Color32::from_rgb(42, 45, 43)),
            (&mut visuals.widgets.hovered, Color32::from_rgb(57, 60, 56)),
            (&mut visuals.widgets.active, Color32::from_rgb(70, 72, 67)),
        ] {
            widget.bg_fill = fill;
            widget.weak_bg_fill = fill;
            widget.bg_stroke = Stroke::new(1.0, CONTROL_BORDER);
            widget.fg_stroke.color = TEXT;
            widget.corner_radius = 5.into();
            widget.expansion = 0.0;
        }
        style.spacing.item_spacing = vec2(7.0, 6.0);
        style.spacing.button_padding = vec2(10.0, 5.0);
    });
}
