//! Host-independent domain model for SolidCraft-Frame.
//!
//! This crate deliberately contains no SolidCraft/WIT imports. It owns persistent
//! construction identities and the project data that adapters may render in a CAD host.

pub mod batch;
pub mod foundation;
pub mod svg;
pub mod geometry;
pub mod wall_layout;
pub mod workflow;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

pub const CURRENT_SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PartId(pub u64);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AssemblyId(pub u64);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NodeId(pub u64);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct OperationId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartStatus {
    Active,
    Retired,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PartGeometry {
    Box {
        origin_mm: [f64; 3],
        size_mm: [f64; 3],
    },
    LinearMember {
        start_mm: [f64; 3],
        end_mm: [f64; 3],
        width_mm: f64,
        height_mm: f64,
        section_width_axis: [f64; 3],
        section_height_axis: [f64; 3],
    },
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn vector_length(vector: [f64; 3]) -> f64 {
    vector[0].hypot(vector[1]).hypot(vector[2])
}

fn scale(vector: [f64; 3], factor: f64) -> [f64; 3] {
    [vector[0] * factor, vector[1] * factor, vector[2] * factor]
}

impl PartGeometry {
    fn validate(&self) -> Result<(), ModelError> {
        let valid = match self {
            Self::Box { origin_mm, size_mm } => {
                origin_mm.iter().all(|v| v.is_finite())
                    && size_mm.iter().all(|v| v.is_finite() && *v > 0.0)
            }
            Self::LinearMember {
                start_mm, end_mm, width_mm, height_mm,
                section_width_axis, section_height_axis,
            } => {
                let axis_valid = start_mm.iter().chain(end_mm.iter()).all(|v| v.is_finite());
                let frame_valid = section_width_axis.iter().chain(section_height_axis.iter()).all(|v| v.is_finite());
                let axis = [end_mm[0] - start_mm[0], end_mm[1] - start_mm[1], end_mm[2] - start_mm[2]];
                let axis_length = vector_length(axis);
                let frame_width_length = vector_length(*section_width_axis);
                let frame_height_length = vector_length(*section_height_axis);
                let axis_unit = if axis_length > 0.0 { scale(axis, 1.0 / axis_length) } else { [0.0; 3] };
                let frame_cross = cross(*section_width_axis, *section_height_axis);
                let right_handed = dot(frame_cross, axis_unit);
                axis_valid && frame_valid && width_mm.is_finite() && height_mm.is_finite()
                    && *width_mm > 0.0 && *height_mm > 0.0
                    && axis_length.is_finite() && axis_length > 0.0
                    && (frame_width_length - 1.0).abs() <= 1e-6
                    && (frame_height_length - 1.0).abs() <= 1e-6
                    && dot(axis_unit, *section_width_axis).abs() <= 1e-6
                    && dot(axis_unit, *section_height_axis).abs() <= 1e-6
                    && dot(*section_width_axis, *section_height_axis).abs() <= 1e-6
                    && right_handed >= 1.0 - 1e-6
            }
        };
        if valid { Ok(()) } else {
            Err(ModelError::Invalid("Геометрия детали содержит неконечные координаты или неположительные размеры.".into()))
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationKind {
    EndCut,
    Bevel,
    Notch,
    Pocket,
    Custom(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PartOperation {
    id: OperationId,
    sequence: u32,
    kind: OperationKind,
    parameters: Value,
    source_node_id: Option<NodeId>,
}

impl PartOperation {
    pub fn id(&self) -> OperationId { self.id }
    pub fn sequence(&self) -> u32 { self.sequence }
    pub fn kind(&self) -> &OperationKind { &self.kind }
    pub fn parameters(&self) -> &Value { &self.parameters }
    pub fn source_node_id(&self) -> Option<NodeId> { self.source_node_id }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HostBodyRef {
    adapter: String,
    body_id: String,
    synchronized_revision: u64,
}

impl HostBodyRef {
    pub fn new(adapter: impl Into<String>, body_id: impl Into<String>, synchronized_revision: u64) -> Result<Self, ModelError> {
        let adapter = adapter.into();
        let body_id = body_id.into();
        if adapter.trim().is_empty() || body_id.trim().is_empty() {
            return Err(ModelError::Invalid("Ссылка на тело CAD-хоста должна содержать адаптер и ID тела.".into()));
        }
        Ok(Self { adapter, body_id, synchronized_revision })
    }
    pub fn adapter(&self) -> &str { &self.adapter }
    pub fn body_id(&self) -> &str { &self.body_id }
    pub fn synchronized_revision(&self) -> u64 { self.synchronized_revision }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Part {
    id: PartId,
    logical_key: String,
    structural_mark: String,
    name: String,
    role: String,
    status: PartStatus,
    geometry: PartGeometry,
    assembly_id: Option<AssemblyId>,
    operations: Vec<PartOperation>,
    host_body: Option<HostBodyRef>,
}

impl Part {
    pub fn id(&self) -> PartId { self.id }
    pub fn logical_key(&self) -> &str { &self.logical_key }
    pub fn structural_mark(&self) -> &str { &self.structural_mark }
    pub fn name(&self) -> &str { &self.name }
    pub fn role(&self) -> &str { &self.role }
    pub fn status(&self) -> PartStatus { self.status }
    pub fn geometry(&self) -> &PartGeometry { &self.geometry }
    pub fn assembly_id(&self) -> Option<AssemblyId> { self.assembly_id }
    pub fn operations(&self) -> &[PartOperation] { &self.operations }
    pub fn host_body(&self) -> Option<&HostBodyRef> { self.host_body.as_ref() }
}

#[derive(Clone, Debug)]
pub struct PartDraft {
    pub logical_key: String,
    pub structural_mark: String,
    pub name: String,
    pub role: String,
    pub geometry: PartGeometry,
    pub assembly_id: Option<AssemblyId>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Assembly {
    id: AssemblyId,
    structural_mark: String,
    name: String,
    parent_id: Option<AssemblyId>,
    part_ids: BTreeSet<PartId>,
    child_ids: BTreeSet<AssemblyId>,
}

impl Assembly {
    pub fn id(&self) -> AssemblyId { self.id }
    pub fn structural_mark(&self) -> &str { &self.structural_mark }
    pub fn name(&self) -> &str { &self.name }
    pub fn parent_id(&self) -> Option<AssemblyId> { self.parent_id }
    pub fn part_ids(&self) -> &BTreeSet<PartId> { &self.part_ids }
    pub fn child_ids(&self) -> &BTreeSet<AssemblyId> { &self.child_ids }
}

#[derive(Clone, Debug)]
pub struct AssemblyDraft {
    pub structural_mark: String,
    pub name: String,
    pub parent_id: Option<AssemblyId>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConstructionNode {
    id: NodeId,
    kind: String,
    parameters: Value,
    member_ids: BTreeSet<PartId>,
    depends_on: BTreeSet<NodeId>,
}

impl ConstructionNode {
    pub fn id(&self) -> NodeId { self.id }
    pub fn kind(&self) -> &str { &self.kind }
    pub fn parameters(&self) -> &Value { &self.parameters }
    pub fn member_ids(&self) -> &BTreeSet<PartId> { &self.member_ids }
    pub fn depends_on(&self) -> &BTreeSet<NodeId> { &self.depends_on }
}

#[derive(Clone, Debug)]
pub struct ConstructionNodeDraft {
    pub kind: String,
    pub parameters: Value,
    pub member_ids: BTreeSet<PartId>,
    pub depends_on: BTreeSet<NodeId>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProjectModel {
    schema_version: u32,
    project_id: String,
    revision: u64,
    next_part_id: u64,
    next_assembly_id: u64,
    next_node_id: u64,
    next_operation_id: u64,
    parts: BTreeMap<PartId, Part>,
    assemblies: BTreeMap<AssemblyId, Assembly>,
    nodes: BTreeMap<NodeId, ConstructionNode>,
}

impl ProjectModel {
    pub fn new(project_id: impl Into<String>) -> Result<Self, ModelError> {
        let project_id = project_id.into();
        if project_id.trim().is_empty() {
            return Err(ModelError::Invalid("ID проекта не может быть пустым.".into()));
        }
        Ok(Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            project_id,
            revision: 0,
            next_part_id: 1,
            next_assembly_id: 1,
            next_node_id: 1,
            next_operation_id: 1,
            parts: BTreeMap::new(),
            assemblies: BTreeMap::new(),
            nodes: BTreeMap::new(),
        })
    }

    pub fn schema_version(&self) -> u32 { self.schema_version }
    pub fn project_id(&self) -> &str { &self.project_id }
    pub fn revision(&self) -> u64 { self.revision }
    pub fn parts(&self) -> &BTreeMap<PartId, Part> { &self.parts }
    pub fn assemblies(&self) -> &BTreeMap<AssemblyId, Assembly> { &self.assemblies }
    pub fn nodes(&self) -> &BTreeMap<NodeId, ConstructionNode> { &self.nodes }
    pub fn part(&self, id: PartId) -> Option<&Part> { self.parts.get(&id) }

    /// Upserts by a caller-supplied logical construction key, never by geometry or display name.
    /// A matching active part keeps its ID and operation history while its current geometry changes.
    pub fn upsert_part(&mut self, draft: PartDraft) -> Result<PartId, ModelError> {
        validate_nonempty("логический ключ", &draft.logical_key)?;
        validate_nonempty("структурная марка", &draft.structural_mark)?;
        validate_nonempty("наименование", &draft.name)?;
        validate_nonempty("роль", &draft.role)?;
        draft.geometry.validate()?;
        if let Some(assembly_id) = draft.assembly_id {
            if !self.assemblies.contains_key(&assembly_id) {
                return Err(ModelError::Invalid(format!("Сборка {:?} не существует.", assembly_id)));
            }
        }

        let existing_id = self.parts.values()
            .find(|part| part.status == PartStatus::Active && part.logical_key == draft.logical_key)
            .map(|part| part.id);
        if self.parts.values().any(|part| part.status == PartStatus::Active
            && part.structural_mark == draft.structural_mark && Some(part.id) != existing_id) {
            return Err(ModelError::Invalid(format!("Структурная марка «{}» уже используется.", draft.structural_mark)));
        }

        if let Some(id) = existing_id {
            let old_assembly_id = self.parts.get(&id).and_then(|part| part.assembly_id);
            if old_assembly_id != draft.assembly_id {
                if let Some(old_id) = old_assembly_id {
                    if let Some(old_assembly) = self.assemblies.get_mut(&old_id) {
                        old_assembly.part_ids.remove(&id);
                    }
                }
                if let Some(new_id) = draft.assembly_id {
                    self.assemblies.get_mut(&new_id).expect("сборка проверена выше").part_ids.insert(id);
                }
            }
            let part = self.parts.get_mut(&id).expect("ID найден в карте деталей");
            part.structural_mark = draft.structural_mark;
            part.name = draft.name;
            part.role = draft.role;
            part.geometry = draft.geometry;
            part.assembly_id = draft.assembly_id;
            self.revision = self.revision.saturating_add(1);
            return Ok(id);
        }

        let id = PartId(self.next_part_id);
        self.next_part_id = self.next_part_id.checked_add(1)
            .ok_or_else(|| ModelError::Invalid("Исчерпан диапазон ID деталей.".into()))?;
        let part = Part {
            id,
            logical_key: draft.logical_key,
            structural_mark: draft.structural_mark,
            name: draft.name,
            role: draft.role,
            status: PartStatus::Active,
            geometry: draft.geometry,
            assembly_id: draft.assembly_id,
            operations: Vec::new(),
            host_body: None,
        };
        self.parts.insert(id, part);
        if let Some(assembly_id) = draft.assembly_id {
            self.assemblies.get_mut(&assembly_id).expect("сборка проверена выше").part_ids.insert(id);
        }
        self.revision = self.revision.saturating_add(1);
        Ok(id)
    }

    /// Retired IDs remain in the document as tombstones and are never allocated again.
    pub fn retire_part(&mut self, id: PartId) -> Result<(), ModelError> {
        let part = self.parts.get_mut(&id)
            .ok_or_else(|| ModelError::Invalid(format!("Деталь {:?} не найдена.", id)))?;
        if part.status == PartStatus::Retired { return Ok(()); }
        part.status = PartStatus::Retired;
        // Keep assembly and node references as historical links. Active BOM/rendering
        // must filter by PartStatus rather than erasing the part's provenance.
        self.revision = self.revision.saturating_add(1);
        Ok(())
    }

    pub fn set_host_body_ref(&mut self, id: PartId, body: HostBodyRef) -> Result<(), ModelError> {
        let part = self.parts.get_mut(&id)
            .ok_or_else(|| ModelError::Invalid(format!("Деталь {:?} не найдена.", id)))?;
        part.host_body = Some(body);
        self.revision = self.revision.saturating_add(1);
        Ok(())
    }

    pub fn add_operation(
        &mut self,
        part_id: PartId,
        kind: OperationKind,
        parameters: Value,
        source_node_id: Option<NodeId>,
    ) -> Result<OperationId, ModelError> {
        if let Some(node_id) = source_node_id {
            if !self.nodes.contains_key(&node_id) {
                return Err(ModelError::Invalid(format!("Конструктивный узел {:?} не найден.", node_id)));
            }
        }
        let part = self.parts.get_mut(&part_id)
            .ok_or_else(|| ModelError::Invalid(format!("Деталь {:?} не найдена.", part_id)))?;
        if part.status != PartStatus::Active {
            return Err(ModelError::Invalid("Нельзя добавлять обработку к выведенной из проекта детали.".into()));
        }
        let id = OperationId(self.next_operation_id);
        self.next_operation_id = self.next_operation_id.checked_add(1)
            .ok_or_else(|| ModelError::Invalid("Исчерпан диапазон ID операций.".into()))?;
        let sequence = part.operations.len() as u32 + 1;
        part.operations.push(PartOperation { id, sequence, kind, parameters, source_node_id });
        self.revision = self.revision.saturating_add(1);
        Ok(id)
    }

    pub fn set_part_geometry(&mut self, id: PartId, geometry: PartGeometry) -> Result<(), ModelError> {
        geometry.validate()?;
        let part = self.parts.get_mut(&id)
            .ok_or_else(|| ModelError::Invalid(format!("Деталь {:?} не найдена.", id)))?;
        if part.status != PartStatus::Active {
            return Err(ModelError::Invalid("Нельзя менять геометрию выведенной из проекта детали.".into()));
        }
        part.geometry = geometry;
        self.revision = self.revision.saturating_add(1);
        Ok(())
    }

    pub fn create_assembly(&mut self, draft: AssemblyDraft) -> Result<AssemblyId, ModelError> {
        validate_nonempty("структурная марка сборки", &draft.structural_mark)?;
        validate_nonempty("название сборки", &draft.name)?;
        if let Some(parent_id) = draft.parent_id {
            if !self.assemblies.contains_key(&parent_id) {
                return Err(ModelError::Invalid(format!("Родительская сборка {:?} не найдена.", parent_id)));
            }
        }
        if self.assemblies.values().any(|a| a.structural_mark == draft.structural_mark) {
            return Err(ModelError::Invalid(format!("Марка сборки «{}» уже используется.", draft.structural_mark)));
        }
        let id = AssemblyId(self.next_assembly_id);
        self.next_assembly_id = self.next_assembly_id.checked_add(1)
            .ok_or_else(|| ModelError::Invalid("Исчерпан диапазон ID сборок.".into()))?;
        self.assemblies.insert(id, Assembly {
            id, structural_mark: draft.structural_mark, name: draft.name,
            parent_id: draft.parent_id, part_ids: BTreeSet::new(), child_ids: BTreeSet::new(),
        });
        if let Some(parent_id) = draft.parent_id {
            self.assemblies.get_mut(&parent_id).expect("родитель проверен выше").child_ids.insert(id);
        }
        self.revision = self.revision.saturating_add(1);
        Ok(id)
    }

    pub fn create_node(&mut self, draft: ConstructionNodeDraft) -> Result<NodeId, ModelError> {
        validate_nonempty("тип конструктивного узла", &draft.kind)?;
        if draft.member_ids.is_empty() {
            return Err(ModelError::Invalid("Конструктивный узел должен ссылаться хотя бы на одну деталь.".into()));
        }
        for part_id in &draft.member_ids {
            match self.parts.get(part_id) {
                Some(part) if part.status == PartStatus::Active => {}
                _ => return Err(ModelError::Invalid(format!("Узел ссылается на отсутствующую или выведенную деталь {:?}.", part_id))),
            }
        }
        for dependency in &draft.depends_on {
            if !self.nodes.contains_key(dependency) {
                return Err(ModelError::Invalid(format!("Зависимый узел {:?} ещё не существует.", dependency)));
            }
        }
        let id = NodeId(self.next_node_id);
        self.next_node_id = self.next_node_id.checked_add(1)
            .ok_or_else(|| ModelError::Invalid("Исчерпан диапазон ID узлов.".into()))?;
        self.nodes.insert(id, ConstructionNode {
            id, kind: draft.kind, parameters: draft.parameters,
            member_ids: draft.member_ids, depends_on: draft.depends_on,
        });
        self.revision = self.revision.saturating_add(1);
        Ok(id)
    }

    pub fn validate(&self) -> Result<(), ModelError> {
        if self.schema_version != CURRENT_SCHEMA_VERSION {
            return Err(ModelError::UnsupportedSchema(self.schema_version));
        }
        validate_nonempty("ID проекта", &self.project_id)?;
        let mut logical_keys = BTreeSet::new();
        let mut structural_marks = BTreeSet::new();
        let mut operation_ids = BTreeSet::new();
        for (id, part) in &self.parts {
            if *id != part.id {
                return Err(ModelError::Invalid("Ключ карты деталей не совпадает с внутренним ID детали.".into()));
            }
            validate_nonempty("логический ключ", &part.logical_key)?;
            validate_nonempty("структурная марка", &part.structural_mark)?;
            validate_nonempty("наименование детали", &part.name)?;
            validate_nonempty("роль детали", &part.role)?;
            part.geometry.validate()?;
            if let Some(body) = &part.host_body {
                validate_nonempty("адаптер CAD-хоста", &body.adapter)?;
                validate_nonempty("ID тела CAD-хоста", &body.body_id)?;
            }
            if part.status == PartStatus::Active
                && (!logical_keys.insert(part.logical_key.clone()) || !structural_marks.insert(part.structural_mark.clone())) {
                return Err(ModelError::Invalid("Обнаружены повторяющиеся логические ключи или структурные марки активных деталей.".into()));
            }
            if let Some(assembly_id) = part.assembly_id {
                if !self.assemblies.get(&assembly_id).is_some_and(|assembly| assembly.part_ids.contains(id)) {
                    return Err(ModelError::Invalid(format!("Деталь {:?} не зарегистрирована в своей сборке.", id)));
                }
            }
            for (index, operation) in part.operations.iter().enumerate() {
                if operation.sequence != index as u32 + 1 {
                    return Err(ModelError::Invalid("Порядок операций обработки детали нарушен.".into()));
                }
                if !operation_ids.insert(operation.id) {
                    return Err(ModelError::Invalid("ID операций обработки должны быть уникальны в пределах проекта.".into()));
                }
                if let Some(node_id) = operation.source_node_id {
                    if !self.nodes.contains_key(&node_id) {
                        return Err(ModelError::Invalid("Операция обработки ссылается на отсутствующий конструктивный узел.".into()));
                    }
                }
            }
        }
        if self.next_part_id <= self.parts.keys().map(|id| id.0).max().unwrap_or(0)
            || self.next_assembly_id <= self.assemblies.keys().map(|id| id.0).max().unwrap_or(0)
            || self.next_node_id <= self.nodes.keys().map(|id| id.0).max().unwrap_or(0)
            || self.next_operation_id <= operation_ids.iter().map(|id| id.0).max().unwrap_or(0) {
            return Err(ModelError::Invalid("Счётчик ID не может повторно использовать ранее выданный идентификатор.".into()));
        }
        let mut assembly_marks = BTreeSet::new();
        for (id, assembly) in &self.assemblies {
            if *id != assembly.id { return Err(ModelError::Invalid("Ключ сборки не совпадает с её ID.".into())); }
            validate_nonempty("марка сборки", &assembly.structural_mark)?;
            validate_nonempty("название сборки", &assembly.name)?;
            if !assembly_marks.insert(assembly.structural_mark.clone()) {
                return Err(ModelError::Invalid("Структурные марки сборок должны быть уникальны.".into()));
            }
            if let Some(parent_id) = assembly.parent_id {
                if !self.assemblies.get(&parent_id).is_some_and(|p| p.child_ids.contains(id)) {
                    return Err(ModelError::Invalid("Нарушена связь родительской и дочерней сборок.".into()));
                }
            }
            for child_id in &assembly.child_ids {
                if !self.assemblies.get(child_id).is_some_and(|child| child.parent_id == Some(*id)) {
                    return Err(ModelError::Invalid("Нарушена обратная связь дочерней сборки.".into()));
                }
            }
            for part_id in &assembly.part_ids {
                if !self.parts.get(part_id).is_some_and(|p| p.assembly_id == Some(*id)) {
                    return Err(ModelError::Invalid("Состав сборки содержит отсутствующую или несвязанную деталь.".into()));
                }
            }
        }
        for (id, node) in &self.nodes {
            if *id != node.id { return Err(ModelError::Invalid("Ключ конструктивного узла не совпадает с его ID.".into())); }
            validate_nonempty("тип конструктивного узла", &node.kind)?;
            if node.member_ids.iter().any(|part_id| !self.parts.contains_key(part_id)) {
                return Err(ModelError::Invalid("Конструктивный узел ссылается на отсутствующую деталь.".into()));
            }
            if node.depends_on.iter().any(|dependency| *dependency == *id || !self.nodes.contains_key(dependency)) {
                return Err(ModelError::Invalid("Граф зависимостей содержит самоссылку или отсутствующий узел.".into()));
            }
        }
        if has_dependency_cycle(&self.nodes) {
            return Err(ModelError::Invalid("Граф конструктивных зависимостей содержит цикл.".into()));
        }
        Ok(())
    }

    pub fn to_json(&self) -> Result<String, ModelError> {
        self.validate()?;
        serde_json::to_string(self).map_err(|error| ModelError::Serialization(error.to_string()))
    }

    pub fn from_json(json: &str) -> Result<Self, ModelError> {
        let model: Self = serde_json::from_str(json)
            .map_err(|error| ModelError::Serialization(error.to_string()))?;
        model.validate()?;
        Ok(model)
    }
}


fn has_dependency_cycle(nodes: &BTreeMap<NodeId, ConstructionNode>) -> bool {
    fn visit(
        id: NodeId,
        nodes: &BTreeMap<NodeId, ConstructionNode>,
        visiting: &mut BTreeSet<NodeId>,
        visited: &mut BTreeSet<NodeId>,
    ) -> bool {
        if visited.contains(&id) { return false; }
        if !visiting.insert(id) { return true; }
        if let Some(node) = nodes.get(&id) {
            for dependency in &node.depends_on {
                if visit(*dependency, nodes, visiting, visited) { return true; }
            }
        }
        visiting.remove(&id);
        visited.insert(id);
        false
    }

    let mut visiting = BTreeSet::new();
    let mut visited = BTreeSet::new();
    nodes.keys().any(|id| visit(*id, nodes, &mut visiting, &mut visited))
}

fn validate_nonempty(label: &str, value: &str) -> Result<(), ModelError> {
    if value.trim().is_empty() {
        Err(ModelError::Invalid(format!("{label} не может быть пустым.")))
    } else {
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelError {
    Invalid(String),
    UnsupportedSchema(u32),
    Serialization(String),
}

impl fmt::Display for ModelError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(message) => write!(formatter, "{message}"),
            Self::UnsupportedSchema(version) => write!(formatter, "Версия модели {version} не поддерживается (текущая {}).", CURRENT_SCHEMA_VERSION),
            Self::Serialization(message) => write!(formatter, "Ошибка сериализации модели: {message}"),
        }
    }
}

impl std::error::Error for ModelError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(key: &str, mark: &str, x: f64) -> PartDraft {
        PartDraft {
            logical_key: key.into(),
            structural_mark: mark.into(),
            name: "Стойка стены".into(),
            role: "wall_stud".into(),
            geometry: PartGeometry::Box { origin_mm: [x, 0.0, 0.0], size_mm: [45.0, 145.0, 2400.0] },
            assembly_id: None,
        }
    }

    #[test]
    fn logical_upsert_preserves_id_and_operation_history() {
        let mut model = ProjectModel::new("project-1").unwrap();
        let id = model.upsert_part(draft("wall:W1:stud:01", "W1-ST-001", 0.0)).unwrap();
        model.add_operation(id, OperationKind::EndCut, serde_json::json!({"angle_deg": 90.0}), None).unwrap();
        let same_id = model.upsert_part(draft("wall:W1:stud:01", "W1-ST-001", 100.0)).unwrap();
        assert_eq!(id, same_id);
        assert_eq!(model.part(id).unwrap().operations().len(), 1);
    }

    #[test]
    fn model_rejects_dependency_cycles() {
        let mut model = ProjectModel::new("project-1").unwrap();
        let part = model.upsert_part(draft("wall:W1:stud:01", "W1-ST-001", 0.0)).unwrap();
        let first = model.create_node(ConstructionNodeDraft {
            kind: "wall".into(), parameters: serde_json::json!({}),
            member_ids: [part].into_iter().collect(), depends_on: BTreeSet::new(),
        }).unwrap();
        let second = model.create_node(ConstructionNodeDraft {
            kind: "roof".into(), parameters: serde_json::json!({}),
            member_ids: [part].into_iter().collect(), depends_on: [first].into_iter().collect(),
        }).unwrap();
        model.nodes.get_mut(&first).unwrap().depends_on.insert(second);
        assert!(model.validate().is_err());
    }

    #[test]
    fn retired_ids_are_not_reused() {
        let mut model = ProjectModel::new("project-1").unwrap();
        let first = model.upsert_part(draft("wall:W1:stud:01", "W1-ST-001", 0.0)).unwrap();
        model.retire_part(first).unwrap();
        let second = model.upsert_part(draft("wall:W1:stud:02", "W1-ST-002", 600.0)).unwrap();
        assert!(second.0 > first.0);
    }

    #[test]
    fn linear_member_requires_a_right_handed_section_frame() {
        let mut model = ProjectModel::new("project-1").unwrap();
        let valid = PartDraft {
            logical_key: "roof:rafter:01".into(),
            structural_mark: "R-RF-001".into(),
            name: "Стропило".into(),
            role: "rafter".into(),
            geometry: PartGeometry::LinearMember {
                start_mm: [0.0, 0.0, 0.0],
                end_mm: [0.0, 0.0, 2400.0],
                width_mm: 45.0,
                height_mm: 195.0,
                section_width_axis: [1.0, 0.0, 0.0],
                section_height_axis: [0.0, 1.0, 0.0],
            },
            assembly_id: None,
        };
        assert!(model.upsert_part(valid).is_ok());
    }

    #[test]
    fn model_round_trips_as_versioned_json() {
        let mut model = ProjectModel::new("project-1").unwrap();
        model.upsert_part(draft("wall:W1:stud:01", "W1-ST-001", 0.0)).unwrap();
        let json = model.to_json().unwrap();
        let restored = ProjectModel::from_json(&json).unwrap();
        assert_eq!(model, restored);
    }
}
