use super::Plugin;
use craft::plugin::commands;
use craft::plugin::forms;
use craft::plugin::types::{Datum, FieldFailure, PluginError, Value as Cell};
use craft::plugin::ui::{
    self, ButtonSpec, Column, Declarations, DockZone, Layout, Node, PanelSpec,
    SelectionMode, TableSpec, UiEvent, Widget,
};
use serde_json::{Value, json};

type UiResult<T> = Result<T, PluginError>;

fn invalid(field: &str, reason: impl ToString) -> PluginError {
    PluginError::InvalidInput(FieldFailure { field: field.into(), reason: reason.to_string() })
}

fn read_document() -> UiResult<Value> {
    let raw = commands::run("storage.get", "{}")?;
    let reply: Value = serde_json::from_str(&raw).map_err(|e| invalid("storage", e))?;
    Ok(reply.get("document").filter(|value| value.is_object()).cloned().unwrap_or_else(|| json!({})))
}

fn add_cell(cells: &mut Vec<Datum>, row: usize, key: &str, value: Cell) {
    cells.push(Datum { path: format!("/stages/{row}/{key}"), value });
}

fn add_detail(cells: &mut Vec<Datum>, row: usize, name: &str, value: &str) {
    cells.push(Datum { path: format!("/details/{row}/id"), value: Cell::Text(format!("detail-{row}")) });
    cells.push(Datum { path: format!("/details/{row}/name"), value: Cell::Text(name.into()) });
    cells.push(Datum { path: format!("/details/{row}/value"), value: Cell::Text(value.into()) });
}

fn workflow_status(document: &Value, index: usize) -> &'static str {
    match document.get("workflow")
        .and_then(|workflow| workflow.get("statuses"))
        .and_then(Value::as_array)
        .and_then(|statuses| statuses.get(index))
        .and_then(Value::as_str)
    {
        Some("complete") => "Построено",
        Some("needs_rebuild") => "Требует перестройки",
        _ => "Не построено",
    }
}

fn stage_status(document: &Value, id: &str) -> &'static str {
    match id {
        "construction-plane" => {
            if document.get("construction_plane").and_then(Value::as_str).is_some() { "Выбрана" } else { "Не выбрана" }
        }
        "project-setup" => {
            if document.get("project").is_some() { "Задано" } else { "Не задано" }
        }
        "foundation" => {
            if document.get("foundation").and_then(|value| value.get("status")).and_then(Value::as_str) == Some("complete") {
                "Построено"
            } else {
                workflow_status(document, 1)
            }
        }
        "floor-frame" => workflow_status(document, 2),
        "first-floor-walls" => workflow_status(document, 3),
        "interfloor-frame" => workflow_status(document, 4),
        "upper-floor-walls" => workflow_status(document, 5),
        "roof" => workflow_status(document, 6),
        _ => "—",
    }
}

fn tree_data(document: &Value) -> Vec<Datum> {
    let stages = [
        ("construction-plane", "Плоскость построения", 1_i64),
        ("project-setup", "Исходные данные", 1),
        ("foundation", "Фундамент", 1),
        ("floor-frame", "Пол первого этажа", 1),
        ("first-floor-walls", "Стены первого этажа", 1),
        ("interfloor-frame", "Межэтажное перекрытие", 1),
        ("upper-floor-walls", "Стены второго этажа", 1),
        ("roof", "Кровля", 1),
    ];
    let mut cells = Vec::new();
    let rows = std::iter::once(("project", "Проект дома", 0_i64, "Открыт"))
        .chain(stages.into_iter().map(|(id, title, indent)| (id, title, indent, stage_status(document, id))));
    for (row, (id, title, indent, status)) in rows.enumerate() {
        add_cell(&mut cells, row, "id", Cell::Text(id.into()));
        add_cell(&mut cells, row, "name", Cell::Text(title.into()));
        add_cell(&mut cells, row, "status", Cell::Text(status.into()));
        add_cell(&mut cells, row, "indent", Cell::Integer(indent));
    }
    cells
}

