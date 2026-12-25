//! Детерминированное планирование пакетной экструзии прямоугольных деталей.
//!
//! Модуль не вызывает CAD-хост и не сериализует SVG. Он только формирует
//! совместимые группы для будущего host adapter. Каждая деталь остаётся
//! отдельным элементом со своим ключом и именем тела.

#[derive(Clone, Debug, PartialEq)]
pub struct BoxBatchMember {
    pub part_key: String,
    pub body_name: String,
    /// Нижний левый угол профиля в плоскости XY и высота основания, мм.
    pub origin_mm: [f64; 3],
    /// Размеры прямоугольника по X, Y и Z, мм.
    pub size_mm: [f64; 3],
}

#[derive(Clone, Debug, PartialEq)]
pub struct BoxBatch {
    pub origin_z_mm: f64,
    pub extrusion_height_mm: f64,
    /// Порядок деталей соответствует порядку профилей и будущему body_names.
    pub members: Vec<BoxBatchMember>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchPlanError(pub String);

impl std::fmt::Display for BatchPlanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BatchPlanError {}

fn validate_member(member: &BoxBatchMember) -> Result<(), BatchPlanError> {
    if member.part_key.trim().is_empty() || member.body_name.trim().is_empty() {
        return Err(BatchPlanError("Ключ детали и имя CAD-тела не могут быть пустыми.".into()));
    }
    if !member.origin_mm.iter().all(|v| v.is_finite())
        || !member.size_mm.iter().all(|v| v.is_finite() && *v > 0.0) {
        return Err(BatchPlanError(format!(
            "Деталь «{}» содержит неконечные координаты или неположительные размеры.",
            member.body_name
        )));
    }
    Ok(())
}

fn same_plane_and_height(a: &BoxBatch, member: &BoxBatchMember) -> bool {
    a.origin_z_mm.to_bits() == member.origin_mm[2].to_bits()
        && a.extrusion_height_mm.to_bits() == member.size_mm[2].to_bits()
}

fn separated_in_xy(a: &BoxBatchMember, b: &BoxBatchMember) -> bool {
    let a_max_x = a.origin_mm[0] + a.size_mm[0];
    let a_max_y = a.origin_mm[1] + a.size_mm[1];
    let b_max_x = b.origin_mm[0] + b.size_mm[0];
    let b_max_y = b.origin_mm[1] + b.size_mm[1];

    // Строгое неравенство намеренно: касающиеся контуры тоже идут в разные
    // пакеты, пока поведение CAD-ядра для таких профилей не проверено.
    a_max_x < b.origin_mm[0]
        || b_max_x < a.origin_mm[0]
        || a_max_y < b.origin_mm[1]
        || b_max_y < a.origin_mm[1]
}

/// Группирует детали с одинаковой плоскостью основания и высотой экструзии.
///
/// Профили, которые пересекаются или касаются в XY, никогда не попадают
/// в один пакет. Порядок исходных деталей и порядок имён внутри пакета
/// сохраняются. Повтор ключа детали или имени тела считается ошибкой.
pub fn plan_box_batches(members: Vec<BoxBatchMember>) -> Result<Vec<BoxBatch>, BatchPlanError> {
    let mut keys = std::collections::BTreeSet::new();
    let mut names = std::collections::BTreeSet::new();

    for member in &members {
        validate_member(member)?;
        if !keys.insert(member.part_key.clone()) {
            return Err(BatchPlanError(format!("Повторяется ключ детали «{}».", member.part_key)));
        }
        if !names.insert(member.body_name.clone()) {
            return Err(BatchPlanError(format!("Повторяется имя CAD-тела «{}».", member.body_name)));
        }
    }

    let mut batches: Vec<BoxBatch> = Vec::new();
    for member in members {
        let target = batches.iter_mut().find(|batch| {
            same_plane_and_height(batch, &member)
                && batch.members.iter().all(|existing| separated_in_xy(existing, &member))
        });

        if let Some(batch) = target {
            batch.members.push(member);
        } else {
            batches.push(BoxBatch {
                origin_z_mm: member.origin_mm[2],
                extrusion_height_mm: member.size_mm[2],
                members: vec![member],
            });
        }
    }
    Ok(batches)
}


fn format_mm(value: f64) -> String {
    if value == 0.0 { return "0".to_string(); }
    let mut value = format!("{value:.6}");
    while value.contains('.') && value.ends_with('0') { value.pop(); }
    if value.ends_with('.') { value.pop(); }
    value
}

/// Сериализует пакет в SVG с отдельным замкнутым контуром на каждую деталь.
/// Координаты остаются в исходной системе XY, единицы явно заданы в мм.
/// Порядок path совпадает с members и будущим body_names.
pub fn box_batch_to_svg(batch: &BoxBatch) -> Result<String, BatchPlanError> {
    if batch.members.is_empty() {
        return Err(BatchPlanError("Нельзя сериализовать пустой пакет деталей.".into()));
    }
    if !batch.origin_z_mm.is_finite()
        || !batch.extrusion_height_mm.is_finite()
        || batch.extrusion_height_mm <= 0.0 {
        return Err(BatchPlanError("Пакет содержит некорректную плоскость или высоту экструзии.".into()));
    }

    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;

    for member in &batch.members {
        validate_member(member)?;
        if member.origin_mm[2].to_bits() != batch.origin_z_mm.to_bits()
            || member.size_mm[2].to_bits() != batch.extrusion_height_mm.to_bits() {
            return Err(BatchPlanError(format!(
                "Деталь «{}» не соответствует плоскости и высоте экструзии пакета.",
                member.body_name
            )));
        }
        let x2 = member.origin_mm[0] + member.size_mm[0];
        let y2 = member.origin_mm[1] + member.size_mm[1];
        if !x2.is_finite() || !y2.is_finite() {
            return Err(BatchPlanError(format!(
                "Границы профиля детали «{}» выходят за допустимый диапазон.",
                member.body_name
            )));
        }
        min_x = min_x.min(member.origin_mm[0]);
        min_y = min_y.min(member.origin_mm[1]);
        max_x = max_x.max(x2);
        max_y = max_y.max(y2);
    }

    let width = max_x - min_x;
    let height = max_y - min_y;
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return Err(BatchPlanError("Пакет имеет нулевые или некорректные габариты XY.".into()));
    }

