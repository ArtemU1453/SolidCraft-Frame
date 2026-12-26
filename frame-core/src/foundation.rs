//! Geometry-only foundation domain model. Soil and geotechnical inputs are intentionally out of scope.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FoundationType {
    Strip,
    Piles,
    PileGrillage,
    Slab,
    IsolatedFootings,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FoundationElement {
    pub id: String,
    pub name: String,
    pub geometry: FoundationGeometry,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FoundationGeometry {
    Strip {
        start_mm: [f64; 3],
        end_mm: [f64; 3],
        width_mm: f64,
        height_mm: f64,
    },
    Pile {
        center_mm: [f64; 3],
        diameter_mm: f64,
        length_mm: f64,
    },
    GrillageBeam {
        start_mm: [f64; 3],
        end_mm: [f64; 3],
        width_mm: f64,
        height_mm: f64,
    },
    Slab {
        origin_mm: [f64; 3],
        size_mm: [f64; 3],
    },
    Footing {
        origin_mm: [f64; 3],
        size_mm: [f64; 3],
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FoundationPlan {
    pub foundation_type: FoundationType,
    pub elements: Vec<FoundationElement>,
}

impl FoundationPlan {
    pub fn new(foundation_type: FoundationType) -> Self {
        Self { foundation_type, elements: Vec::new() }
    }

    pub fn add_element(&mut self, element: FoundationElement) -> Result<(), String> {
        validate_element(&element)?;
        if self.elements.iter().any(|existing| existing.id == element.id) {
            return Err(format!("ID элемента фундамента «{}» уже используется.", element.id));
        }
        self.elements.push(element);
        Ok(())
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.elements.is_empty() {
            return Err("Фундамент должен содержать хотя бы один геометрический элемент.".into());
        }
        let mut ids = std::collections::BTreeSet::new();
        for element in &self.elements {
            validate_element(element)?;
            if !ids.insert(&element.id) {
                return Err(format!("Повторяется ID элемента фундамента «{}».", element.id));
            }
        }
        let has_expected_geometry = match self.foundation_type {
            FoundationType::Strip => self.elements.iter().any(|e| matches!(e.geometry, FoundationGeometry::Strip { .. })),
            FoundationType::Piles => self.elements.iter().any(|e| matches!(e.geometry, FoundationGeometry::Pile { .. })),
            FoundationType::PileGrillage => self.elements.iter().any(|e| matches!(e.geometry, FoundationGeometry::Pile { .. }))
                && self.elements.iter().any(|e| matches!(e.geometry, FoundationGeometry::GrillageBeam { .. })),
            FoundationType::Slab => self.elements.iter().any(|e| matches!(e.geometry, FoundationGeometry::Slab { .. })),
            FoundationType::IsolatedFootings => self.elements.iter().any(|e| matches!(e.geometry, FoundationGeometry::Footing { .. })),
        };
        if !has_expected_geometry {
            return Err("Состав геометрии не соответствует выбранному типу фундамента.".into());
        }
        Ok(())
    }
}

fn finite_positive(values: &[f64]) -> bool {
    values.iter().all(|value| value.is_finite() && *value > 0.0)
}

fn finite_points(points: &[[f64; 3]]) -> bool {
    points.iter().flatten().all(|value| value.is_finite())
}

fn segment_length(start: [f64; 3], end: [f64; 3]) -> f64 {
    (end[0] - start[0]).hypot(end[1] - start[1]).hypot(end[2] - start[2])
}

fn validate_element(element: &FoundationElement) -> Result<(), String> {
    if element.id.trim().is_empty() || element.name.trim().is_empty() {
        return Err("Элемент фундамента должен иметь ID и наименование.".into());
    }
    let valid = match &element.geometry {
        FoundationGeometry::Strip { start_mm, end_mm, width_mm, height_mm }
        | FoundationGeometry::GrillageBeam { start_mm, end_mm, width_mm, height_mm } =>
            finite_points(&[*start_mm, *end_mm]) && finite_positive(&[*width_mm, *height_mm])
                && segment_length(*start_mm, *end_mm) > 0.0,
        FoundationGeometry::Pile { center_mm, diameter_mm, length_mm } =>
            finite_points(&[*center_mm]) && finite_positive(&[*diameter_mm, *length_mm]),
        FoundationGeometry::Slab { origin_mm, size_mm }
        | FoundationGeometry::Footing { origin_mm, size_mm } =>
            finite_points(&[*origin_mm]) && finite_positive(size_mm),
    };
    if valid { Ok(()) } else {
        Err(format!("Элемент фундамента «{}» содержит некорректную геометрию.", element.name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn element(id: &str, geometry: FoundationGeometry) -> FoundationElement {
        FoundationElement { id: id.into(), name: id.into(), geometry }
    }

    #[test]
    fn strip_foundation_accepts_valid_segments_without_soil_data() {
        let mut plan = FoundationPlan::new(FoundationType::Strip);
        plan.add_element(element("F-STR-01", FoundationGeometry::Strip {
            start_mm: [0.0, 0.0, 0.0], end_mm: [8000.0, 0.0, 0.0],
            width_mm: 400.0, height_mm: 700.0,
        })).unwrap();
        assert!(plan.validate().is_ok());
    }

    #[test]
    fn pile_grillage_requires_both_piles_and_grillage_beams() {
        let mut plan = FoundationPlan::new(FoundationType::PileGrillage);
        plan.add_element(element("P-01", FoundationGeometry::Pile {
            center_mm: [0.0, 0.0, 0.0], diameter_mm: 300.0, length_mm: 2000.0,
        })).unwrap();
        assert!(plan.validate().is_err());
        plan.add_element(element("G-01", FoundationGeometry::GrillageBeam {
            start_mm: [0.0, 0.0, 500.0], end_mm: [6000.0, 0.0, 500.0],
            width_mm: 300.0, height_mm: 500.0,
        })).unwrap();
        assert!(plan.validate().is_ok());
    }

    #[test]
    fn invalid_dimensions_and_duplicate_ids_are_rejected() {
        let mut plan = FoundationPlan::new(FoundationType::Piles);
        let pile = || element("P-01", FoundationGeometry::Pile {
            center_mm: [0.0, 0.0, 0.0], diameter_mm: -300.0, length_mm: 2000.0,
        });
        assert!(plan.add_element(pile()).is_err());
        plan.add_element(element("P-01", FoundationGeometry::Pile {
            center_mm: [0.0, 0.0, 0.0], diameter_mm: 300.0, length_mm: 2000.0,
        })).unwrap();
        assert!(plan.add_element(element("P-01", FoundationGeometry::Pile {
            center_mm: [1000.0, 0.0, 0.0], diameter_mm: 300.0, length_mm: 2000.0,
        })).is_err());
    }
}