fn detail_rows(document: &Value, stage: &str) -> Vec<Datum> {
    let (title, description) = match stage {
        "project" => ("Проект дома", "Выберите этап в дереве слева. Доступные этапы можно настроить и построить."),
        "construction-plane" => ("Плоскость построения", "Базовая ориентация проекта. Выбор фиксируется после создания исходных данных."),
        "project-setup" => ("Исходные данные", "Габариты здания, этажность и начало локальной системы координат."),
        "foundation" => ("Фундамент", "Геометрия основания. Геотехнические расчёты, несущая способность грунта и армирование не выполняются."),
        "floor-frame" => ("Пол первого этажа", "Следующий этап разработки: наборная обвязка, балки, торцевые элементы и настил."),
        "first-floor-walls" => ("Стены первого этажа", "Этап будет перенесён в последовательный сценарий после реализации пола."),
        "interfloor-frame" => ("Межэтажное перекрытие", "Балочная система, опирание на несущие линии, обвязки и проёмы."),
        "upper-floor-walls" => ("Стены второго этажа", "Этап будет доступен для двухэтажных проектов после межэтажного перекрытия."),
        "roof" => ("Кровля", "Стропильная система и её конструктивное опирание на стены."),
        _ => ("Этап проекта", "Выберите этап в дереве проекта."),
    };
    let mut cells = Vec::new();
    let mut row = 0;
    let mut push = |name: &str, value: String| {
        cells.push(Datum { path: format!("/details/{row}/id"), value: Cell::Text(format!("detail-{row}")) });
        cells.push(Datum { path: format!("/details/{row}/name"), value: Cell::Text(name.into()) });
        cells.push(Datum { path: format!("/details/{row}/value"), value: Cell::Text(value) });
        row += 1;
    };
    push("Этап", title.into());
    push("Состояние", stage_status(document, stage).into());
    push("Назначение", description.into());

    if stage == "construction-plane" {
        push("Выбрано", document.get("construction_plane").and_then(Value::as_str).unwrap_or("Нет").into());
    } else if stage == "project-setup" {
        if let Some(project) = document.get("project") {
            let width = project["width_mm"].as_f64().unwrap_or_default();
            let depth = project["depth_mm"].as_f64().unwrap_or_default();
            let storeys = project["storeys"].as_u64().unwrap_or(1);
            push("Габариты", format!("{width:.0} × {depth:.0} мм"));
            push("Этажность", format!("{storeys}"));
            push("Плоскость", project["construction_plane"].as_str().unwrap_or("—").into());
        }
    } else if stage == "foundation" {
        if let Some(foundation) = document.get("foundation") {
            push("Тип", foundation["foundation_type"].as_str().unwrap_or("—").into());
            push("Создано тел", foundation["body_count"].as_u64().unwrap_or(0).to_string());
            push("Отметка верха", format!("{:.0} мм", foundation["top_elevation_mm"].as_f64().unwrap_or_default()));
        }
    }
    cells
}

pub fn refresh_panels() -> UiResult<()> {
    let document = read_document()?;
    let tree = tree_data(&document);
    ui::clear_data("project-tree")?;
    ui::set_data("project-tree", &tree)?;

    let details = detail_rows(&document, "project");
    ui::clear_data("stage-details")?;
    ui::set_data("stage-details", &details)?;
    ui::show_panel("project-tree", true)?;
    ui::show_panel("stage-details", true)?;
    Ok(())
}

pub fn select_stage(params: &Value) -> UiResult<Value> {
    let stage = params.get("row").and_then(Value::as_str)
        .ok_or_else(|| invalid("row", "Выберите этап в дереве проекта."))?;
    let document = read_document()?;
    let details = detail_rows(&document, stage);
    ui::clear_data("stage-details")?;
    ui::set_data("stage-details", &details)?;
    Ok(json!({
        "этап": stage,
        "состояние": stage_status(&document, stage),
        "панель": "Параметры этапа"
    }))
}

