#![recursion_limit = "256"]
wit_bindgen::generate!({ path: "wit", world: "panel-plugin" });


// Host-independent domain model; migration of existing builders is incremental.
pub use frame_core as domain_core;

use craft::plugin::commands;
use craft::plugin::forms;
use craft::plugin::types::{FieldFailure, PluginError};
use exports::craft::plugin::entry::Guest;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

mod svg_batch_adapter;
mod foundation_stage;
mod ui;

#[derive(Clone)]
struct FrameMemberPath {
    curve_id: String,
    body_name: String,
    display_name: String,
    length: f64,
    start: [f64; 3],
    end: [f64; 3],
}

#[derive(Clone)]
struct FrameMemberGeometryPlan {
    semantic_id: String,
    name: String,
    role: &'static str,
    width: f64,
    height: f64,
    start: [f64; 3],
    end: [f64; 3],
}

impl FrameMemberGeometryPlan {
    fn length(&self) -> f64 {
        let dx = self.end[0] - self.start[0];
        let dy = self.end[1] - self.start[1];
        let dz = self.end[2] - self.start[2];
        (dx * dx + dy * dy + dz * dz).sqrt()
    }

    fn validate(&self) -> Result<(), PluginError> {
        let values = [self.width, self.height, self.start[0], self.start[1], self.start[2],
            self.end[0], self.end[1], self.end[2], self.length()];
        if self.semantic_id.trim().is_empty() || self.name.trim().is_empty()
            || !values.iter().all(|value| value.is_finite())
            || self.width <= 0.0 || self.height <= 0.0 || self.length() <= 0.0 {
            return Err(invalid("frame_member_plan", format!(
                "План линейной детали «{}» содержит пустой ID, некорректное сечение или недопустимую ось.", self.name
            )));
        }
        Ok(())
    }
}

#[derive(Clone)]
struct PhysicalMemberPlan {
    semantic_id: String,
    name: String,
    role: &'static str,
    length: f64,
    width: f64,
    height: f64,
    corner: [f64; 3],
}

impl PhysicalMemberPlan {
    fn validate(&self) -> Result<(), PluginError> {
        if self.semantic_id.trim().is_empty() {
            return Err(invalid("physical_member_id", "Семантический ID физической детали не может быть пустым."));
        }
        if ![self.length, self.width, self.height, self.corner[0], self.corner[1], self.corner[2]]
            .iter().all(|value| value.is_finite())
            || self.length <= 0.0 || self.width <= 0.0 || self.height <= 0.0 {
            return Err(invalid("geometry", format!("План детали «{}» содержит некорректные размеры или координаты.", self.name)));
        }
        Ok(())
    }
}

#[derive(Clone)]
struct SlopeCutStudPlan {
    name: String,
    role: &'static str,
    along_x: bool,
    position: f64,
    sw: f64,
    sd: f64,
    z_bottom: f64,
    z_top_left: f64,
    z_top_right: f64,
    origin: [f64; 3],
}

impl SlopeCutStudPlan {
    fn semantic_id(&self) -> String {
        format!("slope:{}:{}", self.role, self.name)
    }

    fn validate(&self) -> Result<(), PluginError> {
        let values = [self.position, self.sw, self.sd, self.z_bottom,
            self.z_top_left, self.z_top_right, self.origin[0], self.origin[1], self.origin[2]];
        if self.name.trim().is_empty() || !values.iter().all(|v| v.is_finite())
            || self.sw <= 0.0 || self.sd <= 0.0
            || self.z_top_left <= self.z_bottom || self.z_top_right <= self.z_bottom {
            return Err(invalid("shed_roof", format!("План наклонной стойки «{}» содержит некорректную геометрию.", self.name)));
        }
        Ok(())
    }
}

#[derive(Clone)]
struct MaterialPart {
    id: String, semantic_id: String, mark: String, name: String, body_name: String, role: &'static str,
    assembly_id: String, assembly_name: String, subassembly_id: String, subassembly_name: String,
    length: f64, width: f64, height: f64,
    corner: Option<[f64; 3]>, axis: Option<[[f64; 3]; 2]>,
}

#[derive(Clone)]
struct AssemblyNode {
    id: String,
    mark: String,
    node_type: String,
    title: String,
    assembly_id: String,
    assembly_name: String,
    subassembly_id: String,
    subassembly_name: String,
    related_assembly_ids: Vec<String>,
    participant_ids: Vec<String>,
    participant_marks: Vec<String>,
    location: [f64; 3],
    contact_plane: String,
    contact_extent: [f64; 3],
    contact_area_mm2: f64,
    geometry_status: &'static str,
}

fn clearance_candidate_bounds(part: &MaterialPart) -> ([f64; 3], [f64; 3]) {
    if let Some(corner) = part.corner {
        return (corner, [
            corner[0] + part.length,
            corner[1] + part.width,
            corner[2] + part.height
        ]);
    }
    if let Some(axis) = part.axis {
        // Полудиагональ сечения даёт консервативную оболочку для любого
        // поворота прямоугольного профиля вокруг оси линейной детали.
        let radius = (part.width * part.width + part.height * part.height).sqrt() / 2.0;
        return (
            [axis[0][0].min(axis[1][0]) - radius,
             axis[0][1].min(axis[1][1]) - radius,
             axis[0][2].min(axis[1][2]) - radius],
            [axis[0][0].max(axis[1][0]) + radius,
             axis[0][1].max(axis[1][1]) + radius,
             axis[0][2].max(axis[1][2]) + radius]
        );
    }
    ([0.0; 3], [0.0; 3])
}

fn annotate_clearance_items(items: &mut [Value], parts_by_body: &BTreeMap<&str, &MaterialPart>) {
    for item in items {
        let part_a = item["a"].as_str().and_then(|name| parts_by_body.get(name).copied());
        let part_b = item["b"].as_str().and_then(|name| parts_by_body.get(name).copied());
        for (part, detail_key) in [(part_a, "деталь_а"), (part_b, "деталь_б")] {
            let Some(part) = part else { continue; };
            item[detail_key] = json!({
                "имя_тела": part.body_name,
                "наименование": part.name,
                "марка": part.mark,
                "роль": part.role,
                "semantic_id": part.semantic_id,
                "id": part.id,
                "сборка": part.assembly_name,
                "подсборка": part.subassembly_name
            });
        }
        if let (Some(a), Some(b)) = (part_a, part_b) {
            let approximate = item["exact"].as_bool() == Some(false);
            let (code, title, basis, confidence) = classify_geometric_contact(a, b, approximate);
            item["код_сопряжения"] = json!(code);
            item["тип_сопряжения"] = json!(title);
            item["основание_классификации"] = json!(basis);
            item["уверенность_классификации"] = json!(confidence);
        }
        if let Some(exact) = item["exact"].as_bool() {
            item["точность_измерения"] = json!(if exact {
                "точная_геометрия"
            } else {
                "приближённая_оценка"
            });
        }
    }
}

fn bounds_distance_mm(a: &MaterialPart, b: &MaterialPart) -> f64 {
    let (amin, amax) = clearance_candidate_bounds(a);
    let (bmin, bmax) = clearance_candidate_bounds(b);
    let mut squared = 0.0;
    for axis in 0..3 {
        let gap = (bmin[axis] - amax[axis]).max(amin[axis] - bmax[axis]).max(0.0);
        squared += gap * gap;
    }
    squared.sqrt()
}

fn part_bounds(part: &MaterialPart) -> ([f64; 3], [f64; 3]) {
    if let Some(corner) = part.corner {
        // solid.box принимает length по X, width по Y и height по Z.
        return (corner, [
            corner[0] + part.length,
            corner[1] + part.width,
            corner[2] + part.height
        ]);
    }
    if let Some(axis) = part.axis {
        let half = part.width.max(part.height) / 2.0;
        return (
            [axis[0][0].min(axis[1][0]) - half,
             axis[0][1].min(axis[1][1]) - half,
             axis[0][2].min(axis[1][2]) - half],
            [axis[0][0].max(axis[1][0]) + half,
             axis[0][1].max(axis[1][1]) + half,
             axis[0][2].max(axis[1][2]) + half]
        );
    }
    ([0.0; 3], [0.0; 3])
}

// Предварительный кандидат: ограничивающие параллелепипеды соприкасаются
// с допуском 1 мм и имеют перекрытие по двум другим осям.
// Это не доказательство корректности соединения или назначения крепежа.
fn bounds_contact(a: &MaterialPart, b: &MaterialPart) -> Option<[f64; 3]> {
    let (amin, amax) = part_bounds(a);
    let (bmin, bmax) = part_bounds(b);
    let tol = 1.0;
    let mut touching_axis = None;
    for axis in 0..3 {
        let overlap = amax[axis].min(bmax[axis]) - amin[axis].max(bmin[axis]);
        if overlap < -tol { return None; }
        if overlap <= tol {
            if touching_axis.is_some() { return None; }
            touching_axis = Some(axis);
        }
    }
    let axis = touching_axis?;
    let mut point = [0.0; 3];
    for i in 0..3 {
        point[i] = if i == axis {
            if (amax[i] - bmin[i]).abs() <= (bmax[i] - amin[i]).abs() {
                (amax[i] + bmin[i]) / 2.0
            } else {
                (bmax[i] + amin[i]) / 2.0
            }
        } else {
            (amin[i].max(bmin[i]) + amax[i].min(bmax[i])) / 2.0
        };
    }
    Some(point)
}


// Дополнительные параметры площадки контакта AABB для монтажной деталировки.
// Нулевая координата по нормали не входит в размеры площадки.
fn bounds_contact_detail(a: &MaterialPart, b: &MaterialPart) -> Option<([f64; 3], String, [f64; 3], f64)> {
    let (amin, amax) = part_bounds(a);
    let (bmin, bmax) = part_bounds(b);
    let point = bounds_contact(a, b)?;
    let mut axis = None;
    for i in 0..3 {
        if (amax[i] - bmin[i]).abs() <= 1.0 || (bmax[i] - amin[i]).abs() <= 1.0 {
            if axis.is_some() { return None; }
            axis = Some(i);
        }
    }
    let normal_axis = axis?;
    let mut extent = [0.0; 3];
    for i in 0..3 {
        if i != normal_axis {
            extent[i] = (amax[i].min(bmax[i]) - amin[i].max(bmin[i])).max(0.0);
        }
    }
    let other: Vec<f64> = extent.iter().enumerate().filter_map(|(i,v)| if i != normal_axis { Some(*v) } else { None }).collect();
    let area = other[0] * other[1];
    let plane = ["X", "Y", "Z"][normal_axis].to_string();
    Some((point, plane, extent, area))
}

fn node_type_for_roles(a: &str, b: &str) -> Option<(&'static str, &'static str)> {
    let pair = |x: &str, y: &str| (a == x && b == y) || (a == y && b == x);
    if pair("wall_stud", "bottom_plate") || pair("wall_stud", "top_plate")
        || pair("gable_stud", "top_plate") {
        Some(("N-WALL-PLATE", "Стойка — обвязка или ригель"))
    } else if pair("king_stud", "header") || pair("jack_stud", "header") {
        Some(("N-OPEN-HEADER", "Перемычка — опорная стойка"))
    } else if pair("cripple_stud", "header") {
        Some(("N-OPEN-HEADER", "Короткая стойка — перемычка"))
    } else if pair("sill", "cripple_stud") || pair("sill", "jack_stud") {
        Some(("N-OPEN-SILL", "Подоконная доска — боковая стойка"))
    } else if pair("rafter", "top_plate") {
        Some(("N-ROOF-BEARING", "Опирание стропила на верхнюю обвязку"))
    } else if pair("gable_stud", "rafter") {
        Some(("N-GABLE", "Фронтонная стойка — стропильный скат"))
    } else if pair("rafter", "ridge") {
        Some(("N-ROOF-RIDGE", "Стропило — коньковая доска"))
    } else if pair("collar_tie", "rafter") || pair("rafter_tie", "rafter") {
        Some(("N-ROOF-TIE", "Затяжка — стропильная нога"))
    } else if pair("floor_joist", "floor_rim") {
        Some(("N-FLOOR-JOIST", "Лага — периметральная балка"))
    } else if pair("blocking", "floor_joist") {
        Some(("N-FLOOR-BLOCK", "Распорка — лага"))
    } else if pair("brace", "wall_stud") || pair("brace", "bottom_plate") || pair("brace", "top_plate") {
        Some(("N-WALL-BRACE", "Укосина — каркас стены"))
    } else {
        None
    }
}

// Контекстная классификация стеновых узлов. В текущем генераторе существуют
// четыре наружные стены W1–W4; внутренних перегородок пока нет, поэтому
// Т-образные примыкания не выводятся из одних лишь ограничивающих коробок.
fn node_type_for_parts(a: &MaterialPart, b: &MaterialPart) -> Option<(&'static str, &'static str)> {
    let wall_ids = ["W1", "W2", "W3", "W4"];
    let is_wall_a = wall_ids.contains(&a.assembly_id.as_str());
    let is_wall_b = wall_ids.contains(&b.assembly_id.as_str());
    let pair_is_adjacent = matches!(
        (a.assembly_id.as_str(), b.assembly_id.as_str()),
        ("W1", "W3") | ("W3", "W1") |
        ("W1", "W4") | ("W4", "W1") |
        ("W2", "W3") | ("W3", "W2") |
        ("W2", "W4") | ("W4", "W2")
    );
    if is_wall_a && is_wall_b && pair_is_adjacent
        && a.role == "wall_stud" && b.role == "wall_stud" {
        return Some(("N-WALL-CORNER", "Угловое сопряжение смежных наружных стен"));
    }
    let partition_a = a.assembly_id.starts_with("P-");
    let partition_b = b.assembly_id.starts_with("P-");
    let exterior_a = wall_ids.contains(&a.assembly_id.as_str());
    let exterior_b = wall_ids.contains(&b.assembly_id.as_str());
    if ((partition_a && exterior_b) || (partition_b && exterior_a))
        && a.role == "wall_stud" && b.role == "wall_stud" {
        return Some(("N-WALL-T-JOINT", "Примыкание каркаса внутренней перегородки к наружной стене"));
    }
    node_type_for_roles(a.role, b.role)
}


// Граф фиксирует топологию периметра по опорным осям здания.
// Оси привязки проходят по внешнему контуру; они не являются центровыми
// линиями сечений досок и не заменяют точную проверку геометрии тел.
type WallAxisDefinition = domain_core::wall_layout::WallAxis;

// Универсальная топологическая модель оси стены. На этом этапе связи
// обнаруживаются только при совпадении концов осей; Т-примыкания,
// пересечения в середине сегмента и физическая геометрия пока не выводятся.
fn point_on_wall_segment(point: [f64; 3], wall: &WallAxisDefinition, tolerance: f64) -> bool {
    if (point[2] - wall.start[2]).abs() > tolerance
        || (point[2] - wall.end[2]).abs() > tolerance { return false; }
    let dx = wall.end[0] - wall.start[0];
    let dy = wall.end[1] - wall.start[1];
    let px = point[0] - wall.start[0];
    let py = point[1] - wall.start[1];
    let length_sq = dx * dx + dy * dy;
    if length_sq <= tolerance * tolerance { return false; }
    let cross = (px * dy - py * dx).abs();
    if cross > tolerance * length_sq.sqrt() { return false; }
    let projection = px * dx + py * dy;
    projection >= -tolerance && projection <= length_sq + tolerance
}

fn wall_axis_graph_json(walls: &[WallAxisDefinition]) -> Value {
    // Граф и сегментация используют один расчётный источник.
    let layout = domain_core::wall_layout::segments_json(walls);
    let nodes = layout["узлы_сопряжения"].as_array().cloned().unwrap_or_default();
    let segments = layout["стеновые_сегменты"].as_array().cloned().unwrap_or_default();

    let mut neighbors = vec![BTreeSet::<String>::new(); walls.len()];
    let mut start_nodes = vec![Vec::<String>::new(); walls.len()];
    let mut end_nodes = vec![Vec::<String>::new(); walls.len()];

    for node in &nodes {
        let ids = node["стены"].as_array().cloned().unwrap_or_default();
        for a in &ids {
            for b in &ids {
                let (Some(a), Some(b)) = (a.as_str(), b.as_str()) else { continue; };
                if a == b { continue; }
                if let Some(index) = walls.iter().position(|wall| wall.id == a) {
                    neighbors[index].insert(b.to_string());
                }
            }
        }
    }

    for segment in &segments {
        let Some(wall_id) = segment["стена_id"].as_str() else { continue; };
        let Some(index) = walls.iter().position(|wall| wall.id == wall_id) else { continue; };
        let start_node = segment["узел_начала_id"].as_str().unwrap_or("");
        let end_node = segment["узел_конца_id"].as_str().unwrap_or("");
        if !start_node.starts_with("END-") {
            start_nodes[index].push(start_node.to_string());
        }
        if !end_node.starts_with("END-") {
            end_nodes[index].push(end_node.to_string());
        }
    }

    let wall_items: Vec<Value> = walls.iter().enumerate().map(|(index, wall)| json!({
        "стена_id": wall.id, "наименование": wall.name, "тип": wall.wall_type,
        "ось_привязки": if (wall.end[0]-wall.start[0]).abs() >= (wall.end[1]-wall.start[1]).abs() {"X"} else {"Y"},
        "начало_мм": wall.start, "конец_мм": wall.end, "высота_мм": wall.height,
        "соседние_стены": neighbors[index].iter().cloned().collect::<Vec<_>>(),
        "узел_начала_id": start_nodes[index], "узел_конца_id": end_nodes[index]
    })).collect();

    let compatible_nodes: Vec<Value> = nodes.iter().map(|node| {
        let mut value = node.clone();
        value["координата_привязки_мм"] = node["координата_мм"].clone();
        value["статус"] = json!("топологическая_связь");
        if let Some(object) = value.as_object_mut() { object.remove("координата_мм"); }
        value
    }).collect();

    let exterior_count = walls.iter().filter(|wall| wall.wall_type == "наружная").count();
    let count_relation = |relation: &str| compatible_nodes.iter()
        .filter(|node| node["тип_связи"].as_str() == Some(relation)).count();
    json!({
        "схема": 4, "тип_графа":"граф_осей_стен", "единицы":"мм",
        "стены":wall_items, "узлы_сопряжения":compatible_nodes,
        "модель_сегментов":layout,
        "сводка":{"всего_стен":walls.len(),"наружных_стен":exterior_count,
            "внутренних_перегородок":walls.len().saturating_sub(exterior_count),
            "угловых_связей":count_relation("угол_90"),
            "стыков_по_концам_осей":count_relation("стык_по_концам_осей"),
            "т_примыканий":count_relation("т_примыкание"),
            "пересечений_осей":count_relation("пересечение_осей")},
        "ограничения":[
            "Граф стен и список сегментов формируются одной топологической моделью.",
            "Т-узлы распознаются по пересечению конца одной оси с внутренней частью другой.",
            "Пересечения распознаются в плане XY при совпадении высотных отметок; коллинеарные наложения требуют отдельной диагностики.",
            "Топологическая связь не означает, что физическое сопряжение или передача нагрузки уже сформированы."
        ]
    })
}

// C27: адресный реестр геометрических кандидатов опирания дверных перемычек.
// C29: сводка геометрических пакетов опорных стоек дверей.
fn wall_joint_work_register(graph: &Value) -> Value {
    let nodes = graph["узлы_сопряжения"].as_array().cloned().unwrap_or_default();
    let items: Vec<Value> = nodes.iter().map(|node| {
        let relation = node["тип_связи"].as_str().unwrap_or("неизвестный_узел");
        let priority = match relation {
            "т_примыкание" => "высокий",
            "пересечение_осей" => "высокий",
            "угол_90" => "высокий",
            _ => "обычный"
        };
        json!({
            "узел_id": node["узел_id"],
            "тип_связи": node["тип_связи"],
            "стены": node["стены"],
            "координата_привязки_мм": node["координата_привязки_мм"],
            "приоритет_проработки": priority,
            "конструктивный_статус": "требует_физического_усиления_и_проверки",
            "проверка_крепежа": "не_выполнена",
            "монтажный_чертёж": "не_сформирован"
        })
    }).collect();
    json!({
        "версия_реестра": 1,
        "количество_узлов": items.len(),
        "узлы": items,
        "ограничение": "Реестр фиксирует задания на конструктивную проработку. Он не создаёт усиления, не назначает крепёж и не подтверждает несущую способность."
    })
}

// C20: паспорт детализации каждого топологического узла. Это перечень проектных
// кандидатов, а не генератор физических деталей и не расчёт крепежа.
fn wall_joint_detail_packages(graph: &Value) -> Value {
    let nodes = graph["узлы_сопряжения"].as_array().cloned().unwrap_or_default();
    let mut seen = BTreeSet::<String>::new();
    let mut packages = Vec::<Value>::new();

    for node in nodes {
        let node_id = node["узел_id"].as_str().unwrap_or("").to_string();
        if node_id.is_empty() || !seen.insert(node_id.clone()) { continue; }
        let relation = node["тип_связи"].as_str().unwrap_or("неизвестный_узел");
        let (title, candidate_roles, note) = match relation {
            "угол_90" => (
                "Угловое сопряжение стен",
                vec!["corner_support_stud", "blocking"],
                "Проверить взаимное положение стоек двух стен, опорную ширину и необходимость блокировок."
            ),
            "т_примыкание" => (
                "Т-образное примыкание перегородки",
                vec!["partition_support_stud", "blocking"],
                "Проверить опирание торца перегородки, передачу нагрузки и непрерывность обвязок основной стены."
            ),
            "пересечение_осей" => (
                "Пересечение стен",
                vec!["crossing_support_stud", "blocking"],
                "Определить приоритет стены, физическую раскладку стоек и устранить конфликтующие объёмы."
            ),
            "стык_по_концам_осей" => (
                "Торцевой стык стен",
                vec!["splice_backing", "blocking"],
                "Проверить стыковочную накладку или опорную стойку и схему передачи усилий."
            ),
            _ => (
                "Не классифицированное сопряжение",
                vec!["manual_detail_required"],
                "Требуется ручная классификация и конструктивная проработка."
            )
        };
        packages.push(json!({
            "пакет_id": format!("SCF-JOINT-PKG-{}", node_id),
            "узел_id": node_id,
            "наименование": title,
            "тип_связи": relation,
            "стены": node["стены"],
            "координата_привязки_мм": node["координата_привязки_мм"],
            "кандидатные_роли_деталей": candidate_roles,
            "количество_деталей": null,
            "спецификация_материала": "не_рассчитана",
            "геометрическое_размещение": "не_выполнено",
            "проверка_дубликатов": "уникальность_пакета_по_узел_id",
            "монтажный_чертёж": "не_сформирован",
            "следующее_действие": note,
            "статус": "задание_на_детализацию"
        }));
    }

    json!({
        "версия_реестра": 1,
        "количество_пакетов": packages.len(),
        "пакеты": packages,
        "ограничения": [
            "Пакеты формируются по уникальному ID топологического узла.",
            "Кандидатные роли не являются созданными телами и не включаются в ведомость пиломатериалов.",
            "Количество, сечение, длина и объём материалов не рассчитываются до определения геометрии деталей.",
            "Крепёж, несущая способность и монтажные чертежи не назначаются автоматически."
        ]
    })
}

fn door_support_layer_register(parts: &[MaterialPart], expected_layers: u32, expected_area_mm2: f64) -> Value {
    let mut groups = BTreeMap::<String, Vec<&MaterialPart>>::new();
    for part in parts.iter().filter(|part| part.role == "jack_stud" && part.name.contains("дверь")) {
        let base = part.name.rsplit_once(" — слой ")
            .map(|(name, _)| name.to_string())
            .unwrap_or_else(|| part.name.clone());
        groups.entry(base).or_default().push(part);
    }
    let mut entries = Vec::new();
    for (name, mut layers) in groups {
        layers.sort_by(|a, b| a.name.cmp(&b.name));
        let area: f64 = layers.iter().map(|part| part.length * part.width).sum();
        let heights: Vec<f64> = layers.iter().map(|part| part.height).collect();
        let same_height = heights.iter().all(|height| (*height - heights[0]).abs() <= 0.1);
        let count_ok = layers.len() == expected_layers as usize;
        let area_ok = (area - expected_area_mm2).abs() <= expected_area_mm2.max(1.0) * 0.001;
        entries.push(json!({
            "опорная_стойка":name,
            "слоёв_в_модели":layers.len(),
            "ожидается_слоёв":expected_layers,
            "суммарная_площадь_сечения_мм2":area,
            "ожидаемая_площадь_сечения_мм2":expected_area_mm2,
            "высота_слоёв_мм":heights,
            "слои_одинаковой_высоты":same_height,
            "состав":layers.iter().map(|part| json!({
                "id":part.id,"марка":part.mark,"имя":part.name,
                "размеры_мм":[part.length,part.width,part.height]
            })).collect::<Vec<_>>(),
            "статус":if count_ok && area_ok && same_height { "геометрическая_комплектация_согласована" } else { "требуется_проверка_комплектации" }
        }));
    }
    json!({
        "схема":1,
        "групп_опор":entries.len(),
        "ожидаемое_число_слоёв":expected_layers,
        "ожидаемая_площадь_сечения_одной_опоры_мм2":expected_area_mm2,
        "опоры":entries,
        "ограничение":"Проверяется только комплектность геометрических тел и сумма площадей их сечений. Не подтверждаются совместная работа слоёв, крепёж, устойчивость, местное смятие или несущая способность."
    })
}

// C31: проверка торцевого опирания коробчатых деталей перемычки на опорные стойки.
// Геометрия MaterialPart с corner описывает прямоугольные параллелепипеды;
// контакт проверяется по координатам граней, а не только по общему AABB-кандидату.
fn door_header_end_contact(header: &MaterialPart, support: &MaterialPart, axis: usize) -> Option<Value> {
    let (hmin, hmax) = part_bounds(header);
    let (smin, smax) = part_bounds(support);
    let tol = 1.0;
    let left_touch = (hmin[axis] - smax[axis]).abs() <= tol;
    let right_touch = (hmax[axis] - smin[axis]).abs() <= tol;
    if !left_touch && !right_touch { return None; }
    let mut overlap = [0.0; 3];
    for i in 0..3 {
        if i == axis { continue; }
        overlap[i] = hmax[i].min(smax[i]) - hmin[i].max(smin[i]);
        if overlap[i] <= 0.0 { return None; }
    }
    let area = overlap.iter().product::<f64>();
    let mut point = [0.0; 3];
    for i in 0..3 {
        point[i] = if i == axis {
            if left_touch { (hmin[i] + smax[i]) / 2.0 } else { (hmax[i] + smin[i]) / 2.0 }
        } else {
            (hmin[i].max(smin[i]) + hmax[i].min(smax[i])) / 2.0
        };
    }
    Some(json!({
        "координата_контакта_мм": point,
        "площадь_геометрического_контакта_мм2": area,
        "торец": if left_touch { "левый" } else { "правый" },
        "допуск_мм": tol,
        "статус": "торцевой_контакт_граней_обнаружен"
    }))
}

fn door_header_layer_geometry_register(parts: &[MaterialPart]) -> Value {
    let headers: Vec<&MaterialPart> = parts.iter()
        .filter(|part| part.role == "header" && part.name.contains("дверь"))
        .collect();
    let supports: Vec<&MaterialPart> = parts.iter()
        .filter(|part| part.role == "jack_stud" && part.name.contains("дверь"))
        .collect();
    let mut entries = Vec::<Value>::new();
    let mut failed = Vec::<String>::new();
    let mut matched_support_ids = BTreeSet::<String>::new();

    for header in &headers {
        let Some((stem, layer_text)) = header.name.split_once(" — перемычка — слой ") else {
            failed.push(header.name.clone());
            continue;
        };
        let layer_number = layer_text.parse::<u32>().ok();
        let axis = if header.length >= header.width { 0 } else { 1 };
        let expected = supports.iter().filter(|support| {
            let Some((support_stem, support_layer)) = support.name.rsplit_once(" — слой ") else { return false; };
            support_stem.starts_with(stem)
                && support_stem.contains("опорная стойка")
                && support_layer.parse::<u32>().ok() == layer_number
        }).collect::<Vec<_>>();
        let mut end_contacts = Vec::<Value>::new();
        let mut left_ok = false;
        let mut right_ok = false;
        for support in expected {
            if let Some(contact) = door_header_end_contact(header, support, axis) {
                let end = contact["торец"].as_str().unwrap_or("");
                if end == "левый" { left_ok = true; } else if end == "правый" { right_ok = true; }
                matched_support_ids.insert(support.id.clone());
                end_contacts.push(json!({
                    "опора_id": support.id,
                    "марка_опоры": support.mark,
                    "имя_опоры": support.name,
                    "контакт": contact
                }));
            }
        }
        let status = if left_ok && right_ok { "оба_торца_геометрически_опираются" }
            else if left_ok || right_ok { "опирание_только_с_одного_торца" }
            else { "нет_подтверждённого_торцевого_контакта" };
        if !(left_ok && right_ok) { failed.push(header.name.clone()); }
        entries.push(json!({
            "перемычка_id": header.id,
            "марка": header.mark,
            "имя": header.name,
            "номер_слоя": layer_number,
            "ось_проверки": if axis == 0 { "X" } else { "Y" },
            "контакты_опор": end_contacts,
            "левый_торец_опирается": left_ok,
            "правый_торец_опирается": right_ok,
            "статус": status
        }));
    }
    let unmatched_supports = supports.iter()
        .filter(|support| !matched_support_ids.contains(&support.id))
        .map(|support| json!({"id":support.id,"марка":support.mark,"имя":support.name}))
        .collect::<Vec<_>>();
    json!({
        "схема": 1,
        "назначение": "Проверка торцевого контакта каждого слоя дверной перемычки с опорными стойками того же номера слоя.",
        "перемычек_слоёв": headers.len(),
        "проверенных_слоёв": entries.len(),
        "слоёв_с_двумя_опорами": entries.iter().filter(|e| e["статус"] == "оба_торца_геометрически_опираются").count(),
        "слои_с_ошибками": failed,
        "опоры_без_парного_контакта": unmatched_supports,
        "слои": entries,
        "статус": if headers.is_empty() { "нет_дверных_перемычек" } else if !failed.is_empty() || !unmatched_supports.is_empty() { "требуется_исправление_геометрии" } else { "геометрическое_опирание_слоёв_проверено" },
        "ограничение": "Проверяются торцевые грани прямоугольных геометрических тел и площадь их геометрического перекрытия. Это не расчёт прочности, смятия, прогиба, устойчивости, крепежа или совместной работы слоёв."
    })
}

// C32: сводная спецификация многослойных дверных перемычек и связанных опор.
fn door_header_material_schedule(parts: &[MaterialPart], stock_length: f64) -> Value {
    let mut groups = BTreeMap::<String, Vec<&MaterialPart>>::new();
    for part in parts.iter().filter(|part| part.role == "header" && part.name.contains("дверь")) {
        if let Some((stem, _)) = part.name.split_once(" — перемычка — слой ") {
            groups.entry(stem.to_string()).or_default().push(part);
        }
    }
    let mut entries = Vec::new();
    let mut total_layers = 0usize;
    let mut total_boards = 0usize;
    let mut total_volume_mm3 = 0.0;
    let mut total_length_mm = 0.0;
    let mut oversized = Vec::new();
    for (stem, mut headers) in groups {
        headers.sort_by(|a,b| a.name.cmp(&b.name));
        let supports: Vec<&MaterialPart> = parts.iter().filter(|part|
            part.role == "jack_stud" && part.name.starts_with(&stem) && part.name.contains("опорная стойка")
        ).collect();
        let layers: Vec<Value> = headers.iter().map(|part| {
            let length = part.length.max(part.width).max(part.height);
            let mut section = [part.length,part.width,part.height];
            section.sort_by(|a,b| a.total_cmp(b));
            let volume = part.length*part.width*part.height;
            total_volume_mm3 += volume;
            total_length_mm += length;
            total_layers += 1;
            if length <= stock_length + 0.001 { total_boards += 1; }
            else { oversized.push(json!({"деталь_id":part.id,"марка":part.mark,"длина_мм":length,"длина_заготовки_мм":stock_length})); }
            json!({
                "деталь_id":part.id,"марка":part.mark,"имя":part.name,
                "номер_слоя":part.name.rsplit_once(" — слой ").and_then(|(_,v)|v.parse::<u32>().ok()),
                "длина_мм":(length*10.0).round()/10.0,
                "сечение_мм":[(section[0]*10.0).round()/10.0,(section[1]*10.0).round()/10.0],
                "габариты_мм":[part.length,part.width,part.height],
                "объём_мм3":(volume*10.0).round()/10.0,
                "заготовка_мм":stock_length,"заготовка_подходит":length <= stock_length + 0.001
            })
        }).collect();
        let support_rows: Vec<Value> = supports.iter().map(|part| json!({
            "деталь_id":part.id,"марка":part.mark,"имя":part.name,
            "номер_слоя":part.name.rsplit_once(" — слой ").and_then(|(_,v)|v.parse::<u32>().ok()),
            "габариты_мм":[part.length,part.width,part.height]
        })).collect();
        let volume: f64 = headers.iter().map(|p|p.length*p.width*p.height).sum();
        let length: f64 = headers.iter().map(|p|p.length.max(p.width).max(p.height)).sum();
        entries.push(json!({
            "узел":stem,
            "сборка_id":headers.first().map(|p|p.assembly_id.clone()).unwrap_or_default(),
            "сборка":headers.first().map(|p|p.assembly_name.clone()).unwrap_or_default(),
            "подсборка_id":headers.first().map(|p|p.subassembly_id.clone()).unwrap_or_default(),
            "подсборка":headers.first().map(|p|p.subassembly_name.clone()).unwrap_or_default(),
            "слоёв_перемычки":headers.len(),"досок_перемычки":headers.len(),
            "суммарная_длина_мм":(length*10.0).round()/10.0,
            "суммарный_объём_мм3":(volume*10.0).round()/10.0,
            "суммарный_объём_м3":volume/1_000_000_000.0,
            "слои":layers,"связанные_опорные_стойки":support_rows,
            "статус_спецификации":"геометрическая_спецификация_сформирована"
        }));
    }
    json!({
        "схема":1,"назначение":"Сводная позиция на каждый дверной/гаражный узел с расшифровкой слоёв перемычки и связанных опор.",
        "узлов":entries.len(),"слоёв_перемычек":total_layers,"досок_перемычек":total_boards,
        "суммарная_длина_перемычек_м":(total_length_mm/10.0).round()/100.0,
        "суммарный_объём_перемычек_м3":total_volume_mm3/1_000_000_000.0,
        "длина_стандартной_заготовки_мм":stock_length,"детали_длиннее_заготовки":oversized,
        "узлы":entries,
        "ограничение":"Количество заготовок — одна на слой перемычки, без объединения раскроя с другими деталями. Не учитываются припуск на торцовку, дефекты древесины, сортность, влажность и несущая способность. Опорные стойки перечислены отдельно, их объём не включён в объём перемычек."
    })
}

fn door_header_support_register(parts: &[MaterialPart]) -> Value {
    let headers: Vec<&MaterialPart> = parts.iter()
        .filter(|part| part.role == "header" && part.name.contains("дверь"))
        .collect();
    let supports: Vec<&MaterialPart> = parts.iter()
        .filter(|part| part.role == "jack_stud" && part.name.contains("дверь"))
        .collect();
    let mut contacts = Vec::<Value>::new();
    let mut unmatched_headers = Vec::<String>::new();
    let mut matched_supports = BTreeSet::<String>::new();

    for header in &headers {
        let mut header_matches = Vec::<Value>::new();
        for support in &supports {
            if let Some(point) = bounds_contact(header, support) {
                matched_supports.insert(support.id.clone());
                header_matches.push(json!({
                    "опорная_деталь_id": support.id,
                    "марка_опоры": support.mark,
                    "имя_опоры": support.name,
                    "координата_контакта_aabb_мм": point,
                    "статус": "кандидат_геометрического_опирания"
                }));
            }
        }
        if header_matches.is_empty() { unmatched_headers.push(header.name.clone()); }
        let support_match_count = header_matches.len();
        contacts.push(json!({
            "перемычка_id": header.id,
            "марка_перемычки": header.mark,
            "имя_перемычки": header.name,
            "опоры": header_matches,
            "количество_кандидатов_опирания": support_match_count
        }));
    }
    let unmatched_supports: Vec<String> = supports.iter()
        .filter(|support| !matched_supports.contains(&support.id))
        .map(|support| support.name.clone()).collect();
    json!({
        "схема": 1,
        "назначение": "Проверка ожидаемых пар контакта дверных перемычек и опорных стоек по ограничивающим параллелепипедам деталей.",
        "перемычек": headers.len(),
        "опорных_слоёв": supports.len(),
        "кандидатов_контакта": contacts.iter().map(|item| item["количество_кандидатов_опирания"].as_u64().unwrap_or(0)).sum::<u64>(),
        "перемычки_без_найденной_опоры": unmatched_headers,
        "опорные_слои_без_найденной_перемычки": unmatched_supports,
        "соединения": contacts,
        "статус": if headers.is_empty() { "нет_дверных_перемычек" } else if !unmatched_headers.is_empty() || !unmatched_supports.is_empty() { "требуется_проверка_геометрии" } else { "кандидаты_опирания_найдены" },
        "ограничение": "Контакт вычислен по AABB с допуском 1 мм. Это не точная проверка поверхностей, не подтверждение площади опирания, крепежа или несущей способности."
    })
}