    let mut svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{}mm\" height=\"{}mm\" viewBox=\"{} {} {} {}\">",
        format_mm(width), format_mm(height), format_mm(min_x), format_mm(min_y),
        format_mm(width), format_mm(height)
    );
    for member in &batch.members {
        let x = member.origin_mm[0];
        let y = member.origin_mm[1];
        let x2 = x + member.size_mm[0];
        let y2 = y + member.size_mm[1];
        svg.push_str(&format!(
            "<path d=\"M {} {} L {} {} L {} {} L {} {} Z\"/>",
            format_mm(x), format_mm(y),
            format_mm(x2), format_mm(y),
            format_mm(x2), format_mm(y2),
            format_mm(x), format_mm(y2)
        ));
    }
    svg.push_str("</svg>");
    Ok(svg)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(key: &str, name: &str, x: f64, y: f64, z: f64, sx: f64, sy: f64, sz: f64) -> BoxBatchMember {
        BoxBatchMember {
            part_key: key.into(),
            body_name: name.into(),
            origin_mm: [x, y, z],
            size_mm: [sx, sy, sz],
        }
    }


    #[test]
    fn svg_has_one_closed_path_per_part_and_preserves_xy_coordinates() {
        let batches = plan_box_batches(vec![
            member("p1", "Деталь 1", -20.0, 10.0, 5.0, 45.0, 95.0, 2400.0),
            member("p2", "Деталь 2", 100.0, 10.0, 5.0, 45.0, 95.0, 2400.0),
        ]).unwrap();
        let svg = box_batch_to_svg(&batches[0]).unwrap();

        assert!(svg.contains("width=\"165mm\""));
        assert!(svg.contains("height=\"95mm\""));
        assert!(svg.contains("viewBox=\"-20 10 165 95\""));
        assert_eq!(svg.matches("<path ").count(), 2);
        assert_eq!(svg.matches(" Z\"/>").count(), 2);
        assert!(svg.contains("M -20 10 L 25 10 L 25 105 L -20 105 Z"));
        assert!(svg.contains("M 100 10 L 145 10 L 145 105 L 100 105 Z"));
    }

    #[test]
    fn svg_rejects_empty_or_inconsistent_batch() {
        let empty = BoxBatch { origin_z_mm: 0.0, extrusion_height_mm: 100.0, members: vec![] };
        assert!(box_batch_to_svg(&empty).is_err());

        let inconsistent = BoxBatch {
            origin_z_mm: 0.0,
            extrusion_height_mm: 100.0,
            members: vec![member("p1", "Деталь", 0.0, 0.0, 0.0, 50.0, 50.0, 200.0)],
        };
        assert!(box_batch_to_svg(&inconsistent).is_err());
    }

    #[test]
    fn disjoint_profiles_share_batch_and_keep_individual_identity() {
        let batches = plan_box_batches(vec![
            member("p1", "Стойка 1", 0.0, 0.0, 0.0, 45.0, 95.0, 2400.0),
            member("p2", "Стойка 2", 600.0, 0.0, 0.0, 45.0, 95.0, 2400.0),
        ]).unwrap();

        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].members.len(), 2);
        assert_eq!(batches[0].members[0].part_key, "p1");
        assert_eq!(batches[0].members[1].body_name, "Стойка 2");
    }

    #[test]
    fn touching_or_overlapping_profiles_are_separated() {
        let batches = plan_box_batches(vec![
            member("p1", "Деталь 1", 0.0, 0.0, 0.0, 100.0, 50.0, 200.0),
            member("p2", "Деталь 2", 100.0, 0.0, 0.0, 100.0, 50.0, 200.0),
            member("p3", "Деталь 3", 50.0, 10.0, 0.0, 100.0, 50.0, 200.0),
        ]).unwrap();

        assert_eq!(batches.len(), 3);
    }

    #[test]
    fn different_z_or_extrusion_height_requires_separate_batch() {
        let batches = plan_box_batches(vec![
            member("p1", "Деталь 1", 0.0, 0.0, 0.0, 50.0, 50.0, 200.0),
            member("p2", "Деталь 2", 200.0, 0.0, 1.0, 50.0, 50.0, 200.0),
            member("p3", "Деталь 3", 400.0, 0.0, 0.0, 50.0, 50.0, 300.0),
        ]).unwrap();

        assert_eq!(batches.len(), 3);
    }

    #[test]
    fn duplicate_identity_and_invalid_dimensions_are_rejected() {
        assert!(plan_box_batches(vec![
            member("same", "Деталь 1", 0.0, 0.0, 0.0, 50.0, 50.0, 200.0),
            member("same", "Деталь 2", 200.0, 0.0, 0.0, 50.0, 50.0, 200.0),
        ]).is_err());
        assert!(plan_box_batches(vec![
            member("p1", "Деталь 1", 0.0, 0.0, 0.0, 50.0, 50.0, 0.0),
        ]).is_err());
    }
}
