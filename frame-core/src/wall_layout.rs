//! Топология стенового контура и разбиение осей на физически адресуемые сегменты.
//! Координаты задаются в миллиметрах. Модуль не создаёт тела SolidCraft.

use serde_json::{json, Value};
use std::collections::BTreeMap;

#[derive(Clone, Debug)]
pub struct WallAxis {
    pub id: String,
    pub name: String,
    pub wall_type: String,
    pub start: [f64; 3],
    pub end: [f64; 3],
    pub height: f64,
}

/// Раскладка прямоугольного периметра для схемы «передняя/задняя стены непрерывные,
/// боковые стены примыкают между ними». Используется тем же правилом, что и узлы W1–W4.
pub struct RectangularPerimeterLayout {
    pub side_wall_start_y: f64,
    pub side_wall_length: f64,
    pub left_side_x: f64,
    pub right_side_x: f64,
}

impl RectangularPerimeterLayout {
    pub fn new(width: f64, depth: f64, wall_thickness: f64) -> Option<Self> {
        if !width.is_finite() || !depth.is_finite() || !wall_thickness.is_finite()
            || width <= wall_thickness || depth <= 2.0 * wall_thickness
            || wall_thickness <= 0.0 {
            return None;
        }
        Some(Self {
            side_wall_start_y: wall_thickness,
            side_wall_length: depth - 2.0 * wall_thickness,
            left_side_x: 0.0,
            right_side_x: width - wall_thickness,
        })
    }
}

#[derive(Clone)]
struct CutPoint {
    t: f64,
    node_id: String,
}