fn assembly_node_registry_json(parts: &[MaterialPart]) -> Value {
    let mut nodes = Vec::<AssemblyNode>::new();
    for i in 0..parts.len() {
        for j in (i + 1)..parts.len() {
            let a = &parts[i];
            let b = &parts[j];
            if a.id == b.id { continue; }
            let Some((node_type, title)) = node_type_for_parts(a, b) else { continue; };
            let Some((location, contact_plane, contact_extent, contact_area_mm2)) = bounds_contact_detail(a, b) else { continue; };
            let mut participant_ids = vec![a.id.clone(), b.id.clone()];
            participant_ids.sort();
            let seed = format!("{}|{}|{}", node_type, participant_ids[0], participant_ids[1]);
            let hash = seed.as_bytes().iter().fold(0xcbf29ce484222325u64, |state, byte| {
                (state ^ (*byte as u64)).wrapping_mul(0x100000001b3)
            });
            let assembly = if a.assembly_id <= b.assembly_id { a } else { b };
            let mut related_assembly_ids = vec![a.assembly_id.clone(), b.assembly_id.clone()];
            related_assembly_ids.sort();
            related_assembly_ids.dedup();
            let mut marks = vec![a.mark.clone(), b.mark.clone()];
            marks.sort();
            nodes.push(AssemblyNode {
                id: format!("scf:node:{hash:016x}"),
                mark: format!("УЗ-{hash:016X}"),
                node_type: node_type.to_string(),
                title: title.to_string(),
                assembly_id: assembly.assembly_id.clone(),
                assembly_name: assembly.assembly_name.clone(),
                subassembly_id: assembly.subassembly_id.clone(),
                subassembly_name: assembly.subassembly_name.clone(),
                related_assembly_ids,
                participant_ids,
                participant_marks: marks,
                location,
                contact_plane,
                contact_extent,
                contact_area_mm2,
                geometry_status: "candidate"
            });
        }
    }
    nodes.sort_by(|a, b| a.id.cmp(&b.id));
    nodes.dedup_by(|a, b| a.id == b.id);
    let items: Vec<Value> = nodes.iter().map(|node| json!({
        "node_id": node.id,
        "марка_узла": node.mark,
        "код_типа": node.node_type,
        "наименование": node.title,
        "сборка_id": node.assembly_id,
        "сборка": node.assembly_name,
        "подсборка_id": node.subassembly_id,
        "подсборка": node.subassembly_name,
        "связанные_сборки_id": node.related_assembly_ids,
        "participant_part_ids": node.participant_ids,
        "марки_деталей": node.participant_marks,
        "координата_мм": node.location,
        "плоскость_контакта_AABB": node.contact_plane,
        "габарит_площадки_контакта_мм": node.contact_extent,
        "площадь_площадки_контакта_AABB_мм2": (node.contact_area_mm2 * 10.0).round() / 10.0,
        "геометрический_статус": node.geometry_status,
        "статус_крепежа": "not_assigned",
        "статус_проверки": "needs_review"
    })).collect();
    let mut by_type = BTreeMap::<String, u32>::new();
    for node in &nodes {
        *by_type.entry(node.node_type.clone()).or_insert(0) += 1;
    }
    json!({
        "схема": 1,
        "назначение": "Реестр предварительных кандидатов монтажных узлов по геометрии деталей.",
        "всего_кандидатов": nodes.len(),
        "по_типам": by_type,
        "узлы": items,
        "предупреждение": "Кандидат формируется по пересечению/касанию ограничивающих параллелепипедов с допуском 1 мм. Это предварительная классификация, а не подтверждение конструктивного соединения, крепежа или несущей способности."
    })
}

thread_local! {
    static MATERIAL_PARTS: RefCell<Vec<MaterialPart>> = const { RefCell::new(Vec::new()) };
    // Семантические ключи резервируются до вызова solid.box.
    static PHYSICAL_MEMBER_KEYS: RefCell<BTreeSet<String>> = RefCell::new(BTreeSet::new());
}
fn reset_material_parts() {
    MATERIAL_PARTS.with(|parts| parts.borrow_mut().clear());
    PHYSICAL_MEMBER_KEYS.with(|keys| keys.borrow_mut().clear());
}
fn reserve_physical_member_key(key: &str, name: &str) -> Result<(), PluginError> {
    if key.trim().is_empty() {
        return Err(invalid("physical_member_id", "Семантический ID физической детали не может быть пустым."));
    }
    let inserted = PHYSICAL_MEMBER_KEYS.with(|keys| keys.borrow_mut().insert(key.to_string()));
    if !inserted {
        return Err(invalid("physical_member_id", format!("Повторное создание детали «{name}» заблокировано: ID «{key}» уже зарезервирован.")));
    }
    Ok(())
}

// Постоянный ID детали не зависит от её позиции в списке: он строится из семантической роли
// и уникального проектного имени. Поэтому изменение размеров не меняет марку существующей детали.
fn material_identity(name: &str, role: &str) -> (String, String) {
    let source = format!("{role}\\0{name}");
    let hash = source.as_bytes().iter().fold(0xcbf29ce484222325u64, |state, byte| {
        (state ^ (*byte as u64)).wrapping_mul(0x100000001b3)
    });
    let prefix = match role {
        "wall_stud" | "gable_stud" | "king_stud" | "jack_stud" | "cripple_stud" => "ST",
        "bottom_plate" | "top_plate" | "floor_rim" => "OB",
        "header" | "sill" => "PR",
        "floor_joist" | "blocking" => "LG",
        "rafter" | "ridge" | "collar_tie" | "rafter_tie" => "KR",
        "brace" => "UK",
        _ => "DT",
    };
    (format!("scf:part:{role}:{hash:016x}"), format!("{prefix}-{hash:08X}"))
}
fn material_assembly(name: &str, role: &str) -> (String, String, String, String) {
    let (assembly_id, assembly_name) = if name.starts_with("Перегородка ") {
        let partition_key = name["Перегородка ".len()..].split(" — ").next().unwrap_or(name);
        let hash = partition_key.as_bytes().iter().fold(0xcbf29ce484222325u64, |state, byte| {
            (state ^ (*byte as u64)).wrapping_mul(0x100000001b3)
        });
        (format!("P-{hash:08X}"), format!("Внутренняя перегородка: {partition_key}"))
    } else if name.starts_with("Пол первого этажа") {
        ("F1".to_string(), "Каркас пола первого этажа".to_string())
    } else if name.starts_with("Межэтажное перекрытие") {
        ("IF1".to_string(), "Межэтажное перекрытие".to_string())
    } else if name.contains("Передняя стена") || name.starts_with("Передний фронтон") {
        ("W1".to_string(), "Передняя стена".to_string())
    } else if name.contains("Задняя стена") || name.starts_with("Задний фронтон") {
        ("W2".to_string(), "Задняя стена".to_string())
    } else if name.contains("Левая стена") {
        ("W3".to_string(), "Левая стена".to_string())
    } else if name.contains("Правая стена") {
        ("W4".to_string(), "Правая стена".to_string())
    } else if name.starts_with("Стропило") || name.starts_with("Коньковая доска") || name.starts_with("Затяжка") || name.starts_with("Стропильная затяжка") || name.starts_with("Потолочная балка") || name.starts_with("Воротниковая связь") {
        ("R1".to_string(), "Стропильная система".to_string())
    } else {
        ("A0".to_string(), "Прочие элементы".to_string())
    };
    let (suffix, subassembly_name) = match role {
        "king_stud" | "jack_stud" | "header" | "sill" | "cripple_stud" =>
            ("OPEN", "Каркасы дверных и оконных проёмов"),
        "gable_stud" => ("GABLE", "Каркас фронтона"),
        "brace" => ("BRACE", "Диагональные укосины"),
        "floor_rim" => ("RIM", "Периметральные балки"),
        "floor_joist" => ("JOIST", "Лаги"),
        "blocking" => ("BLOCK", "Распорки"),
        "rafter" => ("RAFTER", "Стропильные ноги"),
        "ridge" => ("RIDGE", "Коньковая доска"),
        "collar_tie" => ("COLLAR", "Воротниковые связи"),
        "rafter_tie" => ("RAFTER_TIE", "Стропильные затяжки"),
        "ceiling_joist" => ("CEILING_JOIST", "Потолочные балки"),
        "wall_stud" | "bottom_plate" | "top_plate" => ("WALL", "Основной каркас стены"),
        _ => ("OTHER", "Прочие детали")
    };
    (
        assembly_id.to_string(),
        assembly_name.to_string(),
        format!("{assembly_id}-{suffix}"),
        subassembly_name.to_string()
    )
}

fn record_material_box(semantic_id: &str, name: &str, role: &'static str, length: f64, width: f64, height: f64, corner: [f64; 3]) {
    let (id, mark) = material_identity(name, role);
    let (assembly_id, assembly_name, subassembly_id, subassembly_name) = material_assembly(name, role);
    MATERIAL_PARTS.with(|parts| parts.borrow_mut().push(MaterialPart {
        id, semantic_id: semantic_id.to_string(), mark, name: name.to_string(), body_name: name.to_string(), role,
        assembly_id, assembly_name, subassembly_id, subassembly_name,
        length, width, height, corner: Some(corner), axis: None
    }));
}

fn record_material_member_with_identity(semantic_id: &str, name: &str, body_name: &str, role: &'static str,
    length: f64, width: f64, height: f64, start: [f64; 3], end: [f64; 3]) {
    let dx = end[0] - start[0];
    let dy = end[1] - start[1];
    let dz = end[2] - start[2];
    let axis_length = (dx * dx + dy * dy + dz * dz).sqrt();
    // Для frame.member длина заготовки — длина осевой линии, а не
    // максимальный габарит профиля. Переданный размер остаётся резервом
    // только на случай некорректной/нулевой оси.
    let cut_length = if axis_length.is_finite() && axis_length > 0.0 { axis_length } else { length };
    let (id, mark) = material_identity(name, role);
    let (assembly_id, assembly_name, subassembly_id, subassembly_name) = material_assembly(name, role);
    MATERIAL_PARTS.with(|parts| parts.borrow_mut().push(MaterialPart {
        id, semantic_id: semantic_id.to_string(), mark, name: name.to_string(), body_name: body_name.to_string(), role,
        assembly_id, assembly_name, subassembly_id, subassembly_name,
        length: cut_length, width, height, corner: None, axis: Some([start, end])
    }));
}

fn record_material_member(name: &str, body_name: &str, role: &'static str, length: f64, width: f64, height: f64,
    start: [f64; 3], end: [f64; 3]) {
    let semantic_id = format!("frame-member:{role}:{name}");
    record_material_member_with_identity(&semantic_id, name, body_name, role, length, width, height, start, end);
}

// sketch.line3d возвращает ID кривой. Именуем каждую балку по этому ID,
// чтобы порядок created_bodies никогда не влиял на ведомость.
fn add_frame_line(sketch: &str, start: [f64; 3], end: [f64; 3]) -> Result<String, PluginError> {
    let raw = commands::run("sketch.line3d", &json!({
        "sketch": sketch,
        "points": [start, end]
    }).to_string())?;
    let value: Value = serde_json::from_str(&raw)
        .map_err(|e| invalid("sketch.line3d", format!("Не удалось прочитать ID линии эскиза: {e}")))?;
    let curves = value["curves"].as_array()
        .ok_or_else(|| invalid("sketch.line3d", "SolidCraft не вернул массив ID созданных кривых."))?;
    if curves.len() != 1 {
        return Err(invalid("sketch.line3d", format!("Ожидалась одна линия, SolidCraft вернул кривых: {}.", curves.len())));
    }
    curves[0].as_str().filter(|id| !id.is_empty()).map(str::to_string)
        .ok_or_else(|| invalid("sketch.line3d", "SolidCraft вернул пустой или некорректный ID линии."))
}

fn shed_slope_top_plate_plans(
    label: &str, length: f64, along_x: bool, origin: [f64; 3],
    base_height: f64, rise: f64, sw: f64, sd: f64, top_count: u32
) -> Vec<FrameMemberGeometryPlan> {
    let slope = rise / length;
    let normal_len = (1.0 + slope * slope).sqrt();
    let nx = -slope / normal_len;
    let nz = 1.0 / normal_len;
    (0..top_count).map(|layer| {
        let offset = (layer as f64 + 0.5) * sw;
        // Линия задаёт верхнюю плоскость обвязки. Центр профиля каждой доски
        // смещаем от неё вниз по локальной оси -Y профиля: Y направлена вверх
        // настолько, насколько позволяет наклон линии. Поэтому горизонтальная
        // координата смещается против nx, а высота — против nz.
        let (start, end) = if along_x {
            ([origin[0] - nx * offset, origin[1] + sd / 2.0, origin[2] + base_height - offset * nz],
             [origin[0] + length - nx * offset, origin[1] + sd / 2.0, origin[2] + base_height + rise - offset * nz])
        } else {
            ([origin[0] + sd / 2.0, origin[1] - nx * offset, origin[2] + base_height - offset * nz],
             [origin[0] + sd / 2.0, origin[1] + length - nx * offset, origin[2] + base_height + rise - offset * nz])
        };
        let name = format!("{label} — верхняя обвязка {}", layer + 1);
        FrameMemberGeometryPlan {
            semantic_id: format!("frame-member:top_plate:{name}"),
            name, role: "top_plate", width: sd, height: sw, start, end,
        }
    }).collect()
}

// Проверяет коробчатые, наклонные и линейные детали стены одним списком ID
// до первой команды, создающей физическую геометрию.
fn validate_wall_member_plan(
    boxes: &[PhysicalMemberPlan],
    slopes: &[SlopeCutStudPlan],
    frame_members: &[FrameMemberGeometryPlan]
) -> Result<(), PluginError> {
    let mut ids = BTreeSet::<String>::new();
    for plan in boxes {
        plan.validate()?;
        if !ids.insert(plan.semantic_id.clone()) {
            return Err(invalid("physical_member_id", format!("В плане стены повторяется ID детали «{}».", plan.semantic_id)));
        }
    }
    for plan in slopes {
        plan.validate()?;
        if !ids.insert(plan.semantic_id()) {
            return Err(invalid("physical_member_id", format!("В плане стены повторяется ID детали «{}».", plan.name)));
        }
    }
    for plan in frame_members {
        plan.validate()?;
        if !ids.insert(plan.semantic_id.clone()) {
            return Err(invalid("physical_member_id", format!("В плане стены повторяется ID линейной детали «{}».", plan.name)));
        }
    }
    PHYSICAL_MEMBER_KEYS.with(|keys| {
        let keys = keys.borrow();
        if let Some(id) = ids.iter().find(|id| keys.contains(*id)) {
            return Err(invalid("physical_member_id", format!(
                "ID детали «{}» уже зарезервирован до построения стены.", id
            )));
        }
        Ok(())
    })
}

fn create_planned_frame_member_paths(
    sketch: &str,
    plans: &[FrameMemberGeometryPlan]
) -> Result<Vec<FrameMemberPath>, PluginError> {
    let mut members = Vec::with_capacity(plans.len());
    for plan in plans {
        let curve_id = add_frame_line(sketch, plan.start, plan.end)?;
        members.push(FrameMemberPath {
            curve_id, body_name: plan.name.clone(), display_name: plan.name.clone(),
            length: plan.length(), start: plan.start, end: plan.end,
        });
    }
    Ok(members)
}

fn build_planned_frame_member_batch(
    sketch: &str,
    base_name: &str,
    profile: Value,
    members: &[FrameMemberPath],
    plans: &[FrameMemberGeometryPlan]
) -> Result<(), PluginError> {
    build_planned_frame_member_batch_located(sketch, base_name, profile, members, plans, None)
}

fn build_planned_frame_member_batch_located(
    sketch: &str,
    base_name: &str,
    profile: Value,
    members: &[FrameMemberPath],
    plans: &[FrameMemberGeometryPlan],
    locate: Option<[f64; 2]>
) -> Result<(), PluginError> {
    build_planned_frame_member_batch_located_options(
        sketch, base_name, profile, members, plans, locate, false, false
    )
}

fn build_planned_frame_member_batch_located_options(
    sketch: &str,
    base_name: &str,
    profile: Value,
    members: &[FrameMemberPath],
    plans: &[FrameMemberGeometryPlan],
    locate: Option<[f64; 2]>,
    fit_ends: bool,
    coped: bool
) -> Result<(), PluginError> {
    if members.len() != plans.len() {
        return Err(invalid("frame_member_plan", "Количество траекторий не совпадает с количеством предварительных планов."));
    }
    let ids: Vec<String> = plans.iter().map(|plan| plan.semantic_id.clone()).collect();
    PHYSICAL_MEMBER_KEYS.with(|keys| {
        let mut keys = keys.borrow_mut();
        if let Some(id) = ids.iter().find(|id| keys.contains(*id)) {
            return Err(invalid("physical_member_id", format!("ID линейной детали «{}» уже зарезервирован.", id)));
        }
        for id in &ids { keys.insert((*id).clone()); }
        Ok(())
    })?;
    if let Err(error) = build_named_frame_members_located_options(
        sketch, base_name, profile, members, locate, fit_ends, coped
    ) {
        PHYSICAL_MEMBER_KEYS.with(|keys| {
            let mut keys = keys.borrow_mut();
            for id in &ids { keys.remove(id); }
        });
        return Err(error);
    }
    for (member, plan) in members.iter().zip(plans) {
        record_material_member_with_identity(&plan.semantic_id, &member.display_name, &member.body_name,
            plan.role, member.length, plan.width, plan.height, member.start, member.end);
    }
    Ok(())
}

fn trim_roof_ties_to_rafter_pairs(
    ties: &[FrameMemberPath], rafters: &[FrameMemberPath], label: &str
) -> Result<(), PluginError> {
    if rafters.len() != ties.len() * 2 {
        return Err(invalid("roof_tie_joint", format!(
            "Для {label} ожидалось по два стропила на каждую связь: связей {}, стропил {}.",
            ties.len(), rafters.len()
        )));
    }
    for (index, tie) in ties.iter().enumerate() {
        let left_rafter = &rafters[index * 2].body_name;
        let right_rafter = &rafters[index * 2 + 1].body_name;
        commands::run("frame.trim", &json!({
            "members": [tie.body_name.clone()],
            "to": {"member": left_rafter},
            "end": "start",
            "gap": 0.0,
            "name": format!("{} {} — примыкание к левому стропилу", label, index + 1)
        }).to_string())?;
        commands::run("frame.trim", &json!({
            "members": [tie.body_name.clone()],
            "to": {"member": right_rafter},
            "end": "end",
            "gap": 0.0,
            "name": format!("{} {} — примыкание к правому стропилу", label, index + 1)
        }).to_string())?;
    }
    Ok(())
}

fn created_bodies_from_reply(raw: &str, expected_names: &[String]) -> Result<Vec<String>, PluginError> {
    let value: Value = serde_json::from_str(raw)
        .map_err(|e| invalid("frame.member", format!("Не удалось разобрать список созданных тел: {e}")))?;
    let names = value["created_bodies"].as_array()
        .ok_or_else(|| invalid("frame.member", "SolidCraft не вернул created_bodies; ведомость не может надёжно связать детали с телами."))?;

    let expected: BTreeSet<&str> = expected_names.iter().map(String::as_str).collect();
    if expected.len() != expected_names.len() || expected_names.iter().any(String::is_empty) {
        return Err(invalid("frame.member", "План содержит пустые или повторяющиеся имена физических деталей."));
    }

    // SolidCraft may report auxiliary bodies produced by fitted/coped member
    // geometry as well as the explicitly named frame members. Only the exact
    // names assigned to our sketch lines belong in the material schedule.
    let mut returned_counts = BTreeMap::<String, usize>::new();
    for name in names.iter().filter_map(Value::as_str) {
        *returned_counts.entry(name.to_string()).or_default() += 1;
    }

    let mut result = Vec::with_capacity(expected_names.len());
    for name in expected_names {
        match returned_counts.get(name).copied().unwrap_or(0) {
            1 => result.push(name.clone()),
            0 => return Err(invalid("frame.member", format!(
                "SolidCraft не вернул тело «{name}», назначенное соответствующей линии каркаса. Генерация ведомости остановлена, чтобы не перепутать марки деталей."
            ))),
            count => return Err(invalid("frame.member", format!(
                "SolidCraft вернул тело «{name}» {count} раз. Генерация ведомости остановлена из-за неоднозначной привязки марки детали."
            ))),
        }
    }
    Ok(result)
}
fn build_named_frame_members(
    sketch: &str,
    base_name: &str,
    profile: Value,
    members: &[FrameMemberPath]
) -> Result<(), PluginError> {
    build_named_frame_members_located(sketch, base_name, profile, members, None)
}

fn build_named_frame_members_located(
    sketch: &str,
    base_name: &str,
    profile: Value,
    members: &[FrameMemberPath],
    locate: Option<[f64; 2]>
) -> Result<(), PluginError> {
    build_named_frame_members_located_options(sketch, base_name, profile, members, locate, false, false)
}

fn build_named_frame_members_located_options(
    sketch: &str,
    base_name: &str,
    profile: Value,
    members: &[FrameMemberPath],
    locate: Option<[f64; 2]>,
    fit_ends: bool,
    coped: bool
) -> Result<(), PluginError> {
    if members.is_empty() { return Ok(()); }
    let lines: Vec<String> = members.iter().map(|member| member.curve_id.clone()).collect();
    let names: BTreeMap<String, String> = members.iter()
        .map(|member| (member.curve_id.clone(), member.body_name.clone()))
        .collect();
    let mut args = json!({
        "sketch": sketch,
        "lines": lines,
        "body_name": base_name,
        "names": names,
        "profile": profile
    });
    if let Some(point) = locate {
        args["locate"] = json!(point);
    }
    if fit_ends { args["fit_ends"] = json!(true); }
    if coped {
        args["corner"] = json!("butt");
        args["coped"] = json!(true);
    }
    let reply = commands::run("frame.member", &args.to_string())?;
    let expected_names: Vec<String> = members.iter().map(|member| member.body_name.clone()).collect();
    let created = created_bodies_from_reply(&reply, &expected_names)?;
    let expected: BTreeSet<String> = expected_names.iter().cloned().collect();
    let actual: BTreeSet<String> = created.into_iter().collect();
    if actual.len() != members.len() || actual != expected {
        return Err(invalid("frame.member", format!(
            "SolidCraft создал тела с именами, отличающимися от назначенных по ID линий. Ожидались: {}; получены: {}. Ведомость не будет привязана к неверным телам.",
            expected.into_iter().collect::<Vec<_>>().join(", "),
            actual.into_iter().collect::<Vec<_>>().join(", ")
        )));
    }
    Ok(())
}

