wit_bindgen::generate!({ path: "wit", world: "command-plugin" });

use craft::plugin::commands;
use craft::plugin::types::{FieldFailure, PluginError};
use exports::craft::plugin::entry::Guest;
use serde_json::{Value, json};

struct Plugin;

impl Guest for Plugin {
    fn execute(entry: String, params: String) -> Result<String, PluginError> {
        if entry != "create-frame-house" {
            return Err(invalid("entry", format!("Неизвестная операция: {entry}")));
        }
        let p: Value = serde_json::from_str(&params)
            .map_err(|e| invalid("params", format!("Не удалось прочитать параметры: {e}")))?;

        let width = number(&p, "width", 8000.0)?;
        let depth = number(&p, "depth", 6000.0)?;
        let wall_height = number(&p, "wall_height", 2700.0)?;
        let stud_width = number(&p, "stud_width", 50.0)?;
        let stud_depth = number(&p, "stud_depth", 150.0)?;
        let spacing = number(&p, "stud_spacing", 600.0)?;
        let top_plates = integer(&p, "top_plates", 2)?;
        let corner_posts = p["include_corner_posts"].as_bool().unwrap_or(true);

        if !(2000.0..=30000.0).contains(&width)
            || !(2000.0..=30000.0).contains(&depth)
            || !(1800.0..=6000.0).contains(&wall_height)
            || !(30.0..=100.0).contains(&stud_width)
            || !(80.0..=250.0).contains(&stud_depth)
            || !(300.0..=1000.0).contains(&spacing)
            || !(1..=3).contains(&top_plates)
        {
            return Err(invalid("dimensions", "Один или несколько параметров выходят за допустимые пределы."));
        }
        if width <= 2.0 * stud_depth || depth <= 2.0 * stud_depth || wall_height <= (top_plates as f64 + 1.0) * stud_width {
            return Err(invalid("dimensions", "Габариты дома слишком малы для выбранного сечения пиломатериала и количества обвязок."));
        }

        let mut count = 0u32;
        let mut studs = 0u32;
        let mut plates = 0u32;

        // Передняя и задняя стены: длина по X, толщина стены по Y.
        build_long_wall("Передняя стена", width, wall_height, stud_width, stud_depth, spacing, top_plates, corner_posts, [0.0, 0.0, 0.0], &mut count, &mut studs, &mut plates)?;
        build_long_wall("Задняя стена", width, wall_height, stud_width, stud_depth, spacing, top_plates, corner_posts, [0.0, depth - stud_depth, 0.0], &mut count, &mut studs, &mut plates)?;

        // Боковые стены размещаются между передней и задней стенами.
        let side_length = depth - 2.0 * stud_depth;
        build_side_wall("Левая стена", side_length, wall_height, stud_width, stud_depth, spacing, top_plates, corner_posts, [0.0, stud_depth, 0.0], &mut count, &mut studs, &mut plates)?;
        build_side_wall("Правая стена", side_length, wall_height, stud_width, stud_depth, spacing, top_plates, corner_posts, [width - stud_depth, stud_depth, 0.0], &mut count, &mut studs, &mut plates)?;

        Ok(json!({
            "результат": "Каркас четырёх стен создан",
            "ширина_дома_мм": width,
            "глубина_дома_мм": depth,
            "высота_стен_мм": wall_height,
            "шаг_стоек_мм": spacing,
            "создано_тел": count,
            "вертикальных_стоек": studs,
            "элементов_обвязки": plates,
            "стен": 4,
            "примечание": "Оконные и дверные проёмы, перекрытия и кровля будут добавлены в следующих версиях."
        }).to_string())
    }
}

fn build_long_wall(
    label: &str, length: f64, height: f64, sw: f64, sd: f64, spacing: f64,
    top_count: u32, corner_posts: bool, origin: [f64; 3],
    count: &mut u32, studs: &mut u32, plates: &mut u32
) -> Result<(), PluginError> {
    let bottom_z = 0.0;
    let stud_height = height - (top_count as f64 + 1.0) * sw;
    make_box(&format!("{label} — нижняя обвязка"), length, sd, sw, [origin[0], origin[1], bottom_z])?;
    *count += 1; *plates += 1;
    for layer in 0..top_count {
        let z = sw + stud_height + layer as f64 * sw;
        make_box(&format!("{label} — верхняя обвязка {}", layer + 1), length, sd, sw, [origin[0], origin[1], z])?;
        *count += 1; *plates += 1;
    }
    let mut positions = stud_positions(length, sw, spacing);
    if corner_posts {
        positions.push(sw / 2.0);
        positions.push(length - sw / 2.0);
    }
    positions.sort_by(|a, b| a.partial_cmp(b).unwrap());
    positions.dedup_by(|a, b| (*a - *b).abs() < 0.1);
    for (i, x) in positions.iter().enumerate() {
        make_box(&format!("{label} — стойка {}", i + 1), sw, sd, stud_height, [origin[0] + x - sw / 2.0, origin[1], sw])?;
        *count += 1; *studs += 1;
    }
    Ok(())
}

fn build_side_wall(
    label: &str, length: f64, height: f64, sw: f64, sd: f64, spacing: f64,
    top_count: u32, corner_posts: bool, origin: [f64; 3],
    count: &mut u32, studs: &mut u32, plates: &mut u32
) -> Result<(), PluginError> {
    let stud_height = height - (top_count as f64 + 1.0) * sw;
    make_box(&format!("{label} — нижняя обвязка"), sd, length, sw, [origin[0], origin[1], 0.0])?;
    *count += 1; *plates += 1;
    for layer in 0..top_count {
        let z = sw + stud_height + layer as f64 * sw;
        make_box(&format!("{label} — верхняя обвязка {}", layer + 1), sd, length, sw, [origin[0], origin[1], z])?;
        *count += 1; *plates += 1;
    }
    let mut positions = stud_positions(length, sw, spacing);
    if corner_posts {
        positions.push(sw / 2.0);
        positions.push(length - sw / 2.0);
    }
    positions.sort_by(|a, b| a.partial_cmp(b).unwrap());
    positions.dedup_by(|a, b| (*a - *b).abs() < 0.1);
    for (i, y) in positions.iter().enumerate() {
        make_box(&format!("{label} — стойка {}", i + 1), sd, sw, stud_height, [origin[0], origin[1] + y - sw / 2.0, sw])?;
        *count += 1; *studs += 1;
    }
    Ok(())
}

fn stud_positions(length: f64, stud_width: f64, spacing: f64) -> Vec<f64> {
    let mut result = Vec::new();
    let start = stud_width / 2.0;
    let end = length - stud_width / 2.0;
    let mut position = start;
    while position <= end + 0.001 {
        result.push(position);
        position += spacing;
    }
    if result.last().map(|v| end - *v > stud_width).unwrap_or(true) {
        result.push(end);
    }
    result
}

fn make_box(name: &str, length: f64, width: f64, height: f64, corner: [f64; 3]) -> Result<(), PluginError> {
    if length <= 0.0 || width <= 0.0 || height <= 0.0 {
        return Err(invalid("geometry", format!("Невозможно создать деталь «{name}»: один из размеров равен нулю или отрицателен.")));
    }
    let args = json!({
        "length": length,
        "width": width,
        "height": height,
        "corner": corner,
        "body_name": name
    });
    commands::run("solid.box", &args.to_string())?;
    Ok(())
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
