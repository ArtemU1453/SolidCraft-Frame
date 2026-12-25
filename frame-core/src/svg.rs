//! Сериализация прямоугольных BoxBatch в SVG для будущего SolidCraft host adapter.
//!
//! X сохраняет мировую координату, а Y инвертируется для SVG.
//! При импорте SolidCraft преобразует SVG Y-down в sketch Y-up, поэтому
//! геометрия возвращается в исходные мировые координаты. Этот модуль не вызывает CAD-хост.

use crate::batch::{BoxBatch, BatchPlanError};

#[derive(Clone, Debug, PartialEq)]
pub struct SvgBoxBatch {
    pub text: String,
    /// Точки внутри профилей в координатах SVG (Y вниз, поэтому значения Y отрицательны).
    pub profile_points_svg: Vec<[f64; 2]>,
    /// [min_x, min_y_svg, width, height] в миллиметрах.
    pub view_box_mm: [f64; 4],
}

/// Формирует один замкнутый SVG path на каждую деталь, сохраняя исходный порядок.
/// Имена тел и ключи остаются в BoxBatch и должны быть переданы в body_names отдельно.
pub fn serialize_box_batch_svg(batch: &BoxBatch) -> Result<SvgBoxBatch, BatchPlanError> {
    if batch.members.is_empty() {
        return Err(BatchPlanError("Нельзя сериализовать пустой пакет деталей.".into()));
    }

    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut profile_points_svg = Vec::with_capacity(batch.members.len());

    for member in &batch.members {
        let [x, y, z] = member.origin_mm;
        let [width, depth, height] = member.size_mm;
        let right = x + width;
        let bottom = y + depth;
        if ![right, bottom, z + height].iter().all(|v| v.is_finite()) {
            return Err(BatchPlanError(format!(
                "Габариты детали «{}» выходят за допустимый диапазон координат.",
                member.body_name
            )));
        }
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(right);
        max_y = max_y.max(bottom);
        profile_points_svg.push([x + width / 2.0, -(y + depth / 2.0)]);
    }

    let view_width = max_x - min_x;
    let view_height = max_y - min_y;
    let svg_min_y = -max_y;
    if !view_width.is_finite() || !view_height.is_finite() || view_width <= 0.0 || view_height <= 0.0 {
        return Err(BatchPlanError("Пакет имеет некорректные границы SVG.".into()));
    }

    let mut text = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{view_width}mm" height="{view_height}mm" viewBox="{min_x} {svg_min_y} {view_width} {view_height}">"#
    );
    for member in &batch.members {
        let x = member.origin_mm[0];
        let y = member.origin_mm[1];
        let right = x + member.size_mm[0];
        let svg_top = -(y + member.size_mm[1]);
        let svg_bottom = -y;
        text.push_str(&format!(
            r#"<path d="M {x} {svg_bottom} H {right} V {svg_top} H {x} Z"/>"#
        ));
    }
    text.push_str("</svg>");

    Ok(SvgBoxBatch {
        text,
        profile_points_svg,
        view_box_mm: [min_x, svg_min_y, view_width, view_height],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::batch::{plan_box_batches, BoxBatchMember};

    fn member(key: &str, name: &str, x: f64, y: f64, sx: f64, sy: f64) -> BoxBatchMember {
        BoxBatchMember {
            part_key: key.into(),
            body_name: name.into(),
            origin_mm: [x, y, 0.0],
            size_mm: [sx, sy, 2400.0],
        }
    }

    #[test]
    fn serializes_one_closed_path_and_profile_point_per_member_in_order() {
        let batches = plan_box_batches(vec![
            member("p1", "Стойка 1", 100.0, 200.0, 45.0, 95.0),
            member("p2", "Стойка 2", 500.0, 200.0, 45.0, 95.0),
        ]).unwrap();
        let svg = serialize_box_batch_svg(&batches[0]).unwrap();

        assert_eq!(svg.profile_points_svg, vec![[122.5, -247.5], [522.5, -247.5]]);
        assert_eq!(svg.view_box_mm, [100.0, -295.0, 445.0, 95.0]);
        assert!(svg.text.contains("M 100 -200 H 145 V -295 H 100 Z"));
        assert_eq!(svg.text.matches("<path ").count(), 2);
        assert_eq!(svg.text.matches(" Z").count(), 2);
    }

    #[test]
    fn rejects_empty_batch_and_overflowing_bounds() {
        let empty = BoxBatch { origin_z_mm: 0.0, extrusion_height_mm: 10.0, members: vec![] };
        assert!(serialize_box_batch_svg(&empty).is_err());

        let batches = plan_box_batches(vec![
            member("p1", "Переполнение", f64::MAX, 0.0, f64::MAX, 10.0),
        ]).unwrap();
        assert!(serialize_box_batch_svg(&batches[0]).is_err());
    }
}