fn current_body_names() -> Result<Vec<String>, PluginError> {
    let raw = commands::run("inspect.measure", r#"{"names_only":true}"#)?;
    let value: Value = serde_json::from_str(&raw)
        .map_err(|e| invalid("inspect.measure", format!("Не удалось прочитать список тел: {e}")))?;
    Ok(value["bodies"].as_array().map(|items| items.iter()
        .filter_map(|item| item["name"].as_str().map(str::to_string)).collect()).unwrap_or_default())
}
fn newly_created_body_names(before: &[String]) -> Result<Vec<String>, PluginError> {
    Ok(current_body_names()?.into_iter().filter(|name| !before.contains(name)).collect())
}
fn exact_interference_json(initial_body_names: &[String], parts: &[MaterialPart]) -> Value {
    let names = match newly_created_body_names(initial_body_names) {
        Ok(names) => names,
        Err(error) => return json!({"статус":"недоступно","ошибка":error.to_string(),
            "предупреждение":"Не удалось получить фактический список тел для точной проверки."}),
    };
    if names.len() < 2 {
        return json!({"статус":"не_требуется","тел_создано":names.len(),"точных_пересечений":0,
            "предупреждение":"Для точной проверки пересечений требуется не менее двух тел."});
    }
    let raw = match commands::run("inspect.interference", &json!({"bodies":names,"budget_s":2.0}).to_string()) {
        Ok(raw) => raw,
        Err(error) => return json!({"статус":"ошибка","тел_создано":names.len(),"ошибка":error.to_string(),
            "предупреждение":"Точная проверка объёмных пересечений не выполнена; геометрические зоны остаются предварительными кандидатами."}),
    };
    let value: Value = match serde_json::from_str(&raw) {
        Ok(value) => value,
        Err(error) => return json!({"статус":"ошибка_ответа","тел_создано":names.len(),"ошибка":error.to_string(),
            "предупреждение":"Не удалось разобрать результат точной проверки пересечений."}),
    };
    let by_body: BTreeMap<&str, &MaterialPart> = parts.iter().filter(|part| !part.body_name.is_empty())
        .map(|part| (part.body_name.as_str(), part)).collect();
    let enrich = |raw: &Value| {
        let mut item = raw.clone();
        let a = raw["a"].as_str().unwrap_or("");
        let b = raw["b"].as_str().unwrap_or("");
        if let Some(part) = by_body.get(a) {
            item["id_детали_а"] = json!(part.id); item["марка_детали_а"] = json!(part.mark);
            item["деталь_а"] = json!(part.name); item["роль_детали_а"] = json!(part.role);
            item["сборка_id_детали_а"] = json!(part.assembly_id);
            item["подсборка_id_детали_а"] = json!(part.subassembly_id);
        }
        if let Some(part) = by_body.get(b) {
            item["id_детали_б"] = json!(part.id); item["марка_детали_б"] = json!(part.mark);
            item["деталь_б"] = json!(part.name); item["роль_детали_б"] = json!(part.role);
            item["сборка_id_детали_б"] = json!(part.assembly_id);
            item["подсборка_id_детали_б"] = json!(part.subassembly_id);
        }
        item
    };
    let all_hits = value["interferences"].as_array().cloned().unwrap_or_default();
    let all_unchecked = value["unchecked"].as_array().cloned().unwrap_or_default();
    let exact_hits: Vec<Value> = all_hits.iter().take(80).map(enrich).collect();
    let unchecked: Vec<Value> = all_unchecked.iter().take(80).map(enrich).collect();
    let partial = value["budget_exceeded"].as_bool().unwrap_or(false)
        || value["pairs_not_checked"].as_u64().unwrap_or(0) > 0
        || value["truncated"].as_bool().unwrap_or(false);
    json!({
        "статус":if partial { "частично_выполнено" } else { "выполнено" },
        "метод":"inspect.interference — точное Boolean-пересечение фактических тел SolidCraft",
        "тел_создано":names.len(),"тел_проверено":value["checked"],"точных_пересечений":value["count"],
        "пересечений_показано":exact_hits.len(),"пересечений_не_поместилось":all_hits.len().saturating_sub(exact_hits.len()),
        "пар_кандидатов":value["pairs_candidate"],"пар_проверено_boolean":value["pairs_intersected"],
        "пар_отсеяно_без_boolean":value["pairs_cleared"],"пар_не_проверено":value["pairs_not_checked"],
        "пар_исключено":value["pairs_excluded"],"пар_пропущено_из-за_лимита":value["skipped_pairs"],
        "усечено":value["truncated"],"бюджет_превышен":value["budget_exceeded"],"время_мс":value["ms"],
        "точные_пересечения":exact_hits,"не_проверено":unchecked,
        "непроверенных_записей_не_поместилось":all_unchecked.len().saturating_sub(unchecked.len()),
        "предупреждение":"Проверяется объёмное Boolean-пересечение закрытых тел. Касание без общего объёма сюда не попадает; такие зоны остаются в отдельном реестре кандидатов. Незавершённые пары и превышение лимита нельзя трактовать как отсутствие пересечения."
    })
}

fn annotate_boolean_status(geometry: &mut Value, exact: &Value) {
    let pair_key = |a: &str, b: &str| {
        if a <= b { (a.to_string(), b.to_string()) } else { (b.to_string(), a.to_string()) }
    };
    let hits: BTreeSet<(String, String)> = exact["точные_пересечения"].as_array().into_iter().flatten()
        .filter_map(|item| Some(pair_key(item["a"].as_str()?, item["b"].as_str()?))).collect();
    let unchecked: BTreeSet<(String, String)> = exact["не_проверено"].as_array().into_iter().flatten()
        .filter_map(|item| Some(pair_key(item["a"].as_str()?, item["b"].as_str()?))).collect();
    let complete = exact["статус"].as_str() == Some("выполнено")
        && !exact["бюджет_превышен"].as_bool().unwrap_or(true)
        && !exact["усечено"].as_bool().unwrap_or(true)
        && exact["пар_не_проверено"].as_u64().unwrap_or(1) == 0
        && exact["пар_пропущено_из-за_лимита"].as_u64().unwrap_or(1) == 0
        && exact["пересечений_не_поместилось"].as_u64().unwrap_or(1) == 0
        && exact["непроверенных_записей_не_поместилось"].as_u64().unwrap_or(1) == 0;
    for key in ["контакты", "пересечения"] {
        if let Some(items) = geometry[key].as_array_mut() {
            for item in items {
                let a = item["имя_тела_а"].as_str().unwrap_or("");
                let b = item["имя_тела_б"].as_str().unwrap_or("");
                let pair = pair_key(a, b);
                let status = if a.is_empty() || b.is_empty() {
                    "имя_тела_не_определено"
                } else if hits.contains(&pair) {
                    "объёмное_пересечение_подтверждено"
                } else if unchecked.contains(&pair) {
                    "пара_не_проверена"
                } else if complete {
                    "объёмное_пересечение_не_обнаружено"
                } else {
                    "результат_не_определён"
                };
                item["результат_boolean"] = json!(status);
            }
        }
    }
}

fn classify_geometric_contact(a: &MaterialPart, b: &MaterialPart, approximate: bool)
    -> (&'static str, &'static str, &'static str, &'static str) {
    let (left, right) = if a.role <= b.role { (a.role, b.role) } else { (b.role, a.role) };
    let role_result = match (left, right) {
        ("header", "jack_stud") => ("W-HEADER-JACK", "Перемычка — опорная стойка"),
        ("cripple_stud" | "jack_stud" | "king_stud" | "wall_stud", "sill") =>
            ("W-SILL-FRAME", "Подоконная доска — каркас проёма"),
        ("rafter", "ridge") => ("R-RAFTER-RIDGE", "Стропило — коньковая доска"),
        ("gable_stud", "rafter") => ("R-RAFTER-GABLE", "Стропило — фронтонная стойка"),
        ("collar_tie" | "rafter_tie", "rafter") => ("R-RAFTER-TIE", "Стропило — затяжка"),
        ("brace", "bottom_plate" | "gable_stud" | "king_stud" | "top_plate" | "wall_stud") =>
            ("W-BRACE-FRAME", "Укосина — каркас стены"),
        ("blocking", "floor_joist" | "floor_rim") =>
            ("F-BLOCK-JOIST", "Распорка — балка пола или перекрытия"),
        ("rafter", "top_plate") =>
            ("R-RAFTER-WALL", "Стропило — верхняя обвязка стены"),
        ("bottom_plate", "wall_stud") | ("top_plate", "wall_stud") =>
            ("W-STUD-PLATE", "Стойка — обвязка стены"),
        ("jack_stud", "king_stud") | ("wall_stud", "wall_stud") =>
            ("W-STUD-PAIR", "Пара стоек каркаса"),
        _ => ("UNCLASSIFIED", "Не классифицировано"),
    };
    let (code, title, basis, confidence) = if role_result.0 != "UNCLASSIFIED" {
        (role_result.0, role_result.1, "По явно назначенным семантическим ролям", "средняя")
    } else {
        ("UNCLASSIFIED", "Не классифицировано", "Для пары ролей нет правила классификации", "нет")
    };
    if approximate && code != "UNCLASSIFIED" {
        (code, title, "Приближённая оболочка; требуется визуальная проверка", "низкая")
    } else {
        (code, title, basis, confidence)
    }
}

fn geometry_contact_register_json(parts: &[MaterialPart]) -> Value {
    const TOLERANCE_MM: f64 = 0.1;
    const MAX_DETAILS: usize = 80;
    let boxes: Vec<(&MaterialPart, [f64; 3], [f64; 3], bool)> = parts.iter().filter_map(|part| {
        if let Some(min) = part.corner {
            Some((part, min, [min[0]+part.length, min[1]+part.width, min[2]+part.height], false))
        } else if let Some([start, end]) = part.axis {
            let radius = (part.width*part.width + part.height*part.height).sqrt()/2.0;
            Some((part,
                [start[0].min(end[0])-radius,start[1].min(end[1])-radius,start[2].min(end[2])-radius],
                [start[0].max(end[0])+radius,start[1].max(end[1])+radius,start[2].max(end[2])+radius],true))
        } else { None }
    }).collect();
    let mut contacts=Vec::new(); let mut intersections=Vec::new();
    for i in 0..boxes.len() { for j in (i+1)..boxes.len() {
        let (a,amin,amax,aa)=boxes[i]; let (b,bmin,bmax,ba)=boxes[j];
        let overlap=[
            amax[0].min(bmax[0])-amin[0].max(bmin[0]),
            amax[1].min(bmax[1])-amin[1].max(bmin[1]),
            amax[2].min(bmax[2])-amin[2].max(bmin[2])
        ];
        let approximate=aa||ba;
        if overlap.iter().all(|v|*v>TOLERANCE_MM) {
            let (node_code, node_type, classification_basis, confidence) =
                classify_geometric_contact(a, b, approximate);
            let zone_center = [
                (amin[0].max(bmin[0]) + amax[0].min(bmax[0])) / 2.0,
                (amin[1].max(bmin[1]) + amax[1].min(bmax[1])) / 2.0,
                (amin[2].max(bmin[2]) + amax[2].min(bmax[2])) / 2.0
            ];
            intersections.push(json!({"id_детали_а":a.id,"марка_детали_а":a.mark,"деталь_а":a.name,"имя_тела_а":a.body_name,
                "сборка_id_детали_а":a.assembly_id,"подсборка_id_детали_а":a.subassembly_id,
                "id_детали_б":b.id,"марка_детали_б":b.mark,"деталь_б":b.name,"имя_тела_б":b.body_name,
                "сборка_id_детали_б":b.assembly_id,"подсборка_id_детали_б":b.subassembly_id,
                "код_узла":node_code,"тип_узла":node_type,
                "роль_детали_а":a.role,"роль_детали_б":b.role,
                "уверенность_классификации":confidence,"основание_классификации":classification_basis,
                "тип_геометрической_зоны":"перекрытие_оболочек_AABB",
                "центр_зоны_мм":zone_center,"размер_зоны_мм":overlap,
                "нормаль_зоны":null,
                "перекрытие_по_XYZ_мм":overlap,
                "объём_пересечения_оболочек_мм3":overlap[0]*overlap[1]*overlap[2],
                "крепёжные_точки_рассчитаны":false,
                "приближённая_геометрия":approximate}));
            continue;
        }
        for axis in 0..3 {
            let ab=(amax[axis]-bmin[axis]).abs()<=TOLERANCE_MM;
            let ba_touch=(bmax[axis]-amin[axis]).abs()<=TOLERANCE_MM;
            if !ab&&!ba_touch {continue;}
            let other:Vec<usize>=(0..3).filter(|v|*v!=axis).collect();
            let lo0=amin[other[0]].max(bmin[other[0]]); let hi0=amax[other[0]].min(bmax[other[0]]);
            let lo1=amin[other[1]].max(bmin[other[1]]); let hi1=amax[other[1]].min(bmax[other[1]]);
            if hi0-lo0>TOLERANCE_MM&&hi1-lo1>TOLERANCE_MM {
                let mut point=[0.0;3];
                point[axis]=if ab {(amax[axis]+bmin[axis])/2.0}else{(bmax[axis]+amin[axis])/2.0};
                point[other[0]]=(lo0+hi0)/2.0; point[other[1]]=(lo1+hi1)/2.0;
                let plane = ["X", "Y", "Z"][axis];
                let mut zone_size = [0.0; 3];
                zone_size[other[0]] = hi0 - lo0;
                zone_size[other[1]] = hi1 - lo1;
                let mut normal = [0.0; 3];
                normal[axis] = if ab { 1.0 } else { -1.0 };
                let (node_code, node_type, classification_basis, confidence) =
                    classify_geometric_contact(a, b, approximate);
                contacts.push(json!({"id_детали_а":a.id,"марка_детали_а":a.mark,"деталь_а":a.name,"имя_тела_а":a.body_name,
                    "сборка_id_детали_а":a.assembly_id,"подсборка_id_детали_а":a.subassembly_id,
                    "id_детали_б":b.id,"марка_детали_б":b.mark,"деталь_б":b.name,"имя_тела_б":b.body_name,
                    "сборка_id_детали_б":b.assembly_id,"подсборка_id_детали_б":b.subassembly_id,"код_узла":node_code,
                    "тип_узла":node_type,"роль_детали_а":a.role,"роль_детали_б":b.role,
                    "уверенность_классификации":confidence,"основание_классификации":classification_basis,
                    "тип_геометрической_зоны":"площадка_касания_AABB",
                    "плоскость":plane,"координаты_мм":point,"центр_зоны_мм":point,
                    "размер_зоны_мм":zone_size,"нормаль_зоны":normal,
                    "площадь_контакта_оболочек_мм2":(hi0-lo0)*(hi1-lo1),
                    "крепёжные_точки_рассчитаны":false,
                    "приближённая_геометрия":approximate}));
                break;
            }
        }
    }}
    let mut exact_pair_set: BTreeSet<(String, String)> = BTreeSet::new();
    let mut pairs_without_body_name = 0u32;
    for item in contacts.iter().chain(intersections.iter()) {
        let a = item["имя_тела_а"].as_str().unwrap_or("");
        let b = item["имя_тела_б"].as_str().unwrap_or("");
        if a.is_empty() || b.is_empty() { pairs_without_body_name += 1; continue; }
        let pair = if a <= b { (a.to_string(), b.to_string()) } else { (b.to_string(), a.to_string()) };
        exact_pair_set.insert(pair);
    }
    const MAX_EXACT_PAIRS: usize = 1000;
    let exact_pairs_total = exact_pair_set.len();
    let exact_pairs: Vec<Value> = exact_pair_set.iter().take(MAX_EXACT_PAIRS).map(|(a,b)| json!([a,b])).collect();
    let exact_pairs_omitted = exact_pairs_total.saturating_sub(exact_pairs.len());
    let mut classified_counts: BTreeMap<String, (u32, u32, u32)> = BTreeMap::new();
    let mut unclassified_count = 0u32;
    for item in contacts.iter().chain(intersections.iter()) {
        let code = item["код_узла"].as_str().unwrap_or("UNCLASSIFIED");
        if code == "UNCLASSIFIED" {
            unclassified_count += 1;
        } else {
            let counts = classified_counts.entry(code.to_string()).or_insert((0, 0, 0));
            counts.0 += 1;
            match item["уверенность_классификации"].as_str().unwrap_or("нет") {
                "средняя" => counts.1 += 1,
                "низкая" => counts.2 += 1,
                _ => {}
            }
        }
    }
    let classification_summary: Vec<Value> = classified_counts.iter().map(|(code, counts)| {
        let title = contacts.iter().chain(intersections.iter())
            .find(|item| item["код_узла"].as_str() == Some(code.as_str()))
            .and_then(|item| item["тип_узла"].as_str()).unwrap_or("Неизвестный узел");
        json!({"код_узла":code,"тип_узла":title,"количество_кандидатов":counts.0,"уверенность_средняя":counts.1,"уверенность_низкая":counts.2})
    }).collect();
    let ct=contacts.len(); let it=intersections.len();
    let shown_contacts:Vec<Value>=contacts.into_iter().take(MAX_DETAILS).collect();
    let shown_intersections:Vec<Value>=intersections.into_iter().take(MAX_DETAILS).collect();
    json!({"метод":"Явные семантические роли деталей; зоны контакта и перекрытия ограничивающих оболочек",
        "схема_ролей":2,
        "допуск_мм":TOLERANCE_MM,"всего_контактов_по_грани":ct,"всего_пересечений_оболочек":it,
        "контактов_показано":shown_contacts.len(),"пересечений_показано":shown_intersections.len(),
        "записей_контактов_не_поместилось":ct.saturating_sub(shown_contacts.len()),
        "записей_пересечений_не_поместилось":it.saturating_sub(shown_intersections.len()),
        "контакты":shown_contacts,"пересечения":shown_intersections,
        "сводка_классификации":classification_summary,"не_классифицировано":unclassified_count,
        "предупреждение":"Роли задаются явно в функциях построения деталей, а не выводятся из их названий. Контактные зоны рассчитаны по ограничивающим оболочкам: для solid.box — AABB, для frame.member — консервативная оболочка по оси и максимальному радиусу профиля. Возможны ложные кандидаты; зоны требуют визуальной проверки. Координаты зон не являются точками установки крепежа. Крепёж, пригодность узла и несущая способность не рассчитываются."
    })
}
fn connection_register_json(parts: &[MaterialPart]) -> Value {
    let categories: [(&str, &[&str], &str); 12] = [
        ("Стойки стен и фронтонов — соединение с обвязками", &["wall_stud", "gable_stud"], "Тип крепежа и схема соединения назначаются проектом; проверить оба конца стойки."),
        ("Обвязки стен — углы и стыки", &["bottom_plate", "top_plate"], "Угловые соединения и стыки досок требуют отдельного узла; крепёж не назначен."),
        ("Дверные и оконные узлы — коренные стойки", &["king_stud"], "Проверить соединение коренных стоек с обвязками и перемычками."),
        ("Дверные и оконные узлы — опорные стойки", &["jack_stud"], "Проверить опирание перемычки на опорные стойки."),
        ("Дверные и оконные узлы — короткие стойки", &["cripple_stud"], "Проверить крепление коротких стоек к обвязкам, перемычкам и подоконным доскам."),
        ("Дверные и оконные узлы — перемычки", &["header"], "Проверить опирание перемычки и способ крепления."),
        ("Оконные узлы — подоконные доски", &["sill"], "Проверить крепление подоконной доски к стойкам и коротким стойкам."),
        ("Пол и перекрытия — балки, лаги и распорки", &["floor_rim", "floor_joist", "blocking"], "Проверить опирание лаг на периметральные балки и крепление распорок."),
        ("Крыша — стропила и коньковая доска", &["rafter", "ridge"], "Проверить опирание стропил и соединение с коньковой доской."),
        ("Крыша — стропильные затяжки", &["rafter_tie"], "Проверить узлы крепления затяжек в нижней трети стропил; они должны обеспечивать непрерывную связь между наружными стенами."),
        ("Крыша — воротниковые связи", &["collar_tie"], "Проверить крепление воротниковых связей в верхней трети стропильной системы."),
        ("Стены — диагональные укосины", &["brace"], "Проверить концевые соединения укосин со стойками и обвязками."),
    ];
    let mut rows = Vec::new();
    for (node, roles, note) in categories {
        let matching: Vec<&MaterialPart> = parts.iter().filter(|part| roles.contains(&part.role)).collect();
        if matching.is_empty() { continue; }
        let examples: Vec<String> = matching.iter().take(4).map(|part| part.name.clone()).collect();
        let example_marks: Vec<String> = matching.iter().take(8).map(|part| part.mark.clone()).collect();
        let mut assemblies: BTreeMap<String, (String, BTreeMap<String, String>)> = BTreeMap::new();
        for part in &matching {
            let assembly = assemblies.entry(part.assembly_id.clone())
                .or_insert_with(|| (part.assembly_name.clone(), BTreeMap::new()));
            assembly.1.insert(part.subassembly_id.clone(), part.subassembly_name.clone());
        }
        let assembly_refs: Vec<Value> = assemblies.into_iter().map(|(assembly_id, (assembly_name, subs))| {
            json!({
                "сборка_id": assembly_id,
                "сборка": assembly_name,
                "подсборки": subs.into_iter().map(|(id, name)| json!({"id":id,"наименование":name})).collect::<Vec<_>>()
            })
        }).collect();
        rows.push(json!({
            "тип_узла": node,
            "количество_деталей": matching.len(),
            "примеры_деталей": examples,
            "примеры_марок": example_marks,
            "связанные_сборки_и_подсборки": assembly_refs,
            "статус_крепежа": "Не назначен",
            "примечание": note
        }));
    }
    json!({
        "назначение": "Реестр групп деталей и соединений, которые требуют выбора крепежа и проверки узлов.",
        "узлы": rows,
        "крепёж_назначен": false,
        "предупреждение": "Количество крепежа, диаметры, длины, шаг установки и несущая способность не рассчитываются. Эти параметры должен назначить конструктор по расчёту и документации производителя крепежа."
    })
}

// Возвращает длину заготовки и два размера сечения для ведомости.
 // У frame.member осевая длина хранится отдельно от профиля; у solid.box
 // заготовкой считается наибольший габарит, два остальных образуют сечение.
fn material_cut_dimensions(part: &MaterialPart) -> (f64, f64, f64) {
    if part.axis.is_some() {
        let mut section = [part.width, part.height];
        section.sort_by(|a, b| a.total_cmp(b));
        (part.length, section[0], section[1])
    } else {
        let dimensions = [part.length, part.width, part.height];
        let length_index = dimensions.iter().enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map(|(index, _)| index)
            .unwrap_or(0);
        let length = dimensions[length_index];
        let mut section = dimensions.iter().enumerate()
            .filter_map(|(index, value)| if index != length_index { Some(*value) } else { None })
            .collect::<Vec<_>>();
        section.sort_by(|a, b| a.total_cmp(b));
        (length, section[0], section[1])
    }
}

fn material_schedule_json(stock_length: f64, saw_kerf: f64) -> Value {
    let parts = MATERIAL_PARTS.with(|items| items.borrow().clone());
    let connection_register = connection_register_json(&parts);
    let mut groups: BTreeMap<(u64,u64,u64),u32> = BTreeMap::new();
    let mut cuts_by_section: BTreeMap<(u64,u64),Vec<(String,f64)>> = BTreeMap::new();
    let mut rows = Vec::new();
    let mut csv = String::from("ID сборки;Сборка;ID подсборки;Подсборка;Марка;ID детали;Наименование;Ширина сечения, мм;Высота сечения, мм;Длина, мм;Количество\n");
    let mut total_volume = 0.0;
    let mut total_length = 0.0;
    for part in &parts {
        let (length, w, h) = material_cut_dimensions(part);
        let key = ((length*10.0).round() as u64,(w*10.0).round() as u64,(h*10.0).round() as u64);
        *groups.entry(key).or_insert(0) += 1;
        cuts_by_section.entry(((w*10.0).round() as u64,(h*10.0).round() as u64))
            .or_insert_with(Vec::new).push((part.name.clone(),length));
        total_volume += part.length*part.width*part.height/1_000_000_000.0;
        total_length += length/1000.0;
        rows.push(json!({
            "id":part.id,"марка":part.mark,"наименование":part.name,"имя_тела":part.body_name,"роль":part.role,
            "сборка_id":part.assembly_id,"сборка":part.assembly_name,
            "подсборка_id":part.subassembly_id,"подсборка":part.subassembly_name,
            "длина_мм":(length*10.0).round()/10.0,
            "ширина_сечения_мм":(w*10.0).round()/10.0,"высота_сечения_мм":(h*10.0).round()/10.0
        }));
        csv.push_str(&format!("{};{};{};{};{};{};{};{};{};{};1\n",
            part.assembly_id,part.assembly_name,part.subassembly_id,part.subassembly_name,
            part.mark,part.id,part.name.replace(';',","),
            (w*10.0).round()/10.0,(h*10.0).round()/10.0,(length*10.0).round()/10.0));
    }
    let grouped: Vec<Value> = groups.into_iter().map(|((l,w,h),qty)| {
        let (length,width,height)=(l as f64/10.0,w as f64/10.0,h as f64/10.0);
        json!({"сечение_мм":format!("{}×{}",width,height),"длина_мм":length,"количество":qty,
            "суммарная_длина_м":(length*qty as f64/1000.0*100.0).round()/100.0})
    }).collect();

    // First-fit decreasing: детали одного сечения раскладываются по стандартным заготовкам.
    let mut cutting_sections = Vec::new();
    let mut total_bars = 0u32;
    let mut total_offcut = 0.0;
    let mut oversized = Vec::new();
    for ((w,h), mut items) in cuts_by_section {
        items.sort_by(|a,b| b.1.total_cmp(&a.1));
        let mut bars: Vec<Vec<(String,f64)>> = Vec::new();
        let mut used: Vec<f64> = Vec::new();
        for (name,length) in items {
            if length > stock_length {
                oversized.push(json!({"деталь":name,"длина_мм":length,"длина_заготовки_мм":stock_length}));
                continue;
            }
            let target = used.iter().position(|u| {
                let kerf = if *u > 0.0 { saw_kerf } else { 0.0 };
                *u + kerf + length <= stock_length + 0.001
            });
            if let Some(index) = target {
                used[index] += saw_kerf + length;
                bars[index].push((name,length));
            } else {
                used.push(length);
                bars.push(vec![(name,length)]);
            }
        }
        let mut bar_rows = Vec::new();
        for (index, bar) in bars.iter().enumerate() {
            let cuts: Vec<Value> = bar.iter().map(|(name,length)| json!({
                "деталь":name,"длина_мм":(length*10.0).round()/10.0
            })).collect();
            let leftover = (stock_length - used[index]).max(0.0);
            total_offcut += leftover;
            bar_rows.push(json!({
                "номер":index+1,
                "раскрой":cuts,
                "использовано_мм":(used[index]*10.0).round()/10.0,
                "остаток_мм":(leftover*10.0).round()/10.0
            }));
        }
        total_bars += bars.len() as u32;
        cutting_sections.push(json!({
            "сечение_мм":format!("{}×{}",w as f64/10.0,h as f64/10.0),
            "количество_заготовок":bars.len(),
            "заготовки":bar_rows
        }));
    }

    let mut assembly_groups: BTreeMap<String, (String, BTreeMap<String, (String, Vec<&MaterialPart>)>)> = BTreeMap::new();
    for part in &parts {
        let assembly = assembly_groups.entry(part.assembly_id.clone())
            .or_insert_with(|| (part.assembly_name.clone(), BTreeMap::new()));
        let subassembly = assembly.1.entry(part.subassembly_id.clone())
            .or_insert_with(|| (part.subassembly_name.clone(), Vec::new()));
        subassembly.1.push(part);
    }
    let assembly_register: Vec<Value> = assembly_groups.into_iter().map(|(assembly_id, (assembly_name, subassemblies))| {
        let sub_rows: Vec<Value> = subassemblies.into_iter().map(|(sub_id, (sub_name, sub_parts))| {
            json!({"id":sub_id,"наименование":sub_name,"количество_деталей":sub_parts.len()})
        }).collect();
        let quantity: usize = sub_rows.iter().map(|row| row["количество_деталей"].as_u64().unwrap_or(0) as usize).sum();
        json!({"id":assembly_id,"наименование":assembly_name,"количество_деталей":quantity,"подсборки":sub_rows})
    }).collect();

    json!({
        "деталей_в_ведомости":parts.len(),
        "реестр_сборок":assembly_register,
        "суммарная_длина_пиломатериала_м":(total_length*100.0).round()/100.0,
        "ориентировочный_объём_м3":(total_volume*1000.0).round()/1000.0,
        "группировка_по_сечению_и_длине":grouped,
        "поштучная_ведомость":rows,
        "csv":csv,
        "реестр_крепёжных_узлов": connection_register,
        "карта_раскроя":{
            "длина_заготовки_мм":stock_length,
            "ширина_пропила_мм":saw_kerf,
            "алгоритм":"First Fit Decreasing",
            "всего_заготовок":total_bars,
            "суммарный_остаток_мм":(total_offcut*10.0).round()/10.0,
            "по_сечениям":cutting_sections,
            "детали_длиннее_заготовки":oversized
        }
    })
}

fn inspect_fastener_catalog(enabled: bool, family: &str) -> Value {
    if !enabled {
        return json!({"проверка":"Отключена пользователем"});
    }
    let params = if family.trim().is_empty() {
        json!({})
    } else {
        json!({"family": family.trim()})
    };
    match commands::run("parts.library", &params.to_string()) {
        Ok(raw) => match serde_json::from_str::<Value>(&raw) {
            Ok(catalog) => json!({
                "проверка":"Каталог получен из SolidCraft",
                "данные":catalog,
                "примечание":"Это перечень стандартных деталей, доступных в текущей библиотеке SolidCraft. Наличие позиции не означает, что она подходит для конкретного несущего узла."
            }),
            Err(error) => json!({
                "проверка":"Команда выполнена, но ответ каталога не удалось разобрать",
                "ошибка":error.to_string()
            })
        },
        Err(error) => json!({
            "проверка":"Каталог стандартных деталей недоступен",
            "ошибка":format!("{error:?}"),
            "примечание":"Генерация каркаса продолжена без каталога. Проверьте поддержку parts.library в установленной версии SolidCraft."
        })
    }
}

fn assembly_joint_schedule_json() -> Value {
    let parts = MATERIAL_PARTS.with(|items| items.borrow().clone());
    let registry = assembly_node_registry_json(&parts);
    let nodes = registry["узлы"].as_array().cloned().unwrap_or_default();
    let mut grouped = BTreeMap::<String, (String, Vec<Value>)>::new();
    for node in &nodes {
        let code = node["код_типа"].as_str().unwrap_or("UNKNOWN").to_string();
        let title = node["наименование"].as_str().unwrap_or("Неизвестный узел").to_string();
        grouped.entry(code).or_insert_with(|| (title, Vec::new())).1.push(node.clone());
    }
    let summary: Vec<Value> = grouped.into_iter().map(|(code, (title, items))| json!({
        "код_узла": code,
        "соединение": title,
        "количество_кандидатов": items.len(),
        "узлы": items
    })).collect();
    json!({
        "назначение": "Реестр предварительных кандидатов монтажных узлов, каждый узел связан с конкретными деталями и координатой.",
        "всего_кандидатов": registry["всего_кандидатов"],
        "по_типам": summary,
        "реестр": registry,
        "крепёжная_спецификация_готова": false,
        "предупреждение": registry["предупреждение"]
    })
}

struct Plugin;

#[derive(Clone, Copy)]
struct Opening {
    left: f64,
    width: f64,
    bottom: f64,
    height: f64,
    is_door: bool,
    full_height_studs: u32,
}

impl Opening {
    fn right(&self) -> f64 { self.left + self.width }
    fn top(&self) -> f64 { self.bottom + self.height }
}

impl Guest for Plugin {
    fn execute(entry: String, params: String) -> Result<String, PluginError> {
        if entry == "refresh-frame-ui" || entry == "select-stage" || entry == "open-stage-settings" {
            let ui_params: Value = serde_json::from_str(&params)
                .map_err(|e| invalid("params", format!("Не удалось прочитать событие интерфейса: {e}")))?;
            return ui::execute(&entry, &ui_params).map(|result| result.to_string());
        }
        if entry == "select-build-plane" || entry == "setup-frame-project" || entry == "create-foundation" {
            let stage_params: Value = serde_json::from_str(&params)
                .map_err(|e| invalid("params", format!("Не удалось прочитать параметры этапа: {e}")))?;
            let has_values = match entry.as_str() {
                "select-build-plane" => stage_params.get("plane").is_some(),
                "setup-frame-project" => stage_params.get("width").is_some() || stage_params.get("depth").is_some(),
                "create-foundation" => stage_params.get("foundation_type").is_some(),
                _ => false,
            };
            if !has_values {
                forms::open(&entry, "{}")?;
                return Ok(json!({"status": "form_opened", "entry": entry}).to_string());
            }
            let result = foundation_stage::execute(&entry, &stage_params)?;
            let _ = ui::refresh_panels();
            return Ok(result.to_string());
        }
        if entry == "prototype-box-batch-svg" {
            let prototype_params: Value = serde_json::from_str(&params)
                .map_err(|e| invalid("params", format!("Не удалось прочитать параметры: {e}")))?;
            if prototype_params["run_test"].as_bool() != Some(true) {
                return Err(invalid("run_test", "Для запуска прототипа явно включите создание тестовых деталей."));
            }
            reset_material_parts();
            return svg_batch_adapter::run_prototype().map(|result| result.to_string());
        }
        if entry != "create-frame-house" {
            return Err(invalid("entry", format!("Неизвестная операция: {entry}")));
        }
        foundation_stage::legacy_plane_preflight()?;
        reset_material_parts();
        let p: Value = serde_json::from_str(&params)
            .map_err(|e| invalid("params", format!("Не удалось прочитать параметры: {e}")))?;

        let width = number(&p, "width", 8000.0)?;
        let depth = number(&p, "depth", 6000.0)?;
        let wall_height = number(&p, "wall_height", 2700.0)?;
        let mut internal_walls = Vec::<WallAxisDefinition>::new();
        if let Some(items) = p["internal_walls"].as_array() {
            if items.len() > 40 {
                return Err(invalid("internal_walls", "Допускается не более 40 внутренних перегородок."));
            }
            let mut ids = ["W1", "W2", "W3", "W4"].iter().map(|id| id.to_string()).collect::<BTreeSet<String>>();
            for (index, item) in items.iter().enumerate() {
                let id = item["id"].as_str().unwrap_or("").trim().to_string();
                let name = item["name"].as_str().unwrap_or("").trim().to_string();
                let x1 = item["x1"].as_f64().ok_or_else(|| invalid("internal_walls", format!("У перегородки {} отсутствует числовая координата x1.", index + 1)))?;
                let y1 = item["y1"].as_f64().ok_or_else(|| invalid("internal_walls", format!("У перегородки {} отсутствует числовая координата y1.", index + 1)))?;
                let x2 = item["x2"].as_f64().ok_or_else(|| invalid("internal_walls", format!("У перегородки {} отсутствует числовая координата x2.", index + 1)))?;
                let y2 = item["y2"].as_f64().ok_or_else(|| invalid("internal_walls", format!("У перегородки {} отсутствует числовая координата y2.", index + 1)))?;
                let height = item["height"].as_f64().unwrap_or(wall_height);
                if id.is_empty() || name.is_empty() || !ids.insert(id.clone()) {
                    return Err(invalid("internal_walls", format!("У перегородки {} должен быть уникальный ID и непустое название.", index + 1)));
                }
                if ![x1, y1, x2, y2, height].iter().all(|v| v.is_finite())
                    || x1 < 0.0 || x1 > width || x2 < 0.0 || x2 > width
                    || y1 < 0.0 || y1 > depth || y2 < 0.0 || y2 > depth
                    || height <= 0.0 || height > wall_height
                    || ((x2 - x1).powi(2) + (y2 - y1).powi(2)) < 1.0 {
                    return Err(invalid("internal_walls", format!("Перегородка {} должна иметь ненулевую длину, находиться внутри габаритов здания и иметь высоту от 1 мм до высоты наружной стены.", id)));
                }
                internal_walls.push(WallAxisDefinition {
                    id, name, wall_type: "внутренняя".to_string(),
                    start: [x1, y1, 0.0], end: [x2, y2, 0.0], height
                });
            }
        }
        let stud_width = number(&p, "stud_width", 50.0)?;
        let stud_depth = number(&p, "stud_depth", 150.0)?;
        let door_header_height = number(&p, "door_header_height", stud_width)?;
        let door_header_depth = number(&p, "door_header_depth", stud_depth)?;
        let door_header_layers = integer(&p, "door_header_layers", 1)?;
        let door_support_layers = integer(&p, "door_support_layers", 1)?;
        // Пользователь вводит скорость в м/с; таблица IRC R602.7.5 использует mph.
        let ultimate_wind_speed_ms = number(&p, "ultimate_wind_speed_ms", 49.2)?;
        let ultimate_wind_speed_mph = ultimate_wind_speed_ms * 2.236_936_292_054_4;
        let wind_exposure = p["wind_exposure"].as_str().unwrap_or("B");
        if !(22.4..80.5).contains(&ultimate_wind_speed_ms) || !["B", "C"].contains(&wind_exposure) {
            return Err(invalid("wind_design", "Для таблицы R602.7.5 укажите скорость ветра 50–180 mph и категорию экспозиции B или C."));
        }
        let spacing = number(&p, "stud_spacing", 600.0)?;
        let top_plates = integer(&p, "top_plates", 2)?;
        let corner_posts = p["include_corner_posts"].as_bool().unwrap_or(true);
        let floor_frame = p["include_floor_frame"].as_bool().unwrap_or(true);
        let floor_spacing = number(&p, "floor_joist_spacing", 600.0)?;
        let interfloor_frame = p["include_interfloor_frame"].as_bool().unwrap_or(false);
        let interfloor_spacing = number(&p, "interfloor_joist_spacing", 600.0)?;
        let roof_enabled = p["include_gable_roof"].as_bool().unwrap_or(false);
        let shed_roof_enabled = p["include_shed_roof"].as_bool().unwrap_or(false);
        if roof_enabled && shed_roof_enabled {
            return Err(invalid("include_shed_roof", "Выберите один тип крыши: двускатную или односкатную. Одновременная генерация двух типов не поддерживается."));
        }
        let shed_roof_rise = number(&p, "shed_roof_rise", 1200.0)?;
        let shed_roof_direction = p["shed_roof_direction"].as_str().unwrap_or("по ширине X").to_string();
        let roof_overhang = number(&p, "roof_overhang", 300.0)?;
        let gable_rake_overhang = number(&p, "gable_rake_overhang", 300.0)?;
        let roof_rise = number(&p, "roof_rise", 1800.0)?;
        let rafter_spacing = number(&p, "rafter_spacing", 600.0)?;
        let rafter_width = number(&p, "rafter_width", 50.0)?;
        let rafter_height = number(&p, "rafter_height", 200.0)?;
        let collar_ties_enabled = p["include_collar_ties"].as_bool().unwrap_or(false);
        let collar_tie_width = number(&p, "collar_tie_width", 50.0)?;
        let collar_tie_height = number(&p, "collar_tie_height", 150.0)?;
        let rafter_ties_enabled = p["include_rafter_ties"].as_bool().unwrap_or(true);
        let rafter_tie_width = number(&p, "rafter_tie_width", 50.0)?;
        let rafter_tie_height = number(&p, "rafter_tie_height", 150.0)?;
        let wall_bracing_enabled = p["include_wall_bracing"].as_bool().unwrap_or(true);
        let brace_width = number(&p, "brace_width", 40.0)?;
        let brace_height = number(&p, "brace_height", 100.0)?;
        let brace_bay_width = number(&p, "brace_bay_width", 1800.0)?;
        let stock_length = number(&p, "stock_length", 6000.0)?;
        let saw_kerf = number(&p, "saw_kerf", 3.0)?;
        let preflight_only = p["preflight_only"].as_bool().unwrap_or(false);
        let host_call_budget = integer(&p, "host_call_budget", 2000)?;
        if !(100..=10000).contains(&host_call_budget) {
            return Err(invalid("host_call_budget", "Бюджет обращений должен быть от 100 до 10000."));
        }

        if !(2000.0..=30000.0).contains(&width)
            || !(2000.0..=30000.0).contains(&depth)
            || !(1800.0..=6000.0).contains(&wall_height)
            || !(30.0..=100.0).contains(&stud_width)
            || !(80.0..=250.0).contains(&stud_depth)
            || !(50.0..=600.0).contains(&door_header_height)
            || !(80.0..=250.0).contains(&door_header_depth)
            || door_header_depth > stud_depth
            || !(1..=4).contains(&door_header_layers)
            || !(1..=4).contains(&door_support_layers)
            || !(300.0..=1000.0).contains(&spacing)
            || !(1..=3).contains(&top_plates)
            || !(300.0..=1000.0).contains(&floor_spacing)
            || !(300.0..=1000.0).contains(&interfloor_spacing)
            || !(0.0..=1000.0).contains(&roof_overhang)
            || !(0.0..=1000.0).contains(&gable_rake_overhang)
            || !(300.0..=6000.0).contains(&roof_rise)
            || !(300.0..=6000.0).contains(&shed_roof_rise)
            || !["по ширине X", "по глубине Y"].contains(&shed_roof_direction.as_str())
            || !(300.0..=1000.0).contains(&rafter_spacing)
            || !(30.0..=100.0).contains(&rafter_width)
            || !(100.0..=300.0).contains(&rafter_height)
            || !(30.0..=100.0).contains(&collar_tie_width)
            || !(100.0..=250.0).contains(&collar_tie_height)
            || !(30.0..=100.0).contains(&rafter_tie_width)
            || !(100.0..=250.0).contains(&rafter_tie_height)
            || !(30.0..=100.0).contains(&brace_width)
            || !(80.0..=200.0).contains(&brace_height)
            || !(1200.0..=3000.0).contains(&brace_bay_width)
            || !(2000.0..=12000.0).contains(&stock_length)
            || !(1.0..=8.0).contains(&saw_kerf)
        {
            return Err(invalid("dimensions", "Один или несколько параметров выходят за допустимые пределы."));
        }
        if roof_enabled && shed_roof_enabled {
            return Err(invalid("roof_type", "Выберите только один вариант: двускатную или односкатную крышу."));
        }
        if width <= 2.0 * stud_depth || depth <= 2.0 * stud_depth || wall_height <= (top_plates as f64 + 1.0) * stud_width {
            return Err(invalid("dimensions", "Габариты дома слишком малы для выбранного сечения пиломатериала и количества обвязок."));
        }

        let door = if p["front_door_enabled"].as_bool().unwrap_or(true) {
            Some(Opening {
                left: number(&p, "front_door_offset", 900.0)?,
                width: number(&p, "front_door_width", 900.0)?,
                bottom: 0.0,
                height: number(&p, "front_door_height", 2100.0)?,
                is_door: true,
                full_height_studs: 1,
            })
        } else { None };

        let window = if p["front_window_enabled"].as_bool().unwrap_or(true) {
            Some(Opening {
                left: number(&p, "front_window_offset", 3000.0)?,
                width: number(&p, "front_window_width", 1200.0)?,
                bottom: number(&p, "front_window_sill", 900.0)?,
                height: number(&p, "front_window_height", 1200.0)?,
                is_door: false,
                full_height_studs: 1,
            })
        } else { None };

        let rear_door = if p["rear_door_enabled"].as_bool().unwrap_or(false) {
            Some(Opening { left: number(&p, "rear_door_offset", 900.0)?,
                width: number(&p, "rear_door_width", 900.0)?, bottom: 0.0,
                height: number(&p, "rear_door_height", 2100.0)?, is_door: true, full_height_studs: 1 })
        } else { None };
        let rear_window = if p["rear_window_enabled"].as_bool().unwrap_or(false) {
            Some(Opening { left: number(&p, "rear_window_offset", 3000.0)?,
                width: number(&p, "rear_window_width", 1200.0)?,
                bottom: number(&p, "rear_window_sill", 900.0)?,
                height: number(&p, "rear_window_height", 1200.0)?, is_door: false, full_height_studs: 1 })
        } else { None };

        let door = door.map(|mut o| { o.full_height_studs = required_full_height_studs(o.width, ultimate_wind_speed_mph, wind_exposure).unwrap_or(1); o });
        let window = window.map(|mut o| { o.full_height_studs = required_full_height_studs(o.width, ultimate_wind_speed_mph, wind_exposure).unwrap_or(1); o });
        let rear_door = rear_door.map(|mut o| { o.full_height_studs = required_full_height_studs(o.width, ultimate_wind_speed_mph, wind_exposure).unwrap_or(1); o });
        let rear_window = rear_window.map(|mut o| { o.full_height_studs = required_full_height_studs(o.width, ultimate_wind_speed_mph, wind_exposure).unwrap_or(1); o });
        let stud_top = wall_height - top_plates as f64 * stud_width;
        for (name, opening) in [("передняя дверь", door), ("переднее окно", window), ("задняя дверь", rear_door), ("заднее окно", rear_window)] {
            if let Some(o) = opening {
                if required_full_height_studs(o.width, ultimate_wind_speed_mph, wind_exposure).is_none() {
                    return Err(invalid(name, format!("Пролёт проёма «{name}» или ветровые условия выходят за область Table R602.7.5. Требуется отдельный расчёт конструктора; генерация остановлена, чтобы не назначать недостаточное число полноразмерных стоек.")));
                }
                validate_opening_dimensions(name, o)?;
                if o.width < 2.0 * stud_width || o.left < 2.0 * stud_width || o.top() < 2.0 * stud_width
                    || o.left < (o.full_height_studs as f64 + 1.0) * stud_width
                    || o.right() > width - o.full_height_studs as f64 * stud_width
                    || o.top() + door_header_height > stud_top
                    || (!o.is_door && o.bottom < 2.0 * stud_width)
                {
                    return Err(invalid(name, format!("Параметры проёма «{name}» не помещаются в стену или слишком малы для выбранного сечения стоек.")));
                }
            }
        }
        for (d, w) in [(door, window), (rear_door, rear_window)] {
            if let (Some(d), Some(w)) = (d, w) {
                if d.left < w.right() + 2.0 * stud_width && w.left < d.right() + 2.0 * stud_width {
                    return Err(invalid("openings", "Дверной и оконный проёмы одной стены пересекаются или расположены слишком близко."));
                }
            }
        }

        let perimeter_layout = domain_core::wall_layout::RectangularPerimeterLayout::new(width, depth, stud_depth)
            .ok_or_else(|| invalid("wall_layout", "Толщина наружной стены не помещается в габариты прямоугольного периметра."))?;
        let side_length = perimeter_layout.side_wall_length;
        let assign_full_height = |opening: Option<Opening>| -> Option<Opening> {
            opening.map(|mut o| { o.full_height_studs = required_full_height_studs(o.width, ultimate_wind_speed_mph, wind_exposure).unwrap_or(1); o })
        };
        let left_door = assign_full_height(read_opening(&p, "left_door", true)?);
        let left_window = assign_full_height(read_opening(&p, "left_window", false)?);
        let right_door = assign_full_height(read_opening(&p, "right_door", true)?);
        let right_window = assign_full_height(read_opening(&p, "right_window", false)?);
        for (name, opening) in [("левая дверь", left_door), ("левое окно", left_window),
            ("правая дверь", right_door), ("правое окно", right_window)] {
            if let Some(o) = opening {
                if required_full_height_studs(o.width, ultimate_wind_speed_mph, wind_exposure).is_none() {
                    return Err(invalid(name, format!("Пролёт проёма «{name}» или ветровые условия выходят за область Table R602.7.5. Требуется отдельный расчёт конструктора.")));
                }
                validate_opening_dimensions(name, o)?;
                if o.width < 2.0 * stud_width || o.left < (o.full_height_studs as f64 + 1.0) * stud_width || o.top() < 2.0 * stud_width
                    || o.right() > side_length - o.full_height_studs as f64 * stud_width
                    || o.top() + if o.is_door { door_header_height } else { stud_width } > stud_top
                    || (!o.is_door && o.bottom < 2.0 * stud_width) {
                    return Err(invalid(name, format!("Проём «{name}» не помещается в боковую стену или слишком мал для выбранного сечения стоек.")));
                }
            }
        }
        for (d, w) in [(left_door, left_window), (right_door, right_window)] {
            if let (Some(d), Some(w)) = (d, w) {
                if d.left < w.right() + 2.0 * stud_width && w.left < d.right() + 2.0 * stud_width {
                    return Err(invalid("side_openings", "Дверной и оконный проёмы одной боковой стены пересекаются или расположены слишком близко."));
                }
            }
        }

        // C22: предварительная оценка до первого создания тела. Это диапазон,
        // а не счётчик фактических host calls: стоимость зависит от реализации SolidCraft.
        let side_length_estimate = perimeter_layout.side_wall_length;
        let mut estimated_members = 2.0 * ((width / spacing).ceil() + 1.0)
            + 2.0 * ((side_length_estimate / spacing).ceil() + 1.0)
            + 4.0 * (top_plates as f64 + 1.0)
            + if corner_posts { 8.0 } else { 0.0 };
        let opening_count = [
            door, window, rear_door, rear_window,
            read_opening(&p, "left_door", true)?, read_opening(&p, "left_window", false)?,
            read_opening(&p, "right_door", true)?, read_opening(&p, "right_window", false)?
        ].iter().filter(|item| item.is_some()).count() as f64;
        estimated_members += opening_count * 6.0;
        if floor_frame { estimated_members += (width / floor_spacing).ceil() + 3.0; }
        if interfloor_frame { estimated_members += (width / interfloor_spacing).ceil() + 3.0; }
        if roof_enabled {
            // Число пар стропил соответствует фактическим позициям вдоль конька (ось Y).
            let rafter_pairs = stud_positions(depth + 2.0 * gable_rake_overhang, rafter_width, rafter_spacing).len() as f64;
            estimated_members += rafter_pairs * 2.0;
            // Коньковая доска — отдельная деталь.
            estimated_members += 1.0;
            if collar_ties_enabled { estimated_members += rafter_pairs; }
            if rafter_ties_enabled { estimated_members += rafter_pairs; }
            // Фронтонные стойки распределяются по ширине дома на двух торцах.
            estimated_members += 2.0 * ((width / spacing).ceil() + 1.0);
        }
        let mut slope_cut_member_estimate = 0.0_f64;
        if shed_roof_enabled {
            let roof_length = if shed_roof_direction == "по ширине X" { depth } else { width };
            let rafter_count = stud_positions(roof_length + 2.0 * roof_overhang, rafter_width, rafter_spacing).len() as f64;
            estimated_members += rafter_count;
            let slope_wall_length = if shed_roof_direction == "по ширине X" { width } else { side_length_estimate };
            slope_cut_member_estimate = 2.0 * stud_positions(slope_wall_length, stud_width, spacing).len() as f64;
            let slope_openings: Vec<Opening> = if shed_roof_direction == "по ширине X" {
                [door, window, rear_door, rear_window].iter().filter_map(|o| *o).collect()
            } else {
                [left_door, left_window, right_door, right_window].iter().filter_map(|o| *o).collect()
            };
            for opening in slope_openings {
                slope_cut_member_estimate += 2.0 + (opening.width / spacing).ceil();
            }
        }
        if wall_bracing_enabled { estimated_members += 4.0; }
        for wall in &internal_walls {
            let length = (wall.end[0] - wall.start[0]).abs().max((wall.end[1] - wall.start[1]).abs());
            estimated_members += (length / spacing).ceil() + 2.0 + top_plates as f64 + 1.0;
        }
        let estimated_bodies_low = estimated_members.floor().max(1.0) as u64;
        let estimated_bodies_high = (estimated_members.ceil() * 1.25 + 12.0).ceil() as u64;
        let component_enabled = false;
        let exact_enabled = false;
        let drawings_enabled = false;
        // Наклонные стойки строятся эскизным профилем: четыре host-вызова
        // вместо одного solid.box. Разницу учитываем в оценке нагрузки.
        let slope_calls_low = (slope_cut_member_estimate.ceil() as u64) * 3;
        let slope_calls_high = (slope_cut_member_estimate.ceil() as u64) * 2;
        let estimated_calls_low = estimated_bodies_low + 12 + slope_calls_low
            + if component_enabled { estimated_bodies_low * 3 + 12 } else { 0 }
            + if exact_enabled { 8 } else { 0 }
            + if drawings_enabled { 20 } else { 0 };
        let estimated_calls_high = estimated_bodies_high * 2 + 30 + slope_calls_high
            + if component_enabled { estimated_bodies_high * 4 + 20 } else { 0 }
            + if exact_enabled { 20 } else { 0 }
            + if drawings_enabled { 100 } else { 0 };
        let budget_exceeded = estimated_calls_high > host_call_budget as u64;
        let preflight_report = json!({
            "статус": if budget_exceeded { "оценка_выше_бюджета" } else { "оценка_в_пределах_бюджета" },
            "режим": "предварительная_оценка_без_создания_геометрии",
            "оценка_количества_тел": {"от": estimated_bodies_low, "до": estimated_bodies_high},
            "оценка_host_calls": {"от": estimated_calls_low, "до": estimated_calls_high},
            "бюджет_host_calls": host_call_budget,
            "верхняя_оценка_превышает_бюджет": budget_exceeded,
            "учтено": {
                "каркас_пола": floor_frame, "межэтажное_перекрытие": interfloor_frame,
                "двускатная_крыша": roof_enabled, "односкатная_крыша": shed_roof_enabled,
                "укосины": wall_bracing_enabled,
                "внутренние_перегородки": internal_walls.len(),
                "точные_геометрические_проверки": exact_enabled,
                "компоненты_solidcraft": component_enabled, "чертежи": drawings_enabled
            },
            "предупреждение": "Оценка ориентировочная и не является гарантией лимита. Фактическое число обращений зависит от количества деталей, проёмов, узлов и внутренней реализации команд SolidCraft."
        });
        if preflight_only { return Ok(preflight_report.to_string()); }
        let initial_body_names = current_body_names()?;

        let mut count = 0u32;
        let mut studs = 0u32;
        let mut plates = 0u32;
        let mut headers = 0u32;

        if floor_frame {
            build_floor_frame("Пол первого этажа", width, depth, stud_width, stud_depth, floor_spacing, -stud_depth,
                &mut count, &mut plates)?;
        }
        if interfloor_frame {
            build_floor_frame("Межэтажное перекрытие", width, depth, stud_width, stud_depth, interfloor_spacing, wall_height,
                &mut count, &mut plates)?;
        }
        let mut roof_members = 0u32;
        let mut collar_ties = 0u32;
        let mut rafter_ties = 0u32;
        let mut gable_studs = 0u32;
        if roof_enabled {
            let roof_lower_offset = (roof_rise / (width / 2.0)) * stud_depth.min((rafter_height / 4.0) / (roof_rise / (width / 2.0)));
            let result = build_gable_roof(width, depth, wall_height, stud_depth,
                roof_overhang, gable_rake_overhang, roof_rise,
                rafter_spacing, rafter_width, rafter_height,
                collar_ties_enabled, collar_tie_width, collar_tie_height,
                rafter_ties_enabled, rafter_tie_width, rafter_tie_height)?;
            roof_members = result.0;
            collar_ties = result.1;
            rafter_ties = result.2;
            count += roof_members;
            gable_studs = build_gable_end_studs(width, depth, wall_height, roof_rise,
                stud_width, stud_depth, spacing, rafter_width, rafter_height,
                roof_lower_offset, &mut count, &mut studs)?;
        } else if shed_roof_enabled {
            roof_members = build_shed_roof(width, depth, wall_height, stud_depth, roof_overhang, shed_roof_rise,
                rafter_spacing, rafter_width, rafter_height, &shed_roof_direction)?;
            count += roof_members;
        }

        // Общая осевая модель для физических примыканий: наружный периметр
        // плюс внутренние перегородки. Оси наружных стен совпадают с их
        // наружными гранями; внутренний торец ветви поэтому смещается на sd.
        let mut physical_wall_axes = vec![
            WallAxisDefinition { id: "W1".to_string(), name: "Передняя стена".to_string(), wall_type: "наружная".to_string(), start: [0.0, 0.0, 0.0], end: [width, 0.0, 0.0], height: wall_height },
            WallAxisDefinition { id: "W2".to_string(), name: "Задняя стена".to_string(), wall_type: "наружная".to_string(), start: [0.0, depth, 0.0], end: [width, depth, 0.0], height: wall_height },
            WallAxisDefinition { id: "W3".to_string(), name: "Левая стена".to_string(), wall_type: "наружная".to_string(), start: [0.0, stud_depth, 0.0], end: [0.0, depth - stud_depth, 0.0], height: wall_height },
            WallAxisDefinition { id: "W4".to_string(), name: "Правая стена".to_string(), wall_type: "наружная".to_string(), start: [width, stud_depth, 0.0], end: [width, depth - stud_depth, 0.0], height: wall_height },
        ];
        physical_wall_axes.extend(internal_walls.iter().cloned());

        let wall_topology = domain_core::wall_layout::segments_json(&physical_wall_axes);
        // Единый типизированный список физических участков формируется сразу
        // для наружного периметра и внутренних перегородок. Наружные построители
        // будут переведены на эти записи следующим этапом; внутренние уже используют их.
        let physical_wall_segments = domain_core::wall_layout::physical_wall_segments(
            &physical_wall_axes, &wall_topology, stud_depth
        );

        // Фактическая длина всех четырёх наружных стен теперь берётся из
        // общего списка физических сегментов, а не повторно из параметров контура.
        let physical_wall_length = |wall_id: &str| -> Result<f64, PluginError> {
            let wall = physical_wall_axes.iter().find(|wall| wall.id == wall_id)
                .ok_or_else(|| invalid("wall_layout", format!("Не найдена ось наружной стены {wall_id}.")))?;
            domain_core::wall_layout::physical_wall_axis_from_segments(wall, &physical_wall_segments)
                .map(|segment| segment.length)
                .ok_or_else(|| invalid("wall_layout", format!("Не удалось собрать непрерывную физическую ось наружной стены {wall_id}.")))
        };
        let front_physical_length = physical_wall_length("W1")?;
        let rear_physical_length = physical_wall_length("W2")?;
        let left_physical_length = physical_wall_length("W3")?;
        let right_physical_length = physical_wall_length("W4")?;

        // При односкатной крыше торцевая высокая опорная стена должна
        // доходить до отметки верхнего края ската. Низкая сторона остаётся
        // на базовой отметке wall_height.
        let front_wall_height = wall_height;
        let rear_wall_height = if shed_roof_enabled && shed_roof_direction == "по глубине Y" {
            wall_height + shed_roof_rise
        } else { wall_height };

        if shed_roof_enabled && shed_roof_direction == "по ширине X" {
            build_shed_slope_wall_with_openings("Передняя стена", front_physical_length, true, [0.0, 0.0, 0.0],
                wall_height, shed_roof_rise, stud_width, stud_depth, spacing, top_plates, corner_posts,
                door, window, door_header_height, door_header_depth, door_header_layers, door_support_layers,
                &mut count, &mut studs, &mut plates, &mut headers)?;
            build_shed_slope_wall_with_openings("Задняя стена", rear_physical_length, true, [0.0, depth - stud_depth, 0.0],
                wall_height, shed_roof_rise, stud_width, stud_depth, spacing, top_plates, corner_posts,
                rear_door, rear_window, door_header_height, door_header_depth, door_header_layers, door_support_layers,
                &mut count, &mut studs, &mut plates, &mut headers)?;
        } else {
            build_front_wall("Передняя стена", front_physical_length, front_wall_height, stud_width, stud_depth, spacing, top_plates,
                corner_posts, [0.0, 0.0, 0.0], door, window, door_header_height, door_header_depth, door_header_layers, door_support_layers,
                &mut count, &mut studs, &mut plates, &mut headers)?;
            build_front_wall("Задняя стена", rear_physical_length, rear_wall_height, stud_width, stud_depth, spacing, top_plates,
                corner_posts, [0.0, depth - stud_depth, 0.0], rear_door, rear_window, door_header_height, door_header_depth, door_header_layers, door_support_layers,
                &mut count, &mut studs, &mut plates, &mut headers)?;
        }

        let left_wall_height = wall_height;
        let right_wall_height = if shed_roof_enabled && shed_roof_direction == "по ширине X" {
            wall_height + shed_roof_rise
        } else { wall_height };
        if shed_roof_enabled && shed_roof_direction == "по глубине Y" {
            let side_start_height = wall_height + shed_roof_rise * perimeter_layout.side_wall_start_y / depth;
            let side_rise = shed_roof_rise * side_length / depth;
            build_shed_slope_wall_with_openings("Левая стена", left_physical_length, false, [perimeter_layout.left_side_x, perimeter_layout.side_wall_start_y, 0.0],
                side_start_height, side_rise, stud_width, stud_depth, spacing, top_plates, corner_posts,
                left_door, left_window, door_header_height, door_header_depth, door_header_layers, door_support_layers,
                &mut count, &mut studs, &mut plates, &mut headers)?;
            build_shed_slope_wall_with_openings("Правая стена", right_physical_length, false, [perimeter_layout.right_side_x, perimeter_layout.side_wall_start_y, 0.0],
                side_start_height, side_rise, stud_width, stud_depth, spacing, top_plates, corner_posts,
                right_door, right_window, door_header_height, door_header_depth, door_header_layers, door_support_layers,
                &mut count, &mut studs, &mut plates, &mut headers)?;
        } else {
            build_side_wall_openings("Левая стена", left_physical_length, left_wall_height, stud_width, stud_depth, spacing,
                top_plates, corner_posts, [0.0, stud_depth, 0.0], left_door, left_window, door_header_height, door_header_depth, door_header_layers, door_support_layers,
                &mut count, &mut studs, &mut plates, &mut headers)?;
            build_side_wall_openings("Правая стена", right_physical_length, right_wall_height, stud_width, stud_depth, spacing,
                top_plates, corner_posts, [width - stud_depth, stud_depth, 0.0], right_door, right_window, door_header_height, door_header_depth, door_header_layers, door_support_layers,
                &mut count, &mut studs, &mut plates, &mut headers)?;
        }

        // C17: физический каркас простых внутренних перегородок.
        // Поддерживаются только оси, параллельные X или Y; диагональные стены
        // отклоняются до создания тел, чтобы не выдавать осевые коробки за повёрнутую геометрию.
        let mut internal_wall_count = 0u32;
        let mut internal_t_ends_trimmed = 0u32;
        // Узлы с тремя и более стенами пока не имеют утверждённой деревянной
        // раскладки. Не позволяем генератору молча оставить в них наложение
        // цельных обвязок или придумать приоритет только по порядку стен.
        if let Some(nodes) = wall_topology["узлы_сопряжения"].as_array() {
            for node in nodes {
                let incident = node["стены"].as_array().cloned().unwrap_or_default();
                let has_internal_wall = incident.iter().filter_map(Value::as_str)
                    .any(|id| internal_walls.iter().any(|wall| wall.id == id));
                let incident_count = node["количество_стен"].as_u64().unwrap_or(0);
                if has_internal_wall && incident_count > 2 {
                    let ids = incident.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ");
                    let point = node["координата_мм"].as_array().map(|values| {
                        let x = values.get(0).and_then(Value::as_f64).unwrap_or(0.0);
                        let y = values.get(1).and_then(Value::as_f64).unwrap_or(0.0);
                        format!("X={x:.1} мм, Y={y:.1} мм")
                    }).unwrap_or_else(|| "координата неизвестна".to_string());
                    let kind = node["геометрический_тип_узла"].as_str().unwrap_or("многолучевой узел");
                    return Err(invalid(
                        "internal_walls",
                        format!(
                            "Узел {} ({}) включает стены {}. Физическая раскладка узлов с тремя и более стенами пока не реализована; измените оси, чтобы получить отдельные Т- или L-примыкания.",
                            kind, point, ids
                        )
                    ));
                }
            }
        }

        if let Some((wall_a, wall_b, kind, point)) = internal_wall_axis_conflict(&physical_wall_axes) {
            return Err(invalid(
                "internal_walls",
                format!(
                    "Перегородки {} и {}: обнаружено {} в точке X={:.1} мм, Y={:.1} мм. Физическая раскладка такого узла пока не реализована; измените оси так, чтобы получить однозначное Т- или L-примыкание без наложения сегментов.",
                    wall_a, wall_b, kind, point[0], point[1]
                )
            ));
        }
        for wall in &internal_walls {
            let dx = wall.end[0] - wall.start[0];
            let dy = wall.end[1] - wall.start[1];
            let along_x = dy.abs() <= 0.01 && dx.abs() > 0.01;
            let along_y = dx.abs() <= 0.01 && dy.abs() > 0.01;
            let length = dx.abs().max(dy.abs());
            if !along_x && !along_y {
                return Err(invalid("internal_walls", format!(
                    "Перегородка «{}» расположена по диагонали. В версии C17 поддерживаются только оси, параллельные X или Y.",
                    wall.name
                )));
            }
            if length < 2.0 * stud_width + stud_width {
                return Err(invalid("internal_walls", format!(
                    "Перегородка «{}» слишком короткая для двух крайних стоек и принятого сечения.",
                    wall.name
                )));
            }
            if wall.height <= (top_plates as f64 + 1.0) * stud_width {
                return Err(invalid("internal_walls", format!(
                    "Высота перегородки «{}» недостаточна для выбранного числа обвязок и сечения.",
                    wall.name
                )));
            }
            let physical_segment = domain_core::wall_layout::physical_wall_axis_from_segments(
                wall, &physical_wall_segments
            ).ok_or_else(|| invalid("internal_walls", format!(
                "Для перегородки «{}» не удалось собрать непрерывную физическую ось из сегментов общей модели стен.", wall.name
            )))?;
            internal_t_ends_trimmed += physical_segment.ends.joint_low as u32
                + physical_segment.ends.joint_high as u32;
            build_internal_partition(
                wall, along_x, stud_width, stud_depth, spacing, top_plates, physical_segment,
                &mut count, &mut studs, &mut plates
            )?;
            internal_wall_count += 1;
        }

        let mut wall_braces = 0u32;
        if wall_bracing_enabled {
            wall_braces = build_wall_bracing(
                width, depth, wall_height, stud_width, stud_depth, brace_bay_width,
                brace_width, brace_height,
                [door, window], [rear_door, rear_window],
                [left_door, left_window], [right_door, right_window]
            )?;
            count += wall_braces;
        }

        let material_parts = MATERIAL_PARTS.with(|items| items.borrow().clone());
        let run_exact_checks = false;
        let mut geometric_register = geometry_contact_register_json(&material_parts);

        // Точная проверка ограничена кровельными узлами: стропило—обвязка,
        // стропило—конёк, стропило—связь и стропило—фронтонная стойка.
        // Остальные пары не запускаем, чтобы не перегружать построение дома.
        let body_roles: BTreeMap<String, &str> = material_parts.iter()
            .filter(|part| !part.body_name.is_empty())
            .map(|part| (part.body_name.clone(), part.role))
            .collect();
        let mut roof_pair_keys = BTreeSet::<(String, String)>::new();
        if let Some(pairs) = geometric_register["точные_пары_тел"].as_array() {
            for pair in pairs {
                let Some(values) = pair.as_array() else { continue; };
                if values.len() != 2 { continue; }
                let (Some(a), Some(b)) = (values[0].as_str(), values[1].as_str()) else { continue; };
                let (Some(role_a), Some(role_b)) = (body_roles.get(a), body_roles.get(b)) else { continue; };
                let is_rafter = |role: &&str| *role == "rafter";
                let is_roof_mate = |role: &&str| matches!(*role,
                    "ridge" | "top_plate" | "collar_tie" | "rafter_tie" | "gable_stud");
                if (is_rafter(role_a) && is_roof_mate(role_b))
                    || (is_rafter(role_b) && is_roof_mate(role_a)) {
                    if a <= b { roof_pair_keys.insert((a.to_string(), b.to_string())); }
                    else { roof_pair_keys.insert((b.to_string(), a.to_string())); }
                }
            }
        }

        // Геометрический реестр выше находит касания/перекрытия оболочек, но
        // не находит разрыв между деталями. Добавляем кровельные пары, чьи
        // ограничивающие оболочки находятся не дальше заданного порога.
        const MAX_ROOF_CLEARANCE_MM: f64 = 10.0;
        const MAX_ROOF_CLEARANCE_PAIRS: usize = 250;
        let roof_rafters: Vec<&MaterialPart> = material_parts.iter()
            .filter(|part| part.role == "rafter" && !part.body_name.is_empty()).collect();
        let roof_mates: Vec<&MaterialPart> = material_parts.iter()
            .filter(|part| matches!(part.role,
                "ridge" | "top_plate" | "collar_tie" | "rafter_tie" | "gable_stud")
                && !part.body_name.is_empty()).collect();
        for rafter in &roof_rafters {
            for mate in &roof_mates {
                if rafter.body_name == mate.body_name { continue; }
                if bounds_distance_mm(rafter, mate) <= MAX_ROOF_CLEARANCE_MM {
                    let (a, b) = if rafter.body_name <= mate.body_name {
                        (rafter.body_name.clone(), mate.body_name.clone())
                    } else {
                        (mate.body_name.clone(), rafter.body_name.clone())
                    };
                    roof_pair_keys.insert((a, b));
                }
            }
        }

        // Сначала проверяем пары с наименьшим расстоянием между оболочками,
        // чтобы лимит не вытеснял самые вероятные проблемные сопряжения.
        let parts_by_body: BTreeMap<&str, &MaterialPart> = material_parts.iter()
            .filter(|part| !part.body_name.is_empty())
            .map(|part| (part.body_name.as_str(), part)).collect();
        let mut ranked_roof_pairs: Vec<(f64, String, String)> = roof_pair_keys.iter()
            .filter_map(|(a, b)| {
                let pa = parts_by_body.get(a.as_str())?;
                let pb = parts_by_body.get(b.as_str())?;
                Some((bounds_distance_mm(pa, pb), a.clone(), b.clone()))
            }).collect();
        ranked_roof_pairs.sort_by(|a, b| a.0.partial_cmp(&b.0)
            .unwrap_or(std::cmp::Ordering::Equal));
        let roof_pair_total = ranked_roof_pairs.len();
        let roof_pairs: Vec<Value> = ranked_roof_pairs.iter().take(MAX_ROOF_CLEARANCE_PAIRS)
            .map(|(_, a, b)| json!([a, b])).collect();
        let roof_pairs_omitted = roof_pair_total.saturating_sub(roof_pairs.len());
        let roof_pair_set: BTreeSet<(String,String)> = roof_pairs.iter()
            .filter_map(|pair| {
                let values = pair.as_array()?;
                Some((values.get(0)?.as_str()?.to_string(), values.get(1)?.as_str()?.to_string()))
            }).collect();
        let roof_clearance_enabled = roof_enabled || shed_roof_enabled;
        let roof_clearance_ran = roof_clearance_enabled && !roof_pairs.is_empty();

        let exact_interference = if run_exact_checks {
            exact_interference_json(&initial_body_names, &material_parts)
        } else {
            json!({"статус":"отключено_пользователем","предупреждение":"Точная проверка Boolean-пересечений отключена для снижения числа обращений к API. Геометрический реестр остаётся предварительным."})
        };
        if run_exact_checks { annotate_boolean_status(&mut geometric_register, &exact_interference); }
        let exact_clearance_raw = if roof_clearance_ran {
            commands::run("inspect.clearance", &json!({
                "pairs":roof_pairs.clone(),"clearance":MAX_ROOF_CLEARANCE_MM,"tolerance":0.1,"min_volume":0.01
            }).to_string())
        } else if run_exact_checks {
            if let Some(pairs) = geometric_register["точные_пары_тел"].as_array() {
                commands::run("inspect.clearance", &json!({"pairs":pairs,"clearance":MAX_ROOF_CLEARANCE_MM,"tolerance":0.1,"min_volume":0.01}).to_string())
            } else { Ok("{}".to_string()) }
        } else { Ok("{}".to_string()) };
        let exact_clearance_error = exact_clearance_raw.as_ref().err().map(|error| error.to_string());
        let exact_clearance: Value = if roof_clearance_ran || run_exact_checks {
            exact_clearance_raw.ok().and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_else(|| json!({"ошибка":"Точная проверка контакта недоступна."}))
        } else {
            json!({"status":"disabled","near":[],"overlaps":[],"unchecked":[],"unchecked_count":0,"truncated":false})
        };
        let mut clearance_near = exact_clearance["near"].as_array().cloned().unwrap_or_default();
        let mut clearance_overlaps = exact_clearance["overlaps"].as_array().cloned().unwrap_or_default();
        let mut clearance_unchecked = exact_clearance["unchecked"].as_array().cloned().unwrap_or_default();
        let mut clearance_intended = exact_clearance["intended"].as_array().cloned().unwrap_or_default();
        // Сохраняем исходные поля ядра и добавляем адресацию к физическому реестру деталей.
        annotate_clearance_items(&mut clearance_near, &parts_by_body);
        annotate_clearance_items(&mut clearance_overlaps, &parts_by_body);
        annotate_clearance_items(&mut clearance_unchecked, &parts_by_body);
        annotate_clearance_items(&mut clearance_intended, &parts_by_body);
        // Не полагаемся только на число из ответа: сверяем его с фактическим
        // массивом unchecked, чтобы отчёт не мог случайно объявить проверку полной.
        let clearance_unchecked_count = exact_clearance["unchecked_count"].as_u64()
            .unwrap_or(clearance_unchecked.len() as u64);
        let clearance_truncated = exact_clearance["truncated"].as_bool().unwrap_or(true);
        let clearance_complete = (roof_clearance_ran || run_exact_checks)
            && clearance_unchecked_count == 0
            && clearance_unchecked.is_empty()
            && !clearance_truncated
            && roof_pairs_omitted == 0
            && exact_clearance_error.is_none()
            && exact_clearance.get("ошибка").is_none();
        for key in ["контакты", "пересечения"] {
            if let Some(items) = geometric_register[key].as_array_mut() {
                for item in items {
                    let a = item["имя_тела_а"].as_str().unwrap_or("").to_string();
                    let b = item["имя_тела_б"].as_str().unwrap_or("").to_string();
                    let pair = if a <= b { (a.clone(), b.clone()) } else { (b.clone(), a.clone()) };
                    let has_pair = |v: &[Value]| v.iter().any(|x| (x["a"].as_str()==Some(a.as_str()) && x["b"].as_str()==Some(b.as_str())) || (x["a"].as_str()==Some(b.as_str()) && x["b"].as_str()==Some(a.as_str())));
                    if !roof_pair_set.contains(&pair) && !run_exact_checks {
                        item["результат_точной_геометрии"] = json!("не_проверялось_в_кровельном_прогоне");
                        continue;
                    }
                    let exact_status = if has_pair(&clearance_overlaps) {
                        "точное_объёмное_пересечение"
                    } else if has_pair(&clearance_near) {
                        "точный_контакт_или_зазор_до_10мм"
                    } else if has_pair(&clearance_intended) {
                        "преднамеренный_контакт_исключён_из_проверки"
                    } else if has_pair(&clearance_unchecked) {
                        "точная_проверка_не_выполнена"
                    } else if clearance_complete {
                        "контакт_не_обнаружен_в_допуске_0_1мм"
                    } else {
                        "результат_не_определён"
                    };
                    item["результат_точной_геометрии"] = json!(exact_status);
                    if let Some(intended) = clearance_intended.iter().find(|x|
                        (x["a"].as_str()==Some(a.as_str()) && x["b"].as_str()==Some(b.as_str()))
                        || (x["a"].as_str()==Some(b.as_str()) && x["b"].as_str()==Some(a.as_str()))) {
                        item["причина_преднамеренного_контакта"] = intended["reason"].clone();
                    }
                    if let Some(hit) = clearance_near.iter().find(|x| (x["a"].as_str()==Some(a.as_str()) && x["b"].as_str()==Some(b.as_str())) || (x["a"].as_str()==Some(b.as_str()) && x["b"].as_str()==Some(a.as_str()))) {
                        item["расстояние_между_поверхностями_мм"] = hit["distance_mm"].clone();
                        item["ближайшая_точка_а_мм"] = hit["from"].clone();
                        item["ближайшая_точка_б_мм"] = hit["to"].clone();
                    }
                }
            }
        }
        let exact_clearance_report = json!({
            "статус":if !roof_clearance_enabled {"отключено"} else if roof_pair_total == 0 {"нет_кандидатов"} else if clearance_complete {"выполнено"} else {"частично_выполнено"},
            "область":"кровельные узлы",
            "пар_кандидатов":roof_pair_total,
            "пар_передано_на_проверку":roof_pairs.len(),
            "пар_пропущено_по_лимиту":roof_pairs_omitted,
            "пар_проверено":exact_clearance["pairs_checked"].clone(),
            "пар_измерено":exact_clearance["pairs_tested"].clone(),
            "пар_отсечено_по_оболочкам":exact_clearance["pairs_pruned"].clone(),
            "непроверенных_пар_по_ответу":clearance_unchecked_count,
            "проверка_полная":clearance_complete,
            "примечание_ядра":exact_clearance["note"].clone(),
            "время_проверки_мс":exact_clearance["elapsed_ms"].clone(),
            "контактов_и_сближений":clearance_near.len(),
            "объёмных_пересечений":clearance_overlaps.len(),
            "непроверенных_пар":clearance_unchecked.len(),
            "преднамеренных_контактов":clearance_intended.iter().take(80).cloned().collect::<Vec<_>>(),
            "преднамеренных_контактов_не_показано":clearance_intended.len().saturating_sub(80),
            "контакты_и_сближения":clearance_near.iter().take(80).cloned().collect::<Vec<_>>(),
            "контактов_и_сближений_не_показано":clearance_near.len().saturating_sub(80),
            "объёмные_пересечения":clearance_overlaps.iter().take(80).cloned().collect::<Vec<_>>(),
            "объёмных_пересечений_не_показано":clearance_overlaps.len().saturating_sub(80),
            "не_проверено":clearance_unchecked.iter().take(80).cloned().collect::<Vec<_>>(),
            "непроверенных_пар_не_показано":clearance_unchecked.len().saturating_sub(80),
            "ошибка":exact_clearance_error,
            "допуск_мм":0.1,
            "порог_поиска_зазора_мм":MAX_ROOF_CLEARANCE_MM
        });
        let material_schedule = material_schedule_json(stock_length, saw_kerf);
        let door_support_register = door_header_support_register(&material_parts);
        let door_header_geometry_register = door_header_layer_geometry_register(&material_parts);
        let door_header_schedule = door_header_material_schedule(&material_parts, stock_length);
        let joint_schedule = assembly_joint_schedule_json();
        let wall_graph = wall_axis_graph_json(&physical_wall_axes);
        let wall_joint_register = wall_joint_work_register(&wall_graph);
        let wall_joint_detail_register = wall_joint_detail_packages(&wall_graph);
        let physical_member_registry = physical_member_registry_json(
            &material_parts, &physical_wall_axes, &physical_wall_segments
        );
        let mut physical_member_registry_metadata = physical_member_registry.clone();
        let registry_detail_counts = if let Some(details) = physical_member_registry_metadata["детали"].as_array_mut() {
            let total = details.len();
            details.truncate(60);
            Some((total, total.saturating_sub(details.len())))
        } else { None };
        if let Some((total, omitted)) = registry_detail_counts {
            physical_member_registry_metadata["всего_деталей"] = json!(total);
            physical_member_registry_metadata["деталей_не_поместилось"] = json!(omitted);
        }
        let physical_wall_segment_register = json!({
            "количество":physical_wall_segments.len(),
            "сегменты":physical_wall_segments.iter().map(|segment| json!({
                "сегмент_id":segment.segment_id,
                "стена_id":segment.wall_id,
                "начало_мм":segment.start,
                "конец_мм":segment.end,
                "длина_мм":segment.length,
                "узел_начала_id":segment.node_start_id,
                "узел_конца_id":segment.node_end_id,
                "статус":segment.layout_status,
            })).collect::<Vec<_>>(),
        });
        let mut material_metadata = json!({
            "schema": 20,
            "единый_реестр_физических_деталей": physical_member_registry_metadata.clone(),
            "реестр_физических_сегментов_стен": physical_wall_segment_register.clone(),
            "реестр_опирания_дверных_перемычек": door_support_register.clone(),
            "реестр_геометрического_опирания_слоёв_перемычек": door_header_geometry_register.clone(),
            "спецификация_дверных_перемычек": door_header_schedule.clone(),
            "граф_стен": wall_graph.clone(),
            "реестр_конструктивной_проработки_узлов": wall_joint_register.clone(),
            "пакеты_детализации_узлов": wall_joint_detail_register.clone(),
            "реестр_деталей": material_schedule["поштучная_ведомость"].clone(),
            "реестр_сборок": material_schedule["реестр_сборок"].clone(),
            "поштучная_ведомость": material_schedule["поштучная_ведомость"].clone(),
            "карта_раскроя": material_schedule["карта_раскроя"].clone(),
            "деталей_в_ведомости": material_schedule["деталей_в_ведомости"].clone(),
            "суммарная_длина_пиломатериала_м": material_schedule["суммарная_длина_пиломатериала_м"].clone(),
            "ориентировочный_объём_м3": material_schedule["ориентировочный_объём_м3"].clone(),
            "реестр_крепёжных_узлов": material_schedule["реестр_крепёжных_узлов"].clone(),
            "ведомость_монтажных_узлов": joint_schedule.clone(),
            "точная_проверка_пересечений": exact_interference.clone(),
            "точная_проверка_контактов": exact_clearance_report.clone(),
            "геометрический_реестр_контактов": {
                "реестр": geometric_register
            },
        });
        const METADATA_LIMIT_BYTES: usize = 60 * 1024;
        let mut metadata_size_bytes = material_metadata.to_string().len();
        let mut geometry_detail_limit = 80usize;
        while metadata_size_bytes > METADATA_LIMIT_BYTES && geometry_detail_limit > 0 {
            geometry_detail_limit /= 2;
            let registry = &mut material_metadata["геометрический_реестр_контактов"]["реестр"];
            for (array_key, shown_key, total_key, dropped_key) in [
                ("контакты", "контактов_показано", "всего_контактов_по_грани", "записей_контактов_не_поместилось"),
                ("пересечения", "пересечений_показано", "всего_пересечений_оболочек", "записей_пересечений_не_поместилось")
            ] {
                let total = registry[total_key].as_u64().unwrap_or(0);
                if let Some(items) = registry[array_key].as_array_mut() {
                    items.truncate(geometry_detail_limit);
                    let shown = items.len() as u64;
                    registry[shown_key] = json!(shown);
                    registry[dropped_key] = json!(total.saturating_sub(shown));
                }
            }
            let exact_registry = &mut material_metadata["точная_проверка_пересечений"];
            for (array_key, shown_key, total_key, dropped_key) in [
                ("точные_пересечения", "пересечений_показано", "точных_пересечений", "пересечений_не_поместилось"),
                ("не_проверено", "непроверенных_показано", "пар_не_проверено", "непроверенных_записей_не_поместилось")
            ] {
                let total = exact_registry[total_key].as_u64().unwrap_or(0);
                if let Some(items) = exact_registry[array_key].as_array_mut() {
                    items.truncate(geometry_detail_limit);
                    let shown = items.len() as u64;
                    exact_registry[shown_key] = json!(shown);
                    exact_registry[dropped_key] = json!(total.saturating_sub(shown));
                }
            }
            metadata_size_bytes = material_metadata.to_string().len();
        }
        let metadata_saved = if metadata_size_bytes <= METADATA_LIMIT_BYTES {
            commands::run("document.metadata.set", &json!({
                "key": "com.solidcraft.frame",
                "value": material_metadata
            }).to_string())?;
            true
        } else {
            false
        };

        let material_parts = MATERIAL_PARTS.with(|items| items.borrow().clone());
        let create_component_assembly = false;
        let component_assembly = if create_component_assembly {
            build_solidcraft_components(&material_parts)
        } else {
            json!({"готово":false,"статус":"Создание компонентов отключено пользователем для экономии обращений к API.","деталей":material_parts.len()})
        };
        // На текущем этапе автоматическое создание чертежей отключено.
        // Геометрия каркаса строится независимо от документации.
        let (drawing_created, wall_drawings, detail_drawings, schedule_drawings):
            (Option<Value>, Vec<Value>, Vec<Value>, Vec<Value>) =
            (None, Vec::new(), Vec::new(), Vec::new());

        let wide_opening_warnings: Vec<Value> = [
            ("Передняя дверь", door),
            ("Задняя дверь", rear_door),
            ("Левая дверь", left_door),
            ("Правая дверь", right_door),
        ].iter()
            .filter_map(|(name, opening)| opening.filter(|item| item.width > 2000.0)
                .map(|item| json!({"проём":name,"ширина_мм":item.width})))
            .collect();
        Ok(json!({
            "результат": "Каркас четырёх стен создан",
            "ширина_дома_мм": width,
            "глубина_дома_мм": depth,
            "высота_стен_мм": wall_height,
            "шаг_стоек_мм": spacing,
            "каркас_пола": floor_frame,
            "шаг_балок_пола_мм": if floor_frame { floor_spacing } else { 0.0 },
            "межэтажное_перекрытие": interfloor_frame,
            "шаг_межэтажных_балок_мм": if interfloor_frame { interfloor_spacing } else { 0.0 },
            "двускатная_крыша": roof_enabled,
            "односкатная_крыша": shed_roof_enabled,
            "направление_ската": if shed_roof_enabled { shed_roof_direction.as_str() } else { "не применяется" },
            "подъём_высокой_стороны_мм": if shed_roof_enabled { shed_roof_rise } else { 0.0 },
            "элементов_крыши": roof_members,
            "воротниковых_связей": collar_ties,
            "стропильных_затяжек": rafter_ties,
            "фронтонных_стоек": gable_studs,
            "укосин_стен": wall_braces,
            "создано_тел": count,
            "предварительная_оценка_нагрузки": preflight_report,
            "высота_перемычки_дверей_мм": door_header_height,
            "глубина_перемычки_дверей_мм": door_header_depth,
            "слоёв_дверной_перемычки": door_header_layers,
            "слоёв_опорных_стоек_дверей": door_support_layers,
            "реестр_опирания_дверных_перемычек": door_support_register,
            "реестр_геометрического_опирания_слоёв_перемычек": door_header_geometry_register,
            "спецификация_дверных_перемычек": door_header_schedule,
            "реестр_комплектации_слоёв_опорных_стоек": door_support_layer_register(
                &material_parts, door_support_layers, stud_width * stud_depth
            ),
            "предупреждения_широких_проёмов": {
                "проёмы_шире_2000мм": wide_opening_warnings,
                "примечание": "Для проёмов шире 2000 мм текущая геометрия формирует обычную перемычку по существующей схеме. Сечение, число слоёв, опирание и несущая способность перемычки автоматически не рассчитываются. До строительства требуется отдельный конструктивный расчёт."
            },
            "единый_реестр_физических_деталей": physical_member_registry,
            "реестр_физических_сегментов_стен": physical_wall_segment_register,
            "ведомость_пиломатериалов": material_schedule,
            "реестр_крепёжных_узлов": material_schedule["реестр_крепёжных_узлов"].clone(),
            "ведомость_монтажных_узлов": joint_schedule,
            "граф_стен": wall_graph,
            "реестр_конструктивной_проработки_узлов": wall_joint_register,
            "пакеты_детализации_узлов": wall_joint_detail_register,
            "точная_проверка_пересечений": exact_interference,
            "точная_ведомость_сохранена_в_документе": metadata_saved,
            "сборочная_структура_solidcraft": component_assembly,
            "размер_метаданных_байт": metadata_size_bytes,
            "лимит_метаданных_байт": METADATA_LIMIT_BYTES,
            "геометрические_детали_сокращены_для_лимита": geometry_detail_limit < 80,
            "предупреждение_метаданных": if metadata_saved { "" } else { "Метаданные превышают лимит SolidCraft даже после сокращения подробного геометрического реестра. Полная ведомость остаётся в ответе команды, но не сохранена в документе." },
            "чертёж_общего_вида": drawing_created,
            "чертежи_отдельных_стен": wall_drawings,
            "монтажные_чертежи_узлов": detail_drawings,
            "чертежи_спецификаций_деталей": schedule_drawings,
            "вертикальных_стоек_и_коротышей": studs,
            "элементов_обвязки_и_подоконников": plates,
            "перемычек": headers,
            "дверной_проём": door.is_some(),
            "оконный_проём": window.is_some(),
            "задний_дверной_проём": rear_door.is_some(),
            "задний_оконный_проём": rear_window.is_some(),
            "левый_дверной_проём": left_door.is_some(),
            "левый_оконный_проём": left_window.is_some(),
            "правый_дверной_проём": right_door.is_some(),
            "правый_оконный_проём": right_window.is_some(),
            "стен": 4 + internal_wall_count,
            "внутренних_перегородок_создано": internal_wall_count,
            "торцов_перегородок_согласовано_по_т_примыканиям": internal_t_ends_trimmed,
            "примечание": "Дверные и оконные проёмы с усилением доступны на всех четырёх стенах. Внутренние ортогональные Т-примыкания одинаковой высоты: основная стена непрерывна, ветвь заканчивается у её грани; торцевые стойки ветви не дублируют стойки основной стены."
        }).to_string())
    }
}





fn extract_view_id(value: &Value) -> Option<String> {
    value.get("view")
        .and_then(|view| view.as_str().map(str::to_string)
            .or_else(|| view.get("id").and_then(Value::as_str).map(str::to_string)))
        .or_else(|| value.get("id").and_then(Value::as_str).map(str::to_string))
}

fn schedule_mm(value: f64) -> String {
    if (value - value.round()).abs() < 0.05 {
        format!("{:.0}", value)
    } else {
        format!("{:.1}", value)
    }
}

#[derive(Clone)]
struct MaterialSchedulePage {
    key: String,
    sheet_name: String,
    assembly_id: String,
    subassembly_id: String,
    total: usize,
    page: usize,
}

fn material_schedule_pages(parts: &[MaterialPart]) -> Vec<MaterialSchedulePage> {
    let mut groups: BTreeMap<(String, String), (String, String, Vec<MaterialPart>)> = BTreeMap::new();
    for part in parts {
        let entry = groups.entry((part.assembly_id.clone(), part.subassembly_id.clone()))
            .or_insert_with(|| (part.assembly_name.clone(), part.subassembly_name.clone(), Vec::new()));
        entry.2.push(part.clone());
    }
    let mut pages = Vec::new();
    for ((assembly_id, subassembly_id), (_assembly_name, _subassembly_name, mut items)) in groups {
        items.sort_by(|a, b| a.mark.cmp(&b.mark).then_with(|| a.name.cmp(&b.name)));
        let total = items.len();
        for page_index in 0..items.chunks(20).len() {
            let page = page_index + 1;
            let key = format!("{assembly_id}-{subassembly_id}-{:02}", page);
            pages.push(MaterialSchedulePage {
                key,
                sheet_name: format!("Спецификация — {assembly_id}-{subassembly_id} — {page}"),
                assembly_id: assembly_id.clone(),
                subassembly_id: subassembly_id.clone(),
                total,
                page,
            });
        }
    }
    pages
}

// Переносит каждую доску/балку из корневого набора тел в отдельный компонент SolidCraft.
// Благодаря этому штатная ведомость BOM видит реальные отдельные детали, а не один общий объект.
fn build_solidcraft_components(parts: &[MaterialPart]) -> Value {
    if parts.is_empty() {
        return json!({"готово": false, "статус": "нет деталей для сборки"});
    }
    if parts.len() > 1000 {
        return json!({
            "готово": false,
            "статус": "превышен лимит component.from_bodies",
            "деталей": parts.len(),
            "лимит": 1000
        });
    }

    let pages = material_schedule_pages(parts);
    let mut page_by_body = BTreeMap::new();
    for page in &pages {
        let mut group: Vec<&MaterialPart> = parts.iter()
            .filter(|part| part.assembly_id == page.assembly_id && part.subassembly_id == page.subassembly_id)
            .collect();
        group.sort_by(|a, b| a.mark.cmp(&b.mark).then_with(|| a.name.cmp(&b.name)));
        for part in group.into_iter().skip((page.page - 1) * 20).take(20) {
            page_by_body.insert(part.body_name.clone(), page.key.clone());
        }
    }

    let body_names: Vec<String> = parts.iter().map(|part| part.body_name.clone()).collect();
    let raw = match commands::run("component.from_bodies", &json!({"bodies": body_names}).to_string()) {
        Ok(reply) => reply,
        Err(error) => return json!({"готово": false, "статус": "не удалось создать компоненты из тел", "причина": error.to_string()}),
    };
    let value: Value = match serde_json::from_str(&raw) {
        Ok(value) => value,
        Err(error) => return json!({"готово": false, "статус": "не удалось разобрать ответ component.from_bodies", "причина": error.to_string()}),
    };
    let Some(components) = value["components"].as_array() else {
        return json!({"готово": false, "статус": "SolidCraft не вернул список созданных компонентов"});
    };
    if components.len() != parts.len() {
        return json!({
            "готово": false,
            "статус": "количество созданных компонентов не совпадает с количеством деталей",
            "ожидалось": parts.len(),
            "получено": components.len()
        });
    }

    let by_body: BTreeMap<&str, &MaterialPart> = parts.iter().map(|part| (part.body_name.as_str(), part)).collect();
    let mut part_component_by_body = BTreeMap::<String, u64>::new();
    let mut metadata_errors = Vec::new();
    let mut assigned = 0usize;
    for component in components {
        let body = component["body"].as_str().unwrap_or("");
        let Some(part) = by_body.get(body).copied() else {
            metadata_errors.push(json!({"тело": body, "ошибка": "тело отсутствует в реестре деталей"}));
            continue;
        };
        let Some(component_id) = component["component"].as_u64() else {
            metadata_errors.push(json!({"тело": body, "ошибка": "SolidCraft не вернул ID компонента"}));
            continue;
        };
        part_component_by_body.insert(body.to_string(), component_id);
        let mut section = [part.width, part.height];
        section.sort_by(|a, b| a.total_cmp(b));
        let properties = json!({
            "section_mm": format!("{}×{}", schedule_mm(section[0]), schedule_mm(section[1])),
            "length_mm": schedule_mm(part.length),
            "assembly_id": part.assembly_id,
            "assembly": part.assembly_name,
            "subassembly_id": part.subassembly_id,
            "subassembly": part.subassembly_name,
            "schedule_page": page_by_body.get(body).cloned().unwrap_or_default()
        });
        match commands::run("component.metadata.set", &json!({
            "component": component_id,
            "part_number": part.mark,
            "description": part.name,
            "properties": properties
        }).to_string()) {
            Ok(_) => assigned += 1,
            Err(error) => metadata_errors.push(json!({"тело": body, "ошибка": error.to_string()}))
        }
    }
    if assigned != parts.len() || !metadata_errors.is_empty() {
        return json!({
            "готово": false,
            "создано_компонентов": components.len(),
            "метаданные_назначены": assigned,
            "ошибки_метаданных": metadata_errors,
            "статус": "не удалось назначить метаданные всем деталям"
        });
    }

    // Получаем реальные ID размещений деталей, чтобы собрать настоящую иерархию компонентов.
    let tree_raw = match commands::run("component.list", "{}") {
        Ok(reply) => reply,
        Err(error) => return json!({"готово": false, "статус": "не удалось прочитать дерево компонентов", "причина": error.to_string()}),
    };
    let tree: Value = match serde_json::from_str(&tree_raw) {
        Ok(value) => value,
        Err(error) => return json!({"готово": false, "статус": "не удалось разобрать дерево компонентов", "причина": error.to_string()}),
    };
    let mut occurrence_by_component = BTreeMap::<u64, u64>::new();
    if let Some(nodes) = tree["components"].as_array() {
        for node in nodes {
            let Some(component_id) = node["id"].as_u64() else { continue; };
            if let Some(occurrences) = node["occurrences"].as_array() {
                for occurrence in occurrences {
                    if occurrence["component"].as_u64() == Some(component_id) {
                        if let Some(occurrence_id) = occurrence["id"].as_u64() {
                            occurrence_by_component.insert(component_id, occurrence_id);
                        }
                    }
                }
            }
        }
    }

    let mut assemblies = BTreeMap::<String, (String, u64)>::new();
    let mut subassemblies = Vec::new();
    let mut expected_parents = BTreeMap::<u64, u64>::new();
    let mut groups: BTreeMap<(String, String), (String, String, Vec<String>)> = BTreeMap::new();
    for part in parts {
        let entry = groups.entry((part.assembly_id.clone(), part.subassembly_id.clone()))
            .or_insert_with(|| (part.assembly_name.clone(), part.subassembly_name.clone(), Vec::new()));
        entry.2.push(part.body_name.clone());
    }

    for ((assembly_id, subassembly_id), (assembly_name, subassembly_name, bodies)) in groups {
        let assembly_component = if let Some((_, id)) = assemblies.get(&assembly_id) {
            *id
        } else {
            let raw = match commands::run("component.create", &json!({
                "name": format!("{} [{}]", assembly_name, assembly_id),
                "parent": 0,
                "activate": false,
                "grounded": false
            }).to_string()) {
                Ok(reply) => reply,
                Err(error) => return json!({"готово": false, "статус": "не удалось создать сборку", "сборка": assembly_id, "причина": error.to_string()}),
            };
            let value: Value = match serde_json::from_str(&raw) {
                Ok(value) => value,
                Err(error) => return json!({"готово": false, "статус": "не удалось разобрать ответ создания сборки", "сборка": assembly_id, "причина": error.to_string()}),
            };
            let Some(id) = value["component"].as_u64() else {
                return json!({"готово": false, "статус": "SolidCraft не вернул ID сборки", "сборка": assembly_id});
            };
            if let Err(error) = commands::run("component.metadata.set", &json!({
                "component": id,
                "part_number": assembly_id,
                "description": assembly_name,
                "properties": {"assembly_id": assembly_id, "assembly": assembly_name}
            }).to_string()) {
                return json!({"готово": false, "статус": "не удалось назначить свойства сборки", "сборка": assembly_id, "причина": error.to_string()});
            }
            assemblies.insert(assembly_id.clone(), (assembly_name.clone(), id));
            expected_parents.insert(id, 0);
            id
        };

        let raw = match commands::run("component.create", &json!({
            "name": format!("{} [{}]", subassembly_name, subassembly_id),
            "parent": assembly_component,
            "activate": false,
            "grounded": false
        }).to_string()) {
            Ok(reply) => reply,
            Err(error) => return json!({"готово": false, "статус": "не удалось создать подсборку", "подсборка": subassembly_id, "причина": error.to_string()}),
        };
        let value: Value = match serde_json::from_str(&raw) {
            Ok(value) => value,
            Err(error) => return json!({"готово": false, "статус": "не удалось разобрать ответ создания подсборки", "подсборка": subassembly_id, "причина": error.to_string()}),
        };
        let Some(subassembly_component) = value["component"].as_u64() else {
            return json!({"готово": false, "статус": "SolidCraft не вернул ID подсборки", "подсборка": subassembly_id});
        };
        if let Err(error) = commands::run("component.metadata.set", &json!({
            "component": subassembly_component,
            "part_number": subassembly_id,
            "description": subassembly_name,
            "properties": {
                "assembly_id": assembly_id,
                "assembly": assembly_name,
                "subassembly_id": subassembly_id,
                "subassembly": subassembly_name
            }
        }).to_string()) {
            return json!({"готово": false, "статус": "не удалось назначить свойства подсборки", "подсборка": subassembly_id, "причина": error.to_string()});
        }

        expected_parents.insert(subassembly_component, assembly_component);
        let mut occurrence_ids = Vec::new();
        for body in &bodies {
            let Some(part_component) = part_component_by_body.get(body).copied() else {
                return json!({"готово": false, "статус": "не найден компонент детали", "тело": body});
            };
            expected_parents.insert(part_component, subassembly_component);
            let Some(occurrence_id) = occurrence_by_component.get(&part_component).copied() else {
                return json!({"готово": false, "статус": "не найдено размещение компонента детали", "тело": body, "component": part_component});
            };
            occurrence_ids.push(occurrence_id);
        }
        let moved_raw = match commands::run("browser.reparent", &json!({
            "occurrences": occurrence_ids,
            "component": subassembly_component
        }).to_string()) {
            Ok(reply) => reply,
            Err(error) => return json!({"готово": false, "статус": "не удалось собрать детали в подсборку", "подсборка": subassembly_id, "причина": error.to_string()}),
        };
        let moved: Value = serde_json::from_str(&moved_raw).unwrap_or_else(|_| json!({"ответ": moved_raw}));
        let moved_count = moved["occurrences"].as_array().map(Vec::len).unwrap_or(0);
        if moved_count != occurrence_ids.len() {
            return json!({
                "готово": false,
                "статус": "число перемещённых компонентов не совпало с числом деталей подсборки",
                "подсборка": subassembly_id,
                "ожидалось": occurrence_ids.len(),
                "перемещено": moved_count
            });
        }
        subassemblies.push(json!({
            "сборка_id": assembly_id,
            "сборка": assembly_name,
            "component_сборки": assembly_component,
            "подсборка_id": subassembly_id,
            "подсборка": subassembly_name,
            "component": subassembly_component,
            "деталей": bodies.len(),
            "размещений_перемещено": moved_count
        }));
    }

    let verification_raw = match commands::run("component.list", "{}") {
        Ok(reply) => reply,
        Err(error) => return json!({"готово": false, "статус": "не удалось проверить итоговую иерархию компонентов", "причина": error.to_string()}),
    };
    let verification: Value = match serde_json::from_str(&verification_raw) {
        Ok(value) => value,
        Err(error) => return json!({"готово": false, "статус": "не удалось разобрать итоговое дерево компонентов", "причина": error.to_string()}),
    };
    let actual_parents: BTreeMap<u64, u64> = verification["components"].as_array()
        .into_iter().flatten()
        .filter_map(|node| Some((node["id"].as_u64()?, node["parent"].as_u64().unwrap_or(0))))
        .collect();
    let mismatches: Vec<Value> = expected_parents.iter().filter_map(|(component, expected_parent)| {
        match actual_parents.get(component) {
            Some(actual_parent) if actual_parent == expected_parent => None,
            Some(actual_parent) => Some(json!({
                "component": component,
                "ожидаемый_parent": expected_parent,
                "фактический_parent": actual_parent
            })),
            None => Some(json!({
                "component": component,
                "ожидаемый_parent": expected_parent,
                "фактический_parent": null,
                "ошибка": "компонент отсутствует в дереве"
            }))
        }
    }).collect();
    if !mismatches.is_empty() {
        return json!({
            "готово": false,
            "статус": "итоговая иерархия компонентов не прошла проверку",
            "ошибки_иерархии": mismatches,
            "создано_компонентов_деталей": components.len(),
            "сборок": assemblies.len(),
            "подсборок": subassemblies
        });
    }

    let occurrence_paths = component_occurrence_paths(&verification);
    let mut paths_by_body = serde_json::Map::new();
    for (body, component) in &part_component_by_body {
        if let Some(path) = occurrence_paths.get(component) {
            paths_by_body.insert(body.clone(), json!({"component":component,"path":path}));
        }
    }

    json!({
        "готово": true,
        "создано_компонентов_деталей": components.len(),
        "метаданные_назначены": assigned,
        "сборок": assemblies.len(),
        "подсборок": subassemblies,
        "пути_размещений_деталей": paths_by_body,
        "иерархия_проверена": true,
        "компонентов_сверено": expected_parents.len(),
        "страниц_спецификаций": pages.len(),
        "примечание": "Каждая доска и балка является отдельным компонентом SolidCraft. Все компоненты проверены по итоговому дереву: сборки находятся в корне, подсборки внутри сборок, детали внутри своих подсборок. Мировые координаты исходных деталей сохранены."
    })
}

// Отдельные листы спецификаций: они используют штатные заметки SolidCraft,
// а не имитируют несуществующую поддержку произвольных таблиц.

fn schedule_table_column(name: &str, heading: &str, key: &str, width: f64, align: &str) -> Value {
    json!({
        "name": name,
        "heading": heading,
        "content": [{"field": {"source": "row", "key": key}}],
        "width_mm": width,
        "align": align,
        "printed": true
    })
}

fn native_schedule_columns() -> Value {
    json!([
        schedule_table_column("item", "Поз.", "item", 12.0, "centre"),
        schedule_table_column("part_number", "Марка", "part_number", 34.0, "centre"),
        schedule_table_column("name", "Имя компонента", "name", 70.0, "left"),
        schedule_table_column("description", "Наименование детали", "description", 90.0, "left"),
        schedule_table_column("section_mm", "Сечение, мм", "section_mm", 28.0, "centre"),
        schedule_table_column("length_mm", "Длина, мм", "length_mm", 25.0, "right"),
        schedule_table_column("assembly_id", "Сборка", "assembly_id", 24.0, "centre"),
        schedule_table_column("subassembly_id", "Подсборка", "subassembly_id", 30.0, "centre"),
        schedule_table_column("count", "Кол-во", "count", 18.0, "right"),
        // Служебная колонка участвует в фильтре страниц, но не печатается.
        {
            "name": "schedule_page",
            "heading": "Страница спецификации",
            "content": [{"field": {"source": "row", "key": "schedule_page"}}],
            "printed": false
        }
    ])
}
fn build_material_schedule_drawings(schedule: &Value, component_assembly: &Value) -> Vec<Value> {
    let native_bom_ready = component_assembly["готово"].as_bool().unwrap_or(false);
    let parts = MATERIAL_PARTS.with(|items| items.borrow().clone());
    let mut groups: BTreeMap<(String, String), (String, String, Vec<MaterialPart>)> = BTreeMap::new();
    for part in parts {
        let entry = groups.entry((part.assembly_id.clone(), part.subassembly_id.clone()))
            .or_insert_with(|| (part.assembly_name.clone(), part.subassembly_name.clone(), Vec::new()));
        entry.2.push(part);
    }

    let mut created = Vec::new();
    for ((assembly_id, subassembly_id), (assembly_name, subassembly_name, mut items)) in groups {
        items.sort_by(|a, b| a.mark.cmp(&b.mark).then_with(|| a.name.cmp(&b.name)));
        let total = items.len();
        for (page_index, chunk) in items.chunks(20).enumerate() {
            let page = page_index + 1;
            let sheet_name = format!("Спецификация — {assembly_id}-{subassembly_id} — {page}");
            let mut page_length_m = 0.0;
            let mut page_volume_m3 = 0.0;
            let mut lines = vec![
                format!("ВЕДОМОСТЬ ДЕТАЛЕЙ — {assembly_name}"),
                format!("Подсборка: {subassembly_name} ({subassembly_id})"),
                format!("Позиций в подсборке: {total}. Лист {page}."),
                "Поз. | Марка | Наименование | Сечение, мм | Длина, мм".to_string(),
                "--------------------------------------------------------------------------".to_string()
            ];
            for (index, part) in chunk.iter().enumerate() {
                let (length, section_width, section_height) = material_cut_dimensions(part);
                page_length_m += length / 1000.0;
                page_volume_m3 += length * section_width * section_height / 1_000_000_000.0;
                lines.push(format!(
                    "{:02} | {} | {} | {}×{} | {}",
                    page_index * 20 + index + 1,
                    part.mark,
                    part.name.replace('|', "/"),
                    schedule_mm(section_width),
                    schedule_mm(section_height),
                    schedule_mm(length)
                ));
            }
            lines.push("".to_string());
            lines.push(format!("Итого на листе: {} деталей; суммарная длина {:.2} м; ориентировочный объём {:.4} м³.",
                chunk.len(), page_length_m, page_volume_m3));
            lines.push("Длины и сечения приведены по геометрической модели. Объём ориентировочный; крепёж и несущая способность требуют отдельного расчёта.".to_string());
            let content = lines.join("\n");

            let result = (|| -> Result<Value, PluginError> {
                commands::run("drawing.sheet.add", &json!({
                    "name": sheet_name,
                    "size": {"standard": "a3"},
                    "orientation": "landscape"
                }).to_string())?;
                let subassembly_component = component_assembly["подсборки"].as_array()
                    .and_then(|items| items.iter().find(|item|
                        item["сборка_id"].as_str() == Some(assembly_id.as_str())
                        && item["подсборка_id"].as_str() == Some(subassembly_id.as_str())))
                    .and_then(|item| item["component"].as_u64());
                if native_bom_ready && subassembly_component.is_some() {
                    let page_key = format!("{assembly_id}-{subassembly_id}-{:02}", page);
                    let raw = commands::run("drawing.table.add", &json!({
                        "sheet": sheet_name,
                        "kind": "parts_list",
                        "set": {
                            "list": {"component": subassembly_component, "levels": "flat", "group_by": "definition"},
                            "columns": native_schedule_columns(),
                            "filter": {"text": [{"column": "schedule_page", "contains": page_key}]},
                            "row_height_mm": 7.0,
                            "cap_mm": 2.5
                        }
                    }).to_string())?;
                    let table: Value = serde_json::from_str(&raw)
                        .map_err(|e| invalid("drawing.table.add", format!("Не удалось прочитать ответ таблицы «{sheet_name}»: {e}")))?;
                    let table_id = table["table"].as_str()
                        .ok_or_else(|| invalid("drawing.table.add", format!("SolidCraft не вернул ID таблицы на листе «{sheet_name}».")))?;
                    let inspection_raw = commands::run("drawing.table.inspect", &json!({"table": table_id}).to_string())?;
                    let inspection: Value = serde_json::from_str(&inspection_raw)
                        .unwrap_or_else(|_| json!({"ответ": inspection_raw}));
                    Ok(json!({
                        "лист": sheet_name,
                        "сборка_id": assembly_id,
                        "подсборка_id": subassembly_id,
                        "деталей_на_листе": chunk.len(),
                        "всего_деталей_подсборки": total,
                        "страница": page,
                        "нативная_ведомость_bom": table,
                        "проверка_таблицы": inspection
                    }))
                } else {
                    let note = commands::run("drawing.note.add", &json!({
                        "anchor": {"sheet": sheet_name},
                        "at": [15.0, 270.0],
                        "content": content,
                        "cap_mm": 2.4,
                        "align": "left"
                    }).to_string())?;
                    let parsed: Value = serde_json::from_str(&note)
                        .unwrap_or_else(|_| json!({"ответ": note}));
                    let placement_check = if let Some(note_id) = parsed["note"].as_str() {
                        match commands::run("drawing.note.inspect", &json!({"note": note_id}).to_string()) {
                            Ok(reply) => serde_json::from_str(&reply)
                                .unwrap_or_else(|_| json!({"ответ": reply})),
                            Err(error) => json!({"статус": "не удалось проверить размещение", "причина": error.to_string()})
                        }
                    } else {
                        json!({"статус": "SolidCraft не вернул ID заметки"})
                    };
                    Ok(json!({
                        "лист": sheet_name,
                        "сборка_id": assembly_id,
                        "подсборка_id": subassembly_id,
                        "деталей_на_листе": chunk.len(),
                        "всего_деталей_подсборки": total,
                        "страница": page,
                        "заметка": parsed,
                        "проверка_размещения": placement_check,
                        "режим": "резервная текстовая ведомость: компоненты/BOM не подготовлены"
                    }))
                }
            })();
            match result {
                Ok(value) => created.push(value),
                Err(error) => created.push(json!({
                    "лист": sheet_name,
                    "сборка_id": assembly_id,
                    "подсборка_id": subassembly_id,
                    "статус": "не удалось создать лист спецификации",
                    "причина": error.to_string()
                }))
            }
        }
    }
    // Сводный лист закупки и раскроя по всему проекту.
    let grouped = schedule["группировка_по_сечению_и_длине"].as_array().cloned().unwrap_or_default();
    let cutting = schedule["карта_раскроя"]["по_сечениям"].as_array().cloned().unwrap_or_default();
    let mut summary_lines = vec![
        "СВОДНАЯ ВЕДОМОСТЬ ПИЛОМАТЕРИАЛОВ И РАСКРОЯ".to_string(),
        format!("Всего деталей: {}", schedule["деталей_в_ведомости"].as_u64().unwrap_or(0)),
        format!("Суммарная длина: {} м", schedule["суммарная_длина_пиломатериала_м"].as_f64().unwrap_or(0.0)),
        format!("Ориентировочный объём: {} м³", schedule["ориентировочный_объём_м3"].as_f64().unwrap_or(0.0)),
        format!("Заготовка: {} мм; пропил: {} мм",
            schedule["карта_раскроя"]["длина_заготовки_мм"].as_f64().unwrap_or(0.0),
            schedule["карта_раскроя"]["ширина_пропила_мм"].as_f64().unwrap_or(0.0)),
        "".to_string(),
        "ГРУППИРОВКА ДЕТАЛЕЙ".to_string(),
        "Сечение, мм | Длина, мм | Количество | Суммарная длина, м".to_string()
    ];
    for row in grouped {
        summary_lines.push(format!("{} | {} | {} | {}",
            row["сечение_мм"].as_str().unwrap_or(""),
            schedule_mm(row["длина_мм"].as_f64().unwrap_or(0.0)),
            row["количество"].as_u64().unwrap_or(0),
            schedule_mm(row["суммарная_длина_м"].as_f64().unwrap_or(0.0))));
    }
    summary_lines.push("".to_string());
    summary_lines.push("КАРТА РАСКРОЯ ПО СЕЧЕНИЯМ".to_string());
    for section in cutting {
        summary_lines.push(format!("Сечение {} мм: {} заготовок",
            section["сечение_мм"].as_str().unwrap_or(""),
            section["количество_заготовок"].as_u64().unwrap_or(0)));
        if let Some(bars) = section["заготовки"].as_array() {
            for bar in bars.iter().take(6) {
                let cuts = bar["раскрой"].as_array().map(|items| items.iter()
                    .map(|item| schedule_mm(item["длина_мм"].as_f64().unwrap_or(0.0)))
                    .collect::<Vec<_>>().join(" + ")).unwrap_or_default();
                summary_lines.push(format!("  Заготовка {}: {}; остаток {} мм",
                    bar["номер"].as_u64().unwrap_or(0), cuts,
                    schedule_mm(bar["остаток_мм"].as_f64().unwrap_or(0.0))));
            }
            if bars.len() > 6 {
                summary_lines.push(format!("  ... ещё {} заготовок; полный список в CSV.",
                    bars.len() - 6));
            }
        }
    }
    summary_lines.push("".to_string());
    summary_lines.push(format!("Всего заготовок: {}; суммарный остаток: {} мм.",
        schedule["карта_раскроя"]["всего_заготовок"].as_u64().unwrap_or(0),
        schedule_mm(schedule["карта_раскроя"]["суммарный_остаток_мм"].as_f64().unwrap_or(0.0))));
    summary_lines.push("Раскрой рассчитан алгоритмом First Fit Decreasing; результат не гарантирует абсолютный минимум отходов и не учитывает сортность древесины или припуск на торцовку.".to_string());

    for (page_index, chunk) in summary_lines.chunks(24).enumerate() {
        let page = page_index + 1;
        let sheet_name = format!("Сводная ведомость пиломатериалов — {page}");
        let content = chunk.join("\n");
        let result = (|| -> Result<Value, PluginError> {
            commands::run("drawing.sheet.add", &json!({
                "name": sheet_name,
                "size": {"standard": "a3"},
                "orientation": "landscape"
            }).to_string())?;
            let note = commands::run("drawing.note.add", &json!({
                "anchor": {"sheet": sheet_name},
                "at": [15.0, 270.0],
                "content": content,
                "cap_mm": 2.4,
                "align": "left"
            }).to_string())?;
            let parsed: Value = serde_json::from_str(&note)
                .unwrap_or_else(|_| json!({"ответ": note}));
            let placement_check = if let Some(note_id) = parsed["note"].as_str() {
                match commands::run("drawing.note.inspect", &json!({"note": note_id}).to_string()) {
                    Ok(reply) => serde_json::from_str(&reply)
                        .unwrap_or_else(|_| json!({"ответ": reply})),
                    Err(error) => json!({"статус": "не удалось проверить размещение", "причина": error.to_string()})
                }
            } else {
                json!({"статус": "SolidCraft не вернул ID заметки"})
            };
            Ok(json!({
                "лист": sheet_name,
                "тип": "сводная ведомость пиломатериалов и раскроя",
                "страница": page,
                "проверка_размещения": placement_check
            }))
        })();
        match result {
            Ok(value) => created.push(value),
            Err(error) => created.push(json!({
                "лист": sheet_name,
                "тип": "сводная ведомость пиломатериалов и раскроя",
                "статус": "не удалось создать лист",
                "причина": error.to_string()
            }))
        }
    }

    created
}

fn build_wall_drawings(
    width: f64, depth: f64, sw: f64, sd: f64, spacing: f64, corner_posts: bool,
    front: [Option<Opening>; 2], rear: [Option<Opening>; 2],
    left: [Option<Opening>; 2], right: [Option<Opening>; 2]
) -> Result<Vec<Value>, PluginError> {
    let parts = MATERIAL_PARTS.with(|items| items.borrow().clone());
    let walls = [
        ("Передняя", "Передняя стена", Some("Передний фронтон"), "front",
            width, [0.0, 0.0, 0.0], true, front),
        ("Задняя", "Задняя стена", Some("Задний фронтон"), "back",
            width, [0.0, depth - sd, 0.0], true, rear),
        ("Левая", "Левая стена", None, "left",
            depth - 2.0 * sd, [0.0, sd, 0.0], false, left),
        ("Правая", "Правая стена", None, "right",
            depth - 2.0 * sd, [width - sd, sd, 0.0], false, right),
    ];
    let mut created = Vec::new();

    for (label, prefix, gable_prefix, direction, wall_length, origin, along_x, openings) in walls {
        let mut hidden_names: Vec<String> = parts.iter()
            .filter(|part| {
                let belongs_to_wall = part.name.starts_with(prefix)
                    || gable_prefix.map(|gable| part.name.starts_with(gable)).unwrap_or(false);
                !belongs_to_wall
            })
            .map(|part| part.body_name.clone())
            .collect();
        hidden_names.sort();
        hidden_names.dedup();

        let hide_bodies: Vec<Value> = hidden_names.iter()
            .map(|body| json!({"body": body}))
            .collect();
        let sheet_name = format!("Стена — {label}");
        commands::run("drawing.sheet.add", &json!({
            "name": sheet_name,
            "orientation": "landscape"
        }).to_string())?;

        let view_result = commands::run("drawing.view.base", &json!({
            "sheet": sheet_name,
            "view": direction,
            "hide_bodies": hide_bodies
        }).to_string())?;
        let view_json: Value = serde_json::from_str(&view_result)
            .map_err(|e| invalid("drawing_view", format!("Не удалось прочитать ответ вида стены: {e}")))?;
        let view_id = extract_view_id(&view_json)
            .ok_or_else(|| invalid("drawing_view", format!("SolidCraft не вернул идентификатор вида листа «{sheet_name}».")))?;

        let mut dimensioned_bodies = Vec::new();
        let top_plate_name = format!("{prefix} — верхняя обвязка 1");
        if parts.iter().any(|part| part.name == top_plate_name) {
            dimensioned_bodies.push(top_plate_name);
        }
        if let Some(stud) = parts.iter().find(|part|
            part.name.starts_with(prefix) && part.name.contains("— стойка ")
        ) {
            dimensioned_bodies.push(stud.name.clone());
        }
        for opening_kind in ["дверь", "окно"] {
            let opening_prefix = format!("{prefix} — {opening_kind}");
            if let Some(header) = parts.iter().find(|part|
                part.name.starts_with(&opening_prefix) && part.name.ends_with("перемычка")
            ) {
                dimensioned_bodies.push(header.name.clone());
            }
        }
        dimensioned_bodies.sort();
        dimensioned_bodies.dedup();

        let mut dimension_results = Vec::new();
        for body in dimensioned_bodies {
            match commands::run("drawing.dimension.from_model", &json!({
                "view": view_id,
                "body": body
            }).to_string()) {
                Ok(result) => {
                    let parsed: Value = serde_json::from_str(&result).unwrap_or_else(|_| json!({"ответ": result}));
                    dimension_results.push(json!({"деталь": body, "результат": parsed}));
                }
                Err(_) => {
                    dimension_results.push(json!({"деталь": body, "статус": "размеры не добавлены"}));
                }
            }
        }

        // Координатные цепочки размеров отключены: общий угол нескольких тел
        // требует явной привязки к рёбрам, а не одной координаты.
        // Размеры отдельных деталей добавляются выше через drawing.dimension.from_model.
        let chain_results: Vec<Value> = vec![json!({
            "статус": "цепочка пропущена",
            "причина": "для общих углов требуется однозначная привязка к рёбрам"
        })];
        let opening_chain_result: Option<Value> = Some(json!({
            "статус": "цепочка проёмов пропущена",
            "причина": "для общих углов требуется однозначная привязка к рёбрам"
        }));
        let chain_points: Vec<Value> = Vec::new();
        let opening_chain_points: Vec<Value> = Vec::new();

        created.push(json!({
            "лист": sheet_name,
            "направление": direction,
            "вид": view_json,
            "размеры_деталей": dimension_results,
            "размерная_цепочка_шага_стоек": chain_results,
            "точек_шага_стоек": chain_points.len(),
            "размерная_цепочка_проёмов": opening_chain_result,
            "точек_привязки_проёмов": opening_chain_points.len()
        }));
    }
    Ok(created)
}

fn build_detail_sheet(
    sheet_name: &str,
    direction: &str,
    visible_prefixes: &[String],
    visible_bodies: &[String],
    parts: &[MaterialPart],
    dimension_parts: bool,
) -> Result<Value, PluginError> {
    let mut hidden_names: Vec<String> = parts.iter()
        .filter(|part| {
            !visible_prefixes.iter().any(|prefix| part.name.starts_with(prefix))
                && !visible_bodies.iter().any(|visible| part.body_name.starts_with(visible))
        })
        .map(|part| part.body_name.clone())
        .collect();
    for body in ["Стропило", "Коньковая доска", "Затяжка", "Укосина стены"] {
        if !visible_bodies.iter().any(|visible| body.starts_with(visible)) {
            hidden_names.push(body.to_string());
        }
    }
    hidden_names.sort();
    hidden_names.dedup();
    let hide_bodies: Vec<Value> = hidden_names.iter()
        .map(|body| json!({"body": body}))
        .collect();

    commands::run("drawing.sheet.add", &json!({
        "name": sheet_name,
        "size": {"standard": "a3"},
        "orientation": "landscape"
    }).to_string())?;
    let view_result = commands::run("drawing.view.base", &json!({
        "sheet": sheet_name,
        "view": direction,
        "hide_bodies": hide_bodies
    }).to_string())?;
    let view_json: Value = serde_json::from_str(&view_result)
        .map_err(|e| invalid("drawing_view", format!("Не удалось прочитать вид монтажного листа «{sheet_name}»: {e}")))?;
    let view_id = extract_view_id(&view_json)
        .ok_or_else(|| invalid("drawing_view", format!("SolidCraft не вернул идентификатор вида монтажного листа «{sheet_name}».")))?;

    let mut dimension_results = Vec::new();
    let mut dimension_bodies: Vec<String> = if dimension_parts {
        parts.iter()
            .filter(|part| {
                visible_prefixes.iter().any(|prefix| part.name.starts_with(prefix))
                    && (part.name.ends_with("коренная стойка")
                        || part.name.ends_with("опорная стойка")
                        || part.name.ends_with("перемычка")
                        || part.name.ends_with("подоконная доска"))
            })
            .map(|part| part.body_name.clone())
            .collect()
    } else {
        Vec::new()
    };
    dimension_bodies.sort();
    dimension_bodies.dedup();

    for body in dimension_bodies {
        match commands::run("drawing.dimension.from_model", &json!({
            "view": view_id,
            "body": body
        }).to_string()) {
            Ok(result) => {
                let parsed: Value = serde_json::from_str(&result)
                    .unwrap_or_else(|_| json!({"ответ": result}));
                dimension_results.push(json!({"деталь": body, "результат": parsed}));
            }
            Err(error) => dimension_results.push(json!({
                "деталь": body,
                "статус": "размеры не добавлены",
                "причина": error.to_string()
            }))
        }
    }

    Ok(json!({
        "лист": sheet_name,
        "направление": direction,
        "вид": view_json,
        "размеры_деталей": dimension_results,
        "показано_групп_деталей": visible_prefixes.len() + visible_bodies.len()
    }))
}

fn component_occurrence_paths(tree: &Value) -> BTreeMap<u64, Vec<u64>> {
    let nodes = tree["components"].as_array().cloned().unwrap_or_default();
    let parents: BTreeMap<u64, u64> = nodes.iter()
        .filter_map(|node| Some((node["id"].as_u64()?, node["parent"].as_u64().unwrap_or(0))))
        .collect();
    let mut occurrence_by_component = BTreeMap::<u64, u64>::new();
    for node in &nodes {
        if let Some(occurrences) = node["occurrences"].as_array() {
            for occurrence in occurrences {
                if let (Some(component), Some(id)) =
                    (occurrence["component"].as_u64(), occurrence["id"].as_u64()) {
                    occurrence_by_component.insert(component, id);
                }
            }
        }
    }

    let mut paths = BTreeMap::<u64, Vec<u64>>::new();
    for component in parents.keys().copied() {
        if component == 0 { continue; }
        let mut current = component;
        let mut reverse_path = Vec::new();
        let mut visited = BTreeSet::new();
        let mut complete = true;
        while current != 0 && visited.insert(current) {
            let Some(occurrence) = occurrence_by_component.get(&current).copied() else {
                complete = false;
                break;
            };
            reverse_path.push(occurrence);
            let Some(parent) = parents.get(&current).copied() else {
                complete = false;
                break;
            };
            current = parent;
        }
        if complete && current == 0 && !reverse_path.is_empty() {
            reverse_path.reverse();
            paths.insert(component, reverse_path);
        }
    }
    paths
}

// Точка на продольном ребре детали для позиционной выноски.
// Для solid.box используется нижнее продольное ребро.
// Для frame.member с профилем bar ось эскизной линии проходит через origin профиля;
// у встроенного bar origin — нижний левый угол сечения, поэтому середина оси лежит
// непосредственно на продольном ребре. Профиль создаётся с anchor по умолчанию (origin).
fn part_edge_point(part: &MaterialPart) -> Option<[f64; 3]> {
    if let Some(corner) = part.corner {
        let point = [corner[0] + part.length / 2.0, corner[1], corner[2]];
        return point.iter().all(|value| value.is_finite()).then_some(point);
    }
    if let Some(axis) = part.axis {
        let point = [
            (axis[0][0] + axis[1][0]) / 2.0,
            (axis[0][1] + axis[1][1]) / 2.0,
            (axis[0][2] + axis[1][2]) / 2.0,
        ];
        let dx = axis[1][0] - axis[0][0];
        let dy = axis[1][1] - axis[0][1];
        let dz = axis[1][2] - axis[0][2];
        let length_sq = dx * dx + dy * dy + dz * dz;
        if length_sq > 1e-12 && length_sq.is_finite()
            && point.iter().all(|value| value.is_finite()) {
            return Some(point);
        }
    }
    None
}

fn build_node_type_detail_drawings(
    parts: &[MaterialPart],
    start_index: usize,
    component_assembly: &Value
) -> Vec<Value> {
    let registry = assembly_node_registry_json(parts);
    let Some(nodes) = registry["узлы"].as_array() else { return Vec::new(); };
    let total_candidates = nodes.len();
    let views: [(&str, &str); 3] = [
        ("iso", "Изометрия"),
        ("front", "Фасад"),
        ("right", "Торцевой вид")
    ];
    let node_limit = 10usize;
    let mut created = Vec::new();
    let mut successful_sheets = 0usize;
    let mut failed_sheets = 0usize;
    let mut processed_nodes = 0usize;
    let mut total_balloons = 0usize;
    let mut verified_balloons = 0usize;

    for node in nodes.iter().skip(start_index).take(node_limit) {
        let node_type = node["код_типа"].as_str().unwrap_or("UNKNOWN").to_string();
        let Some(ids) = node["participant_part_ids"].as_array() else {
            failed_sheets += views.len();
            created.push(json!({
                "node_id": node["node_id"],
                "код_типа": node_type,
                "статус": "пропуск: отсутствует список участников"
            }));
            continue;
        };
        let participants: Vec<&MaterialPart> = ids.iter()
            .filter_map(Value::as_str)
            .filter_map(|id| parts.iter().find(|part| part.id == id))
            .collect();
        if participants.len() < 2 {
            failed_sheets += views.len();
            created.push(json!({
                "node_id": node["node_id"],
                "код_типа": node_type,
                "статус": "пропуск: не найдены все детали-участники",
                "найдено_участников": participants.len(),
                "ожидалось_участников": ids.len()
            }));
            continue;
        }

        let bodies: Vec<String> = participants.iter().map(|part| part.body_name.clone()).collect();
        let marks: Vec<String> = participants.iter().map(|part| part.mark.clone()).collect();
        let node_mark = node["марка_узла"].as_str().unwrap_or("УЗ-БЕЗ-МАРКИ");
        let title = node["наименование"].as_str().unwrap_or("Монтажный узел");
        let assembly = node["сборка"].as_str().unwrap_or("Не определена");
        let subassembly = node["подсборка"].as_str().unwrap_or("Не определена");
        let subassembly_id = node["подсборка_id"].as_str().unwrap_or("");
        let subassembly_component = component_assembly["подсборки"].as_array()
            .and_then(|items| items.iter().find(|item|
                item["подсборка_id"].as_str() == Some(subassembly_id)))
            .and_then(|item| item["component"].as_u64());
        let participant_rows: Vec<String> = participants.iter().map(|part| format!(
            "{} | {} | {}×{} мм | длина {} мм",
            part.mark, part.name, schedule_mm(part.width), schedule_mm(part.height), schedule_mm(part.length)
        )).collect();
        let note_content = format!(
            "МОНТАЖНЫЙ УЗЕЛ: {}\n{}\nСборка: {}\nПодсборка: {}\nУЧАСТНИКИ (позиция | наименование | сечение | длина):\n{}\nГеометрия: предварительный кандидат\nКрепёж: не назначен\nТребуется проверка проектировщиком.",
            node_mark, title, assembly, subassembly, participant_rows.join("\n")
        );

        let mut node_sheets = 0usize;
        for (direction, view_label) in views {
            let sheet_name = format!("{} — {}", node_mark, view_label);
            let mut result = match build_detail_sheet(&sheet_name, direction, &[], &bodies, parts, false) {
                Ok(value) => value,
                Err(error) => {
                    failed_sheets += 1;
                    created.push(json!({
                        "лист": sheet_name,
                        "node_id": node["node_id"],
                        "марка_узла": node_mark,
                        "код_типа": node_type,
                        "статус": "ошибка создания листа",
                        "причина": error.to_string()
                    }));
                    continue;
                }
            };

            let view_id = result.get("вид").and_then(extract_view_id);
            let mut section_result = json!({
                "статус": "разрез не создавался",
                "причина": "разрез формируется только на листе фасада"
            });
            if direction == "front" {
                if let Some(view_id) = view_id.as_deref() {
                    // Получаем фактическую систему координат родительского вида.
                    // Это надёжнее предположения, что любой фасад всегда совпадает с X/Z.
                    let parent_inspection = commands::run("drawing.view.inspect", &json!({
                        "view": view_id
                    }).to_string());
                    let projected_bounds = parent_inspection.ok().and_then(|raw| {
                        let inspected: Value = serde_json::from_str(&raw).ok()?;
                        let basis = inspected.get("direction")?;
                        let read_vec3 = |key: &str| -> Option<[f64; 3]> {
                            let values = basis.get(key)?.as_array()?;
                            if values.len() != 3 { return None; }
                            Some([
                                values[0].as_f64()?,
                                values[1].as_f64()?,
                                values[2].as_f64()?
                            ])
                        };
                        let origin = read_vec3("origin")?;
                        let axis_x = read_vec3("x")?;
                        let axis_y = read_vec3("y")?;
                        let mut min_u = f64::INFINITY;
                        let mut max_u = f64::NEG_INFINITY;
                        let mut min_v = f64::INFINITY;
                        let mut max_v = f64::NEG_INFINITY;
                        for part in &participants {
                            let (minimum, maximum) = part_bounds(part);
                            for ix in 0..2 {
                                for iy in 0..2 {
                                    for iz in 0..2 {
                                        let point = [
                                            if ix == 0 { minimum[0] } else { maximum[0] },
                                            if iy == 0 { minimum[1] } else { maximum[1] },
                                            if iz == 0 { minimum[2] } else { maximum[2] }
                                        ];
                                        let delta = [
                                            point[0] - origin[0],
                                            point[1] - origin[1],
                                            point[2] - origin[2]
                                        ];
                                        let u = delta[0] * axis_x[0] + delta[1] * axis_x[1] + delta[2] * axis_x[2];
                                        let v = delta[0] * axis_y[0] + delta[1] * axis_y[1] + delta[2] * axis_y[2];
                                        if !u.is_finite() || !v.is_finite() { return None; }
                                        min_u = min_u.min(u);
                                        max_u = max_u.max(u);
                                        min_v = min_v.min(v);
                                        max_v = max_v.max(v);
                                    }
                                }
                            }
                        }
                        if min_u.is_finite() && max_u.is_finite() && min_v.is_finite() && max_v.is_finite()
                            && max_u - min_u > 1.0 && max_v - min_v > 1.0 {
                            Some((min_u, max_u, min_v, max_v))
                        } else {
                            None
                        }
                    });
                    if let Some((min_u, max_u, min_v, max_v)) = projected_bounds {
                        let center_v = (min_v + max_v) / 2.0;
                        let section_args = json!({
                            "parent": view_id,
                            "line": {
                                "kind": "full",
                                "points": [[min_u - 50.0, center_v], [max_u + 50.0, center_v]],
                                "arrows": "right"
                            }
                        });
                        section_result = match commands::run("drawing.view.section", &section_args.to_string()) {
                            Ok(raw) => {
                                let created: Value = serde_json::from_str(&raw)
                                    .unwrap_or_else(|_| json!({"ответ": raw}));
                                if let Some(section_view_id) = extract_view_id(&created) {
                                    match commands::run("drawing.view.inspect", &json!({
                                        "view": section_view_id
                                    }).to_string()) {
                                        Ok(inspect_raw) => {
                                            let inspected: Value = serde_json::from_str(&inspect_raw)
                                                .unwrap_or_else(|_| json!({"ответ": inspect_raw}));
                                            let kind_ok = inspected.get("kind").and_then(Value::as_str) == Some("section");
                                            let parent_ok = inspected.get("parent").and_then(Value::as_str) == Some(view_id);
                                            json!({
                                                "статус": if kind_ok && parent_ok { "разрез создан и проверен по типу и родительскому виду" } else { "разрез создан, но проверка типа или родительского вида требует внимания" },
                                                "id_вида_разреза": section_view_id,
                                                "тип_верен": kind_ok,
                                                "родительский_вид_верен": parent_ok,
                                                "координаты_сечения": {
                                                    "диапазон_по_оси_вида_мм": [min_u - 50.0, max_u + 50.0],
                                                    "положение_по_второй_оси_мм": center_v
                                                },
                                                "создание": created,
                                                "проверка": inspected
                                            })
                                        },
                                        Err(error) => json!({
                                            "статус": "разрез создан, но inspect-проверка не выполнена",
                                            "id_вида_разреза": section_view_id,
                                            "создание": created,
                                            "причина_проверки": error.to_string()
                                        })
                                    }
                                } else {
                                    json!({
                                        "статус": "команда разреза вернула ответ без распознанного ID вида",
                                        "создание": created
                                    })
                                }
                            },
                            Err(error) => json!({
                                "статус": "разрез не создан",
                                "причина": error.to_string()
                            })
                        };
                    } else {
                        section_result = json!({
                            "статус": "разрез пропущен",
                            "причина": "не удалось получить базис фасадного вида или спроецировать габариты участников"
                        });
                    }
                } else {
                    section_result = json!({
                        "статус": "разрез пропущен",
                        "причина": "не получен идентификатор родительского вида"
                    });
                }
            }
            let mut dimensions = Vec::new();
            if let Some(view_id) = view_id.as_deref() {
                for body in &bodies {
                    match commands::run("drawing.dimension.from_model", &json!({
                        "view": view_id,
                        "body": body
                    }).to_string()) {
                        Ok(raw) => dimensions.push(json!({
                            "деталь": body,
                            "статус": "команда размеров выполнена",
                            "ответ": serde_json::from_str::<Value>(&raw).unwrap_or_else(|_| json!({"ответ": raw}))
                        })),
                        Err(error) => dimensions.push(json!({
                            "деталь": body,
                            "статус": "размеры не добавлены",
                            "причина": error.to_string()
                        }))
                    }
                }
            } else {
                dimensions.push(json!({"статус":"не получен ID вида; ассоциативные размеры не запрошены"}));
            }

            let mut parts_list = if let (Some(component), Some(_view)) = (subassembly_component, view_id.as_deref()) {
                match commands::run("drawing.table.add", &json!({
                    "sheet": sheet_name,
                    "kind": "parts_list",
                    "set": {
                        "list": {"component": component, "levels": "flat", "group_by": "definition"},
                        "columns": native_schedule_columns(),
                        "row_height_mm": 6.0,
                        "cap_mm": 2.2
                    }
                }).to_string()) {
                    Ok(raw) => {
                        let parsed: Value = serde_json::from_str(&raw)
                            .unwrap_or_else(|_| json!({"ответ":raw}));
                        let table_id = parsed["table"].as_str().map(str::to_string);
                        let inspection = if let Some(id) = table_id.as_deref() {
                            match commands::run("drawing.table.inspect", &json!({"table":id}).to_string()) {
                                Ok(reply) => serde_json::from_str::<Value>(&reply)
                                    .unwrap_or_else(|_| json!({"ответ":reply})),
                                Err(error) => json!({"статус":"не удалось проверить ведомость","причина":error.to_string()})
                            }
                        } else {
                            json!({"статус":"SolidCraft не вернул ID ведомости"})
                        };
                        json!({"статус":"ведомость создана","таблица":parsed,"id":table_id,"проверка":inspection})
                    },
                    Err(error) => json!({"статус":"не удалось создать нативную ведомость","причина":error.to_string()})
                }
            } else {
                json!({"статус":"пропуск","причина":"не найдена подсборка компонентов или ID вида"})
            };
            let table_id = parts_list["id"].as_str().map(str::to_string);
            let mut balloons = Vec::new();
            let mut sheet_balloon_count = 0usize;
            if let (Some(view_id), Some(table_id)) = (view_id.as_deref(), table_id.as_deref()) {
                for (index, part) in participants.iter().enumerate() {
                    let Some(edge_point) = part_edge_point(part) else {
                        balloons.push(json!({
                            "деталь":part.body_name,
                            "марка":part.mark,
                            "статус":"пропуск: геометрия не позволяет определить точку продольного ребра"
                        }));
                        continue;
                    };
                    let component_path = component_assembly["пути_размещений_деталей"]
                        .get(part.body_name.as_str())
                        .and_then(|item| item["path"].as_array());
                    let Some(path) = component_path else {
                        balloons.push(json!({
                            "деталь":part.body_name,
                            "марка":part.mark,
                            "статус":"пропуск: не найден путь размещения компонента"
                        }));
                        continue;
                    };
                    let at = if index % 2 == 0 { json!([-85.0, 65.0]) } else { json!([85.0, 65.0]) };
                    match commands::run("drawing.balloon.add", &json!({
                        "view": view_id,
                        "edge": {"point":edge_point,"path":path},
                        "at": at,
                        "parts_list": table_id,
                        "at_edge": "middle"
                    }).to_string()) {
                        Ok(raw) => {
                            let parsed: Value = serde_json::from_str(&raw)
                                .unwrap_or_else(|_| json!({"ответ":raw}));
                            let balloon_id = parsed["balloon"].as_str();
                            let inspection = if let Some(id) = balloon_id {
                                match commands::run("drawing.balloon.inspect", &json!({"balloon":id}).to_string()) {
                                    Ok(reply) => serde_json::from_str::<Value>(&reply)
                                        .unwrap_or_else(|_| json!({"ответ":reply})),
                                    Err(error) => json!({"статус":"не удалось проверить выноску","причина":error.to_string()})
                                }
                            } else {
                                json!({"статус":"SolidCraft не вернул ID выноски"})
                            };
                            if balloon_id.is_some() {
                                total_balloons += 1;
                                sheet_balloon_count += 1;
                                if inspection["status"].as_str() == Some("ok")
                                    && inspection["row_status"].as_str() == Some("ok") {
                                    verified_balloons += 1;
                                }
                            }
                            balloons.push(json!({
                                "деталь":part.body_name,
                                "марка":part.mark,
                                "статус":"команда выноски выполнена",
                                "ответ":parsed,
                                "проверка":inspection
                            }));
                        },
                        Err(error) => balloons.push(json!({
                            "деталь":part.body_name,
                            "марка":part.mark,
                            "статус":"выноска не добавлена",
                            "причина":error.to_string()
                        }))
                    }
                }
            } else {
                balloons.push(json!({
                    "статус":"выноски не создавались: отсутствует нативная ведомость или ID вида"
                }));
            }

            // После создания выносок ограничиваем ведомость деталями, реально обозначенными
            // на этом листе. Фильтр sheet считает только выноски текущего листа.
            if sheet_balloon_count > 0 {
                if let Some(table_id) = table_id.as_deref() {
                    let filter_update = commands::run("drawing.table.edit", &json!({
                        "table": table_id,
                        "set": { "filter": { "only": "parts", "ballooned": "sheet" } }
                    }).to_string());
                    match filter_update {
                        Ok(raw) => {
                            let edit_reply = serde_json::from_str::<Value>(&raw)
                                .unwrap_or_else(|_| json!({"ответ":raw}));
                            let inspection = match commands::run("drawing.table.inspect", &json!({"table":table_id}).to_string()) {
                                Ok(reply) => serde_json::from_str::<Value>(&reply)
                                    .unwrap_or_else(|_| json!({"ответ":reply})),
                                Err(error) => json!({"статус":"не удалось проверить ведомость узла","причина":error.to_string()})
                            };
                            parts_list = json!({
                                "статус":"ведомость узла отфильтрована по позиционным выноскам листа",
                                "таблица":edit_reply,
                                "id":table_id,
                                "фильтр":{"only":"parts","ballooned":"sheet"},
                                "проверка":inspection
                            });
                        },
                        Err(error) => {
                            parts_list = json!({
                                "статус":"не удалось включить фильтр ведомости узла; оставлена исходная ведомость подсборки",
                                "id":table_id,
                                "причина":error.to_string()
                            });
                        }
                    }
                }
            } else {
                parts_list = json!({
                    "статус":"фильтр не включён: на листе не создано ни одной позиционной выноски; сохранена исходная ведомость подсборки",
                    "исходная_ведомость":parts_list
                });
            }

            let note_status = match commands::run("drawing.note.add", &json!({
                "anchor": {"sheet": sheet_name},
                "at": [15.0, 270.0],
                "content": note_content,
                "cap_mm": 2.4,
                "align": "left"
            }).to_string()) {
                Ok(raw) => json!({
                    "статус":"примечание добавлено",
                    "ответ":serde_json::from_str::<Value>(&raw).unwrap_or_else(|_| json!({"ответ":raw}))
                }),
                Err(error) => json!({"статус":"примечание не добавлено","причина":error.to_string()})
            };
            // Штатная read-only проверка листа: фиксирует потерянные ссылки,
            // пустые поля, выноски без строки BOM, выход за лист и перекрытия видов.
            let drawing_check = match commands::run("drawing.check", &json!({"sheet":sheet_name}).to_string()) {
                Ok(raw) => serde_json::from_str::<Value>(&raw)
                    .unwrap_or_else(|_| json!({"статус":"ответ проверки не является корректным JSON","ответ":raw})),
                Err(error) => json!({"статус":"проверка листа недоступна","причина":error.to_string()})
            };

            if let Some(object) = result.as_object_mut() {
                object.insert("node_id".into(), node["node_id"].clone());
                object.insert("марка_узла".into(), json!(node_mark));
                object.insert("код_типа".into(), json!(node_type));
                object.insert("наименование_узла".into(), json!(title));
                object.insert("вид_листа".into(), json!(view_label));
                object.insert("участники".into(), json!(marks));
                object.insert("размеры_участников".into(), json!(dimensions));
                object.insert("разрез".into(), section_result);
                object.insert("нативная_ведомость".into(), parts_list);
                object.insert("позиционные_выноски".into(), json!(balloons));
                object.insert("проверка_чертежа".into(), drawing_check);
                object.insert("примечание".into(), note_status);
                object.insert("статус_узла".into(), json!("предварительный; требует проверки"));
            }
            successful_sheets += 1;
            node_sheets += 1;
            created.push(result);
        }
        if node_sheets > 0 { processed_nodes += 1; }
    }

    created.push(json!({
        "итог_генерации_узлов": true,
        "всего_кандидатов": total_candidates,
        "обработано_узлов": processed_nodes,
        "создано_листов": successful_sheets,
        "ошибок_и_пропусков": failed_sheets,
        "позиционных_выносок_создано": total_balloons,
        "позиционных_выносок_проверено_успешно": verified_balloons,
        "позиционных_выносок_требуют_внимания": total_balloons.saturating_sub(verified_balloons),
        "начальный_индекс": start_index,
        "не_обработано_узлов_до_начала_пакета": start_index.min(total_candidates),
        "не_обработано_узлов_после_пакета": total_candidates.saturating_sub(start_index.saturating_add(node_limit)),
        "лимит_узлов_за_один_запуск": node_limit,
        "виды_на_узел": ["Изометрия", "Фасад", "Торцевой вид"],
        "примечание": "Выноски связываются с нативной ведомостью SolidCraft; для деталей по оси точка ребра берётся из середины оси frame.member с профилем bar и anchor=origin. Успешная выноска учитывается отдельно только при status=ok и row_status=ok. Каждый лист дополнительно проходит read-only drawing.check; найденные замечания сохраняются в его отчёте."
    }));
    created
}

// C28: отдельный монтажный лист для широкого дверного/гаражного проёма.
// Виды строятся по фактическим телам текущей параметрической модели.
// C33: комплект отдельных монтажных листов для каждого дверного/гаражного узла.
fn build_door_opening_detail_drawings(
    openings: [(&'static str, &'static str, Option<Opening>); 4],
) -> Vec<Value> {
    let parts = MATERIAL_PARTS.with(|items| items.borrow().clone());
    let mut created = Vec::new();
    for (wall_name, direction, opening) in openings {
        let Some(opening) = opening.filter(|item| item.is_door) else { continue; };
        let prefix = format!("{wall_name} — дверь");
        let node_parts: Vec<&MaterialPart> = parts.iter()
            .filter(|part| part.name.starts_with(&prefix)
                && matches!(part.role, "header" | "jack_stud" | "king_stud" | "cripple_stud"))
            .collect();
        if node_parts.is_empty() {
            created.push(json!({
                "узел":prefix,"статус":"детали дверного узла не найдены в реестре модели",
                "ширина_проёма_мм":opening.width,"высота_проёма_мм":opening.height
            }));
            continue;
        }
        let categories: [(&str, &str, fn(&&MaterialPart)->bool); 3] = [
            ("Сборка", "все детали узла", |part| matches!(part.role,"header"|"jack_stud"|"king_stud"|"cripple_stud")),
            ("Перемычка", "слои перемычки", |part| part.role == "header"),
            ("Опоры", "опорные и коренные стойки", |part| matches!(part.role,"jack_stud"|"king_stud"))
        ];
        for (category, description, predicate) in categories {
            let selected: Vec<&MaterialPart> = node_parts.iter().copied().filter(predicate).collect();
            if selected.is_empty() { continue; }
            let sheet_name = format!("Дверной узел — {wall_name} — {category}");
            let hidden: Vec<Value> = parts.iter()
                .filter(|part| !selected.iter().any(|keep| keep.body_name == part.body_name))
                .map(|part| json!({"body":part.body_name}))
                .collect();
            let result = (|| -> Result<Value, PluginError> {
                commands::run("drawing.sheet.add", &json!({
                    "name":sheet_name,"size":{"standard":"a3"},"orientation":"landscape"
                }).to_string())?;
                let raw_view = commands::run("drawing.view.base", &json!({
                    "sheet":sheet_name,"view":direction,"hide_bodies":hidden
                }).to_string())?;
                let view_json: Value = serde_json::from_str(&raw_view)
                    .map_err(|e| invalid("drawing_view",format!("Не удалось прочитать вид дверного узла: {e}")))?;
                let view_id = extract_view_id(&view_json)
                    .ok_or_else(|| invalid("drawing_view","SolidCraft не вернул ID вида дверного узла."))?;
                let mut dimensions = Vec::new();
                for part in &selected {
                    match commands::run("drawing.dimension.from_model",&json!({
                        "view":view_id,"body":part.body_name
                    }).to_string()) {
                        Ok(raw) => dimensions.push(json!({
                            "деталь_id":part.id,"марка":part.mark,"роль":part.role,
                            "имя":part.name,"результат":serde_json::from_str::<Value>(&raw).unwrap_or_else(|_|json!({"ответ":raw}))
                        })),
                        Err(error) => dimensions.push(json!({
                            "деталь_id":part.id,"марка":part.mark,"роль":part.role,
                            "имя":part.name,"статус":"размеры не добавлены","причина":error.to_string()
                        }))
                    }
                }
                let rows: Vec<String> = selected.iter().map(|part| format!(
                    "{} | {} | {} | {:.0}×{:.0}×{:.0} мм",
                    part.mark,part.role,part.name,part.length,part.width,part.height
                )).collect();
                let note = format!(
                    "МОНТАЖНЫЙ ЧЕРТЁЖ ДВЕРНОГО УЗЛА\nСтена: {wall_name}\nРаздел: {description}\nПроём: {:.0}×{:.0} мм\n\nПОЗИЦИИ И ГАБАРИТЫ:\n{}\n\nРазмеры приведены по геометрической модели. До строительства проверить конструктивный расчёт, опирание, крепёж и совместную работу слоёв.",
                    opening.width,opening.height,rows.join("\n")
                );
                let note_status = match commands::run("drawing.note.add",&json!({
                    "anchor":{"sheet":sheet_name},"at":[15.0,265.0],
                    "content":note,"cap_mm":2.2,"align":"left"
                }).to_string()) {
                    Ok(raw) => json!({"статус":"позиционная ведомость добавлена","ответ":serde_json::from_str::<Value>(&raw).unwrap_or_else(|_|json!({"ответ":raw}))}),
                    Err(error) => json!({"статус":"не удалось добавить позиционную ведомость","причина":error.to_string()})
                };
                let check = match commands::run("drawing.check",&json!({"sheet":sheet_name}).to_string()) {
                    Ok(raw) => serde_json::from_str::<Value>(&raw).unwrap_or_else(|_|json!({"ответ":raw})),
                    Err(error) => json!({"статус":"проверка листа недоступна","причина":error.to_string()})
                };
                Ok(json!({
                    "лист":sheet_name,"тип":"отдельный монтажный чертёж дверного узла",
                    "раздел":category,"описание":description,
                    "ширина_проёма_мм":opening.width,"высота_проёма_мм":opening.height,
                    "направление_вида":direction,"вид":view_json,
                    "детали":selected.iter().map(|part|json!({
                        "id":part.id,"марка":part.mark,"роль":part.role,"имя":part.name,
                        "габариты_мм":[part.length,part.width,part.height]
                    })).collect::<Vec<_>>(),
                    "размеры_по_модели":dimensions,"позиционная_ведомость":note_status,
                    "проверка_чертежа":check,"статус_конструктивной_проверки":"не выполнена"
                }))
            })();
            match result {
                Ok(value) => created.push(value),
                Err(error) => created.push(json!({
                    "лист":sheet_name,"раздел":category,"статус":"ошибка создания листа",
                    "причина":error.to_string(),"ширина_проёма_мм":opening.width
                }))
            }
        }
    }
    created
}

fn build_wide_door_detail_drawings(
    openings: [(&'static str, &'static str, Option<Opening>); 4],
) -> Vec<Value> {
    let parts = MATERIAL_PARTS.with(|items| items.borrow().clone());
    let mut created = Vec::new();

    for (wall_name, direction, opening) in openings {
        let Some(opening) = opening.filter(|item| item.is_door && item.width > 2000.0) else {
            continue;
        };
        let prefix = format!("{wall_name} — дверь");
        let node_parts: Vec<&MaterialPart> = parts.iter()
            .filter(|part| part.name.starts_with(&prefix)
                && matches!(part.role, "header" | "jack_stud" | "king_stud" | "cripple_stud"))
            .collect();
        if node_parts.is_empty() {
            created.push(json!({
                "лист": format!("Гаражный проём — {wall_name}"),
                "статус": "детали узла не найдены в реестре модели",
                "ширина_проёма_мм": opening.width
            }));
            continue;
        }

        let sheet_name = format!("Гаражный проём — {wall_name}");
        let hidden: Vec<Value> = parts.iter()
            .filter(|part| !part.name.starts_with(&prefix))
            .map(|part| json!({"body":part.body_name}))
            .collect();
        let result = (|| -> Result<Value, PluginError> {
            commands::run("drawing.sheet.add", &json!({
                "name":sheet_name, "size":{"standard":"a3"}, "orientation":"landscape"
            }).to_string())?;
            let raw_view = commands::run("drawing.view.base", &json!({
                "sheet":sheet_name, "view":direction, "hide_bodies":hidden
            }).to_string())?;
            let view_json: Value = serde_json::from_str(&raw_view)
                .map_err(|e| invalid("drawing_view", format!("Не удалось прочитать вид гаражного узла: {e}")))?;
            let view_id = extract_view_id(&view_json)
                .ok_or_else(|| invalid("drawing_view", "SolidCraft не вернул ID вида гаражного узла."))?;

            let mut dimensions = Vec::new();
            for part in &node_parts {
                match commands::run("drawing.dimension.from_model", &json!({
                    "view":view_id, "body":part.body_name
                }).to_string()) {
                    Ok(raw) => dimensions.push(json!({
                        "деталь_id":part.id, "марка":part.mark, "роль":part.role,
                        "имя":part.name,
                        "результат":serde_json::from_str::<Value>(&raw).unwrap_or_else(|_| json!({"ответ":raw}))
                    })),
                    Err(error) => dimensions.push(json!({
                        "деталь_id":part.id, "марка":part.mark, "роль":part.role,
                        "имя":part.name, "статус":"размеры не добавлены",
                        "причина":error.to_string()
                    }))
                }
            }

            let schedule_rows: Vec<String> = node_parts.iter().map(|part| format!(
                "{} | {} | {} | {}×{}×{} мм",
                part.mark, part.role, part.name,
                part.length.round(), part.width.round(), part.height.round()
            )).collect();
            let note = format!(
                "ПАСПОРТ ГАРАЖНОГО ПРОЁМА\nСтена: {wall_name}\nШирина проёма: {:.0} мм\nВысота проёма: {:.0} мм\n\nДЕТАЛИ УЗЛА (по модели):\n{}\n\nПримечание: геометрическая ведомость не является расчётом несущей способности. Проверить пролёт, сечение, опирание, крепёж и совместную работу слоёв.",
                opening.width, opening.height, schedule_rows.join("\n")
            );
            let note_result = commands::run("drawing.note.add", &json!({
                "anchor":{"sheet":sheet_name}, "at":[15.0,265.0],
                "content":note, "cap_mm":2.2, "align":"left"
            }).to_string());
            let note_status = match note_result {
                Ok(raw) => json!({"статус":"примечание ведомости добавлено","ответ":serde_json::from_str::<Value>(&raw).unwrap_or_else(|_| json!({"ответ":raw}))}),
                Err(error) => json!({"статус":"не удалось добавить текстовую ведомость","причина":error.to_string()})
            };
            let drawing_check = match commands::run("drawing.check", &json!({"sheet":sheet_name}).to_string()) {
                Ok(raw) => serde_json::from_str::<Value>(&raw).unwrap_or_else(|_| json!({"ответ":raw})),
                Err(error) => json!({"статус":"проверка листа недоступна","причина":error.to_string()})
            };
            Ok(json!({
                "лист":sheet_name, "тип":"детальный монтажный лист широкого дверного/гаражного проёма",
                "ширина_проёма_мм":opening.width, "высота_проёма_мм":opening.height,
                "направление_вида":direction, "вид":view_json,
                "детали_узла":node_parts.iter().map(|part| json!({
                    "id":part.id,"марка":part.mark,"роль":part.role,"имя":part.name,
                    "длина_мм":part.length,"ширина_мм":part.width,"высота_мм":part.height
                })).collect::<Vec<_>>(),
                "размеры_по_модели":dimensions, "ведомость_узла":note_status,
                "проверка_чертежа":drawing_check,
                "статус_конструктивной_проверки":"не выполнена"
            }))
        })();
        match result {
            Ok(value) => created.push(value),
            Err(error) => created.push(json!({
                "лист":sheet_name, "статус":"не удалось создать детальный лист гаражного узла",
                "причина":error.to_string()
            }))
        }
    }
    created
}

fn build_assembly_detail_drawings(
    front: [Option<Opening>; 2],
    rear: [Option<Opening>; 2],
    left: [Option<Opening>; 2],
    right: [Option<Opening>; 2],
    include_floor: bool,
    include_roof: bool,
    include_bracing: bool,
) -> Result<Vec<Value>, PluginError> {
    let parts = MATERIAL_PARTS.with(|items| items.borrow().clone());
    let walls = [
        ("Передняя стена", "front", front),
        ("Задняя стена", "back", rear),
        ("Левая стена", "left", left),
        ("Правая стена", "right", right),
    ];
    let mut created = Vec::new();

    for (wall_name, direction, openings) in walls {
        for (kind, opening) in [("дверь", openings[0]), ("окно", openings[1])] {
            if opening.is_none() { continue; }
            let prefix = format!("{wall_name} — {kind}");
            if !parts.iter().any(|part| part.name.starts_with(&prefix)) { continue; }
            let sheet_name = format!("Узел {} — {}", kind, wall_name.to_lowercase());
            let visible_prefixes = vec![prefix];
            match build_detail_sheet(&sheet_name, direction, &visible_prefixes, &[], &parts, true) {
                Ok(detail) => created.push(detail),
                Err(error) => created.push(json!({
                    "лист": sheet_name,
                    "статус": "не удалось создать монтажный лист",
                    "причина": error.to_string()
                }))
            }
        }
    }

    if include_floor {
        let prefixes = vec!["Пол первого этажа".to_string()];
        match build_detail_sheet("Сборка каркаса пола", "iso", &prefixes, &[], &parts, false) {
            Ok(detail) => created.push(detail),
            Err(error) => created.push(json!({
                "лист": "Сборка каркаса пола",
                "статус": "не удалось создать монтажный лист",
                "причина": error.to_string()
            }))
        }
    }

    if include_roof {
        let bodies = vec![
            "Стропило".to_string(),
            "Коньковая доска".to_string(),
            "Затяжка".to_string()
        ];
        match build_detail_sheet("Сборка стропильной системы", "front", &[], &bodies, &parts, false) {
            Ok(detail) => created.push(detail),
            Err(error) => created.push(json!({
                "лист": "Сборка стропильной системы",
                "статус": "не удалось создать монтажный лист",
                "причина": error.to_string()
            }))
        }
    }

    if include_bracing {
        let bodies = vec!["Укосина стены".to_string()];
        match build_detail_sheet("Узел установки укосины", "iso", &[], &bodies, &parts, false) {
            Ok(detail) => created.push(detail),
            Err(error) => created.push(json!({
                "лист": "Узел установки укосины",
                "статус": "не удалось создать монтажный лист",
                "причина": error.to_string()
            }))
        }
    }

    Ok(created)
}

fn wall_brace_centerline(
    start_u: f64, end_u: f64, wall_height: f64, profile_width: f64
) -> Result<([f64; 2], [f64; 2]), &'static str> {
    let run = end_u - start_u;
    if !run.is_finite() || run <= 0.0
        || !wall_height.is_finite() || wall_height <= 0.0
        || !profile_width.is_finite() || profile_width <= 0.0
        || profile_width >= wall_height {
        return Err("некорректные габариты пролёта или укосины");
    }
    // Итерационно учитываем изменение наклона после смещения торцов:
    // торцевые кромки профиля должны точно попасть в z=0 и z=wall_height.
    let mut normal_z = run / (run * run + wall_height * wall_height).sqrt();
    for _ in 0..12 {
        let center_rise = wall_height - profile_width * normal_z;
        normal_z = run / (run * run + center_rise * center_rise).sqrt();
    }
    let half = profile_width / 2.0;
    Ok((
        [start_u, half * normal_z],
        [end_u, wall_height - half * normal_z],
    ))
}

