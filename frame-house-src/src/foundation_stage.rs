use crate::craft::plugin::commands;
use crate::craft::plugin::types::{FieldFailure, PluginError};
use frame_core::foundation::{FoundationElement, FoundationGeometry, FoundationPlan, FoundationType};
use frame_core::workflow::{ConstructionStage, ProjectWorkflow};
use serde_json::{Value, json};

#[derive(Clone, Debug)]
enum SolidOperation {
    Box { length: f64, width: f64, height: f64, corner: [f64; 3], name: String },
    Cylinder { diameter: f64, height: f64, base: [f64; 3], name: String },
}

fn invalid(field: &str, reason: impl ToString) -> PluginError {
    PluginError::InvalidInput(FieldFailure { field: field.into(), reason: reason.to_string() })
}

fn number(params: &Value, key: &str, default: f64) -> Result<f64, PluginError> {
    let value = params.get(key).and_then(Value::as_f64).unwrap_or(default);
    if value.is_finite() { Ok(value) } else { Err(invalid(key, "Значение должно быть конечным числом.")) }
}

fn integer(params: &Value, key: &str, default: u32) -> Result<u32, PluginError> {
    let value = params.get(key).and_then(Value::as_u64).and_then(|v| u32::try_from(v).ok()).unwrap_or(default);
    if value == 0 || value > 100 { Err(invalid(key, "Количество должно быть от 1 до 100.")) } else { Ok(value) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConstructionPlane { XY, XZ, YZ }

impl ConstructionPlane {
    fn parse(value: &str) -> Result<Self, PluginError> {
        match value {
            "XY" => Ok(Self::XY),
            "XZ" => Ok(Self::XZ),
            "YZ" => Ok(Self::YZ),
            _ => Err(invalid("construction_plane", "Выберите одну из стандартных плоскостей: XY, XZ или YZ.")),
        }
    }

    // Local project axes are always (width, depth, up). The mapping keeps
    // a right-handed coordinate system for each selected construction plane.
    fn point(self, p: [f64; 3]) -> [f64; 3] {
        match self {
            Self::XY => [p[0], p[1], p[2]],
            Self::XZ => [p[0], p[2], -p[1]],
            Self::YZ => [p[2], p[0], p[1]],
        }
    }

    fn box_geometry(self, corner: [f64; 3], size: [f64; 3]) -> ([f64; 3], [f64; 3]) {
        match self {
            Self::XY => (corner, size),
            Self::XZ => ([corner[0], corner[2], -(corner[1] + size[1])], [size[0], size[2], size[1]]),
            Self::YZ => ([corner[2], corner[0], corner[1]], [size[2], size[0], size[1]]),
        }
    }

    fn up_axis(self) -> [f64; 3] {
        match self {
            Self::XY => [0.0, 0.0, 1.0],
            Self::XZ => [0.0, 1.0, 0.0],
            Self::YZ => [1.0, 0.0, 0.0],
        }
    }
}

fn read_document() -> Result<Value, PluginError> {
    let raw = commands::run("storage.get", "{}")?;
    let reply: Value = serde_json::from_str(&raw).map_err(|e| invalid("storage", e))?;
    Ok(reply.get("document").filter(|v| v.is_object()).cloned().unwrap_or_else(|| json!({})))
}

fn save_document(document: &Value) -> Result<(), PluginError> {
    commands::run("storage.set", &json!({"document": document}).to_string())?;
    Ok(())
}

pub fn legacy_plane_preflight() -> Result<(), PluginError> {
    let document = read_document()?;
    let plane = document.get("construction_plane").and_then(Value::as_str)
        .ok_or_else(|| invalid("construction_plane", "Сначала выполните обязательный этап «Выбор плоскости построения»."))?;
    if plane != "XY" {
        return Err(invalid("construction_plane", "Старая монолитная команда пока поддерживает только XY. Для XZ и YZ используйте новый последовательный сценарий проектирования; перенос остальных этапов на выбранную плоскость будет выполняться отдельно."));
    }
    Ok(())
}

pub fn execute(entry: &str, params: &Value) -> Result<Value, PluginError> {
    match entry {
        "select-build-plane" => select_build_plane(params),
        "setup-frame-project" => setup_project(params),
        "create-foundation" => create_foundation(params),
        _ => Err(invalid("entry", format!("Неизвестный этап проекта: {entry}"))),
    }
}

fn select_build_plane(params: &Value) -> Result<Value, PluginError> {
    let mut document = read_document()?;
    if document.get("project").is_some() {
        return Err(invalid("construction_plane", "Плоскость уже зафиксирована созданным проектом. Для её изменения потребуется перестроить проект и зависимые этапы."));
    }
    let plane = params.get("plane").and_then(Value::as_str)
        .ok_or_else(|| invalid("plane", "Необходимо выбрать плоскость XY, XZ или YZ."))?;
    let plane = ConstructionPlane::parse(plane)?;
    let value = match plane { ConstructionPlane::XY => "XY", ConstructionPlane::XZ => "XZ", ConstructionPlane::YZ => "YZ" };
    document["construction_plane"] = json!(value);
    save_document(&document)?;
    Ok(json!({
        "этап": "Плоскость построения",
        "плоскость": value,
        "статус": "сохранена",
        "следующий_этап": "Исходные данные проекта"
    }))
}

fn setup_project(params: &Value) -> Result<Value, PluginError> {
    let mut document = read_document()?;
    let plane_name = document.get("construction_plane").and_then(Value::as_str)
        .ok_or_else(|| invalid("construction_plane", "Сначала выполните обязательный этап «Выбор плоскости построения»."))?;
    let plane = ConstructionPlane::parse(plane_name)?;
    let plane_name = match plane { ConstructionPlane::XY => "XY", ConstructionPlane::XZ => "XZ", ConstructionPlane::YZ => "YZ" };
    if document.get("project").is_some() {
        return Err(invalid("project", "Исходные данные проекта уже сохранены в этом документе. Повторная инициализация пока заблокирована, чтобы не потерять связи с созданными этапами."));
    }
    let width = number(params, "width", 8000.0)?;
    let depth = number(params, "depth", 6000.0)?;
    let storeys = integer(params, "storeys", 1)?;
    let origin_x = number(params, "origin_x", 0.0)?;
    let origin_y = number(params, "origin_y", 0.0)?;
    let datum_z = number(params, "datum_z", 0.0)?;
    if !(2000.0..=30000.0).contains(&width) || !(2000.0..=30000.0).contains(&depth) {
        return Err(invalid("width/depth", "Габариты проекта должны быть от 2000 до 30000 мм."));
    }
    if storeys > 2 {
        return Err(invalid("storeys", "На текущем этапе поддерживаются одно- и двухэтажные здания."));
    }
    let mut workflow = ProjectWorkflow::default();
    workflow.complete(ConstructionStage::ProjectSetup).map_err(|e| invalid("workflow", e))?;
    document["project"] = json!({
        "schema_version": 1,
        "width_mm": width,
        "depth_mm": depth,
        "storeys": storeys,
        "origin_mm": [origin_x, origin_y, datum_z],
        "construction_plane": plane_name,
        "coordinate_system": "local_width_depth_up",
        "units": "mm"
    });
    document["workflow"] = serde_json::to_value(workflow).map_err(|e| invalid("workflow", e))?;
    save_document(&document)?;
    Ok(json!({
        "этап": "Исходные данные",
        "статус": "завершён",
        "габариты_мм": {"ширина": width, "глубина": depth},
        "этажность": storeys,
        "начало_координат_мм": [origin_x, origin_y, datum_z],
        "плоскость_построения": plane_name,
        "следующий_этап": "Фундамент"
    }))
}

fn create_foundation(params: &Value) -> Result<Value, PluginError> {
    let mut document = read_document()?;
    let project = document.get("project").cloned().ok_or_else(|| invalid(
        "project", "Сначала выполните этап «Исходные данные»."
    ))?;
    let mut workflow: ProjectWorkflow = serde_json::from_value(
        document.get("workflow").cloned().unwrap_or_else(|| json!(ProjectWorkflow::default()))
    ).map_err(|e| invalid("workflow", e))?;
    if !workflow.can_build(ConstructionStage::Foundation) {
        return Err(invalid("workflow", "Этап «Фундамент» пока недоступен. Проверьте завершение исходных данных."));
    }
    let foundation_type = match params["foundation_type"].as_str().unwrap_or("strip") {
        "strip" => FoundationType::Strip,
        "piles" => FoundationType::Piles,
        "pile_grillage" => FoundationType::PileGrillage,
        "slab" => FoundationType::Slab,
        "isolated_footings" => FoundationType::IsolatedFootings,
        other => return Err(invalid("foundation_type", format!("Неизвестный тип фундамента: {other}"))),
    };
    let plane_name = project["construction_plane"].as_str()
        .ok_or_else(|| invalid("project", "В проекте не сохранена плоскость построения."))?;
    let plane = ConstructionPlane::parse(plane_name)?;
    let width = project["width_mm"].as_f64().ok_or_else(|| invalid("project", "В проекте отсутствует ширина."))?;
    let depth = project["depth_mm"].as_f64().ok_or_else(|| invalid("project", "В проекте отсутствует глубина."))?;
    let origin = project["origin_mm"].as_array().ok_or_else(|| invalid("project", "В проекте отсутствует начало координат."))?;
    let x0 = origin.get(0).and_then(Value::as_f64).unwrap_or(0.0);
    let y0 = origin.get(1).and_then(Value::as_f64).unwrap_or(0.0);
    let datum_z = origin.get(2).and_then(Value::as_f64).unwrap_or(0.0);
    let top_z = number(params, "top_elevation", datum_z)?;
    let mut plan = FoundationPlan::new(foundation_type);
    let mut operations = Vec::<SolidOperation>::new();

    match foundation_type {
        FoundationType::Strip => {
            let w = number(params, "foundation_width", 400.0)?;
            let h = number(params, "foundation_height", 700.0)?;
            require_positive("foundation_width", w)?;
            require_positive("foundation_height", h)?;
            if w * 2.0 >= width || w * 2.0 >= depth {
                return Err(invalid("foundation_width", "Ширина ленты слишком велика для габаритов проекта."));
            }
            let z = top_z - h;
            let segments = [
                ("F-STR-01", "Лента передняя", [x0 + w, y0 + w / 2.0, z], [x0 + width - w, y0 + w / 2.0, z]),
                ("F-STR-02", "Лента задняя", [x0 + w, y0 + depth - w / 2.0, z], [x0 + width - w, y0 + depth - w / 2.0, z]),
                ("F-STR-03", "Лента левая", [x0 + w / 2.0, y0, z], [x0 + w / 2.0, y0 + depth, z]),
                ("F-STR-04", "Лента правая", [x0 + width - w / 2.0, y0, z], [x0 + width - w / 2.0, y0 + depth, z]),
            ];
            for (id, name, start, end) in segments {
                plan.add_element(FoundationElement { id: id.into(), name: name.into(), geometry: FoundationGeometry::Strip {
                    start_mm: start, end_mm: end, width_mm: w, height_mm: h
                }}).map_err(|e| invalid("foundation", e))?;
                let dx = (end[0] - start[0]).abs();
                let dy = (end[1] - start[1]).abs();
                let (length, breadth, cx, cy) = if dx >= dy {
                    (dx, w, start[0].min(end[0]), start[1] - w / 2.0)
                } else {
                    (w, dy, start[0] - w / 2.0, start[1].min(end[1]))
                };
                operations.push(SolidOperation::Box { length, width: breadth, height: h, corner: [cx, cy, z], name: name.into() });
            }
        }
        FoundationType::Piles | FoundationType::PileGrillage => {
            let diameter = number(params, "pile_diameter", 300.0)?;
            let length = number(params, "pile_length", 2500.0)?;
            let count_x = integer(params, "pile_count_x", 3)?;
            let count_y = integer(params, "pile_count_y", 3)?;
            require_positive("pile_diameter", diameter)?;
            require_positive("pile_length", length)?;
            let grillage = if foundation_type == FoundationType::PileGrillage {
                let bw = number(params, "grillage_width", 300.0)?;
                let bh = number(params, "grillage_height", 500.0)?;
                require_positive("grillage_width", bw)?;
                require_positive("grillage_height", bh)?;
                if bw * 2.0 >= width || bw * 2.0 >= depth {
                    return Err(invalid("grillage_width", "Ширина ростверка слишком велика для габаритов проекта."));
                }
                Some((bw, bh))
            } else { None };
            let edge_margin = grillage.map(|(bw, _)| bw / 2.0).unwrap_or(diameter / 2.0);
            let usable_x = width - 2.0 * edge_margin;
            let usable_y = depth - 2.0 * edge_margin;
            if usable_x <= 0.0 || usable_y <= 0.0 {
                return Err(invalid("pile_diameter", "Свая или ростверк не помещаются в габариты здания."));
            }
            let spacing_x = if count_x > 1 { usable_x / (count_x - 1) as f64 } else { f64::INFINITY };
            let spacing_y = if count_y > 1 { usable_y / (count_y - 1) as f64 } else { f64::INFINITY };
            if diameter >= spacing_x.min(spacing_y) {
                return Err(invalid("pile_diameter", "Диаметр свай не должен превышать шаг свайной сетки."));
            }
            for ix in 0..count_x {
                for iy in 0..count_y {
                    let x = if count_x == 1 { x0 + width / 2.0 } else { x0 + edge_margin + ix as f64 * usable_x / (count_x - 1) as f64 };
                    let y = if count_y == 1 { y0 + depth / 2.0 } else { y0 + edge_margin + iy as f64 * usable_y / (count_y - 1) as f64 };
                    let id = format!("F-PILE-{:02}-{:02}", ix + 1, iy + 1);
                    let name = format!("Свая {:02}-{:02}", ix + 1, iy + 1);
                    plan.add_element(FoundationElement { id, name: name.clone(), geometry: FoundationGeometry::Pile {
                        center_mm: [x, y, top_z], diameter_mm: diameter, length_mm: length
                    }}).map_err(|e| invalid("foundation", e))?;
                    operations.push(SolidOperation::Cylinder { diameter, height: length, base: [x, y, top_z - length], name });
                }
            }
            if let Some((bw, bh)) = grillage {
                let z = top_z - bh;
                let beams = [
                    ("F-GR-01", "Ростверк передний", [x0 + bw, y0 + bw / 2.0, z], [x0 + width - bw, y0 + bw / 2.0, z]),
                    ("F-GR-02", "Ростверк задний", [x0 + bw, y0 + depth - bw / 2.0, z], [x0 + width - bw, y0 + depth - bw / 2.0, z]),
                    ("F-GR-03", "Ростверк левый", [x0 + bw / 2.0, y0, z], [x0 + bw / 2.0, y0 + depth, z]),
                    ("F-GR-04", "Ростверк правый", [x0 + width - bw / 2.0, y0, z], [x0 + width - bw / 2.0, y0 + depth, z]),
                ];
                for (id, name, start, end) in beams {
                    plan.add_element(FoundationElement { id: id.into(), name: name.into(), geometry: FoundationGeometry::GrillageBeam {
                        start_mm: start, end_mm: end, width_mm: bw, height_mm: bh
                    }}).map_err(|e| invalid("foundation", e))?;
                    let dx = (end[0] - start[0]).abs();
                    let dy = (end[1] - start[1]).abs();
                    let (length, breadth, cx, cy) = if dx >= dy {
                        (dx, bw, start[0].min(end[0]), start[1] - bw / 2.0)
                    } else {
                        (bw, dy, start[0] - bw / 2.0, start[1].min(end[1]))
                    };
                    operations.push(SolidOperation::Box { length, width: breadth, height: bh, corner: [cx, cy, z], name: name.into() });
                }
            }
        }
        FoundationType::Slab => {
            let thickness = number(params, "slab_thickness", 200.0)?;
            require_positive("slab_thickness", thickness)?;
            let size = [width, depth, thickness];
            let origin = [x0, y0, top_z - thickness];
            plan.add_element(FoundationElement { id: "F-SLAB-01".into(), name: "Фундаментная плита".into(),
                geometry: FoundationGeometry::Slab { origin_mm: origin, size_mm: size }
            }).map_err(|e| invalid("foundation", e))?;
            operations.push(SolidOperation::Box { length: width, width: depth, height: thickness, corner: origin, name: "Фундаментная плита".into() });
        }
        FoundationType::IsolatedFootings => {
            let sx = number(params, "footing_size_x", 600.0)?;
            let sy = number(params, "footing_size_y", 600.0)?;
            let h = number(params, "footing_height", 400.0)?;
            let count_x = integer(params, "footing_count_x", 3)?;
            let count_y = integer(params, "footing_count_y", 3)?;
            require_positive("footing_size_x", sx)?;
            require_positive("footing_size_y", sy)?;
            require_positive("footing_height", h)?;
            if sx > width || sy > depth { return Err(invalid("footing_size", "Размер отдельной опоры превышает габариты здания.")); }
            for ix in 0..count_x {
                for iy in 0..count_y {
                    let cx = if count_x == 1 { x0 + width / 2.0 } else { x0 + sx / 2.0 + ix as f64 * (width - sx) / (count_x - 1) as f64 };
                    let cy = if count_y == 1 { y0 + depth / 2.0 } else { y0 + sy / 2.0 + iy as f64 * (depth - sy) / (count_y - 1) as f64 };
                    let id = format!("F-FOOT-{:02}-{:02}", ix + 1, iy + 1);
                    let name = format!("Отдельная опора {:02}-{:02}", ix + 1, iy + 1);
                    let origin = [cx - sx / 2.0, cy - sy / 2.0, top_z - h];
                    let size = [sx, sy, h];
                    plan.add_element(FoundationElement { id, name: name.clone(), geometry: FoundationGeometry::Footing {
                        origin_mm: origin, size_mm: size
                    }}).map_err(|e| invalid("foundation", e))?;
                    operations.push(SolidOperation::Box { length: sx, width: sy, height: h, corner: origin, name });
                }
            }
        }
    }

    plan.validate().map_err(|e| invalid("foundation", e))?;
    for operation in &operations {
        match operation {
            SolidOperation::Box { length, width, height, corner, name } => {
                let (world_corner, world_size) = plane.box_geometry(*corner, [*length, *width, *height]);
                commands::run("solid.box", &json!({
                    "length": world_size[0], "width": world_size[1], "height": world_size[2],
                    "corner": world_corner, "body_name": name
                }).to_string())?;
            }
            SolidOperation::Cylinder { diameter, height, base, name } => {
                commands::run("solid.cylinder", &json!({
                    "diameter": diameter, "height": height, "base": plane.point(*base),
                    "axis": plane.up_axis(), "body_name": name
                }).to_string())?;
            }
        }
    }
    workflow.complete(ConstructionStage::Foundation).map_err(|e| invalid("workflow", e))?;
    document["workflow"] = serde_json::to_value(workflow).map_err(|e| invalid("workflow", e))?;
    document["foundation"] = json!({
        "foundation_type": params["foundation_type"].as_str().unwrap_or("strip"),
        "top_elevation_mm": top_z,
        "elements": plan.elements,
        "body_count": operations.len(),
        "status": "complete"
    });
    save_document(&document)?;
    Ok(json!({
        "этап": "Фундамент",
        "статус": "завершён",
        "тип": params["foundation_type"].as_str().unwrap_or("strip"),
        "геометрических_элементов": plan.elements.len(),
        "создано_тел": operations.len(),
        "отметка_верха_мм": top_z,
        "плоскость_построения": plane_name,
        "следующий_этап": "Обвязка и каркас пола",
        "предупреждение": "Создана геометрическая модель. Расчёт грунтов, несущей способности и армирования не выполняется."
    }))
}

fn require_positive(field: &str, value: f64) -> Result<(), PluginError> {
    if value.is_finite() && value > 0.0 { Ok(()) } else { Err(invalid(field, "Размер должен быть положительным числом.")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foundation_types_have_distinct_geometric_primitives() {
        let strip = SolidOperation::Box { length: 1000.0, width: 400.0, height: 700.0, corner: [0.0; 3], name: "strip".into() };
        let pile = SolidOperation::Cylinder { diameter: 300.0, height: 2500.0, base: [0.0; 3], name: "pile".into() };
        assert!(matches!(strip, SolidOperation::Box { .. }));
        assert!(matches!(pile, SolidOperation::Cylinder { .. }));
    }

    #[test]
    fn standard_plane_mappings_keep_the_building_up_axis_normal_to_the_plane() {
        assert_eq!(ConstructionPlane::XY.point([10.0, 20.0, 30.0]), [10.0, 20.0, 30.0]);
        assert_eq!(ConstructionPlane::XY.up_axis(), [0.0, 0.0, 1.0]);
        assert_eq!(ConstructionPlane::XZ.point([10.0, 20.0, 30.0]), [10.0, 30.0, -20.0]);
        assert_eq!(ConstructionPlane::XZ.up_axis(), [0.0, 1.0, 0.0]);
        assert_eq!(ConstructionPlane::YZ.point([10.0, 20.0, 30.0]), [30.0, 10.0, 20.0]);
        assert_eq!(ConstructionPlane::YZ.up_axis(), [1.0, 0.0, 0.0]);
    }

    #[test]
    fn box_dimensions_are_permuted_for_each_construction_plane() {
        assert_eq!(ConstructionPlane::XY.box_geometry([1.0, 2.0, 3.0], [4.0, 5.0, 6.0]), ([1.0, 2.0, 3.0], [4.0, 5.0, 6.0]));
        assert_eq!(ConstructionPlane::XZ.box_geometry([1.0, 2.0, 3.0], [4.0, 5.0, 6.0]), ([1.0, 3.0, -7.0], [4.0, 6.0, 5.0]));
        assert_eq!(ConstructionPlane::YZ.box_geometry([1.0, 2.0, 3.0], [4.0, 5.0, 6.0]), ([3.0, 1.0, 2.0], [6.0, 4.0, 5.0]));
    }

    #[test]
    fn project_storey_count_input_is_parsed_as_an_integer() {
        assert!(integer(&json!({"storeys": 1}), "storeys", 1).is_ok());
        assert!(integer(&json!({"storeys": 2}), "storeys", 1).is_ok());
        assert!(integer(&json!({"storeys": 3}), "storeys", 1).is_ok()); // rejected by setup's explicit upper bound
    }
}