fn open_stage_settings(params: &Value) -> UiResult<Value> {
    let stage = params.get("row").and_then(Value::as_str)
        .ok_or_else(|| invalid("row", "Сначала выберите этап в дереве проекта."))?;
    let document = read_document()?;
    let target = match stage {
        "construction-plane" => {
            if document.get("project").is_some() {
                return Err(invalid("stage", "Плоскость уже зафиксирована созданным проектом. Изменение с перестройкой зависимых этапов будет добавлено отдельно."));
            }
            "select-build-plane"
        }
        "project-setup" => {
            if document.get("construction_plane").and_then(Value::as_str).is_none() {
                return Err(invalid("stage", "Сначала выберите плоскость построения."));
            }
            if document.get("project").is_some() {
                return Err(invalid("stage", "Исходные данные уже сохранены. Их редактирование с перестройкой зависимых этапов будет добавлено отдельно."));
            }
            "setup-frame-project"
        }
        "foundation" => {
            if document.get("project").is_none() {
                return Err(invalid("stage", "Сначала задайте исходные данные проекта."));
            }
            if document.get("foundation").is_some() {
                return Err(invalid("stage", "Фундамент уже создан. Перестройка основания и зависимых этапов будет добавлена отдельно."));
            }
            "create-foundation"
        }
        "project" => return Err(invalid("stage", "Выберите конкретный этап строительства.")),
        _ => return Err(invalid("stage", "Параметры этого этапа появятся после реализации его геометрического построения.")),
    };
    forms::open(target, "{}")?;
    Ok(json!({"stage": stage, "status": "settings_opened"}))
}

pub fn execute(entry: &str, params: &Value) -> UiResult<Value> {
    match entry {
        "refresh-frame-ui" => {
            refresh_panels()?;
            Ok(json!({"status": "refreshed", "message": "Дерево проекта обновлено."}))
        }
        "select-stage" => select_stage(params),
        "open-stage-settings" => open_stage_settings(params),
        _ => Err(invalid("entry", format!("Неизвестная команда интерфейса: {entry}"))),
    }
}

impl exports::craft::plugin::ui_provider::Guest for Plugin {
    fn describe() -> Declarations {
        let button = |label: &str, entry: &str| ButtonSpec {
            label: label.into(),
            icon: None,
            entry: entry.into(),
        };
        let tree_table = TableSpec {
            bind: "/stages".into(),
            row_id: "id".into(),
            columns: vec![
                Column { key: "name".into(), label: "Этап строительства".into(), unit: None },
                Column { key: "status".into(), label: "Состояние".into(), unit: None },
            ],
            select: SelectionMode::Single,
            on_select: Some("select-stage".into()),
            on_edit: None,
        };
        let detail_table = TableSpec {
            bind: "/details".into(),
            row_id: "id".into(),
            columns: vec![
                Column { key: "name".into(), label: "Параметр".into(), unit: None },
                Column { key: "value".into(), label: "Значение".into(), unit: None },
            ],
            select: SelectionMode::None,
            on_select: None,
            on_edit: None,
        };
        let tree_nodes = vec![
            Node { widget: Widget::Group(vec![1, 2]) },
            Node { widget: Widget::Toolbar(vec![
                button("Настроить выбранный этап", "open-stage-settings"),
                button("Обновить", "refresh-frame-ui"),
            ])},
            Node { widget: Widget::Table(tree_table) },
        ];
        let detail_nodes = vec![Node { widget: Widget::Table(detail_table) }];
        Declarations {
            ui_version: 1,
            panels: vec![
                PanelSpec {
                    id: "project-tree".into(),
                    title: "Каркас дома · Проект".into(),
                    zones: vec![DockZone::Left],
                    layout: Layout { root: 0, nodes: tree_nodes },
                },
                PanelSpec {
                    id: "stage-details".into(),
                    title: "Каркас дома · Параметры".into(),
                    zones: vec![DockZone::Right],
                    layout: Layout { root: 0, nodes: detail_nodes },
                },
            ],
            workspaces: vec![],
        }
    }

    fn on_event(_event: UiEvent) -> UiResult<()> {
        Ok(())
    }

    fn on_enter(_workspace: String) -> UiResult<()> {
        Ok(())
    }

    fn on_exit(_workspace: String) -> UiResult<()> {
        Ok(())
    }
}