// Контур укосины в плоскости стены. Профиль имеет ширину в плоскости
// стены и толщину по глубине стены; торцы перпендикулярны оси укосины.
fn wall_brace_profile_polygon(
    start: [f64; 2], end: [f64; 2], profile_width: f64
) -> Result<[[f64; 2]; 4], &'static str> {
    let dx = end[0] - start[0];
    let dz = end[1] - start[1];
    let length = (dx * dx + dz * dz).sqrt();
    if !length.is_finite() || length <= 1e-6
        || !profile_width.is_finite() || profile_width <= 0.0 {
        return Err("некорректная длина оси или ширина укосины");
    }
    let nx = -dz / length;
    let nz = dx / length;
    let half = profile_width / 2.0;
    Ok([
        [start[0] - nx * half, start[1] - nz * half],
        [end[0] - nx * half, end[1] - nz * half],
        [end[0] + nx * half, end[1] + nz * half],
        [start[0] + nx * half, start[1] + nz * half],
    ])
}

#[derive(Clone, Copy)]
enum WallBraceFace {
    Front,
    Rear,
    Left,
    Right,
}

fn build_wall_bracing(
    width: f64, depth: f64, wall_height: f64, sw: f64, sd: f64,
    bay_width: f64, brace_width: f64, brace_height: f64,
    front: [Option<Opening>; 2], rear: [Option<Opening>; 2],
    left: [Option<Opening>; 2], right: [Option<Opening>; 2]
) -> Result<u32, PluginError> {
    if !brace_width.is_finite() || brace_width <= 0.0
        || !brace_height.is_finite() || brace_height <= 0.0 {
        return Err(invalid("wall_bracing", "Толщина и ширина укосины должны быть положительными."));
    }
    if brace_width > sd + 1e-6 {
        return Err(invalid("wall_bracing", format!(
            "Толщина укосины ({brace_width:.1} мм) больше толщины стены ({sd:.1} мм). Уменьшите толщину укосины, чтобы она полностью утапливалась в каркас."
        )));
    }

    // Габариты стен в плоскости фасада. Укосина ставится в первом свободном
    // пролёте, а её торцы доводятся до наружных кромок нижней и верхней обвязок.
    let walls = [
        ("Передняя стена", width, 0.0, front, true, sd + sw, WallBraceFace::Front),
        ("Задняя стена", width, 0.0, rear, true, sd + sw, WallBraceFace::Rear),
        ("Левая стена", depth - 2.0 * sd, sd, left, false, sw, WallBraceFace::Left),
        ("Правая стена", depth - 2.0 * sd, sd, right, false, sw, WallBraceFace::Right)
    ];

    let all_body_names = current_body_names()?;
    let mut created = 0u32;

    for (label, length, offset, openings, along_x, margin, face) in walls {
        let start = margin;
        let end = length - margin;
        let mut position = start;
        let mut selected_bay = None;
        while position + bay_width <= end + 0.001 {
            let bay_start = position;
            let bay_end = position + bay_width;
            let has_opening = openings.iter().flatten().any(|o|
                o.left < bay_end && o.right() > bay_start
            );
            if !has_opening {
                selected_bay = Some((bay_start, bay_end));
                break;
            }
            position += bay_width;
        }
        let Some((bay_start, bay_end)) = selected_bay else { continue; };

        // Профиль шириной brace_height занимает плоскость стены, а глубина
        // выборки и самой доски равна brace_width. Концы смещены так, чтобы
        // нижняя и верхняя кромки профиля точно совпали с границами обвязок.
        let (p1_local, p2_local) = wall_brace_centerline(
            bay_start, bay_end, wall_height, brace_height
        ).map_err(|reason| invalid("wall_bracing", format!("Укосина стены «{label}»: {reason}.")))?;
        let p1 = [p1_local[0] + offset, p1_local[1]];
        let p2 = [p2_local[0] + offset, p2_local[1]];
        let polygon = wall_brace_profile_polygon(p1, p2, brace_height)
            .map_err(|reason| invalid("wall_bracing", format!("Укосина стены «{label}»: {reason}.")))?;

        let (origin, x_dir, y_dir, extrusion_direction, world_start, world_end) = match face {
            WallBraceFace::Front => (
                [0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0], "positive",
                [p1[0], 0.0, p1[1]], [p2[0], 0.0, p2[1]]
            ),
            WallBraceFace::Rear => (
                [0.0, depth, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0], "negative",
                [p1[0], depth, p1[1]], [p2[0], depth, p2[1]]
            ),
            WallBraceFace::Left => (
                [0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], "positive",
                [0.0, p1[0], p1[1]], [0.0, p2[0], p2[1]]
            ),
            WallBraceFace::Right => (
                [width, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], "negative",
                [width, p1[0], p1[1]], [width, p2[0], p2[1]]
            ),
        };

        let sketch = format!("Паз укосины — {label}");
        commands::run("sketch.create", &json!({
            "plane": {"origin":origin,"x_dir":x_dir,"y_dir":y_dir},
            "name":sketch
        }).to_string())?;

        let sketch_points: Vec<[f64; 2]> = polygon.iter().map(|point| {
            if along_x { [point[0], -point[1]] } else { [point[0], point[1]] }
        }).collect();
        commands::run("sketch.line", &json!({
            "points":sketch_points,
            "closed":true,
            "sketch":sketch
        }).to_string())?;
        commands::run("sketch.finish", "{}")?;

        let prefix = format!("{label} — ");
        let targets: Vec<String> = all_body_names.iter()
            .filter(|name| name.starts_with(&prefix))
            .cloned()
            .collect();
        if targets.is_empty() {
            return Err(invalid("wall_bracing", format!(
                "Не найдены детали каркаса стены «{label}» для выборки паза укосины."
            )));
        }

        // Сначала выбираем канал из стоек и обвязок, затем заполняем его
        // укосиной той же геометрии. Так наружная поверхность доски заподлицо
        // с фасадом, а её толщина уходит внутрь стены.
        commands::run("solid.extrude", &json!({
            "sketch":sketch,
            "profiles":"all",
            "distance":brace_width,
            "direction":extrusion_direction,
            "operation":"cut",
            "targets":targets,
            "name":format!("Пазы под укосину — {label}")
        }).to_string())?;

        let body_name = format!("Укосина стены {}", created + 1);
        commands::run("solid.extrude", &json!({
            "sketch":sketch,
            "profiles":"all",
            "distance":brace_width,
            "direction":extrusion_direction,
            "operation":"new",
            "body_name":body_name,
            "name":format!("Врезная укосина — {label}")
        }).to_string())?;

        let dx = world_end[0] - world_start[0];
        let dy = world_end[1] - world_start[1];
        let dz = world_end[2] - world_start[2];
        let member_length = (dx*dx + dy*dy + dz*dz).sqrt();
        record_material_member(
            &format!("Укосина стены {} — {label}", created + 1),
            &body_name,
            "brace",
            member_length,
            brace_width,
            brace_height,
            world_start,
            world_end
        );
        created += 1;
    }

    Ok(created)
}

