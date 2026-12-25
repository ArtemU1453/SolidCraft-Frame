//! Общая геометрия каркасного здания.
//!
//! Чистые расчёты в миллиметрах, без вызовов SolidCraft/WIT.
//! Ось Z направлена вверх.

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SlopePlane {
    run: f64,
    rise: f64,
    base_z: f64,
}

impl SlopePlane {
    /// Создаёт наклонную плоскость по горизонтальному пролёту и перепаду высот.
    pub fn new(run: f64, rise: f64, base_z: f64) -> Option<Self> {
        if !run.is_finite() || !rise.is_finite() || !base_z.is_finite()
            || run <= 0.0 || rise < 0.0 {
            return None;
        }
        Some(Self { run, rise, base_z })
    }

    /// Высота плоскости в точке, отсчитанной от низкой опоры вдоль пролёта.
    pub fn height_at(&self, distance: f64) -> f64 {
        self.base_z + self.slope() * distance
    }

    /// Уклон в миллиметрах подъёма на миллиметр горизонтального пролёта.
    pub fn slope(&self) -> f64 {
        self.rise / self.run
    }

    /// Длина наклонной линии между двумя горизонтальными координатами.
    pub fn length_between(&self, start: f64, end: f64) -> f64 {
        let horizontal = end - start;
        let vertical = self.slope() * horizontal;
        horizontal.hypot(vertical)
    }

    /// Единичная нормаль к наклонной плоскости в вертикальном сечении.
    pub fn unit_normal(&self) -> [f64; 2] {
        let slope = self.slope();
        let norm = (1.0 + slope * slope).sqrt();
        [-slope / norm, 1.0 / norm]
    }
}

/// Координаты осей стоек с сохранением крайней стойки у противоположного края.
pub fn grid_positions(length: f64, member_width: f64, spacing: f64) -> Vec<f64> {
    if !length.is_finite() || !member_width.is_finite() || !spacing.is_finite()
        || length <= 0.0 || member_width <= 0.0 || spacing <= 0.0
        || length < member_width {
        return Vec::new();
    }

    let start = member_width / 2.0;
    let end = length - member_width / 2.0;
    let mut result = Vec::new();
    let mut position = start;

    while position <= end + 0.001 {
        result.push(position);
        position += spacing;
    }

    if result.last().map(|value| end - *value > member_width).unwrap_or(true) {
        result.push(end);
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slope_plane_calculates_height_length_and_normal() {
        let plane = SlopePlane::new(4000.0, 1000.0, 2500.0).unwrap();
        assert!((plane.height_at(2000.0) - 3000.0).abs() < 1e-9);
        assert!((plane.length_between(0.0, 4000.0) - 4123.105625617661).abs() < 1e-6);
        let normal = plane.unit_normal();
        assert!((normal[0].hypot(normal[1]) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn slope_plane_rejects_invalid_dimensions() {
        assert!(SlopePlane::new(0.0, 100.0, 0.0).is_none());
        assert!(SlopePlane::new(100.0, -1.0, 0.0).is_none());
        assert!(SlopePlane::new(f64::NAN, 1.0, 0.0).is_none());
    }

    #[test]
    fn grid_positions_preserves_both_edges() {
        let positions = grid_positions(2400.0, 45.0, 600.0);
        assert_eq!(positions.first().copied(), Some(22.5));
        assert_eq!(positions.last().copied(), Some(2377.5));
        assert!(positions.windows(2).all(|pair| pair[1] > pair[0]));
    }

    #[test]
    fn grid_positions_rejects_invalid_inputs() {
        assert!(grid_positions(100.0, 0.0, 400.0).is_empty());
        assert!(grid_positions(100.0, 45.0, f64::INFINITY).is_empty());
    }
}
