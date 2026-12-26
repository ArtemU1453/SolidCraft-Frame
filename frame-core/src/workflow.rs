//! Ordered project workflow and downstream invalidation rules.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConstructionStage {
    ProjectSetup,
    Foundation,
    FloorFrame,
    FirstFloorWalls,
    InterfloorFrame,
    UpperFloorWalls,
    Roof,
}

impl ConstructionStage {
    pub const ORDERED: [Self; 7] = [
        Self::ProjectSetup, Self::Foundation, Self::FloorFrame,
        Self::FirstFloorWalls, Self::InterfloorFrame, Self::UpperFloorWalls, Self::Roof,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::ProjectSetup => "Исходные данные",
            Self::Foundation => "Фундамент",
            Self::FloorFrame => "Обвязка и каркас пола",
            Self::FirstFloorWalls => "Стены первого этажа",
            Self::InterfloorFrame => "Межэтажное перекрытие",
            Self::UpperFloorWalls => "Стены верхнего этажа",
            Self::Roof => "Кровля",
        }
    }

    pub fn prerequisites(self) -> &'static [Self] {
        match self {
            Self::ProjectSetup => &[],
            Self::Foundation => &[Self::ProjectSetup],
            Self::FloorFrame => &[Self::Foundation],
            Self::FirstFloorWalls => &[Self::FloorFrame],
            Self::InterfloorFrame => &[Self::FirstFloorWalls],
            Self::UpperFloorWalls => &[Self::InterfloorFrame],
            Self::Roof => &[Self::FirstFloorWalls],
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageStatus {
    #[default]
    NotStarted,
    Complete,
    NeedsRebuild,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectWorkflow {
    statuses: Vec<StageStatus>,
}

impl Default for ProjectWorkflow {
    fn default() -> Self {
        Self { statuses: vec![StageStatus::NotStarted; ConstructionStage::ORDERED.len()] }
    }
}

impl ProjectWorkflow {
    pub fn status(&self, stage: ConstructionStage) -> StageStatus {
        self.statuses[stage_index(stage)]
    }

    pub fn can_build(&self, stage: ConstructionStage) -> bool {
        if stage == ConstructionStage::Roof {
            // Single-storey projects proceed from first-floor walls directly to the roof.
            // If an upper-storey sequence has started, the upper walls become mandatory.
            let has_upper_storey = self.status(ConstructionStage::InterfloorFrame) != StageStatus::NotStarted
                || self.status(ConstructionStage::UpperFloorWalls) != StageStatus::NotStarted;
            let required = if has_upper_storey {
                ConstructionStage::UpperFloorWalls
            } else {
                ConstructionStage::FirstFloorWalls
            };
            return self.status(required) == StageStatus::Complete;
        }
        stage.prerequisites().iter().all(|dependency| self.status(*dependency) == StageStatus::Complete)
    }

    pub fn complete(&mut self, stage: ConstructionStage) -> Result<(), String> {
        if !self.can_build(stage) {
            let required: Vec<ConstructionStage> = if stage == ConstructionStage::Roof
                && (self.status(ConstructionStage::InterfloorFrame) != StageStatus::NotStarted
                    || self.status(ConstructionStage::UpperFloorWalls) != StageStatus::NotStarted) {
                vec![ConstructionStage::UpperFloorWalls]
            } else {
                stage.prerequisites().to_vec()
            };
            let missing = required.iter()
                .filter(|dependency| self.status(**dependency) != StageStatus::Complete)
                .map(|dependency| dependency.title())
                .collect::<Vec<_>>().join(", ");
            return Err(format!("Сначала необходимо завершить этапы: {missing}."));
        }
        self.statuses[stage_index(stage)] = StageStatus::Complete;
        Ok(())
    }

    /// A changed stage and every later dependent stage must be regenerated.
    pub fn invalidate_from(&mut self, stage: ConstructionStage) {
        let index = stage_index(stage);
        for status in self.statuses.iter_mut().skip(index) {
            if *status == StageStatus::Complete || *status == StageStatus::NeedsRebuild {
                *status = StageStatus::NeedsRebuild;
            }
        }
    }
}

fn stage_index(stage: ConstructionStage) -> usize {
    ConstructionStage::ORDERED.iter().position(|candidate| *candidate == stage).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn construction_cannot_skip_the_foundation_and_floor() {
        let mut workflow = ProjectWorkflow::default();
        assert!(!workflow.can_build(ConstructionStage::FloorFrame));
        assert!(workflow.complete(ConstructionStage::FloorFrame).is_err());
        workflow.complete(ConstructionStage::ProjectSetup).unwrap();
        workflow.complete(ConstructionStage::Foundation).unwrap();
        assert!(workflow.can_build(ConstructionStage::FloorFrame));
    }

    #[test]
    fn changing_foundation_marks_all_downstream_stages_for_rebuild() {
        let mut workflow = ProjectWorkflow::default();
        for stage in ConstructionStage::ORDERED {
            if workflow.can_build(stage) { workflow.complete(stage).unwrap(); }
        }
        workflow.invalidate_from(ConstructionStage::Foundation);
        assert_eq!(workflow.status(ConstructionStage::ProjectSetup), StageStatus::Complete);
        assert_eq!(workflow.status(ConstructionStage::Foundation), StageStatus::NeedsRebuild);
        assert_eq!(workflow.status(ConstructionStage::FloorFrame), StageStatus::NeedsRebuild);
        assert_eq!(workflow.status(ConstructionStage::Roof), StageStatus::NeedsRebuild);
    }

    #[test]
    fn upper_floor_requires_interfloor_stage_but_single_storey_roof_does_not() {
        let mut single_storey = ProjectWorkflow::default();
        single_storey.complete(ConstructionStage::ProjectSetup).unwrap();
        single_storey.complete(ConstructionStage::Foundation).unwrap();
        single_storey.complete(ConstructionStage::FloorFrame).unwrap();
        single_storey.complete(ConstructionStage::FirstFloorWalls).unwrap();
        assert!(single_storey.can_build(ConstructionStage::Roof));

        let mut two_storey = single_storey.clone();
        two_storey.complete(ConstructionStage::InterfloorFrame).unwrap();
        assert!(!two_storey.can_build(ConstructionStage::Roof));
        assert!(two_storey.complete(ConstructionStage::Roof).unwrap_err().contains("Стены верхнего этажа"));
        two_storey.complete(ConstructionStage::UpperFloorWalls).unwrap();
        assert!(two_storey.can_build(ConstructionStage::Roof));
    }
}