fn build_gable_end_studs(
    width: f64, depth: f64, wall_height: f64, rise: f64,
    sw: f64, sd: f64, spacing: f64, rafter_width: f64,
    rafter_height: f64, lower_offset: f64,
    count: &mut u32, studs: &mut u32
) -> Result<u32, PluginError> {
    let ridge_x = width / 2.0;
    let mut created = 0u32;
    let mut slope_plans = Vec::<SlopeCutStudPlan>::new();
    for (side, y) in [("Передний фронтон", 0.0), ("Задний фронтон", depth - sd)] {
        for (index, center) in stud_positions(width, sw, spacing).iter().enumerate() {
            let left_x = (*center - sw / 2.0).max(0.0);
            let right_x = (*center + sw / 2.0).min(width);
            let roof_bottom_at = |x: f64| {
                wall_height + rise * (1.0 - (x - ridge_x).abs() / ridge_x) - lower_offset
            };
            // Верх фронтонной стойки повторяет фактический уклон нижней
            // плоскости стропила. Нельзя оставлять горизонтальный торец:
            // он даёт клиновидную щель или пересечение с наклонной ногой.
            let top_left = roof_bottom_at(left_x);
            let top_right = roof_bottom_at(right_x);
            if top_left.min(top_right) - wall_height >= sw {
                let name = format!("{side} — стойка {}", index + 1);
                slope_plans.push(SlopeCutStudPlan {
                    name, role: "gable_stud", along_x: true, position: *center, sw, sd,
                    z_bottom: wall_height, z_top_left: top_left, z_top_right: top_right,
                    origin: [0.0, y, 0.0],
                });
                created += 1;
            }
        }
    }
    create_slope_cut_stud_batch(slope_plans)?;

    // Только фронтонные стойки, чья ширина пересекает фактическую
    // ширину коньковой доски, подрезаются по её телу. Это сохраняет
    // исходный наклонный профиль стойки вне зоны конька и учитывает
    // реальную нижнюю грань доски, включая округление её высоты.
    let ridge_left = ridge_x - rafter_width / 2.0;
    let ridge_right = ridge_x + rafter_width / 2.0;
    for side in ["Передний фронтон", "Задний фронтон"] {
        let ridge_studs: Vec<String> = stud_positions(width, sw, spacing)
            .iter()
            .enumerate()
            .filter_map(|(index, center)| {
                let left_x = (*center - sw / 2.0).max(0.0);
                let right_x = (*center + sw / 2.0).min(width);
                let roof_bottom_at = |x: f64| {
                    wall_height + rise * (1.0 - (x - ridge_x).abs() / ridge_x) - lower_offset
                };
                let top_left = roof_bottom_at(left_x);
                let top_right = roof_bottom_at(right_x);
                let tall_enough = top_left.min(top_right) - wall_height >= sw;
                let overlaps_ridge = right_x >= ridge_left - 1e-6 && left_x <= ridge_right + 1e-6;
                if tall_enough && overlaps_ridge {
                    Some(format!("{side} — стойка {}", index + 1))
                } else {
                    None
                }
            })
            .collect();
        if !ridge_studs.is_empty() {
            commands::run("frame.trim", &json!({
                "members": ridge_studs,
                "to": {"member": "Коньковая доска"},
                "end": "auto",
                "gap": 0.0,
                "name": format!("{side} — подрезка стоек по коньковой доске")
            }).to_string())?;
        }
    }
    *count += created;
    *studs += created;
    Ok(created)
}



