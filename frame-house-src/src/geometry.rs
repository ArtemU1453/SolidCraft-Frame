//! Общая геометрия каркасного здания.
//!
//! Модуль отделяет расчёт координат и опорных плоскостей от команд SolidCraft.
//! Геометрия здесь задаётся в миллиметрах; ось Z направлена вверх.

#[derive(Clone, Copy, Debug)]
pub(crate) struct SlopePlane {
    run: f64,
    rise: f64,
    base_z: f64,
}

impl SlopePlane {
    /// Создаёт наклонную плоскость по горизонтальному пролёту и перепаду высот.
    pub(crate) fn new(run: f64, rise: f64, base_z: f64) -> Option<Self> {
        if !run.is_finite() || !rise.is_finite() || !base_z.is_finite()
            || run <= 0.0 || rise < 0.0 {
            return None;
        }
        Some(Self { run, rise, base_z })
    }

    /// Высота плоскости в точке, отсчитанной от низкой опоры вдоль пролёта.
    pub(crate) fn height_at(&self, distance: f64) -> f64 {
        self.base_z + self.slope() * distance
    }

    /// Уклон в миллиметрах подъёма на миллиметр горизонтального пролёта.
    pub(crate) fn slope(&self) -> f64 {
        self.rise / self.run
    }

    /// Длина наклонной линии между двумя горизонтальными координатами.
    pub(crate) fn length_between(&self, start: f64, end: f64) -> f64 {
        let horizontal = end - start;
        let vertical = self.slope() * horizontal;
        horizontal.hypot(vertical)
    }

    /// Единичная нормаль к наклонной плоскости в вертикальном сечении.
    pub(crate) fn unit_normal(&self) -> [f64; 2] {
        let slope = self.slope();
        let norm = (1.0 + slope * slope).sqrt();
        [-slope / norm, 1.0 / norm]
    }
}

/// Координаты осей стоек с сохранением крайней стойки у противоположного края.
pub(crate) fn grid_positions(length: f64, member_width: f64, spacing: f64) -> Vec<f64> {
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