fn cross(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

fn sub(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [a[0] - b[0], a[1] - b[1]]
}

fn node_id(point: [f64; 3]) -> String {
    // Квантование до 0,1 мм делает ID устойчивым к малым погрешностям вычислений.
    format!("N-{:.1}-{:.1}-{:.1}", point[0], point[1], point[2])
}

fn add_node(
    nodes: &mut BTreeMap<String, Value>,
    id: &str,
    point: [f64; 3],
    relation: &str,
    wall_a: &WallAxis,
    wall_b: &WallAxis,
    a_interior: bool,
    b_interior: bool,
) {
    let connection_rule = match relation {
        "т_примыкание" => {
            let (continuous, branch) = match (a_interior, b_interior) {
                (true, false) => (&wall_a.id, &wall_b.id),
                (false, true) => (&wall_b.id, &wall_a.id),
                _ => (&wall_a.id, &wall_b.id),
            };
            json!({
                "непрерывная_стена_id": continuous,
                "примыкающая_стена_id": branch,
                "правило": "стена, ось которой проходит через внутреннюю часть, сохраняет непрерывность"
            })
        },
        "угол_90" | "стык_по_концам_осей" => {
            // Для наружного прямоугольного контура X-стена проходит через угол,
            // а Y-стена примыкает к ней. Для остальных узлов действует тот же
            // детерминированный приоритет: наружная, затем ось X, затем ID.
            let a_is_y = (wall_a.end[1] - wall_a.start[1]).abs() > (wall_a.end[0] - wall_a.start[0]).abs();
            let b_is_y = (wall_b.end[1] - wall_b.start[1]).abs() > (wall_b.end[0] - wall_b.start[0]).abs();
            let a_key = (wall_a.wall_type != "наружная", a_is_y, wall_a.id.as_str());
            let b_key = (wall_b.wall_type != "наружная", b_is_y, wall_b.id.as_str());
            let (continuous, branch) = if a_key <= b_key { (&wall_a.id, &wall_b.id) } else { (&wall_b.id, &wall_a.id) };
            json!({
                "непрерывная_стена_id": continuous,
                "примыкающая_стена_id": branch,
                "правило": "приоритет наружной стены, затем оси X, затем стабильного ID"
            })
        },
        _ => json!({
            "статус": "требуется_явное_решение",
            "правило": "пересечение не получает автоматического приоритета непрерывности"
        })
    };
    let entry = nodes.entry(id.to_string()).or_insert_with(|| json!({
        "узел_id": id,
        "тип_связи": relation,
        "координата_мм": point,
        "стены": [],
        "схема_сопряжения": connection_rule.clone()
    }));
    let list = entry["стены"].as_array_mut().expect("список стен создаётся вместе с узлом");
    for wall in [wall_a, wall_b] {
        if !list.iter().any(|value| value.as_str() == Some(wall.id.as_str())) {
            list.push(json!(wall.id));
        }
    }
    // Если в одной точке найдено несколько пар, сохраняем наиболее информативную связь.
    let rank = |kind: &str| match kind {
        "пересечение_осей" => 3,
        "т_примыкание" => 2,
        "угол_90" | "стык_по_концам_осей" => 1,
        _ => 0,
    };
    if rank(relation) > rank(entry["тип_связи"].as_str().unwrap_or("")) {
        entry["тип_связи"] = json!(relation);
        entry["схема_сопряжения"] = connection_rule;
    }
}

fn add_cut(cuts: &mut [Vec<CutPoint>], index: usize, t: f64, id: &str) {
    if let Some(existing) = cuts[index].iter_mut().find(|cut| (cut.t - t).abs() <= 1e-8) {
        // Реальный узел заменяет временный ID свободного конца оси.
        // Иначе углы и Т-примыкания на концах не попадут в сегменты.
        existing.node_id = id.to_string();
    } else {
        cuts[index].push(CutPoint { t: t.clamp(0.0, 1.0), node_id: id.to_string() });
    }
}

/// Разбивает каждую ось стены в точках углов, Т-примыканий и пересечений.
/// Возвращает стабильные ID сегментов и узлов для последующей физической раскладки.
pub fn segments_json(walls: &[WallAxis]) -> Value {
    const EPS: f64 = 1e-8;
    let mut cuts: Vec<Vec<CutPoint>> = walls.iter().map(|wall| vec![
        CutPoint { t: 0.0, node_id: format!("END-{}-A", wall.id) },
        CutPoint { t: 1.0, node_id: format!("END-{}-B", wall.id) },
    ]).collect();
    let mut nodes = BTreeMap::<String, Value>::new();
    let mut level_conflicts = Vec::<Value>::new();

    for i in 0..walls.len() {
        for j in (i + 1)..walls.len() {
            let a = &walls[i];
            let b = &walls[j];
            let p = [a.start[0], a.start[1]];
            let q = [b.start[0], b.start[1]];
            let r = [a.end[0] - a.start[0], a.end[1] - a.start[1]];
            let s = [b.end[0] - b.start[0], b.end[1] - b.start[1]];
            let denominator = cross(r, s);
            if denominator.abs() <= EPS {
                // Параллельные и коллинеарные оси не пересекаются в одной точке.
                // Наложения отдельно попадут в диагностику геометрических конфликтов.
                continue;
            }

            let qp = sub(q, p);
            let ta = cross(qp, s) / denominator;
            let tb = cross(qp, r) / denominator;
            if ta < -EPS || ta > 1.0 + EPS || tb < -EPS || tb > 1.0 + EPS {
                continue;
            }

            let ta = ta.clamp(0.0, 1.0);
            let tb = tb.clamp(0.0, 1.0);
            let za = a.start[2] + (a.end[2] - a.start[2]) * ta;
            let zb = b.start[2] + (b.end[2] - b.start[2]) * tb;
            if (za - zb).abs() > 0.01 {
                level_conflicts.push(json!({
                    "стена_a_id": a.id,
                    "стена_b_id": b.id,
                    "координата_xy_мм": [p[0] + ta * r[0], p[1] + ta * r[1]],
                    "отметка_a_мм": za,
                    "отметка_b_мм": zb,
                    "разница_отметок_мм": (za - zb).abs(),
                    "статус": "пересечение_в_плане_на_разных_высотах"
                }));
                continue;
            }
            let point = [
                p[0] + ta * r[0],
                p[1] + ta * r[1],
                (za + zb) / 2.0,
            ];
            let a_end = ta <= EPS || ta >= 1.0 - EPS;
            let b_end = tb <= EPS || tb >= 1.0 - EPS;
            let perpendicular = (r[0] * s[0] + r[1] * s[1]).abs()
                <= 1e-6 * (r[0].hypot(r[1]) * s[0].hypot(s[1])).max(1.0);
            let relation = match (a_end, b_end, perpendicular) {
                (true, true, true) => "угол_90",
                (true, true, false) => "стык_по_концам_осей",
                (true, false, _) | (false, true, _) => "т_примыкание",
                (false, false, _) => "пересечение_осей",
            };
            let id = node_id(point);
            add_cut(&mut cuts, i, ta, &id);
            add_cut(&mut cuts, j, tb, &id);
            add_node(&mut nodes, &id, point, relation, a, b, !a_end, !b_end);
        }
    }

    // Коллинеарные наложения нельзя безопасно превращать в узел пересечения:
    // фиксируем их отдельно, чтобы физический генератор не создавал дублирующие стены.
    let mut collinear_overlaps = Vec::<Value>::new();
    for i in 0..walls.len() {
        for j in (i + 1)..walls.len() {
            let a = &walls[i];
            let b = &walls[j];
            let a0 = [a.start[0], a.start[1]];
            let a1 = [a.end[0], a.end[1]];
            let b0 = [b.start[0], b.start[1]];
            let b1 = [b.end[0], b.end[1]];
            let axis = sub(a1, a0);
            let length = axis[0].hypot(axis[1]);
            if length <= 0.01 { continue; }
            let unit = [axis[0] / length, axis[1] / length];
            let distance = |point: [f64; 2]| cross(sub(point, a0), unit).abs();
            if distance(b0) > 0.1 || distance(b1) > 0.1 { continue; }
            let project = |point: [f64; 2]| {
                let delta = sub(point, a0);
                delta[0] * unit[0] + delta[1] * unit[1]
            };
            let b_start = project(b0);
            let b_end = project(b1);
            let overlap_start = 0.0_f64.max(b_start.min(b_end));
            let overlap_end = length.min(b_start.max(b_end));
            let overlap = overlap_end - overlap_start;
            if overlap <= 0.1 { continue; }
            let z_a0 = a.start[2] + (a.end[2] - a.start[2]) * (overlap_start / length);
            let z_a1 = a.start[2] + (a.end[2] - a.start[2]) * (overlap_end / length);
            let b_t = |distance: f64| {
                let denom = b_end - b_start;
                if denom.abs() <= 0.01 { 0.0 } else { ((distance - b_start) / denom).clamp(0.0, 1.0) }
            };
            let z_b0 = b.start[2] + (b.end[2] - b.start[2]) * b_t(overlap_start);
            let z_b1 = b.start[2] + (b.end[2] - b.start[2]) * b_t(overlap_end);
            collinear_overlaps.push(json!({
                "стена_a_id": a.id,
                "стена_b_id": b.id,
                "начало_наложения_xy_мм": [a0[0] + unit[0] * overlap_start, a0[1] + unit[1] * overlap_start],
                "конец_наложения_xy_мм": [a0[0] + unit[0] * overlap_end, a0[1] + unit[1] * overlap_end],
                "длина_наложения_мм": overlap,
                "разница_отметок_на_начале_мм": (z_a0 - z_b0).abs(),
                "разница_отметок_на_конце_мм": (z_a1 - z_b1).abs(),
                "статус": "коллинеарное_наложение_осей_требует_разрешения"
            }));
        }
    }

    let mut segments = Vec::<Value>::new();
    for (index, wall) in walls.iter().enumerate() {
        cuts[index].sort_by(|a, b| a.t.partial_cmp(&b.t).unwrap_or(std::cmp::Ordering::Equal));
        let axis = sub([wall.end[0], wall.end[1]], [wall.start[0], wall.start[1]]);
        for (part, pair) in cuts[index].windows(2).enumerate() {
            let start = [
                wall.start[0] + axis[0] * pair[0].t,
                wall.start[1] + axis[1] * pair[0].t,
                wall.start[2] + (wall.end[2] - wall.start[2]) * pair[0].t,
            ];
            let end = [
                wall.start[0] + axis[0] * pair[1].t,
                wall.start[1] + axis[1] * pair[1].t,
                wall.start[2] + (wall.end[2] - wall.start[2]) * pair[1].t,
            ];
            let length = ((end[0] - start[0]).powi(2)
                + (end[1] - start[1]).powi(2)
                + (end[2] - start[2]).powi(2)).sqrt();
            if length <= 0.01 { continue; }
            segments.push(json!({
                "сегмент_id": format!("{}-S{:02}", wall.id, part + 1),
                "стена_id": wall.id,
                "наименование": wall.name,
                "тип_стены": wall.wall_type,
                "начало_оси_мм": start,
                "конец_оси_мм": end,
                "длина_оси_мм": length,
                "высота_стены_мм": wall.height,
                "узел_начала_id": pair[0].node_id,
                "узел_конца_id": pair[1].node_id
            }));
        }
    }

    // После попарного поиска собираем полную инцидентность каждого узла.
    // Это важно для Т-, крестовых и многолучевых узлов: их нельзя классифицировать
    // по последней найденной паре стен.
    let mut node_list: Vec<Value> = nodes.into_values().collect();
    for node in &mut node_list {
        let point = node["координата_мм"].as_array().and_then(|v| {
            if v.len() != 3 { return None; }
            Some([
                v[0].as_f64()?,
                v[1].as_f64()?,
                v[2].as_f64()?
            ])
        });
        let ids = node["стены"].as_array().cloned().unwrap_or_default();
        let mut through = Vec::<String>::new();
        let mut terminating = Vec::<String>::new();
        if let Some(point) = point {
            for id in &ids {
                let Some(id) = id.as_str() else { continue; };
                let Some(wall) = walls.iter().find(|wall| wall.id == id) else { continue; };
                let dx = wall.end[0] - wall.start[0];
                let dy = wall.end[1] - wall.start[1];
                let length_sq = dx * dx + dy * dy;
                if length_sq <= EPS { continue; }
                let t = ((point[0] - wall.start[0]) * dx
                    + (point[1] - wall.start[1]) * dy) / length_sq;
                if t > 1e-8 && t < 1.0 - 1e-8 {
                    through.push(id.to_string());
                } else {
                    terminating.push(id.to_string());
                }
            }
        }
        through.sort();
        terminating.sort();
        let incident_count = ids.len();
        let geometry_kind = match (incident_count, through.len(), terminating.len()) {
            (3, 1, 2) => "тройной_т_узел",
            (3, 0, 3) => "тройной_узел_из_торцов",
            (4, 2, 2) => "крестовой_узел",
            (n, _, _) if n > 2 => "многолучевой_узел_требует_правила",
            _ => "обычный_двухстенный_узел"
        };
        node["количество_стен"] = json!(incident_count);
        node["геометрический_тип_узла"] = json!(geometry_kind);
        let physical_status = if through.len() == 1 && !terminating.is_empty() {
            "частично_поддерживается_примыкание_к_непрерывной_стене"
        } else if through.is_empty() && terminating.len() == 2
            && node["схема_сопряжения"]["непрерывная_стена_id"].as_str().is_some() {
            "частично_поддерживается_угловое_примыкание"
        } else {
            "требует_отдельного_конструктивного_решения"
        };
        node["стены_непрерывные_id"] = json!(through);
        node["стены_с_торцом_в_узле_id"] = json!(terminating);
        node["физическая_раскладка"] = json!(physical_status);
    }
    node_list.sort_by(|a, b| {
        a["узел_id"].as_str().unwrap_or("").cmp(b["узел_id"].as_str().unwrap_or(""))
    });
    json!({
        "версия_модели": 1,
        "единицы": "мм",
        "количество_стен": walls.len(),
        "количество_сегментов": segments.len(),
        "количество_узлов": node_list.len(),
        "стеновые_сегменты": segments,
        "узлы_сопряжения": node_list,
        "конфликты_отметок": level_conflicts,
        "коллинеарные_наложения": collinear_overlaps,
        "ограничения": [
            "Разбиение выполняется по пересечениям осей в плане с интерполяцией высотной отметки в точке пересечения.",
            "Пересечения в плане на разных высотах регистрируются отдельно и не объединяются в общий узел.",
            "Коллинеарные наложения осей перечисляются отдельно и не объединяются автоматически; физические пересечения объёмов требуют отдельной проверки.",
            "Топологический узел не означает, что конструктивное соединение уже сформировано."
        ]
    })
}

/// Физические смещения торцов оси стены, вычисленные по общей топологии.
/// Возвращаемые значения относятся к меньшей и большей координате оси
/// (X для горизонтальной, Y для вертикальной стены), а не к start/end.
#[derive(Clone, Copy, Debug, Default)]
pub struct PhysicalWallEnds {
    pub trim_low: f64,
    pub trim_high: f64,
    pub joint_low: bool,
    pub joint_high: bool,
}

/// Физический участок стены после применения правил сопряжения торцов.
/// Это единая геометрическая запись для последующих построителей деталей.
#[derive(Clone, Debug)]
pub struct PhysicalWallSegment {
    pub segment_id: String,
    pub wall_id: String,
    pub start: [f64; 3],
    pub end: [f64; 3],
    pub length: f64,
    pub ends: PhysicalWallEnds,
    pub node_start_id: String,
    pub node_end_id: String,
    pub layout_status: String,
}

/// Формирует типизированный список всех сегментов топологической модели.
/// Наружные и внутренние стены проходят одну и ту же процедуру сегментации.
/// На исходных торцах применяются только уже подтверждённые правила подрезки;
/// внутренние узлы остаются явными границами сегментов без выдуманной детали.
pub fn physical_wall_segments(
    walls: &[WallAxis],
    layout: &Value,
    thickness: f64,
) -> Vec<PhysicalWallSegment> {
    let Some(items) = layout["стеновые_сегменты"].as_array() else { return Vec::new(); };
    let nodes = layout["узлы_сопряжения"].as_array().cloned().unwrap_or_default();
    let mut result = Vec::new();
    for item in items {
        let Some(wall_id) = item["стена_id"].as_str() else { continue; };
        let Some(wall) = walls.iter().find(|wall| wall.id == wall_id) else { continue; };
        let read_point = |value: &Value| -> Option<[f64; 3]> {
            let v = value.as_array()?;
            if v.len() != 3 { return None; }
            Some([v[0].as_f64()?, v[1].as_f64()?, v[2].as_f64()?])
        };
        let (Some(mut start), Some(mut end)) = (
            read_point(&item["начало_оси_мм"]), read_point(&item["конец_оси_мм"])
        ) else { continue; };
        let ends = physical_end_trims(wall, walls, layout, thickness);
        let dx = wall.end[0] - wall.start[0];
        let dy = wall.end[1] - wall.start[1];
        let dz = wall.end[2] - wall.start[2];
        let raw_length = (dx * dx + dy * dy + dz * dz).sqrt();
        if raw_length <= 0.01 { continue; }
        let unit = [dx / raw_length, dy / raw_length, dz / raw_length];
        let low_is_start = if dx.abs() >= dy.abs() { wall.start[0] <= wall.end[0] } else { wall.start[1] <= wall.end[1] };
        let start_is_original = (start[0]-wall.start[0]).hypot(start[1]-wall.start[1]) <= 0.1
            && (start[2]-wall.start[2]).abs() <= 0.1;
        let end_is_original = (end[0]-wall.end[0]).hypot(end[1]-wall.end[1]) <= 0.1
            && (end[2]-wall.end[2]).abs() <= 0.1;
        let start_trim = if start_is_original { if low_is_start { ends.trim_low } else { ends.trim_high } } else { 0.0 };
        let end_trim = if end_is_original { if low_is_start { ends.trim_high } else { ends.trim_low } } else { 0.0 };
        for axis in 0..3 {
            start[axis] += unit[axis] * start_trim;
            end[axis] -= unit[axis] * end_trim;
        }
        let length = ((end[0]-start[0]).powi(2) + (end[1]-start[1]).powi(2) + (end[2]-start[2]).powi(2)).sqrt();
        let node_start_id = item["узел_начала_id"].as_str().unwrap_or("").to_string();
        let node_end_id = item["узел_конца_id"].as_str().unwrap_or("").to_string();
        let status_for = |id: &str| nodes.iter().find(|node| node["узел_id"].as_str() == Some(id))
            .and_then(|node| node["физическая_раскладка"].as_str()).unwrap_or("граница_без_узла").to_string();
        let start_status = status_for(&node_start_id);
        let end_status = status_for(&node_end_id);
        let layout_status = if start_status == "требует_отдельного_конструктивного_решения"
            || end_status == "требует_отдельного_конструктивного_решения" {
            "требует_отдельного_конструктивного_решения".to_string()
        } else if start_status != "граница_без_узла" || end_status != "граница_без_узла" {
            "частично_поддерживается".to_string()
        } else { "свободный_сегмент".to_string() };
        if length <= 0.01 { continue; }
        result.push(PhysicalWallSegment {
            segment_id: item["сегмент_id"].as_str().unwrap_or("").to_string(),
            wall_id: wall.id.clone(), start, end, length,
            ends: PhysicalWallEnds {
                trim_low: if low_is_start { start_trim } else { end_trim },
                trim_high: if low_is_start { end_trim } else { start_trim },
                joint_low: if low_is_start { start_is_original && ends.joint_low } else { end_is_original && ends.joint_high },
                joint_high: if low_is_start { end_is_original && ends.joint_high } else { start_is_original && ends.joint_low },
            },
            node_start_id, node_end_id, layout_status,
        });
    }
    result.sort_by(|a,b| a.segment_id.cmp(&b.segment_id));
    result
}

/// Собирает непрерывную физическую ось стены из её топологических сегментов.
/// Точки Т-примыканий остаются в списке сегментов, но не разрывают саму
/// непрерывную деталь стены без отдельного конструктивного правила.
pub fn physical_wall_axis_from_segments(
    wall: &WallAxis,
    segments: &[PhysicalWallSegment],
) -> Option<PhysicalWallSegment> {
    let mut parts: Vec<&PhysicalWallSegment> = segments.iter()
        .filter(|segment| segment.wall_id == wall.id)
        .collect();
    if parts.is_empty() { return None; }
    let dx = wall.end[0] - wall.start[0];
    let dy = wall.end[1] - wall.start[1];
    let dz = wall.end[2] - wall.start[2];
    parts.sort_by(|a, b| {
        let projection = |point: [f64; 3]| (point[0]-wall.start[0])*dx
            + (point[1]-wall.start[1])*dy + (point[2]-wall.start[2])*dz;
        projection(a.start).partial_cmp(&projection(b.start)).unwrap_or(std::cmp::Ordering::Equal)
    });
    for pair in parts.windows(2) {
        let gap = ((pair[0].end[0]-pair[1].start[0]).powi(2)
            + (pair[0].end[1]-pair[1].start[1]).powi(2)
            + (pair[0].end[2]-pair[1].start[2]).powi(2)).sqrt();
        if gap > 0.1 { return None; }
    }
    let first = parts.first()?;
    let last = parts.last()?;
    Some(PhysicalWallSegment {
        segment_id: format!("{}-PHYS-AXIS", wall.id),
        wall_id: wall.id.clone(),
        start: first.start,
        end: last.end,
        length: parts.iter().map(|segment| segment.length).sum(),
        ends: PhysicalWallEnds {
            trim_low: first.ends.trim_low,
            trim_high: last.ends.trim_high,
            joint_low: first.ends.joint_low,
            joint_high: last.ends.joint_high,
        },
        node_start_id: first.node_start_id.clone(),
        node_end_id: last.node_end_id.clone(),
        layout_status: if parts.iter().any(|segment| segment.layout_status == "требует_отдельного_конструктивного_решения") {
            "требует_отдельного_конструктивного_решения".to_string()
        } else { "непрерывная_ось_из_топологических_сегментов".to_string() },
    })
}

/// Возвращает подрезки и явные признаки конструктивно обработанных торцов.
/// Стойка удаляется только на торце, который топология признала примыканием,
/// а не просто из-за ненулевого числового смещения.
pub fn physical_end_trims(wall: &WallAxis, all: &[WallAxis], layout: &Value, thickness: f64) -> PhysicalWallEnds {
    let dx = wall.end[0] - wall.start[0];
    let dy = wall.end[1] - wall.start[1];
    let horizontal = dy.abs() <= 0.01 && dx.abs() > 0.01;
    let vertical = dx.abs() <= 0.01 && dy.abs() > 0.01;
    if !horizontal && !vertical { return PhysicalWallEnds::default(); }

    let Some(nodes) = layout["узлы_сопряжения"].as_array() else { return PhysicalWallEnds::default(); };
    let mut low = 0.0f64;
    let mut high = 0.0f64;
    let mut joint_low = false;
    let mut joint_high = false;

    for node in nodes {
        let Some(values) = node["координата_мм"].as_array() else { continue; };
        if values.len() != 3 { continue; }
        let (Some(x), Some(y), Some(z)) =
            (values[0].as_f64(), values[1].as_f64(), values[2].as_f64()) else { continue; };
        let point = [x, y, z];
        let at_start = (point[0] - wall.start[0]).hypot(point[1] - wall.start[1]) <= 0.1
            && (point[2] - wall.start[2]).abs() <= 0.1;
        let at_end = (point[0] - wall.end[0]).hypot(point[1] - wall.end[1]) <= 0.1
            && (point[2] - wall.end[2]).abs() <= 0.1;
        if !at_start && !at_end { continue; }

        let physical_status = node["физическая_раскладка"].as_str().unwrap_or("");
        if physical_status == "требует_отдельного_конструктивного_решения" { continue; }
        let terminating = node["стены_с_торцом_в_узле_id"].as_array()
            .map(|items| items.iter().filter_map(Value::as_str).collect::<Vec<_>>())
            .unwrap_or_default();
        if !terminating.contains(&wall.id.as_str()) { continue; }
        let through = node["стены_непрерывные_id"].as_array()
            .map(|items| items.iter().filter_map(Value::as_str).collect::<Vec<_>>())
            .unwrap_or_default();

        let mut trim = 0.0f64;
        if through.len() == 1 {
            if let Some(host) = all.iter().find(|candidate| candidate.id == through[0]) {
                if host.height - wall.height >= -0.01 {
                    let host_dx = host.end[0] - host.start[0];
                    let host_dy = host.end[1] - host.start[1];
                    let host_horizontal = host_dy.abs() <= 0.01 && host_dx.abs() > 0.01;
                    let host_vertical = host_dx.abs() <= 0.01 && host_dy.abs() > 0.01;
                    if !((horizontal && !host_vertical) || (vertical && !host_horizontal)) {
                        trim = if host.wall_type == "наружная" { thickness } else { thickness / 2.0 };
                    }
                }
            }
        } else if through.is_empty() && terminating.len() == 2 {
            let host_id = node["схема_сопряжения"]["непрерывная_стена_id"].as_str();
            if let Some(host) = host_id.and_then(|id| all.iter().find(|candidate| candidate.id == id)) {
                let host_dx = host.end[0] - host.start[0];
                let host_dy = host.end[1] - host.start[1];
                let host_horizontal = host_dy.abs() <= 0.01 && host_dx.abs() > 0.01;
                if host.wall_type == "внутренняя" && vertical && host_horizontal
                    && host.height - wall.height >= -0.01 {
                    trim = thickness / 2.0;
                }
            }
        }
        if trim <= 0.01 { continue; }

        let wall_start_axis = if horizontal { wall.start[0] } else { wall.start[1] };
        let wall_end_axis = if horizontal { wall.end[0] } else { wall.end[1] };
        let at_low_coordinate = if at_start { wall_start_axis <= wall_end_axis } else { wall_end_axis <= wall_start_axis };
        if at_low_coordinate { low = low.max(trim); joint_low = true; } else { high = high.max(trim); joint_high = true; }
    }
    PhysicalWallEnds { trim_low: low, trim_high: high, joint_low, joint_high }
}


#[cfg(test)]
mod tests {
    use super::*;

    fn wall(id: &str, start: [f64; 3], end: [f64; 3]) -> WallAxis {
        WallAxis {
            id: id.into(),
            name: id.into(),
            wall_type: "наружная".into(),
            start,
            end,
            height: 2400.0,
        }
    }

    #[test]
    fn crossing_axes_are_split_at_the_intersection() {
        let walls = vec![
            wall("W1", [0.0, 0.0, 0.0], [1000.0, 0.0, 0.0]),
            wall("W2", [500.0, -500.0, 0.0], [500.0, 500.0, 0.0]),
        ];
        let layout = segments_json(&walls);
        assert_eq!(layout["количество_сегментов"].as_u64(), Some(4));
        assert_eq!(layout["количество_узлов"].as_u64(), Some(1));
        assert_eq!(layout["узлы_сопряжения"][0]["тип_связи"].as_str(), Some("пересечение_осей"));
    }

    #[test]
    fn tee_junction_keeps_the_continuous_wall_axis() {
        let walls = vec![
            wall("W1", [0.0, 0.0, 0.0], [1000.0, 0.0, 0.0]),
            wall("W2", [500.0, 0.0, 0.0], [500.0, 500.0, 0.0]),
        ];
        let layout = segments_json(&walls);
        assert_eq!(layout["количество_сегментов"].as_u64(), Some(3));
        assert_eq!(layout["узлы_сопряжения"][0]["тип_связи"].as_str(), Some("т_примыкание"));
        assert_eq!(layout["узлы_сопряжения"][0]["стены_непрерывные_id"][0].as_str(), Some("W1"));
    }

    #[test]
    fn rectangular_perimeter_rejects_impossible_wall_thickness() {
        assert!(RectangularPerimeterLayout::new(3000.0, 3000.0, 1500.0).is_none());
        assert!(RectangularPerimeterLayout::new(3000.0, 3000.0, 100.0).is_some());
    }
}