fn cut_shed_rafter_birdsmouth(
    span: f64, wall_height: f64, rise: f64, overhang: f64,
    seat_length: f64, notch_depth: f64, direction: &str,
    rafters: &[FrameMemberPath]
) -> Result<(), PluginError> {
    if rafters.is_empty() { return Ok(()); }
    let along_x = direction == "по ширине X";
    let plane = if along_x { "XZ" } else { "YZ" };
    let sketch = "Запилы стропил односкатной крыши — птичий клюв";
    commands::run("sketch.create", &json!({
        "plane":plane,"offset":-overhang,"name":sketch
    }).to_string())?;

    let high_z = wall_height + rise;
    if along_x {
        commands::run("sketch.line", &json!({
            "points":[[0.0,-wall_height],[seat_length,-wall_height],[0.0,-(wall_height-notch_depth)]],
            "closed":true,"sketch":sketch
        }).to_string())?;
        commands::run("sketch.line", &json!({
            "points":[
                [span-seat_length,-high_z],
                [span,-high_z],
                [span,-(high_z-notch_depth)],
                [span-seat_length,-(high_z-2.0*notch_depth)]
            ],
            "closed":true,"sketch":sketch
        }).to_string())?;
    } else {
        commands::run("sketch.line", &json!({
            "points":[[0.0,wall_height],[seat_length,wall_height],[0.0,wall_height-notch_depth]],
            "closed":true,"sketch":sketch
        }).to_string())?;
        commands::run("sketch.line", &json!({
            "points":[
                [span-seat_length,high_z],
                [span,high_z],
                [span,high_z-notch_depth],
                [span-seat_length,high_z-2.0*notch_depth]
            ],
            "closed":true,"sketch":sketch
        }).to_string())?;
    }
    commands::run("sketch.finish", "{}")?;
    let targets: Vec<String> = rafters.iter().map(|member| member.body_name.clone()).collect();
    commands::run("solid.extrude", &json!({
        "sketch":sketch,"profiles":"all","through_all":true,
        "operation":"cut","targets":targets,
        "name":"Запилы стропил односкатной крыши — опорные площадки"
    }).to_string())?;
    Ok(())
}

