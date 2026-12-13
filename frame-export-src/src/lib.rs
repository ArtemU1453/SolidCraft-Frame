wit_bindgen::generate!({ path: "wit", world: "exporter-plugin" });

use craft::plugin::commands;
use craft::plugin::types::{FieldFailure, PluginError};
use exports::craft::plugin::formats_provider::Guest;
use serde_json::{Value, json};

struct Plugin;

impl Guest for Plugin {
    fn export_file(slot: String, _options: String) -> Result<Vec<u8>, PluginError> {
        if slot != "csv" {
            return Err(invalid("slot", format!("Неизвестный формат экспорта: {slot}")));
        }

        let reply = commands::run("inspect.measure", "{}")?;
        let measured: Value = serde_json::from_str(&reply)
            .map_err(|e| invalid("measure", format!("Не удалось прочитать результаты измерения: {e}")))?;
        let bodies = measured["bodies"].as_array()
            .ok_or_else(|| invalid("design", "В открытом документе не найден список тел для экспорта."))?;

        if bodies.is_empty() {
            return Err(invalid("design", "В документе нет тел. Сначала создайте каркас дома."));
        }

        let mut csv = String::from(
            "№;Наименование тела;Габарит X, мм;Габарит Y, мм;Габарит Z, мм;Объём, мм³;Замечание\r\n"
        );
        let mut total_volume = 0.0_f64;
        let mut measured_count = 0_u32;

        for (index, body) in bodies.iter().enumerate() {
            let name = body["name"].as_str().unwrap_or("Без названия");
            let bbox = &body["bbox"];
            let min = bbox["min"].as_array();
            let max = bbox["max"].as_array();
            let dimensions = match (min, max) {
                (Some(min), Some(max)) if min.len() == 3 && max.len() == 3 => {
                    let mut dims = [0.0_f64; 3];
                    let mut valid = true;
                    for axis in 0..3 {
                        match (min[axis].as_f64(), max[axis].as_f64()) {
                            (Some(lo), Some(hi)) => dims[axis] = (hi - lo).abs(),
                            _ => valid = false,
                        }
                    }
                    if valid { Some(dims) } else { None }
                }
                _ => None,
            };
            let volume = body["volume_mm3"].as_f64();
            if let Some(v) = volume { total_volume += v; measured_count += 1; }

            let (x, y, z, note) = match dimensions {
                Some(d) => (format_mm(d[0]), format_mm(d[1]), format_mm(d[2]),
                    "Габариты ограничивающего параллелепипеда; не равны автоматически длине и сечению заготовки"),
                None => (String::new(), String::new(), String::new(), "Габариты не измерены"),
            };
            let volume_text = volume.map(format_mm).unwrap_or_default();
            csv.push_str(&format!(
                "{};{};{};{};{};{};{}\r\n",
                index + 1, csv_escape(name), x, y, z, volume_text, csv_escape(note)
            ));
        }

        csv.push_str(&format!(
            "\r\n;ИТОГО тел;{};Объём измеренных тел, мм³;{};Измерено тел;{}\r\n",
            bodies.len(), format_mm(total_volume), measured_count
        ));
        csv.push_str(
            "Примечание: габариты XYZ получены из мирового bounding box. Для наклонных и повёрнутых деталей они не являются точным раскроечным размером.\r\n"
        );

        Ok(csv.into_bytes())
    }
}

fn format_mm(value: f64) -> String {
    if !value.is_finite() { return String::new(); }
    format!("{:.1}", value)
}

fn csv_escape(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

fn invalid(field: &str, reason: impl ToString) -> PluginError {
    PluginError::InvalidInput(FieldFailure { field: field.into(), reason: reason.to_string() })
}

export!(Plugin);
