wit_bindgen::generate!({ path: "wit", world: "exporter-plugin" });

use craft::plugin::commands;
use craft::plugin::types::{FieldFailure, PluginError};
use exports::craft::plugin::formats_provider::Guest;
use serde_json::Value;

struct Plugin;

impl Guest for Plugin {
    fn export_file(slot: String, _options: String) -> Result<Vec<u8>, PluginError> {
        if slot != "csv" {
            return Err(invalid("slot", format!("Неизвестный формат экспорта: {slot}")));
        }

        let metadata_reply = commands::run("document.metadata", "{}")?;
        let document_metadata: Value = serde_json::from_str(&metadata_reply)
            .map_err(|e| invalid("metadata", format!("Не удалось прочитать метаданные документа: {e}")))?;
        if let Some(schedule) = document_metadata["metadata"]["com.solidcraft.frame"].as_object() {
            return Ok(export_material_schedule(&Value::Object(schedule.clone())).into_bytes());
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
            "\u{FEFF}№;Наименование тела;Габарит X, мм;Габарит Y, мм;Габарит Z, мм;Объём, мм³;Замечание\r\n"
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


fn export_material_schedule(schedule: &Value) -> String {
    let mut csv = String::from(
        "\u{FEFF}№;ID сборки;Сборка;ID подсборки;Подсборка;Марка;ID детали;Наименование детали;Имя тела SolidCraft;Семантическая роль;Длина, мм;Ширина сечения, мм;Высота сечения, мм;Количество\r\n"
    );
    let mut index = 1usize;
    if let Some(parts) = schedule["поштучная_ведомость"].as_array() {
        for part in parts {
            let mark = part["марка"].as_str().unwrap_or("");
            let part_id = part["id"].as_str().unwrap_or("");
            let name = part["наименование"].as_str().unwrap_or("Без названия");
            let body_name = part["имя_тела"].as_str().unwrap_or("");
            let role = part["роль"].as_str().unwrap_or("unclassified");
            let assembly_id = part["сборка_id"].as_str().unwrap_or("");
            let assembly_name = part["сборка"].as_str().unwrap_or("");
            let subassembly_id = part["подсборка_id"].as_str().unwrap_or("");
            let subassembly_name = part["подсборка"].as_str().unwrap_or("");
            let length = part["длина_мм"].as_f64().map(format_mm).unwrap_or_default();
            let width = part["ширина_сечения_мм"].as_f64().map(format_mm).unwrap_or_default();
            let height = part["высота_сечения_мм"].as_f64().map(format_mm).unwrap_or_default();
            csv.push_str(&format!(
                "{};{};{};{};{};{};{};{};{};{};{};{};{};1\r\n",
                index, csv_escape(assembly_id), csv_escape(assembly_name), csv_escape(subassembly_id),
                csv_escape(subassembly_name), csv_escape(mark), csv_escape(part_id), csv_escape(name),
                csv_escape(body_name), csv_escape(role), length, width, height
            ));
            index += 1;
        }
    }

    if let Some(assemblies) = schedule["реестр_сборок"].as_array() {
        csv.push_str("\r\nРЕЕСТР СБОРОК И ПОДСБОРОК\r\nID сборки;Сборка;ID подсборки;Подсборка;Количество деталей\r\n");
        for assembly in assemblies {
            let assembly_id = assembly["id"].as_str().unwrap_or("");
            let assembly_name = assembly["наименование"].as_str().unwrap_or("");
            if let Some(subassemblies) = assembly["подсборки"].as_array() {
                for sub in subassemblies {
                    csv.push_str(&format!(
                        "{};{};{};{};{}\r\n",
                        csv_escape(assembly_id), csv_escape(assembly_name),
                        csv_escape(sub["id"].as_str().unwrap_or("")),
                        csv_escape(sub["наименование"].as_str().unwrap_or("")),
                        sub["количество_деталей"].as_u64().unwrap_or(0)
                    ));
                }
            }
        }
    }

    csv.push_str("\r\nКАРТА РАСКРОЯ\r\nСечение, мм;№ заготовки;Детали;Использовано, мм;Остаток, мм\r\n");
    if let Some(sections) = schedule["карта_раскроя"]["по_сечениям"].as_array() {
        for section in sections {
            let section_name = section["сечение_мм"].as_str().unwrap_or("");
            if let Some(bars) = section["заготовки"].as_array() {
                for bar in bars {
                    let bar_no = bar["номер"].as_u64().unwrap_or(0);
                    let used = bar["использовано_мм"].as_f64().map(format_mm).unwrap_or_default();
                    let leftover = bar["остаток_мм"].as_f64().map(format_mm).unwrap_or_default();
                    let cuts = bar["раскрой"].as_array().map(|items| items.iter()
                        .map(|item| {
                            let name = item["деталь"].as_str().unwrap_or("");
                            let length = item["длина_мм"].as_f64().map(format_mm).unwrap_or_default();
                            format!("{name} ({length})")
                        }).collect::<Vec<_>>().join(", ")
                    ).unwrap_or_default();
                    csv.push_str(&format!(
                        "{};{};{};{};{}\r\n",
                        csv_escape(section_name), bar_no, csv_escape(&cuts), used, leftover
                    ));
                }
            }
        }
    }

    if let Some(oversized) = schedule["карта_раскроя"]["детали_длиннее_заготовки"].as_array() {
        if !oversized.is_empty() {
            csv.push_str("\r\nДЕТАЛИ ДЛИННЕЕ СТАНДАРТНОЙ ЗАГОТОВКИ\r\nДеталь;Длина, мм;Длина заготовки, мм\r\n");
            for item in oversized {
                let name = item["деталь"].as_str().unwrap_or("");
                let length = item["длина_мм"].as_f64().map(format_mm).unwrap_or_default();
                let stock = item["длина_заготовки_мм"].as_f64().map(format_mm).unwrap_or_default();
                csv.push_str(&format!("{};{};{}\r\n", csv_escape(name), length, stock));
            }
        }
    }

    if let Some(joints) = schedule["ведомость_монтажных_узлов"]["узлы"].as_array() {
        csv.push_str("\r\nВЕДОМОСТЬ МОНТАЖНЫХ УЗЛОВ\r\nКод;Соединение;Количество соединений;Примеры марок деталей;Связанные сборки и подсборки;Крепёж;Примечание\r\n");
        for joint in joints {
            let code = joint["код_узла"].as_str().unwrap_or("");
            let title = joint["соединение"].as_str().unwrap_or("");
            let quantity = joint["количество_соединений"].as_u64().unwrap_or(0);
            let fastener = joint["крепёж"].as_str().unwrap_or("Не назначен");
            let note = joint["примечание"].as_str().unwrap_or("");
            let marks = joint["примеры_марок_деталей"].as_array().map(|items| items.iter()
                .filter_map(Value::as_str).collect::<Vec<_>>().join(", ")).unwrap_or_default();
            let assemblies = joint["связанные_сборки_и_подсборки"].as_array().map(|items| items.iter()
                .map(|assembly| {
                    let aid = assembly["сборка_id"].as_str().unwrap_or("");
                    let aname = assembly["сборка"].as_str().unwrap_or("");
                    let subs = assembly["подсборки"].as_array().map(|rows| rows.iter()
                        .map(|sub| format!("{} {}", sub["id"].as_str().unwrap_or(""), sub["наименование"].as_str().unwrap_or("")))
                        .collect::<Vec<_>>().join(", ")).unwrap_or_default();
                    format!("{} {} [{}]", aid, aname, subs)
                }).collect::<Vec<_>>().join(" | ")).unwrap_or_default();
            csv.push_str(&format!(
                "{};{};{};{};{};{};{}\r\n",
                csv_escape(code), csv_escape(title), quantity, csv_escape(&marks),
                csv_escape(&assemblies), csv_escape(fastener), csv_escape(note)
            ));
        }
        let total = schedule["ведомость_монтажных_узлов"]["всего_соединений"].as_u64().unwrap_or(0);
        csv.push_str(&format!(";ИТОГО соединений;{};;;\r\n", total));
        csv.push_str("Примечание: это предварительный подсчёт геометрических соединений. Размеры, тип и количество крепежа не назначены; ведомость не является спецификацией для закупки или строительства.\r\n");
    }

    csv.push_str(&format!(
        "\r\nИТОГО деталей;{}\r\nСуммарная длина пиломатериала, м;{}\r\nОриентировочный объём, м³;{}\r\n",
        schedule["деталей_в_ведомости"].as_u64().unwrap_or(0),
        schedule["суммарная_длина_пиломатериала_м"].as_f64().map(format_mm).unwrap_or_default(),
        schedule["ориентировочный_объём_м3"].as_f64().map(format_mm).unwrap_or_default()
    ));
    csv.push_str("\r\nРЕЕСТР УЗЛОВ, ТРЕБУЮЩИХ НАЗНАЧЕНИЯ КРЕПЕЖА\r\nТип узла;Количество деталей;Примеры марок;Связанные сборки и подсборки;Статус крепежа;Примечание\r\n");
    if let Some(nodes) = schedule["реестр_крепёжных_узлов"]["узлы"].as_array() {
        for node in nodes {
            let name = node["тип_узла"].as_str().unwrap_or("");
            let count = node["количество_деталей"].as_u64().unwrap_or(0);
            let status = node["статус_крепежа"].as_str().unwrap_or("Не назначен");
            let note = node["примечание"].as_str().unwrap_or("");
            let marks = node["примеры_марок"].as_array().map(|items| items.iter()
                .filter_map(Value::as_str).collect::<Vec<_>>().join(", ")).unwrap_or_default();
            let assemblies = node["связанные_сборки_и_подсборки"].as_array().map(|items| items.iter()
                .map(|assembly| {
                    let aid = assembly["сборка_id"].as_str().unwrap_or("");
                    let aname = assembly["сборка"].as_str().unwrap_or("");
                    let subs = assembly["подсборки"].as_array().map(|rows| rows.iter()
                        .map(|sub| format!("{} {}", sub["id"].as_str().unwrap_or(""), sub["наименование"].as_str().unwrap_or("")))
                        .collect::<Vec<_>>().join(", ")).unwrap_or_default();
                    format!("{} {} [{}]", aid, aname, subs)
                }).collect::<Vec<_>>().join(" | ")).unwrap_or_default();
            csv.push_str(&format!("{};{};{};{};{};{}\r\n",
                csv_escape(name), count, csv_escape(&marks), csv_escape(&assemblies),
                csv_escape(status), csv_escape(note)));
        }
    }
    let register_note = schedule["реестр_крепёжных_узлов"]["предупреждение"]
        .as_str().unwrap_or("Крепёж не назначен.");
    csv.push_str(&format!("Примечание по крепежу;{}\r\n", csv_escape(register_note)));

    csv.push_str("\r\nКАТАЛОГ СТАНДАРТНОГО КРЕПЕЖА — РЕЗУЛЬТАТ ЗАПРОСА\r\nСемейство;Статус;Данные библиотеки\r\n");
    let catalog = &schedule["каталог_стандартного_крепежа"];
    let family = catalog["выбранное_семейство"].as_str().unwrap_or("Не выбрано");
    let result = &catalog["результат_запроса"];
    let status = result["проверка"].as_str().unwrap_or("Данные каталога отсутствуют");
    let payload = result["данные"].to_string();
    csv.push_str(&format!("{};{};{}\r\n",
        csv_escape(family), csv_escape(status), csv_escape(&payload)));
    if let Some(error) = result["ошибка"].as_str() {
        csv.push_str(&format!("Ошибка запроса;{}\r\n", csv_escape(error)));
    }
    if let Some(note) = result["примечание"].as_str() {
        csv.push_str(&format!("Примечание каталога;{}\r\n", csv_escape(note)));
    }

    csv.push_str("\r\nКОНТАКТЫ И ГЕОМЕТРИЧЕСКИЕ ЗОНЫ УЗЛОВ\r\nКод узла;Тип узла;Деталь А;Роль А;Деталь Б;Роль Б;Уверенность;Основание;Результат Boolean;Тип зоны;Плоскость;Центр X, мм;Центр Y, мм;Центр Z, мм;Размер X, мм;Размер Y, мм;Размер Z, мм;Нормаль X;Нормаль Y;Нормаль Z;Площадь зоны, мм²;Приближённая геометрия;Крепёжные точки рассчитаны\r\n");
    let geometry = &schedule["геометрический_реестр_контактов"]["реестр"];
    if let Some(contacts) = geometry["контакты"].as_array() {
        for contact in contacts {
            let field = |key: &str, index: usize| contact[key].as_array()
                .and_then(|items| items.get(index)).and_then(Value::as_f64)
                .map(format_mm).unwrap_or_default();
            let area = contact["площадь_контакта_оболочек_мм2"].as_f64().map(format_mm).unwrap_or_default();
            let fields = vec![
                csv_escape(contact["код_узла"].as_str().unwrap_or("UNCLASSIFIED")),
                csv_escape(contact["тип_узла"].as_str().unwrap_or("Не классифицировано")),
                csv_escape(contact["деталь_а"].as_str().unwrap_or("")),
                csv_escape(contact["роль_детали_а"].as_str().unwrap_or("unclassified")),
                csv_escape(contact["деталь_б"].as_str().unwrap_or("")),
                csv_escape(contact["роль_детали_б"].as_str().unwrap_or("unclassified")),
                csv_escape(contact["уверенность_классификации"].as_str().unwrap_or("нет")),
                csv_escape(contact["основание_классификации"].as_str().unwrap_or("")),
                csv_escape(contact["результат_boolean"].as_str().unwrap_or("результат_не_определён")),
                csv_escape(contact["тип_геометрической_зоны"].as_str().unwrap_or("")),
                csv_escape(contact["плоскость"].as_str().unwrap_or("")),
                field("центр_зоны_мм", 0), field("центр_зоны_мм", 1), field("центр_зоны_мм", 2),
                field("размер_зоны_мм", 0), field("размер_зоны_мм", 1), field("размер_зоны_мм", 2),
                field("нормаль_зоны", 0), field("нормаль_зоны", 1), field("нормаль_зоны", 2),
                area,
                contact["приближённая_геометрия"].as_bool().unwrap_or(false).to_string(),
                contact["крепёжные_точки_рассчитаны"].as_bool().unwrap_or(false).to_string()
            ];
            csv.push_str(&format!("{}\r\n", fields.join(";")));
        }
    }
    let total_contacts = geometry["всего_контактов_по_грани"].as_u64().unwrap_or(0);
    let shown_contacts = geometry["контактов_показано"].as_u64().unwrap_or(0);
    let omitted_contacts = geometry["записей_контактов_не_поместилось"].as_u64().unwrap_or(0);
    csv.push_str(&format!("ИТОГО контактов по граням;{};Показано;{};Не помещено;{}\r\n",
        total_contacts, shown_contacts, omitted_contacts));

    csv.push_str("\r\nПЕРЕСЕЧЕНИЯ ОБОЛОЧЕК И ЗОНЫ ПЕРЕКРЫТИЯ\r\nКод узла;Тип узла;Деталь А;Роль А;Деталь Б;Роль Б;Уверенность;Основание;Результат Boolean;Тип зоны;Центр X, мм;Центр Y, мм;Центр Z, мм;Размер X, мм;Размер Y, мм;Размер Z, мм;Объём зоны, мм³;Приближённая геометрия;Крепёжные точки рассчитаны\r\n");
    if let Some(intersections) = geometry["пересечения"].as_array() {
        for item in intersections {
            let field = |key: &str, index: usize| item[key].as_array()
                .and_then(|items| items.get(index)).and_then(Value::as_f64)
                .map(format_mm).unwrap_or_default();
            let volume = item["объём_пересечения_оболочек_мм3"].as_f64().map(format_mm).unwrap_or_default();
            let fields = vec![
                csv_escape(item["код_узла"].as_str().unwrap_or("UNCLASSIFIED")),
                csv_escape(item["тип_узла"].as_str().unwrap_or("Не классифицировано")),
                csv_escape(item["деталь_а"].as_str().unwrap_or("")),
                csv_escape(item["роль_детали_а"].as_str().unwrap_or("unclassified")),
                csv_escape(item["деталь_б"].as_str().unwrap_or("")),
                csv_escape(item["роль_детали_б"].as_str().unwrap_or("unclassified")),
                csv_escape(item["уверенность_классификации"].as_str().unwrap_or("нет")),
                csv_escape(item["основание_классификации"].as_str().unwrap_or("")),
                csv_escape(item["результат_boolean"].as_str().unwrap_or("результат_не_определён")),
                csv_escape(item["тип_геометрической_зоны"].as_str().unwrap_or("")),
                field("центр_зоны_мм", 0), field("центр_зоны_мм", 1), field("центр_зоны_мм", 2),
                field("размер_зоны_мм", 0), field("размер_зоны_мм", 1), field("размер_зоны_мм", 2),
                volume,
                item["приближённая_геометрия"].as_bool().unwrap_or(false).to_string(),
                item["крепёжные_точки_рассчитаны"].as_bool().unwrap_or(false).to_string()
            ];
            csv.push_str(&format!("{}\r\n", fields.join(";")));
        }
    }
    let total_intersections = geometry["всего_пересечений_оболочек"].as_u64().unwrap_or(0);
    let shown_intersections = geometry["пересечений_показано"].as_u64().unwrap_or(0);
    let omitted_intersections = geometry["записей_пересечений_не_поместилось"].as_u64().unwrap_or(0);
    csv.push_str(&format!("ИТОГО пересечений оболочек;{};Показано;{};Не помещено;{}\r\n",
        total_intersections, shown_intersections, omitted_intersections));
    if let Some(warning) = geometry["предупреждение"].as_str() {
        csv.push_str(&format!("Ограничение реестра;{}\r\n", csv_escape(warning)));
    }

    let exact = &schedule["точная_проверка_пересечений"];
    csv.push_str("\r\nТОЧНАЯ ПРОВЕРКА ОБЪЁМНЫХ ПЕРЕСЕЧЕНИЙ\r\n");
    csv.push_str(&format!("Статус проверки;{}\r\n", csv_escape(exact["статус"].as_str().unwrap_or("нет данных"))));
    csv.push_str(&format!("Метод;{}\r\n", csv_escape(exact["метод"].as_str().unwrap_or(""))));
    csv.push_str(&format!("Создано тел;{};Проверено тел;{};Пар-кандидатов;{};Boolean-проверено;{};Отсеяно без Boolean;{}\r\n",
        exact["тел_создано"].as_u64().unwrap_or(0),
        exact["тел_проверено"].as_u64().unwrap_or(0),
        exact["пар_кандидатов"].as_u64().unwrap_or(0),
        exact["пар_проверено_boolean"].as_u64().unwrap_or(0),
        exact["пар_отсеяно_без_boolean"].as_u64().unwrap_or(0)));
    csv.push_str(&format!("Объёмных пересечений;{};Не проверено пар;{};Бюджет превышен;{};Время, мс;{}\r\n",
        exact["точных_пересечений"].as_u64().unwrap_or(0),
        exact["пар_не_проверено"].as_u64().unwrap_or(0),
        exact["бюджет_превышен"].as_bool().unwrap_or(false),
        exact["время_мс"].as_f64().map(format_mm).unwrap_or_default()));
    csv.push_str("\r\nТОЧНЫЕ ОБЪЁМНЫЕ ПЕРЕСЕЧЕНИЯ\r\nТело А;Деталь А;Роль А;Тело Б;Деталь Б;Роль Б;Объём, мм³;Площадь, мм²;Центр X;Центр Y;Центр Z;Мин X;Мин Y;Мин Z;Макс X;Макс Y;Макс Z\r\n");
    if let Some(items) = exact["точные_пересечения"].as_array() {
        for item in items {
            let center = |i: usize| item["center"].as_array().and_then(|v| v.get(i))
                .and_then(Value::as_f64).map(format_mm).unwrap_or_default();
            let bound = |side: &str, i: usize| item["bbox"][side].as_array().and_then(|v| v.get(i))
                .and_then(Value::as_f64).map(format_mm).unwrap_or_default();
            let fields = vec![
                csv_escape(item["a"].as_str().unwrap_or("")),
                csv_escape(item["деталь_а"].as_str().unwrap_or("")),
                csv_escape(item["роль_детали_а"].as_str().unwrap_or("unclassified")),
                csv_escape(item["b"].as_str().unwrap_or("")),
                csv_escape(item["деталь_б"].as_str().unwrap_or("")),
                csv_escape(item["роль_детали_б"].as_str().unwrap_or("unclassified")),
                item["volume_mm3"].as_f64().map(format_mm).unwrap_or_default(),
                item["area_mm2"].as_f64().map(format_mm).unwrap_or_default(),
                center(0), center(1), center(2),
                bound("min", 0), bound("min", 1), bound("min", 2),
                bound("max", 0), bound("max", 1), bound("max", 2)
            ];
            csv.push_str(&format!("{}\r\n", fields.join(";")));
        }
    }
    csv.push_str("\r\nНЕПРОВЕРЕННЫЕ ПАРЫ\r\nТело А;Тело Б;Причина;Расстояние, мм\r\n");
    if let Some(items) = exact["не_проверено"].as_array() {
        for item in items {
            let fields = vec![
                csv_escape(item["a"].as_str().unwrap_or("")),
                csv_escape(item["b"].as_str().unwrap_or("")),
                csv_escape(item["reason"].as_str().unwrap_or("")),
                item["distance_mm"].as_f64().map(format_mm).unwrap_or_default()
            ];
            csv.push_str(&format!("{}\r\n", fields.join(";")));
        }
    }
    if let Some(warning) = exact["предупреждение"].as_str() {
        csv.push_str(&format!("Ограничение точной проверки;{}\r\n", csv_escape(warning)));
    }

    csv.push_str("Примечание: длины и сечения взяты из параметров созданных деталей; карта раскроя учитывает заданную ширину пропила, но не учитывает припуски на торцовку и сортность древесины.\r\n");
    csv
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