fn build_shed_roof(
    width: f64, depth: f64, wall_height: f64, wall_thickness: f64, overhang: f64, rise: f64,
    spacing: f64, rafter_width: f64, rafter_height: f64, direction: &str
) -> Result<u32, PluginError> {
    let (positions, span) = if direction == "по ширине X" {
        (stud_positions(depth + 2.0 * overhang, rafter_width, spacing), width)
    } else {
        (stud_positions(width + 2.0 * overhang, rafter_width, spacing), depth)
    };
    // Базовая ось задаёт нижнюю кромку стропила; locate ставит нижнюю
    // середину сечения точно на неё. Опорные пятки формируются отдельным Boolean-вырезом.
    let roof_plane = domain_core::geometry::SlopePlane::new(span, rise, wall_height)
        .ok_or_else(|| invalid("shed_roof", "Невозможно построить плоскость односкатной крыши: проверьте пролёт и подъём."))?;
    let slope = roof_plane.slope();
    // У высокой опоры глубина получается вдвое больше из-за общего
    // вертикального смещения прямого стропила; поэтому базовый сдвиг
    // ограничен 1/8 сечения, а суммарный высокий запил — 1/4.
    // Опорная площадка должна проходить через всю толщину несущей стены.
    // На высокой стороне глубина запила вдвое больше низкой: ось стропила
    // наклонена относительно горизонтальной площадки, поэтому сокращать
    // seat_length при крутом уклоне нельзя — останется невыбранная часть
    // стены, в которую стропило войдёт объёмом.
    let seat_length = wall_thickness;
    if !seat_length.is_finite() || seat_length < 38.1 {
        return Err(invalid("birdsmouth", format!(
            "Для односкатной крыши толщина опорной стены должна обеспечивать не менее 38,1 мм опирания. Фактическая толщина: {:.1} мм.",
            seat_length
        )));
    }
    let notch_depth = slope * seat_length;
    let high_notch_depth = 2.0 * notch_depth;
    let max_high_notch_depth = rafter_height / 4.0;
    if !notch_depth.is_finite() || !high_notch_depth.is_finite()
        || high_notch_depth > max_high_notch_depth + 1e-9 {
        return Err(invalid("birdsmouth", format!(
            "При опирании по всей толщине стены ({:.1} мм) глубина запила на высокой стороне составит {:.1} мм, что превышает допустимую 1/4 высоты стропила ({:.1} мм). Уменьшите уклон или увеличьте высоту стропила.",
            seat_length, high_notch_depth, max_high_notch_depth
        )));
    }
    // Полный набор осей стропил проверяется до создания эскиза и физических тел.
    let member_plans: Vec<FrameMemberGeometryPlan> = positions.iter().enumerate().map(|(index, position)| {
        let (start, end) = if direction == "по ширине X" {
            let y = position - overhang;
            ([-overhang, y, roof_plane.height_at(-overhang) - notch_depth],
             [width + overhang, y, roof_plane.height_at(width + overhang) - notch_depth])
        } else {
            let x = position - overhang;
            ([x, -overhang, roof_plane.height_at(-overhang) - notch_depth],
             [x, depth + overhang, roof_plane.height_at(depth + overhang) - notch_depth])
        };
        let name = format!("Стропило односкатной крыши {}", index + 1);
        FrameMemberGeometryPlan {
            semantic_id: format!("frame-member:rafter:{name}"),
            name, role: "rafter", width: rafter_width, height: rafter_height, start, end,
        }
    }).collect();
    validate_wall_member_plan(&[], &[], &member_plans)?;

    let sketch = "Траектории стропил односкатной крыши";
    commands::run("sketch.create", &json!({"plane":"XY","name":sketch}).to_string())?;
    commands::run("sketch.options", &json!({"sketch_3d":true}).to_string())?;
    let members = create_planned_frame_member_paths(sketch, &member_plans)?;
    commands::run("sketch.finish", "{}")?;
    build_planned_frame_member_batch_located(
        sketch, "Стропило односкатной крыши",
        json!({"kind":"bar","width":rafter_width,"height":rafter_height}),
        &members, &member_plans, Some([rafter_width / 2.0, 0.0])
    )?;

    cut_shed_rafter_birdsmouth(
        span, wall_height, rise, overhang, seat_length, notch_depth,
        direction, &members
    )?;

    // Отвесные торцы карнизов: плоскости проходят через расчётные
    // крайние точки осей стропил, но режут профиль вертикально.
    let (axis_normal, low_origin, high_origin) = if direction == "по ширине X" {
        ([1.0, 0.0, 0.0], [-overhang, 0.0, 0.0], [width + overhang, 0.0, 0.0])
    } else {
        ([0.0, 1.0, 0.0], [0.0, -overhang, 0.0], [0.0, depth + overhang, 0.0])
    };
    let rafter_names: Vec<String> = members.iter()
        .map(|member| member.body_name.clone())
        .collect();
    commands::run("frame.trim", &json!({
        "members": rafter_names,
        "to": {"plane": {"origin": low_origin, "normal": axis_normal}},
        "end": "start",
        "gap": 0.0,
        "name": "Отвесные торцы низких карнизов односкатной крыши"
    }).to_string())?;
    let rafter_names: Vec<String> = members.iter()
        .map(|member| member.body_name.clone())
        .collect();
    commands::run("frame.trim", &json!({
        "members": rafter_names,
        "to": {"plane": {"origin": high_origin, "normal": axis_normal}},
        "end": "end",
        "gap": 0.0,
        "name": "Отвесные торцы высоких карнизов односкатной крыши"
    }).to_string())?;
    Ok(members.len() as u32)
}


fn cut_gable_rafter_birdsmouth(
    width: f64, wall_height: f64, overhang: f64, seat_length: f64,
    notch_depth: f64, rafters: &[FrameMemberPath]
) -> Result<(), PluginError> {
    if rafters.is_empty() { return Ok(()); }
    let sketch = "Запилы стропил — птичий клюв";
    commands::run("sketch.create", &json!({"plane":"XZ","offset":-overhang,"name":sketch}).to_string())?;
    // Треугольники вырезаются из нижней кромки: после выреза остаются
    // горизонтальная опорная площадка и вертикальная пятка.
    commands::run("sketch.line", &json!({
        "points":[[0.0,-wall_height],[seat_length,-wall_height],[0.0,-(wall_height-notch_depth)]],
        "closed":true,"sketch":sketch
    }).to_string())?;
    commands::run("sketch.line", &json!({
        "points":[[width,-wall_height],[width-seat_length,-wall_height],[width,-(wall_height-notch_depth)]],
        "closed":true,"sketch":sketch
    }).to_string())?;
    commands::run("sketch.finish", "{}")?;
    let targets: Vec<String> = rafters.iter().map(|member| member.body_name.clone()).collect();
    commands::run("solid.extrude", &json!({
        "sketch":sketch,"profiles":"all","through_all":true,
        "operation":"cut","targets":targets,
        "name":"Запилы стропил — опорные площадки"
    }).to_string())?;
    Ok(())
}

fn gable_birdsmouth_dimensions(
    wall_thickness: f64, slope: f64, rafter_height: f64
) -> Result<(f64, f64), &'static str> {
    if !wall_thickness.is_finite() || wall_thickness < 38.1 {
        return Err("толщина опоры должна быть не менее 38,1 мм");
    }
    if !slope.is_finite() || slope <= 0.0 {
        return Err("уклон должен быть положительным и конечным");
    }
    if !rafter_height.is_finite() || rafter_height <= 0.0 {
        return Err("высота стропила должна быть положительной и конечной");
    }
    let max_notch_depth = rafter_height / 4.0;
    let max_seat_length = max_notch_depth / slope;
    if !max_seat_length.is_finite() || max_seat_length < 38.1 - 1e-6 {
        return Err("при заданном уклоне нельзя обеспечить минимальное опирание 38,1 мм без превышения глубины запила 1/4 высоты стропила");
    }
    let seat_length = wall_thickness.min(max_seat_length);
    let notch_depth = slope * seat_length;
    if !notch_depth.is_finite() || notch_depth > max_notch_depth + 1e-6 {
        return Err("расчётная глубина запила превышает 1/4 высоты стропила");
    }
    Ok((seat_length, notch_depth))
}

fn build_gable_roof(
    width: f64, depth: f64, wall_height: f64, wall_thickness: f64,
    eave_overhang: f64, rake_overhang: f64, rise: f64,
    spacing: f64, rafter_width: f64, rafter_height: f64,
    collar_ties_enabled: bool, collar_tie_width: f64, collar_tie_height: f64,
    rafter_ties_enabled: bool, rafter_tie_width: f64, rafter_tie_height: f64
) -> Result<(u32, u32, u32), PluginError> {
    let ridge_x = width / 2.0;
    let ridge_z = wall_height + rise;
    let positions = stud_positions(depth + 2.0 * rake_overhang, rafter_width, spacing);
    let slope = rise / ridge_x;
    // Полная толщина стены не обязательна: площадка ограничивается
    // допустимой глубиной запила, но сохраняет минимум 38,1 мм опирания.
    // Проверка консервативно использует вертикальную глубину выреза,
    // совпадающую с геометрией фактически создаваемого запила.
    let (seat_length, notch_depth) = gable_birdsmouth_dimensions(
        wall_thickness, slope, rafter_height
    ).map_err(|reason| invalid("birdsmouth", format!("Невозможно построить опорный запил стропила: {reason}. Увеличьте высоту стропила или уменьшите уклон.")))?;

    // Путь проходит по нижней кромке стропила. У опор нижняя кромка
    // заходит в верхнюю обвязку на глубину запила, после чего вырез
    // формирует горизонтальную площадку и вертикальный упор.

    let eave_drop = rise * eave_overhang / ridge_x;
    // Стропила заканчиваются точно на боковых плоскостях коньковой доски.
    // Никакого технологического захода и последующей обрезки не требуется.
    let ridge_half = rafter_width / 2.0;
    // Коньковая доска идёт вдоль всей длины дома, включая торцевые свесы.
    let ridge_sketch = "Траектория коньковой доски";
    // Вертикальная проекция высоты стропила на плоскость торцевого реза.
    // Коньковая доска перекрывает всю эту высоту; её верх совпадает
    // с верхней гранью стропила у боковой грани доски. Высота доски
    // округляется вверх до целых 10 мм, как в исходной геометрии Rocket Frame.
    let ridge_cos = 1.0 / (1.0 + slope * slope).sqrt();
    if !ridge_cos.is_finite() || ridge_cos <= 0.0 {
        return Err(invalid("ridge_board", "Невозможно определить глубину торцевого среза стропила."));
    }
    // Высота профиля стропила задана перпендикулярно его оси.
    // Для наклонной детали вертикальная проекция равна height * cos(угла ската),
    // а не height / cos(угла): последняя формула завышает конёк и оставляет
    // стропила ниже верхней грани коньковой доски.
    let rafter_vertical_depth = rafter_height * ridge_cos;
    let ridge_depth = (rafter_vertical_depth / 10.0 - 1e-9).ceil() * 10.0;
    // Нижняя кромка стропила на боковой грани коньковой доски.
    let rafter_bottom_at_ridge = ridge_z - notch_depth - slope * ridge_half;
    // Верх доски точно совмещён с верхней гранью стропила; добавка
    // от округления остаётся снизу доски, а не создаёт щель сверху.
    let ridge_top_z = rafter_bottom_at_ridge + rafter_vertical_depth;
    let ridge_bottom_z = ridge_top_z - ridge_depth;
    // locate=[ширина/2, 0] ставит середину нижней кромки профиля на ось конька.
    let ridge_start = [ridge_x, -rake_overhang, ridge_bottom_z];
    let ridge_end = [ridge_x, depth + rake_overhang, ridge_bottom_z];
    let ridge_plan = FrameMemberGeometryPlan {
        semantic_id: "frame-member:ridge:Коньковая доска".to_string(),
        name: "Коньковая доска".to_string(), role: "ridge",
        width: rafter_width, height: ridge_depth, start: ridge_start, end: ridge_end,
    };

    // Сначала рассчитываем весь комплект крыши: коньковую доску и оба ската стропил.
    let mut rafter_plans = Vec::<FrameMemberGeometryPlan>::with_capacity(positions.len() * 2);
    for (index, position) in positions.iter().enumerate() {
        let y = position - rake_overhang;
        let left_start = [-eave_overhang, y, wall_height - eave_drop - notch_depth];
        let ridge_z_at_side = rafter_bottom_at_ridge;
        let ridge_left = [ridge_x - ridge_half, y, ridge_z_at_side];
        let ridge_right = [ridge_x + ridge_half, y, ridge_z_at_side];
        let right_end = [width + eave_overhang, y, wall_height - eave_drop - notch_depth];
        let left_name = format!("Стропило левого ската {}", index + 1);
        let right_name = format!("Стропило правого ската {}", index + 1);
        rafter_plans.push(FrameMemberGeometryPlan {
            semantic_id: format!("frame-member:rafter:{left_name}"),
            name: left_name, role: "rafter", width: rafter_width, height: rafter_height,
            start: left_start, end: ridge_left,
        });
        rafter_plans.push(FrameMemberGeometryPlan {
            semantic_id: format!("frame-member:rafter:{right_name}"),
            name: right_name, role: "rafter", width: rafter_width, height: rafter_height,
            start: ridge_right, end: right_end,
        });
    }
    // Пары стропил внутри габарита здания. Карнизные/фронтонные свесы
    // не получают потолочные балки и воротниковые связи за пределами стен.
    let interior_positions: Vec<(usize, f64)> = positions.iter().enumerate()
        .filter_map(|(index, position)| {
            let y = *position - rake_overhang;
            if y >= -1e-6 && y <= depth + 1e-6 { Some((index, y)) } else { None }
        })
        .collect();
    let mut collar_tie_plans = Vec::<FrameMemberGeometryPlan>::new();
    if collar_ties_enabled {
        // Геометрия перенесена из Rocket Frame: нижняя грань связи
        // располагается на 2/3 доступной высоты стропильного треугольника,
        // но не поднимается в коньковую доску (зазор 10 мм).
        // K измеряется до нижней кромки стропила у боковой грани конька.
        let available_rise = rafter_bottom_at_ridge - wall_height;
        let collar_bottom_by_height = wall_height
            + 2.0 * available_rise / 3.0 - collar_tie_height / 2.0;
        let collar_bottom_by_ridge = ridge_bottom_z - 10.0 - collar_tie_height;
        let collar_bottom = collar_bottom_by_height.min(collar_bottom_by_ridge);
        let minimum_bottom = wall_height + rafter_tie_height + 100.0;
        if !collar_bottom.is_finite() || collar_bottom < minimum_bottom - 1e-6 {
            return Err(invalid("collar_tie_clearance", format!(
                "Воротниковая связь не помещается между потолочной балкой и коньковой доской: нижняя отметка {:.1} мм, требуется не ниже {:.1} мм. Увеличьте подъём крыши или уменьшите высоту связи.",
                collar_bottom, minimum_bottom
            )));
        }
        for (index, (_, y)) in interior_positions.iter().enumerate() {
            let name = format!("Воротниковая связь {}", index + 1);
            collar_tie_plans.push(FrameMemberGeometryPlan {
                semantic_id: format!("frame-member:collar_tie:{name}"),
                name, role: "collar_tie", width: collar_tie_width, height: collar_tie_height,
                // Ось проходит через всю ширину; концы затем точно
                // подрезаются по фактическим поверхностям пары стропил.
                start: [0.0, *y, collar_bottom], end: [width, *y, collar_bottom],
            });
        }
    }

    // В Rocket Frame нижняя затяжка — это потолочная балка на уровне
    // верхней обвязки. Она идёт поперёк всего здания на каждой оси пары
    // стропил, а не висит внутри ската на условной отметке 25%.
    let mut ceiling_joist_plans = Vec::<FrameMemberGeometryPlan>::new();
    if rafter_ties_enabled {
        for (index, (_, y)) in interior_positions.iter().enumerate() {
            let name = format!("Потолочная балка {}", index + 1);
            ceiling_joist_plans.push(FrameMemberGeometryPlan {
                semantic_id: format!("frame-member:ceiling_joist:{name}"),
                name, role: "ceiling_joist", width: rafter_tie_width, height: rafter_tie_height,
                start: [0.0, *y, wall_height], end: [width, *y, wall_height],
            });
        }
    }

    let mut roof_plans = Vec::with_capacity(
        1 + rafter_plans.len() + collar_tie_plans.len() + ceiling_joist_plans.len()
    );
    roof_plans.push(ridge_plan.clone());
    roof_plans.extend(rafter_plans.iter().cloned());
    roof_plans.extend(collar_tie_plans.iter().cloned());
    roof_plans.extend(ceiling_joist_plans.iter().cloned());
    validate_wall_member_plan(&[], &[], &roof_plans)?;

    commands::run("sketch.create", &json!({"plane":"XY","name":ridge_sketch}).to_string())?;
    commands::run("sketch.options", &json!({"sketch_3d":true}).to_string())?;
    let ridge_members = create_planned_frame_member_paths(ridge_sketch, std::slice::from_ref(&ridge_plan))?;
    commands::run("sketch.finish", "{}")?;
    build_planned_frame_member_batch_located(
        ridge_sketch, "Коньковая доска",
        json!({"kind":"bar","width":rafter_width,"height":ridge_depth}),
        &ridge_members, std::slice::from_ref(&ridge_plan), Some([rafter_width / 2.0, 0.0])
    )?;

    let rafters_sketch = "Траектории стропил двускатной крыши";
    commands::run("sketch.create", &json!({"plane":"XY","name":rafters_sketch}).to_string())?;
    commands::run("sketch.options", &json!({"sketch_3d":true}).to_string())?;
    let rafter_members = create_planned_frame_member_paths(rafters_sketch, &rafter_plans)?;
    commands::run("sketch.finish", "{}")?;
    // Не используем fit_ends/coped: они меняют торцевые плоскости и здесь
    // не гарантируют сохранение рассчитанного отвесного реза.
    build_planned_frame_member_batch_located(
        rafters_sketch, "Стропило",
        json!({"kind":"bar","width":rafter_width,"height":rafter_height}),
        &rafter_members, &rafter_plans, Some([rafter_width / 2.0, 0.0])
    )?;

    // Подрезки выполняются отдельными Trim-функциями: одна операция не может
    // обрезать один и тот же конец стропила несколькими целями.
    // Сначала торцы у конька, затем противоположные концы на карнизах.
    // Все Trim создаются до solid.extrude, который формирует birdsmouth.

    let ridge_rafter_names: Vec<String> = rafter_members.iter()
        .map(|member| member.body_name.clone())
        .collect();
    commands::run("frame.trim", &json!({
        "members": ridge_rafter_names,
        "to": {"member": "Коньковая доска"},
        "end": "auto",
        "gap": 0.0,
        "name": "Подрезка стропил по коньковой доске"
    }).to_string())?;

    let left_eave_rafter_names: Vec<String> = rafter_members.iter()
        .step_by(2)
        .map(|member| member.body_name.clone())
        .collect();
    if !left_eave_rafter_names.is_empty() {
        commands::run("frame.trim", &json!({
            "members": left_eave_rafter_names,
            "to": {"plane": {"origin": [-eave_overhang, 0.0, 0.0], "normal": [1.0, 0.0, 0.0]}},
            "end": "start",
            "gap": 0.0,
            "name": "Отвесные торцы левых карнизных свесов"
        }).to_string())?;
    }

    let right_eave_rafter_names: Vec<String> = rafter_members.iter()
        .skip(1)
        .step_by(2)
        .map(|member| member.body_name.clone())
        .collect();
    if !right_eave_rafter_names.is_empty() {
        commands::run("frame.trim", &json!({
            "members": right_eave_rafter_names,
            "to": {"plane": {"origin": [width + eave_overhang, 0.0, 0.0], "normal": [1.0, 0.0, 0.0]}},
            "end": "end",
            "gap": 0.0,
            "name": "Отвесные торцы правых карнизных свесов"
        }).to_string())?;
    }

    // Запилы "птичий клюв" выполняем после всех Trim-функций.
    cut_gable_rafter_birdsmouth(
        width, wall_height, rake_overhang, seat_length, notch_depth, &rafter_members
    )?;

    let interior_rafter_members: Vec<FrameMemberPath> = interior_positions.iter()
        .flat_map(|(index, _)| rafter_members[index * 2..index * 2 + 2].iter().cloned())
        .collect();

    let mut collar_tie_count = 0u32;
    if !collar_tie_plans.is_empty() {
        let ties_sketch = "Траектории воротниковых связей";
        commands::run("sketch.create", &json!({"plane":"XY","name":ties_sketch}).to_string())?;
        commands::run("sketch.options", &json!({"sketch_3d":true}).to_string())?;
        let tie_members = create_planned_frame_member_paths(ties_sketch, &collar_tie_plans)?;
        commands::run("sketch.finish", "{}")?;
        build_planned_frame_member_batch_located_options(
            ties_sketch, "Воротниковая связь",
            json!({"kind":"bar","width":collar_tie_width,"height":collar_tie_height}),
            &tie_members, &collar_tie_plans, Some([collar_tie_width / 2.0, 0.0]), true, true
        )?;
        // Торцы связи подрезаются по фактическим боковым поверхностям
        // соответствующей пары стропил, а не остаются внутри их объёма.
        trim_roof_ties_to_rafter_pairs(&tie_members, &interior_rafter_members, "Воротниковая связь")?;
        collar_tie_count = tie_members.len() as u32;
    }

    let mut rafter_tie_count = 0u32;
    if !ceiling_joist_plans.is_empty() {
        let joists_sketch = "Траектории потолочных балок";
        commands::run("sketch.create", &json!({"plane":"XY","name":joists_sketch}).to_string())?;
        commands::run("sketch.options", &json!({"sketch_3d":true}).to_string())?;
        let joist_members = create_planned_frame_member_paths(joists_sketch, &ceiling_joist_plans)?;
        commands::run("sketch.finish", "{}")?;
        build_planned_frame_member_batch_located(
            joists_sketch, "Потолочная балка",
            json!({"kind":"bar","width":rafter_tie_width,"height":rafter_tie_height}),
            &joist_members, &ceiling_joist_plans, Some([rafter_tie_width / 2.0, 0.0])
        )?;
        // Потолочные балки опираются на верхние обвязки стен. Их концы
        // не подрезаются по стропилам: это отдельный поперечный элемент,
        // который в исходном Rocket Frame работает как нижняя затяжка.
        rafter_tie_count = joist_members.len() as u32;
    }

    let total = (positions.len() as u32) * 2 + 1 + collar_tie_count + rafter_tie_count;
    Ok((total, collar_tie_count, rafter_tie_count))
}

fn build_shed_slope_wall(
    label: &str, length: f64, along_x: bool, origin: [f64; 3],
    base_height: f64, rise: f64, sw: f64, sd: f64, spacing: f64,
    top_count: u32, count: &mut u32, studs: &mut u32, plates: &mut u32
) -> Result<(), PluginError> {
    // Продольная стена под односкатной крышей: высота стоек меняется
    // линейно от низкого торца к высокому, верхняя обвязка повторяет скат.
    let mut plans = Vec::<PhysicalMemberPlan>::new();
    let bottom_length = length;
    let (bottom_l, bottom_w) = if along_x { (bottom_length, sd) } else { (sd, bottom_length) };
    let bottom_name = format!("{label} — нижняя обвязка");
    plans.push(PhysicalMemberPlan {
        semantic_id: format!("legacy:bottom_plate:{bottom_name}"),
        name: bottom_name, role: "bottom_plate",
        length: bottom_l, width: bottom_w, height: sw, corner: origin,
    });

    let positions = stud_positions(length, sw, spacing);
    for (index, position) in positions.iter().enumerate() {
        let t = (*position / length).clamp(0.0, 1.0);
        let local_top = base_height + rise * t;
        let stud_height = local_top - (top_count as f64 + 1.0) * sw;
        if stud_height <= 0.0 {
            return Err(invalid("shed_roof", format!(
                "Недостаточная высота стены «{label}» для стойки и верхней обвязки."
            )));
        }
        let corner = if along_x {
            [origin[0] + position - sw / 2.0, origin[1], origin[2] + sw]
        } else {
            [origin[0], origin[1] + position - sw / 2.0, origin[2] + sw]
        };
        let (l, w) = if along_x { (sw, sd) } else { (sd, sw) };
        let name = format!("{label} — стойка {}", index + 1);
        plans.push(PhysicalMemberPlan {
            semantic_id: format!("legacy:wall_stud:{name}"),
            name, role: "wall_stud", length: l, width: w, height: stud_height, corner,
        });
    }

    let top_plate_plans = shed_slope_top_plate_plans(label, length, along_x, origin,
        base_height, rise, sw, sd, top_count);
    validate_wall_member_plan(&plans, &[], &top_plate_plans)?;

    create_physical_box_batch(plans)?;

    let sketch = format!("Траектории верхней обвязки — {label}");
    commands::run("sketch.create", &json!({"plane":"XY","name":sketch}).to_string())?;
    commands::run("sketch.options", &json!({"sketch_3d":true}).to_string())?;
    let members = create_planned_frame_member_paths(&sketch, &top_plate_plans)?;
    commands::run("sketch.finish", "{}")?;
    build_planned_frame_member_batch(
        &sketch, "Верхняя обвязка односкатной стены",
        json!({"kind":"bar","width":sd,"height":sw}), &members, &top_plate_plans
    )?;
    *count += 1 + positions.len() as u32 + top_count;
    *plates += 1 + top_count;
    *studs += positions.len() as u32;
    Ok(())
}


// Геометрия одной наклонной стойки. ID уже зарезервирован пакетным планировщиком.
fn create_slope_cut_stud_geometry(plan: &SlopeCutStudPlan) -> Result<(), PluginError> {
    let left = plan.position - plan.sw / 2.0;
    let right = plan.position + plan.sw / 2.0;
    let sketch_name = format!("Профиль — {}", plan.name);
    let plane = if plan.along_x {
        json!({"origin":[0.0,plan.origin[1],0.0],"x_dir":[1.0,0.0,0.0],"y_dir":[0.0,0.0,-1.0]})
    } else {
        json!({"origin":[plan.origin[0],0.0,0.0],"x_dir":[0.0,1.0,0.0],"y_dir":[0.0,0.0,1.0]})
    };
    let points = if plan.along_x {
        json!([
            [plan.origin[0]+left, -(plan.origin[2]+plan.z_bottom)],
            [plan.origin[0]+right, -(plan.origin[2]+plan.z_bottom)],
            [plan.origin[0]+right, -(plan.origin[2]+plan.z_top_right)],
            [plan.origin[0]+left, -(plan.origin[2]+plan.z_top_left)]
        ])
    } else {
        json!([
            [plan.origin[1]+left, plan.origin[2]+plan.z_bottom],
            [plan.origin[1]+right, plan.origin[2]+plan.z_bottom],
            [plan.origin[1]+right, plan.origin[2]+plan.z_top_right],
            [plan.origin[1]+left, plan.origin[2]+plan.z_top_left]
        ])
    };
    commands::run("sketch.create", &json!({"plane":plane,"name":sketch_name}).to_string())?;
    commands::run("sketch.line", &json!({"points":points,"closed":true,"sketch":sketch_name}).to_string())?;
    commands::run("sketch.finish", &json!({"sketch":sketch_name}).to_string())?;
    commands::run("solid.extrude", &json!({
        "sketch":sketch_name,"profiles":"all","distance":plan.sd,
        "direction":"positive","operation":"new","body_name":plan.name
    }).to_string())?;
    let (length,width,corner) = if plan.along_x {
        (plan.sw,plan.sd,[plan.origin[0]+left,plan.origin[1],plan.origin[2]+plan.z_bottom])
    } else {
        (plan.sd,plan.sw,[plan.origin[0],plan.origin[1]+left,plan.origin[2]+plan.z_bottom])
    };
    record_material_box(&plan.semantic_id(), &plan.name, plan.role, length, width,
        plan.z_top_left.max(plan.z_top_right)-plan.z_bottom, corner);
    Ok(())
}

fn create_slope_cut_stud_batch(plans: Vec<SlopeCutStudPlan>) -> Result<(), PluginError> {
    let mut ids = BTreeSet::new();
    for plan in &plans {
        plan.validate()?;
        if !ids.insert(plan.semantic_id()) {
            return Err(invalid("physical_member_id", format!("В пакете повторяется ID наклонной детали «{}».", plan.name)));
        }
    }
    PHYSICAL_MEMBER_KEYS.with(|keys| {
        let mut keys = keys.borrow_mut();
        if let Some(plan) = plans.iter().find(|plan| keys.contains(&plan.semantic_id())) {
            return Err(invalid("physical_member_id", format!("ID наклонной детали «{}» уже зарезервирован.", plan.name)));
        }
        for plan in &plans { keys.insert(plan.semantic_id()); }
        Ok(())
    })?;
    for (index, plan) in plans.iter().enumerate() {
        if let Err(error) = create_slope_cut_stud_geometry(plan) {
            PHYSICAL_MEMBER_KEYS.with(|keys| {
                let mut keys = keys.borrow_mut();
                for pending in plans.iter().skip(index) { keys.remove(&pending.semantic_id()); }
            });
            return Err(error);
        }
    }
    Ok(())
}

fn build_shed_slope_wall_with_openings(
    label: &str, length: f64, along_x: bool, origin: [f64; 3],
    base_height: f64, rise: f64, sw: f64, sd: f64, spacing: f64,
    top_count: u32, corner_posts: bool,
    door: Option<Opening>, window: Option<Opening>,
    door_header_height: f64, door_header_depth: f64,
    door_header_layers: u32, door_support_layers: u32,
    count: &mut u32, studs: &mut u32, plates: &mut u32, headers: &mut u32
) -> Result<(), PluginError> {
    let slope_plane = domain_core::geometry::SlopePlane::new(length, rise, base_height)
        .ok_or_else(|| invalid("shed_roof", format!("Невозможно определить плоскость верхней обвязки стены «{label}».")))?;
    let local_top = |position: f64| slope_plane.height_at(position.clamp(0.0, length));
    let mut box_plans = Vec::<PhysicalMemberPlan>::new();
    let mut slope_plans = Vec::<SlopeCutStudPlan>::new();
    let (mut planned_count, mut planned_studs, mut planned_plates, mut planned_headers) = (0u32, 0u32, 0u32, 0u32);
    let box_at = |plans: &mut Vec<PhysicalMemberPlan>, name: &str, role: &'static str, position: f64,
                  span: f64, depth: f64, height: f64, z: f64| -> Result<(), PluginError> {
        let (member_length, member_width, corner) = if along_x {
            (span, depth, [origin[0] + position, origin[1], origin[2] + z])
        } else {
            (depth, span, [origin[0], origin[1] + position, origin[2] + z])
        };
        push_physical_box_plan(plans, label, name, role, member_length, member_width, height, corner);
        Ok(())
    };

    // Нижняя обвязка прерывается только дверным проёмом.
    if let Some(d) = door {
        box_at(&mut box_plans, &format!("{label} — нижняя обвязка слева от двери"), "bottom_plate",
            0.0, d.left, sd, sw, 0.0)?;
        box_at(&mut box_plans, &format!("{label} — нижняя обвязка справа от двери"), "bottom_plate",
            d.right(), length - d.right(), sd, sw, 0.0)?;
        planned_count += 2; planned_plates += 2;
    } else {
        box_at(&mut box_plans, &format!("{label} — нижняя обвязка"), "bottom_plate",
            0.0, length, sd, sw, 0.0)?;
        planned_count += 1; planned_plates += 1;
    }

    let mut positions = stud_positions(length, sw, spacing);
    if corner_posts { positions.extend([sw / 2.0, length - sw / 2.0]); }
    positions.sort_by(|a, b| a.partial_cmp(b).unwrap());
    positions.dedup_by(|a, b| (*a - *b).abs() < 0.1);
    for (index, position) in positions.iter().enumerate() {
        let left = *position - sw / 2.0;
        let right = *position + sw / 2.0;
        let in_opening = [door, window].iter().flatten()
            .any(|o| left < o.right() + (o.full_height_studs as f64 + 1.0) * sw && right > o.left - (o.full_height_studs as f64 + 1.0) * sw);
        if in_opening { continue; }
        let h = local_top(left) - (top_count as f64 + 1.0) * sw;
        if h <= 0.0 {
            return Err(invalid("shed_roof", format!("Недостаточная высота стойки стены «{label}».")));
        }
        let top_left = local_top(left) - top_count as f64 * sw;
        let top_right = local_top(right) - top_count as f64 * sw;
        slope_plans.push(SlopeCutStudPlan {
            name: format!("{label} — стойка {}", index + 1), role: "wall_stud", along_x,
            position: *position, sw, sd, z_bottom: sw, z_top_left: top_left,
            z_top_right: top_right, origin,
        });
        planned_count += 1; planned_studs += 1;
    }

    for (kind, opening) in [("дверь", door), ("окно", window)] {
        if let Some(o) = opening {
            let tag = format!("{label} — {kind}");
            let left_king = o.left - 2.0 * sw;
            let right_king = o.right() + sw;
            for index in 0..o.full_height_studs {
                for (side, pos) in [("левая", left_king - index as f64 * sw), ("правая", right_king + index as f64 * sw)] {
                    let top_left = local_top(pos) - top_count as f64 * sw;
                    let top_right = local_top(pos + sw) - top_count as f64 * sw;
                    if top_left <= 2.0 * sw || top_right <= 2.0 * sw {
                        return Err(invalid("shed_roof", format!("Проём «{tag}» слишком близко к низкой части ската.")));
                    }
                    slope_plans.push(SlopeCutStudPlan {
                        name: format!("{tag} — {side} полноразмерная стойка {}", index + 1),
                        role: "king_stud", along_x, position: pos + sw / 2.0, sw, sd,
                        z_bottom: sw, z_top_left: top_left, z_top_right: top_right, origin,
                    });
                    planned_count += 1; planned_studs += 1;
                }
            }

            let header_height = door_header_height;
            let header_layers = door_header_layers;
            let support_layers = door_support_layers;
            let jack_height = o.top() - sw;
            if jack_height <= 0.0 {
                return Err(invalid("shed_roof", format!("Высота проёма «{tag}» недостаточна для опорных стоек.")));
            }
            for layer in 0..support_layers {
                let layer_depth = sd / support_layers as f64;
                if along_x {
                    push_physical_box_plan(&mut box_plans, label, &format!("{tag} — левая опорная стойка — слой {}", layer + 1),
                        "jack_stud", sw, layer_depth, jack_height,
                        [origin[0] + o.left - sw, origin[1] + layer as f64 * layer_depth, origin[2] + sw]);
                    push_physical_box_plan(&mut box_plans, label, &format!("{tag} — правая опорная стойка — слой {}", layer + 1),
                        "jack_stud", sw, layer_depth, jack_height,
                        [origin[0] + o.right(), origin[1] + layer as f64 * layer_depth, origin[2] + sw]);
                } else {
                    push_physical_box_plan(&mut box_plans, label, &format!("{tag} — левая опорная стойка — слой {}", layer + 1),
                        "jack_stud", layer_depth, sw, jack_height,
                        [origin[0] + layer as f64 * layer_depth, origin[1] + o.left - sw, origin[2] + sw]);
                    push_physical_box_plan(&mut box_plans, label, &format!("{tag} — правая опорная стойка — слой {}", layer + 1),
                        "jack_stud", layer_depth, sw, jack_height,
                        [origin[0] + layer as f64 * layer_depth, origin[1] + o.right(), origin[2] + sw]);
                }
                planned_count += 2; planned_studs += 2;
            }

            let effective_depth = door_header_depth;
            let ply_depth = effective_depth / header_layers as f64;
            let header_length = o.width + 2.0 * sw;
            for layer in 0..header_layers {
                let name = format!("{tag} — перемычка — слой {}", layer + 1);
                if along_x {
                    push_physical_box_plan(&mut box_plans, label, &name, "header", header_length, ply_depth, header_height,
                        [origin[0] + o.left - sw, origin[1] + (sd - effective_depth) / 2.0 + layer as f64 * ply_depth,
                         origin[2] + o.top()]);
                } else {
                    push_physical_box_plan(&mut box_plans, label, &name, "header", ply_depth, header_length, header_height,
                        [origin[0] + (sd - effective_depth) / 2.0 + layer as f64 * ply_depth,
                         origin[1] + o.left - sw, origin[2] + o.top()]);
                }
                planned_count += 1; planned_headers += 1;
            }

            if !o.is_door {
                let sill_name = format!("{tag} — подоконная доска");
                if along_x {
                    push_physical_box_plan(&mut box_plans, label, &sill_name, "sill", o.width, sd, sw,
                        [origin[0] + o.left, origin[1], origin[2] + o.bottom]);
                } else {
                    push_physical_box_plan(&mut box_plans, label, &sill_name, "sill", sd, o.width, sw,
                        [origin[0], origin[1] + o.left, origin[2] + o.bottom]);
                }
                planned_count += 1; planned_plates += 1;
                let mut p = o.left + spacing;
                let mut sill_cripple_index = 1u32;
                while p < o.right() - sw / 2.0 {
                    box_at(&mut box_plans, &format!("{tag} — короткая стойка под подоконником {sill_cripple_index}"), "cripple_stud",
                        p - sw / 2.0, sw, sd, (o.bottom - sw).max(0.0), sw)?;
                    planned_count += 1; planned_studs += 1;
                    sill_cripple_index += 1;
                    p += spacing;
                }
            }

            let mut p = o.left + spacing;
            let mut cripple_index = 1u32;
            while p < o.right() - sw / 2.0 {
                let top_left = local_top(p - sw / 2.0) - top_count as f64 * sw;
                let top_right = local_top(p + sw / 2.0) - top_count as f64 * sw;
                let z_bottom = o.top() + header_height;
                if top_left - z_bottom >= sw && top_right - z_bottom >= sw {
                    slope_plans.push(SlopeCutStudPlan {
                        name: format!("{tag} — короткая стойка над перемычкой {cripple_index}"),
                        role: "cripple_stud", along_x, position: p, sw, sd,
                        z_bottom, z_top_left: top_left, z_top_right: top_right, origin,
                    });
                    planned_count += 1; planned_studs += 1;
                    cripple_index += 1;
                }
                p += spacing;
            }
        }
    }

    // Верхние обвязки входят в тот же предварительный план, что и коробчатые
    // детали и наклонные стойки. Проверка выполняется до первой команды solid.box.
    let top_plate_plans = shed_slope_top_plate_plans(label, length, along_x, origin,
        base_height, rise, sw, sd, top_count);
    validate_wall_member_plan(&box_plans, &slope_plans, &top_plate_plans)?;
    create_physical_box_batch(box_plans)?;
    create_slope_cut_stud_batch(slope_plans)?;

    let sketch = format!("Траектории верхней обвязки — {label}");
    commands::run("sketch.create", &json!({"plane":"XY","name":sketch}).to_string())?;
    commands::run("sketch.options", &json!({"sketch_3d":true}).to_string())?;
    let members = create_planned_frame_member_paths(&sketch, &top_plate_plans)?;
    commands::run("sketch.finish", "{}")?;
    build_planned_frame_member_batch(
        &sketch, "Верхняя обвязка односкатной стены",
        json!({"kind":"bar","width":sd,"height":sw}), &members, &top_plate_plans
    )?;
    *count += planned_count + top_count;
    *studs += planned_studs;
    *plates += planned_plates + top_count;
    *headers += planned_headers;
    Ok(())
}

