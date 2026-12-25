//! Изолированный host adapter для проверки пакетной SVG-экструзии.
//! Основной генератор дома этот модуль не вызывает.

use super::{commands, invalid, record_material_box, PluginError};
use crate::domain_core::batch::{plan_box_batches, BoxBatchMember};
use crate::domain_core::svg::serialize_box_batch_svg;
use serde_json::{json, Value};

pub(super) fn run_prototype() -> Result<Value, PluginError> {
    let members = vec![
        member(1, 100.0, 200.0),
        member(2, 300.0, 200.0),
        member(3, 500.0, 200.0),
        member(4, 100.0, 500.0),
        member(5, 300.0, 500.0),
        member(6, 500.0, 500.0),
    ];
    let batches = plan_box_batches(members)
        .map_err(|error| invalid("svg_batch", error.to_string()))?;

    let batch_count = batches.len();
    let part_count: usize = batches.iter().map(|batch| batch.members.len()).sum();
    for (batch_index, batch) in batches.iter().enumerate() {
        let svg = serialize_box_batch_svg(batch)
            .map_err(|error| invalid("svg_batch", error.to_string()))?;

        // SVG Y points down. The serializer stores negative model Y, so the
        // host's SVG-to-sketch conversion restores the original +Y coordinates.
        let profiles: Vec<Value> = svg.profile_points_svg.iter()
            .map(|point| json!({"point": [point[0], -point[1]]}))
            .collect();
        let body_names: Vec<String> = batch.members.iter()
            .map(|member| member.body_name.clone())
            .collect();

        // With no active sketch, insert_svg creates one on the supplied plane.
        commands::run("sketch.insert_svg", &json!({
            "text": svg.text,
            "plane": {
                "origin": [0.0, 0.0, batch.origin_z_mm],
                "x_dir": [1.0, 0.0, 0.0],
                "y_dir": [0.0, 1.0, 0.0]
            },
            "size_from": "viewbox",
            "fixed": true
        }).to_string())?;
        commands::run("sketch.finish", "{}")?;
        commands::run("solid.extrude", &json!({
            "profiles": profiles,
            "distance": batch.extrusion_height_mm,
            "operation": "new",
            "touching": "separate",
            "body_names": body_names,
            "name": format!("SVG batch prototype {}", batch_index + 1)
        }).to_string())?;

        for member in &batch.members {
            record_material_box(
                &member.part_key,
                &member.body_name,
                "prototype_box",
                member.size_mm[0],
                member.size_mm[1],
                member.size_mm[2],
                member.origin_mm,
            );
        }
    }

    Ok(json!({
        "prototype": "svg-box-batch",
        "batches": batch_count,
        "parts": part_count,
        "host_calls_per_batch": 3,
        "bodies": batches.iter().flat_map(|batch| batch.members.iter())
            .map(|member| member.body_name.clone()).collect::<Vec<_>>(),
        "note": "Проверка создаёт шесть отдельных тел. Запускайте только в пустом документе."
    }))
}

fn member(index: usize, x: f64, y: f64) -> BoxBatchMember {
    BoxBatchMember {
        part_key: format!("svg-prototype:part-{index}"),
        body_name: format!("SVG TEST — стойка {index:02}"),
        origin_mm: [x, y, 0.0],
        size_mm: [45.0, 95.0, 2400.0],
    }
}