fn build_floor_frame(
    label: &str, width: f64, depth: f64, sw: f64, sd: f64, spacing: f64, z: f64,
    count: &mut u32, plates: &mut u32
) -> Result<(), PluginError> {
    // Весь настил планируется до создания первой детали: периметр, лаги и распорки.
    let mut plans = Vec::<PhysicalMemberPlan>::new();
    push_scoped_box_plan(&mut plans, label, &format!("{label} — передняя обвязочная балка"),
        "floor_rim", width, sd, sd, [0.0, 0.0, z]);
    push_scoped_box_plan(&mut plans, label, &format!("{label} — задняя обвязочная балка"),
        "floor_rim", width, sd, sd, [0.0, depth - sd, z]);
    push_scoped_box_plan(&mut plans, label, &format!("{label} — левая боковая обвязочная балка"),
        "floor_rim", sd, depth - 2.0 * sd, sd, [0.0, sd, z]);
    push_scoped_box_plan(&mut plans, label, &format!("{label} — правая боковая обвязочная балка"),
        "floor_rim", sd, depth - 2.0 * sd, sd, [width - sd, sd, z]);

    // Лаги пролетают по короткому размеру (Y), а шаг распределяется по ширине (X).
    let clear_width = width - 2.0 * sd;
    let clear_depth = depth - 2.0 * sd;
    let positions = stud_positions(clear_width, sw, spacing);
    for (index, center) in positions.iter().enumerate() {
        push_scoped_box_plan(&mut plans, label, &format!("{label} — балка {}", index + 1), "floor_joist",
            sw, clear_depth, sd, [sd + center - sw / 2.0, sd, z]);
    }

    // Один ряд распорок в середине пролёта удерживает лаги от бокового скручивания.
    for (index, pair) in positions.windows(2).enumerate() {
        let gap = pair[1] - pair[0] - sw;
        if gap > 0.0 {
            push_scoped_box_plan(&mut plans, label, &format!("{label} — распорка {}", index + 1), "blocking",
                gap, sw, sd, [sd + pair[0] + sw / 2.0, sd + clear_depth / 2.0 - sw / 2.0, z]);
        }
    }

    let planned_count = plans.len() as u32;
    create_physical_box_batch(plans)?;
    *count += planned_count;
    *plates += planned_count;
    Ok(())
}

// Возвращает длину подрезки каждого конца внутренней перегородки.
// Для внутренней стены-хозяина ось проходит по середине сечения, поэтому
// ветвь заканчивается на грани после sd/2. Ось наружной стены задана по
// наружной грани здания, поэтому ветвь должна доходить до внутренней грани
// стены: отступ равен полной толщине sd.
// Проверяет пересечения двух внутренних ортогональных осей в середине сегментов.
// Генератор пока не умеет разрезать обвязки и стойки в таком узле; лучше явно
// остановить построение, чем молча создать две наложенные стены.
fn internal_wall_axis_conflict(walls: &[WallAxisDefinition]) -> Option<(String, String, String, [f64; 2])> {
    for (index, a) in walls.iter().enumerate().filter(|(_, wall)| wall.wall_type == "внутренняя") {
        let ar = [a.end[0] - a.start[0], a.end[1] - a.start[1]];
        let al = ar[0].hypot(ar[1]);
        if al <= 0.01 { continue; }
        for b in walls.iter().skip(index + 1).filter(|wall| wall.wall_type == "внутренняя") {
            if (a.height - b.height).abs() > 0.01 { continue; }
            let br = [b.end[0] - b.start[0], b.end[1] - b.start[1]];
            let bl = br[0].hypot(br[1]);
            if bl <= 0.01 { continue; }
            let cross = ar[0] * br[1] - ar[1] * br[0];
            let dot = ar[0] * br[0] + ar[1] * br[1];
            if cross.abs() <= 1e-6 * (al * bl).max(1.0) {
                // Проверяем коллинеарность и длину общего участка проекцией на ось A.
                let offset = ((b.start[0] - a.start[0]) * ar[1]
                    - (b.start[1] - a.start[1]) * ar[0]).abs() / al;
                if offset > 0.1 { continue; }
                let unit = [ar[0] / al, ar[1] / al];
                let project = |p: [f64; 3]| (p[0] - a.start[0]) * unit[0] + (p[1] - a.start[1]) * unit[1];
                let b0 = project(b.start);
                let b1 = project(b.end);
                let overlap_start = 0.0_f64.max(b0.min(b1));
                let overlap_end = al.min(b0.max(b1));
                if overlap_end - overlap_start > 0.1 {
                    let point = [a.start[0] + unit[0] * overlap_start, a.start[1] + unit[1] * overlap_start];
                    return Some((a.id.clone(), b.id.clone(), "коллинеарное наложение".to_string(), point));
                }
            } else {
                let t = ((b.start[0] - a.start[0]) * br[1] - (b.start[1] - a.start[1]) * br[0]) / cross;
                let u = ((b.start[0] - a.start[0]) * ar[1] - (b.start[1] - a.start[1]) * ar[0]) / cross;
                if t > 0.001 && t < 0.999 && u > 0.001 && u < 0.999 {
                    let point = [a.start[0] + t * ar[0], a.start[1] + t * ar[1]];
                    let perpendicular = dot.abs() <= 1e-6 * (al * bl).max(1.0);
                    let kind = if perpendicular { "крестовое пересечение" } else { "внутреннее пересечение осей" };
                    return Some((a.id.clone(), b.id.clone(), kind.to_string(), point));
                }
            }
        }
    }
    None
}

fn build_internal_partition(
    wall: &WallAxisDefinition, along_x: bool, sw: f64, sd: f64,
    spacing: f64, top_count: u32, physical_segment: domain_core::wall_layout::PhysicalWallSegment,
    count: &mut u32, studs: &mut u32, plates: &mut u32
) -> Result<(), PluginError> {
    let length = physical_segment.length;
    if length <= 2.0 * sw { return Err(invalid("internal_walls", format!("После учёта сопряжений физический сегмент {} стены «{}» слишком короткий.", physical_segment.segment_id, wall.name))); }
    let stud_height = wall.height - (top_count as f64 + 1.0) * sw;
    if !stud_height.is_finite() || stud_height <= 0.0 {
        return Err(invalid("internal_walls", format!("Недостаточная высота стойки в перегородке «{}».", wall.name)));
    }
    let base_x = physical_segment.start[0].min(physical_segment.end[0]);
    let base_y = physical_segment.start[1].min(physical_segment.end[1]);
    let physical_ends = physical_segment.ends;
    let (plate_length, plate_width, plate_corner) = if along_x {
        (length, sd, [base_x, base_y - sd / 2.0, 0.0])
    } else {
        (sd, length, [base_x - sd / 2.0, base_y, 0.0])
    };
    let partition_label = format!("Перегородка {} — {}", wall.id, wall.name);
    let mut plans = Vec::<PhysicalMemberPlan>::new();
    plans.push(PhysicalMemberPlan {
        semantic_id: format!("wall:{}:segment:{}:bottom_plate:run:0", wall.id, physical_segment.segment_id),
        name: format!("{} — нижняя обвязка", partition_label), role: "bottom_plate",
        length: plate_length, width: plate_width, height: sw, corner: plate_corner,
    });
    for layer in 0..top_count {
        let mut corner = plate_corner;
        corner[2] = sw + stud_height + layer as f64 * sw;
        plans.push(PhysicalMemberPlan {
            semantic_id: format!("wall:{}:segment:{}:top_plate:layer:{}", wall.id, physical_segment.segment_id, layer),
            name: format!("{} — верхняя обвязка {}", partition_label, layer + 1), role: "top_plate",
            length: plate_length, width: plate_width, height: sw, corner,
        });
    }
    let mut positions = stud_positions(length, sw, spacing);
    if physical_ends.joint_low && !positions.is_empty() { positions.remove(0); }
    if physical_ends.joint_high && !positions.is_empty() { positions.pop(); }
    for (index, position) in positions.iter().enumerate() {
        let (member_length, member_width, corner) = if along_x {
            (sw, sd, [base_x + position - sw / 2.0, base_y - sd / 2.0, sw])
        } else {
            (sd, sw, [base_x - sd / 2.0, base_y + position - sw / 2.0, sw])
        };
        plans.push(PhysicalMemberPlan {
            semantic_id: format!("wall:{}:segment:{}:stud:index:{}", wall.id, physical_segment.segment_id, index),
            name: format!("{} — стойка {}", partition_label, index + 1), role: "wall_stud",
            length: member_length, width: member_width, height: stud_height, corner,
        });
    }

    // Весь сегмент проверяется до создания первой доски.
    let plan_count = plans.len();
    let plate_count = 1 + top_count;
    let stud_count = plan_count.saturating_sub(plate_count as usize) as u32;
    create_physical_box_batch(plans)?;
    *count += plan_count as u32;
    *plates += plate_count;
    *studs += stud_count;
    Ok(())
}

fn build_front_wall(
    wall_label: &str, length: f64, height: f64, sw: f64, sd: f64, spacing: f64,
    top_count: u32, corner_posts: bool, origin: [f64; 3],
    door: Option<Opening>, window: Option<Opening>, door_header_height: f64, door_header_depth: f64, door_header_layers: u32, door_support_layers: u32,
    count: &mut u32, studs: &mut u32, plates: &mut u32, headers: &mut u32
) -> Result<(), PluginError> {
    let stud_height = height - (top_count as f64 + 1.0) * sw;
    if !stud_height.is_finite() || stud_height <= 0.0 {
        return Err(invalid("wall_height", format!("Недостаточная высота стоек стены «{wall_label}».")));
    }
    let mut plans = Vec::<PhysicalMemberPlan>::new();
    let (mut planned_count, mut planned_studs, mut planned_plates, mut planned_headers) = (0u32, 0u32, 0u32, 0u32);
    if let Some(d) = door {
        push_scoped_box_plan(&mut plans, wall_label, &format!("{wall_label} — нижняя обвязка слева от двери"), "bottom_plate", d.left, sd, sw, origin);
        push_scoped_box_plan(&mut plans, wall_label, &format!("{wall_label} — нижняя обвязка справа от двери"), "bottom_plate", length - d.right(), sd, sw,
            [d.right(), origin[1], origin[2]]);
        planned_count += 2; planned_plates += 2;
    } else {
        push_scoped_box_plan(&mut plans, wall_label, &format!("{wall_label} — нижняя обвязка"), "bottom_plate", length, sd, sw, origin);
        planned_count += 1; planned_plates += 1;
    }
    for layer in 0..top_count {
        let z = sw + stud_height + layer as f64 * sw;
        push_scoped_box_plan(&mut plans, wall_label, &format!("{wall_label} — верхняя обвязка {}", layer + 1), "top_plate", length, sd, sw,
            [origin[0], origin[1], z]);
        planned_count += 1; planned_plates += 1;
    }
    let mut positions = stud_positions(length, sw, spacing);
    if corner_posts {
        positions.extend([sw / 2.0, 1.5 * sw, length - 1.5 * sw, length - sw / 2.0]);
    }
    positions.sort_by(|a, b| a.partial_cmp(b).unwrap());
    positions.dedup_by(|a, b| (*a - *b).abs() < 0.1);
    for (i, x) in positions.iter().enumerate() {
        let left = *x - sw / 2.0;
        let right = *x + sw / 2.0;
        let inside_opening = [door, window].iter().flatten()
            .any(|o| left < o.right() + (o.full_height_studs as f64 + 1.0) * sw && right > o.left - (o.full_height_studs as f64 + 1.0) * sw);
        if !inside_opening {
            let near_corner_backer = corner_posts
                && ((*x - 1.5 * sw).abs() < 0.1 || (*x - (length - 1.5 * sw)).abs() < 0.1);
            let member_name = if near_corner_backer {
                format!("{wall_label} — угловая опорная стойка {}", i + 1)
            } else {
                format!("{wall_label} — стойка {}", i + 1)
            };
            push_scoped_box_plan(&mut plans, wall_label, &member_name, "wall_stud", sw, sd, stud_height,
                [origin[0] + left, origin[1], origin[2] + sw]);
            planned_count += 1; planned_studs += 1;
        }
    }
    if let Some(o) = door {
        add_opening_frame(&format!("{wall_label} — дверь"), o, sw, sd, stud_height, spacing, origin,
            door_header_height, door_header_depth, door_header_layers, door_support_layers,
            &mut plans, &mut planned_count, &mut planned_studs, &mut planned_plates, &mut planned_headers)?;
    }
    if let Some(o) = window {
        add_opening_frame(&format!("{wall_label} — окно"), o, sw, sd, stud_height, spacing, origin,
            door_header_height, door_header_depth, door_header_layers, door_support_layers,
            &mut plans, &mut planned_count, &mut planned_studs, &mut planned_plates, &mut planned_headers)?;
    }
    // Вся стена, включая обрамление проёмов и короткие стойки, проходит preflight одним пакетом.
    create_physical_box_batch(plans)?;
    *count += planned_count; *studs += planned_studs; *plates += planned_plates; *headers += planned_headers;
    Ok(())
}

fn add_opening_frame(
    label: &str, o: Opening, sw: f64, sd: f64, stud_height: f64,
    spacing: f64, origin: [f64; 3], header_height: f64, header_depth: f64, header_layers: u32, support_layers: u32,
    plans: &mut Vec<PhysicalMemberPlan>, count: &mut u32, studs: &mut u32, plates: &mut u32, headers: &mut u32
) -> Result<(), PluginError> {
    let left_jack = o.left - sw;
    let right_jack = o.right();
    let left_king = o.left - 2.0 * sw;
    let right_king = o.right() + sw;
    for index in 0..o.full_height_studs {
        push_scoped_box_plan(plans, label, &format!("{label} — левая полноразмерная стойка {}", index + 1), "king_stud", sw, sd, stud_height,
            [origin[0] + left_king - index as f64 * sw, origin[1], origin[2] + sw]);
        push_scoped_box_plan(plans, label, &format!("{label} — правая полноразмерная стойка {}", index + 1), "king_stud", sw, sd, stud_height,
            [origin[0] + right_king + index as f64 * sw, origin[1], origin[2] + sw]);
    }
    *count += 2 * o.full_height_studs; *studs += 2 * o.full_height_studs;
    let header_z = origin[2] + o.top();
    let jack_height = o.top() - sw;
    let support_depth = sd / support_layers as f64;
    for layer in 0..support_layers {
        let y = origin[1] + layer as f64 * support_depth;
        push_scoped_box_plan(plans, label, &format!("{label} — левая опорная стойка — слой {}", layer + 1), "jack_stud", sw, support_depth, jack_height,
            [origin[0] + left_jack, y, origin[2] + sw]);
        push_scoped_box_plan(plans, label, &format!("{label} — правая опорная стойка — слой {}", layer + 1), "jack_stud", sw, support_depth, jack_height,
            [origin[0] + right_jack, y, origin[2] + sw]);
        *count += 2; *studs += 2;
    }
    let ply_depth = header_depth / header_layers as f64;
    let header_y = origin[1] + (sd - header_depth) / 2.0;
    let header_length = o.width + 2.0 * sw;
    for layer in 0..header_layers {
        push_scoped_box_plan(plans, label, &format!("{label} — перемычка — слой {}", layer + 1), "header", header_length, ply_depth, header_height,
            [origin[0] + left_jack, header_y + layer as f64 * ply_depth, header_z]);
        *count += 1; *headers += 1;
    }
    if !o.is_door {
        push_scoped_box_plan(plans, label, &format!("{label} — подоконная доска"), "sill", o.width, sd, sw,
            [origin[0] + o.left, origin[1], origin[2] + o.bottom]);
        *count += 1; *plates += 1;
        // Подоконные короткие стойки и стойки над перемычкой — разные физические
        // группы. Их имена должны различаться, иначе semantic_id совпадёт при
        // одинаковой порядковой нумерации двух циклов.
        add_cripples(&format!("{label} — короткие стойки под подоконником"),
            o.left, o.right(), origin[2] + sw, origin[2] + o.bottom,
            sw, sd, spacing, origin[1], plans, count, studs)?;
    }
    let upper_start = o.top() + header_height;
    let upper_end = stud_height + sw;
    add_cripples(&format!("{label} — короткие стойки над перемычкой"),
        o.left, o.right(), origin[2] + upper_start, origin[2] + upper_end,
        sw, sd, spacing, origin[1], plans, count, studs)?;
    Ok(())
}

fn add_cripples(
    label: &str, left: f64, right: f64, z_start: f64, z_end: f64,
    sw: f64, sd: f64, spacing: f64, y: f64,
    plans: &mut Vec<PhysicalMemberPlan>, count: &mut u32, studs: &mut u32
) -> Result<(), PluginError> {
    let height = z_end - z_start;
    if height < sw { return Ok(()); }
    let mut x = left + spacing;
    let mut index = 1u32;
    while x < right - sw / 2.0 {
        push_scoped_box_plan(plans, label, &format!("{label} {}", index), "cripple_stud", sw, sd, height,
            [x - sw / 2.0, y, z_start]);
        *count += 1; *studs += 1;
        index += 1;
        x += spacing;
    }
    Ok(())
}

fn required_full_height_studs(span_mm: f64, wind_mph: f64, exposure: &str) -> Option<u32> {
    // IRC 2021 Table R602.7.5. Между табличными пролётами применяется
    // значение для следующего большего пролёта. За пределами таблицы — расчёт.
    let feet = span_mm / 304.8;
    let thresholds = [4.0, 6.0, 8.0, 10.0, 12.0, 14.0, 16.0, 18.0];
    let idx = thresholds.iter().position(|limit| feet <= *limit)?;
    let high_wind_column = match exposure {
        "B" if wind_mph <= 115.0 => false,
        "B" if wind_mph < 140.0 => true,
        "C" if wind_mph < 130.0 => true,
        _ => return None,
    };
    let high = [1, 2, 2, 3, 3, 3, 4, 4];
    let low = [1, 1, 1, 2, 2, 2, 2, 2];
    Some(if high_wind_column { high[idx] } else { low[idx] })
}

fn validate_opening_dimensions(name: &str, o: Opening) -> Result<(), PluginError> {
    if ![o.left, o.width, o.bottom, o.height].iter().all(|v| v.is_finite())
        || o.left < 0.0 || o.width <= 0.0 || o.bottom < 0.0 || o.height <= 0.0
        || (o.is_door && o.bottom.abs() > 0.001) {
        return Err(invalid(name, format!("Проём «{name}» содержит отрицательные, нулевые или некорректные размеры/координаты.")));
    }
    Ok(())
}

fn read_opening(p: &Value, prefix: &str, is_door: bool) -> Result<Option<Opening>, PluginError> {
    let enabled_key = format!("{prefix}_enabled");
    if !p.get(&enabled_key).and_then(Value::as_bool).unwrap_or(false) { return Ok(None); }
    let width_key = format!("{prefix}_width");
    let height_key = format!("{prefix}_height");
    let offset_key = format!("{prefix}_offset");
    let sill_key = format!("{prefix}_sill");
    Ok(Some(Opening {
        left: number(p, &offset_key, if is_door { 900.0 } else { 3000.0 })?,
        width: number(p, &width_key, if is_door { 900.0 } else { 1200.0 })?,
        bottom: if is_door { 0.0 } else { number(p, &sill_key, 900.0)? },
        height: number(p, &height_key, if is_door { 2100.0 } else { 1200.0 })?,
        is_door,
        full_height_studs: 1,
    }))
}

fn build_side_wall_openings(
    label: &str, length: f64, height: f64, sw: f64, sd: f64, spacing: f64,
    top_count: u32, corner_posts: bool, origin: [f64; 3],
    door: Option<Opening>, window: Option<Opening>, door_header_height: f64, door_header_depth: f64, door_header_layers: u32, door_support_layers: u32,
    count: &mut u32, studs: &mut u32, plates: &mut u32, headers: &mut u32
) -> Result<(), PluginError> {
    let stud_height = height - (top_count as f64 + 1.0) * sw;
    if !stud_height.is_finite() || stud_height <= 0.0 {
        return Err(invalid("wall_height", format!("Недостаточная высота стоек стены «{label}».")));
    }
    let mut plans = Vec::<PhysicalMemberPlan>::new();
    let (mut planned_count, mut planned_studs, mut planned_plates, mut planned_headers) = (0u32, 0u32, 0u32, 0u32);
    if let Some(d) = door {
        push_scoped_box_plan(&mut plans, label, &format!("{label} — нижняя обвязка слева от двери"), "bottom_plate", sd, d.left, sw, origin);
        push_scoped_box_plan(&mut plans, label, &format!("{label} — нижняя обвязка справа от двери"), "bottom_plate", sd, length - d.right(), sw,
            [origin[0], origin[1] + d.right(), origin[2]]);
        planned_count += 2; planned_plates += 2;
    } else {
        push_scoped_box_plan(&mut plans, label, &format!("{label} — нижняя обвязка"), "bottom_plate", sd, length, sw, origin);
        planned_count += 1; planned_plates += 1;
    }
    for layer in 0..top_count {
        let z = sw + stud_height + layer as f64 * sw;
        push_scoped_box_plan(&mut plans, label, &format!("{label} — верхняя обвязка {}", layer + 1), "top_plate", sd, length, sw,
            [origin[0], origin[1], origin[2] + z]);
        planned_count += 1; planned_plates += 1;
    }
    let mut positions = stud_positions(length, sw, spacing);
    if corner_posts { positions.extend([sw / 2.0, length - sw / 2.0]); }
    positions.sort_by(|a, b| a.partial_cmp(b).unwrap());
    positions.dedup_by(|a, b| (*a - *b).abs() < 0.1);
    for (i, y) in positions.iter().enumerate() {
        let left = *y - sw / 2.0;
        let right = *y + sw / 2.0;
        let blocked = [door, window].iter().flatten()
            .any(|o| left < o.right() + (o.full_height_studs as f64 + 1.0) * sw && right > o.left - (o.full_height_studs as f64 + 1.0) * sw);
        if !blocked {
            push_scoped_box_plan(&mut plans, label, &format!("{label} — стойка {}", i + 1), "wall_stud", sd, sw, stud_height,
                [origin[0], origin[1] + left, origin[2] + sw]);
            planned_count += 1; planned_studs += 1;
        }
    }
    for (kind, opening) in [("дверь", door), ("окно", window)] {
        if let Some(o) = opening {
            let tag = format!("{label} — {kind}");
            let left_jack = o.left - sw;
            let right_jack = o.right();
            let left_king = o.left - 2.0 * sw;
            let right_king = o.right() + sw;
            for index in 0..o.full_height_studs {
                for (name, y) in [("левая полноразмерная стойка", left_king - index as f64 * sw), ("правая полноразмерная стойка", right_king + index as f64 * sw)] {
                    push_scoped_box_plan(&mut plans, label, &format!("{tag} — {name} {}", index + 1), "king_stud", sd, sw, stud_height,
                        [origin[0], origin[1] + y, origin[2] + sw]);
                    planned_count += 1; planned_studs += 1;
                }
            }
            let jack_height = o.top() - sw;
            let support_depth = sd / door_support_layers as f64;
            for layer in 0..door_support_layers {
                let x = origin[0] + layer as f64 * support_depth;
                for (name, y) in [("левая опорная стойка", left_jack), ("правая опорная стойка", right_jack)] {
                    push_scoped_box_plan(&mut plans, label, &format!("{tag} — {name} — слой {}", layer + 1), "jack_stud", support_depth, sw, jack_height,
                        [x, origin[1] + y, origin[2] + sw]);
                    planned_count += 1; planned_studs += 1;
                }
            }
            let ply_depth = door_header_depth / door_header_layers as f64;
            let header_length = o.width + 2.0 * sw;
            let header_x = origin[0] + (sd - door_header_depth) / 2.0;
            for layer in 0..door_header_layers {
                push_scoped_box_plan(&mut plans, label, &format!("{tag} — перемычка — слой {}", layer + 1), "header", ply_depth, header_length, door_header_height,
                    [header_x + layer as f64 * ply_depth, origin[1] + left_jack, origin[2] + o.top()]);
                planned_count += 1; planned_headers += 1;
            }
            if !o.is_door {
                push_scoped_box_plan(&mut plans, label, &format!("{tag} — подоконная доска"), "sill", sd, o.width, sw,
                    [origin[0], origin[1] + o.left, origin[2] + o.bottom]);
                planned_count += 1; planned_plates += 1;
                add_side_cripples(&format!("{tag} — короткие стойки под подоконником"),
                    o.left, o.right(), sw, o.bottom, sw, sd, spacing, origin, &mut plans, &mut planned_count, &mut planned_studs)?;
            }
            add_side_cripples(&format!("{tag} — короткие стойки над перемычкой"),
                o.left, o.right(), o.top() + door_header_height, stud_height + sw, sw, sd, spacing, origin,
                &mut plans, &mut planned_count, &mut planned_studs)?;
        }
    }
    // Весь боковой сегмент, включая все проёмы, валидируется до первой команды solid.box.
    create_physical_box_batch(plans)?;
    *count += planned_count; *studs += planned_studs; *plates += planned_plates; *headers += planned_headers;
    Ok(())
}

fn add_side_cripples(
    label: &str, left: f64, right: f64, z_start: f64, z_end: f64,
    sw: f64, sd: f64, spacing: f64, origin: [f64; 3],
    plans: &mut Vec<PhysicalMemberPlan>, count: &mut u32, studs: &mut u32
) -> Result<(), PluginError> {
    let h = z_end - z_start;
    if h < sw { return Ok(()); }
    let mut y = left + spacing;
    let mut index = 1u32;
    while y < right - sw / 2.0 {
        push_scoped_box_plan(plans, label, &format!("{label} {index}"), "cripple_stud", sd, sw, h,
            [origin[0], origin[1] + y - sw / 2.0, origin[2] + z_start]);
        *count += 1; *studs += 1;
        index += 1;
        y += spacing;
    }
    Ok(())
}

fn stud_positions(length: f64, stud_width: f64, spacing: f64) -> Vec<f64> {
    domain_core::geometry::grid_positions(length, stud_width, spacing)
}

fn push_physical_box_plan(
    plans: &mut Vec<PhysicalMemberPlan>, scope: &str, name: &str, role: &'static str,
    length: f64, width: f64, height: f64, corner: [f64; 3]
) {
    plans.push(PhysicalMemberPlan {
        semantic_id: format!("wall:{scope}:{role}:{name}"),
        name: name.to_string(), role, length, width, height, corner,
    });
}

fn make_box_role(name: &str, role: &'static str, length: f64, width: f64, height: f64, corner: [f64; 3]) -> Result<(), PluginError> {
    let identity = format!("legacy:{role}:{name}");
    make_box_role_with_identity(&identity, name, role, length, width, height, corner)
}

fn push_scoped_box_plan(
    plans: &mut Vec<PhysicalMemberPlan>, scope: &str, name: &str, role: &'static str,
    length: f64, width: f64, height: f64, corner: [f64; 3]
) {
    plans.push(PhysicalMemberPlan {
        semantic_id: format!("wall:{scope}:{role}:{name}"),
        name: name.to_string(), role, length, width, height, corner,
    });
}

fn make_box_role_scoped(
    scope: &str, name: &str, role: &'static str,
    length: f64, width: f64, height: f64, corner: [f64; 3]
) -> Result<(), PluginError> {
    let identity = format!("wall:{scope}:{role}:{name}");
    make_box_role_with_identity(&identity, name, role, length, width, height, corner)
}

fn make_box_role_with_identity(
    semantic_id: &str, name: &str, role: &'static str,
    length: f64, width: f64, height: f64, corner: [f64; 3]
) -> Result<(), PluginError> {
    create_physical_box(PhysicalMemberPlan {
        semantic_id: semantic_id.to_string(), name: name.to_string(), role,
        length, width, height, corner,
    })
}

fn create_physical_box(plan: PhysicalMemberPlan) -> Result<(), PluginError> {
    plan.validate()?;
    reserve_physical_member_key(&plan.semantic_id, &plan.name)?;
    let args = json!({
        "length": plan.length,
        "width": plan.width,
        "height": plan.height,
        "corner": plan.corner,
        "body_name": plan.name
    });
    if let Err(error) = commands::run("solid.box", &args.to_string()) {
        PHYSICAL_MEMBER_KEYS.with(|keys| { keys.borrow_mut().remove(&plan.semantic_id); });
        return Err(error);
    }
    record_material_box(&plan.semantic_id, &plan.name, plan.role,
        plan.length, plan.width, plan.height, plan.corner);
    Ok(())
}

// Сначала проверяем и резервируем весь пакет, и только затем создаём первое тело.
fn create_physical_box_batch(plans: Vec<PhysicalMemberPlan>) -> Result<(), PluginError> {
    let mut batch_ids = BTreeSet::new();
    for plan in &plans {
        plan.validate()?;
        if !batch_ids.insert(plan.semantic_id.clone()) {
            return Err(invalid("physical_member_id", format!("В одном плане повторяется ID детали «{}».", plan.semantic_id)));
        }
    }
    PHYSICAL_MEMBER_KEYS.with(|keys| {
        let mut keys = keys.borrow_mut();
        if let Some(plan) = plans.iter().find(|plan| keys.contains(&plan.semantic_id)) {
            return Err(invalid("physical_member_id", format!("ID детали «{}» уже зарезервирован до начала построения пакета.", plan.semantic_id)));
        }
        for plan in &plans { keys.insert(plan.semantic_id.clone()); }
        Ok(())
    })?;

    for (index, plan) in plans.iter().enumerate() {
        let args = json!({
            "length": plan.length, "width": plan.width, "height": plan.height,
            "corner": plan.corner, "body_name": plan.name
        });
        if let Err(error) = commands::run("solid.box", &args.to_string()) {
            PHYSICAL_MEMBER_KEYS.with(|keys| {
                let mut keys = keys.borrow_mut();
                for pending in plans.iter().skip(index) { keys.remove(&pending.semantic_id); }
            });
            return Err(error);
        }
        record_material_box(&plan.semantic_id, &plan.name, plan.role,
            plan.length, plan.width, plan.height, plan.corner);
    }
    Ok(())
}

/// Единый реестр физических деревянных деталей, производный от фактически созданных тел.
/// Семантический ID не зависит от размеров; совпадение ID не удаляет геометрию,
/// а фиксируется как повторная регистрация для последующей диагностики.
fn physical_member_registry_json(
    parts: &[MaterialPart],
    walls: &[WallAxisDefinition],
    segments: &[domain_core::wall_layout::PhysicalWallSegment],
) -> Value {
    let mut grouped = BTreeMap::<String, Vec<&MaterialPart>>::new();
    for part in parts {
        grouped.entry(part.semantic_id.clone()).or_default().push(part);
    }
    let mut records = Vec::new();
    let mut duplicate_ids = Vec::new();
    let mut identity_conflicts = Vec::new();
    for (semantic_id, entries) in grouped {
        let first = entries[0];
        let mut related_segments = BTreeSet::<String>::new();
        let mut related_nodes = BTreeSet::<String>::new();
        for wall in walls {
            let belongs = first.assembly_id == wall.id
                || first.name.contains(wall.name.as_str())
                || first.assembly_name.contains(wall.name.as_str());
            if !belongs { continue; }
            for segment in segments.iter().filter(|segment| segment.wall_id == wall.id) {
                related_segments.insert(segment.segment_id.clone());
                if !segment.node_start_id.is_empty() { related_nodes.insert(segment.node_start_id.clone()); }
                if !segment.node_end_id.is_empty() { related_nodes.insert(segment.node_end_id.clone()); }
            }
        }
        let geometry = |part: &MaterialPart| json!({
            "длина_мм":part.length,
            "ширина_мм":part.width,
            "высота_мм":part.height,
            "угол_мм":part.corner,
            "ось_мм":part.axis,
        });
        let first_geometry = geometry(first);
        let conflicting = entries.iter().skip(1).any(|part| geometry(part) != first_geometry);
        if entries.len() > 1 {
            duplicate_ids.push(json!({
                "id":first.id,
                "semantic_id":semantic_id,
                "количество_регистраций":entries.len(),
                "имена_тел":entries.iter().map(|part| part.body_name.clone()).collect::<Vec<_>>(),
                "геометрия_различается":conflicting,
            }));
            if conflicting {
                identity_conflicts.push(json!({
                    "id":first.id,
                    "semantic_id":semantic_id,
                    "наименование":first.name,
                    "геометрии":entries.iter().map(|part| geometry(part)).collect::<Vec<_>>(),
                }));
            }
        }
        records.push(json!({
            "id":first.id,
            "semantic_id":first.semantic_id,
            "марка":first.mark,
            "наименование":first.name,
            "имя_тела":first.body_name,
            "роль":first.role,
            "сборка_id":first.assembly_id,
            "сборка":first.assembly_name,
            "подсборка_id":first.subassembly_id,
            "подсборка":first.subassembly_name,
            "геометрия":first_geometry,
            "стены_id":walls.iter().filter(|wall| first.assembly_id == wall.id || first.name.contains(wall.name.as_str()) || first.assembly_name.contains(wall.name.as_str())).map(|wall| wall.id.clone()).collect::<Vec<_>>(),
            "сегменты_id":related_segments,
            "узлы_id":related_nodes,
            "количество_регистраций":entries.len(),
            "статус_идентичности":if conflicting { "конфликт_одного_id_с_разной_геометрией" } else if entries.len() > 1 { "повторная_регистрация" } else { "уникальная" },
        }));
    }
    json!({
        "версия":2,
        "назначение":"Единый адресный реестр фактически созданных физических деревянных деталей с сохранёнными семантическими ID.",
        "деталей_с_уникальным_id":records.len(),
        "регистраций_геометрии":parts.len(),
        "детали":records,
        "повторные_id":duplicate_ids,
        "конфликты_id":identity_conflicts,
        "автоматическое_удаление_дубликатов":false,
        "правило":"Совпадение габаритов не является основанием для объединения. Повторный семантический ID отмечается для проверки; самостоятельные детали сохраняются.",
    })
}

fn number(p: &Value, key: &str, default: f64) -> Result<f64, PluginError> {
    p[key].as_f64()
        .or_else(|| p[key].as_i64().map(|v| v as f64))
        .map(Ok)
        .unwrap_or_else(|| if p.get(key).is_none() { Ok(default) } else { Err(invalid(key, "Ожидается числовое значение.")) })
}

fn integer(p: &Value, key: &str, default: u32) -> Result<u32, PluginError> {
    p[key].as_u64()
        .and_then(|v| u32::try_from(v).ok())
        .map(Ok)
        .unwrap_or_else(|| if p.get(key).is_none() { Ok(default) } else { Err(invalid(key, "Ожидается целое неотрицательное число.")) })
}

fn invalid(field: &str, reason: impl ToString) -> PluginError {
    PluginError::InvalidInput(FieldFailure { field: field.into(), reason: reason.to_string() })
}

export!(Plugin);


#[cfg(test)]
mod created_bodies_reply_tests {
    use super::created_bodies_from_reply;

    #[test]
    fn keeps_requested_members_when_host_reports_additional_bodies() {
        let raw = r#"{"created_bodies":["Воротниковая связь 1","Воротниковая связь 1 (вспомогательное тело)","Воротниковая связь 2","Воротниковая связь 2 (вспомогательное тело)"]}"#;
        let expected = vec!["Воротниковая связь 1".to_string(), "Воротниковая связь 2".to_string()];
        assert_eq!(created_bodies_from_reply(raw, &expected).unwrap(), expected);
    }

    #[test]
    fn rejects_a_missing_requested_member() {
        let raw = r#"{"created_bodies":["Воротниковая связь 1","Вспомогательное тело"]}"#;
        let expected = vec!["Воротниковая связь 1".to_string(), "Воротниковая связь 2".to_string()];
        assert!(created_bodies_from_reply(raw, &expected).is_err());
    }

    #[test]
    fn rejects_duplicate_requested_member_names_from_host() {
        let raw = r#"{"created_bodies":["Стропило 1","Стропило 1","Стропило 2"]}"#;
        let expected = vec!["Стропило 1".to_string(), "Стропило 2".to_string()];
        assert!(created_bodies_from_reply(raw, &expected).is_err());
    }
}

#[cfg(test)]
mod gable_birdsmouth_tests {
    use super::gable_birdsmouth_dimensions;

    #[test]
    fn shortens_seat_to_respect_quarter_depth_limit() {
        let (seat, depth) = gable_birdsmouth_dimensions(150.0, 0.72, 200.0).unwrap();
        assert!((seat - 69.4444444444).abs() < 1e-6);
        assert!(seat >= 38.1);
        assert!(seat <= 150.0);
        assert!(depth <= 50.0 + 1e-6);
    }

    #[test]
    fn preserves_full_wall_thickness_when_pitch_allows_it() {
        let (seat, depth) = gable_birdsmouth_dimensions(150.0, 0.2, 200.0).unwrap();
        assert_eq!(seat, 150.0);
        assert!((depth - 30.0).abs() < 1e-9);
    }

    #[test]
    fn rejects_pitch_that_cannot_provide_minimum_bearing() {
        assert!(gable_birdsmouth_dimensions(150.0, 0.72, 100.0).is_err());
    }
}


#[cfg(test)]
mod wall_brace_profile_tests {
    use super::{wall_brace_centerline, wall_brace_profile_polygon};

    #[test]
    fn diagonal_brace_has_constant_width_and_mitered_ends() {
        let points = wall_brace_profile_polygon([100.0, 50.0], [1900.0, 2650.0], 100.0).unwrap();
        let distance = |a: [f64; 2], b: [f64; 2]| {
            ((b[0]-a[0]).powi(2) + (b[1]-a[1]).powi(2)).sqrt()
        };
        assert!((distance(points[0], points[3]) - 100.0).abs() < 1e-6);
        assert!((distance(points[1], points[2]) - 100.0).abs() < 1e-6);
        let axis = [1800.0, 2600.0];
        let edge = [points[3][0]-points[0][0], points[3][1]-points[0][1]];
        assert!((axis[0]*edge[0] + axis[1]*edge[1]).abs() < 1e-6);
    }

    #[test]
    fn diagonal_profile_can_be_placed_exactly_between_plate_edges() {
        let run = 1800.0_f64;
        let height = 2700.0_f64;
        let width = 100.0_f64;
        let (start, end) = wall_brace_centerline(100.0, 1900.0, height, width).unwrap();
        let points = wall_brace_profile_polygon(start, end, width).unwrap();
        let min_z = points.iter().map(|p| p[1]).fold(f64::INFINITY, f64::min);
        let max_z = points.iter().map(|p| p[1]).fold(f64::NEG_INFINITY, f64::max);
        assert!(min_z.abs() < 1e-6);
        assert!((max_z - height).abs() < 1e-6);
    }

    #[test]
    fn rejects_zero_length_or_nonpositive_width() {
        assert!(wall_brace_profile_polygon([1.0, 1.0], [1.0, 1.0], 40.0).is_err());
        assert!(wall_brace_profile_polygon([0.0, 0.0], [1.0, 1.0], 0.0).is_err());
    }
}
