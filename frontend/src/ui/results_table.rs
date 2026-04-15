use chrono::TimeZone;
use eframe::egui;

use crate::ui::Section;

#[derive(Debug, Clone, PartialEq)]
pub enum CellType {
    String,
    Integer,
    Float,
    Timestamp,
}

#[derive(Debug, Clone)]
pub enum CellValue {
    String(String),
    Integer(i64),
    Float(f64),
    Timestamp(chrono::DateTime<chrono::Utc>),
    Null,
}

#[derive(Debug, Clone)]
pub struct ColumnMeta {
    pub name: String,
    pub data_type: CellType,
}

pub struct SqlResultsTable {
    columns: Vec<ColumnMeta>,
    rows: Vec<Vec<CellValue>>,
    sort_column: Option<usize>,
    sort_ascending: bool,
}

impl SqlResultsTable {
    pub fn from_json(columns: &[String], rows: &[serde_json::Value]) -> Self {
        let column_meta = Self::infer_types(columns, rows);
        let typed_rows = Self::parse_rows(&column_meta, columns, rows);
        Self {
            columns: column_meta,
            rows: typed_rows,
            sort_column: None,
            sort_ascending: true,
        }
    }

    fn infer_types(columns: &[String], rows: &[serde_json::Value]) -> Vec<ColumnMeta> {
        columns
            .iter()
            .map(|name| {
                let sample: Vec<_> = rows.iter().take(20).filter_map(|r| r.get(name)).collect();
                let data_type = if sample.iter().all(|v| v.as_i64().is_some()) {
                    CellType::Integer
                } else if sample
                    .iter()
                    .all(|v| v.as_f64().is_some() || v.as_i64().is_some())
                {
                    CellType::Float
                } else if name.to_lowercase().contains("time")
                    && sample.iter().any(|v| v.is_string())
                {
                    CellType::Timestamp
                } else {
                    CellType::String
                };
                ColumnMeta {
                    name: name.clone(),
                    data_type,
                }
            })
            .collect()
    }

    fn parse_rows(
        column_meta: &[ColumnMeta],
        columns: &[String],
        rows: &[serde_json::Value],
    ) -> Vec<Vec<CellValue>> {
        rows.iter()
            .map(|row| {
                columns
                    .iter()
                    .zip(column_meta)
                    .map(|(col_name, meta)| {
                        let v = row.get(col_name);
                        Self::json_to_cell(v, &meta.data_type)
                    })
                    .collect()
            })
            .collect()
    }

    fn json_to_cell(v: Option<&serde_json::Value>, cell_type: &CellType) -> CellValue {
        match v {
            None | Some(serde_json::Value::Null) => CellValue::Null,
            Some(serde_json::Value::Number(n)) => {
                if let Some(i) = n.as_i64() {
                    CellValue::Integer(i)
                } else if let Some(f) = n.as_f64() {
                    CellValue::Float(f)
                } else {
                    CellValue::Null
                }
            }
            Some(serde_json::Value::String(s)) => {
                if *cell_type == CellType::Timestamp {
                    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
                        return CellValue::Timestamp(dt.with_timezone(&chrono::Utc));
                    }
                    // Try naive format from backend: %Y-%m-%d %H:%M:%S
                    if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S")
                    {
                        return CellValue::Timestamp(chrono::Utc.from_utc_datetime(&naive));
                    }
                }
                CellValue::String(s.clone())
            }
            Some(serde_json::Value::Bool(b)) => CellValue::String(b.to_string()),
            Some(other) => CellValue::String(other.to_string()),
        }
    }

    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    pub fn rows(&self) -> &[Vec<CellValue>] {
        &self.rows
    }

    pub fn columns(&self) -> &[ColumnMeta] {
        &self.columns
    }

    pub fn show(&mut self, ui: &mut egui::Ui, execution_time_ms: u64) {
        self.show_with_click(ui, execution_time_ms, |_| {})
    }

    pub fn show_with_click<F>(&mut self, ui: &mut egui::Ui, execution_time_ms: u64, on_click: F)
    where
        F: FnMut(&[CellValue]),
    {
        Section::show_header(ui, "◼ SQL Results", |ui| {
            ui.label(
                egui::RichText::new(format!(
                    "{} rows · {} ms",
                    self.rows.len(),
                    execution_time_ms
                ))
                .color(egui::Color32::from_rgb(150, 160, 170)),
            );
        });
        Section::show_body(ui, true, |ui| {
            self.show_table_body_with_click(ui, on_click);
        });
    }

    fn show_table_body(&mut self, ui: &mut egui::Ui) {
        self.show_table_body_with_click(ui, |_| {});
    }

    fn show_table_body_with_click<F>(&mut self, ui: &mut egui::Ui, mut on_click: F)
    where
        F: FnMut(&[CellValue]),
    {
        if self.rows.is_empty() {
            ui.centered_and_justified(|ui| {
                ui.label(
                    egui::RichText::new("No data").color(egui::Color32::from_rgb(100, 110, 120)),
                );
            });
            return;
        }

        use egui_extras::{Column, TableBuilder};

        let avail_h = ui.available_height();
        egui::ScrollArea::horizontal()
            .id_salt("sql_results_table_hscroll")
            .max_height(avail_h)
            .show(ui, |ui| {
                let mut table = TableBuilder::new(ui)
                    .sense(egui::Sense::click())
                    .striped(true)
                    .resizable(true)
                    .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                    .min_scrolled_height(100.0);

                // Columns
                for _ in 0..self.columns.len() {
                    table = table.column(Column::auto().at_least(60.0));
                }

                table
                    .header(20.0, |mut header| {
                        let mut sort_clicked: Option<usize> = None;
                        for (idx, col) in self.columns.iter().enumerate() {
                            header.col(|ui| {
                                let is_sorted = self.sort_column == Some(idx);
                                let label = if is_sorted {
                                    let arrow = if self.sort_ascending { " ▲" } else { " ▼" };
                                    format!("{}{}", col.name, arrow)
                                } else {
                                    col.name.clone()
                                };
                                if ui
                                    .button(
                                        egui::RichText::new(label)
                                            .color(egui::Color32::from_rgb(255, 140, 0))
                                            .strong(),
                                    )
                                    .clicked()
                                {
                                    sort_clicked = Some(idx);
                                }
                            });
                        }
                        if let Some(idx) = sort_clicked {
                            self.sort_by_column(idx);
                        }
                    })
                    .body(|body| {
                        body.rows(18.0, self.rows.len(), |mut row| {
                            let r_idx = row.index();
                            let row_data = &self.rows[r_idx];
                            let mut row_clicked = false;

                            for (c_idx, cell) in row_data.iter().enumerate() {
                                row.col(|ui| {
                                    let label = self.get_cell_text(cell);
                                    let is_clickable = c_idx == 0 || c_idx == 1;
                                    if is_clickable {
                                        if ui.link(egui::RichText::new(label).size(12.0)).clicked()
                                        {
                                            row_clicked = true;
                                        }
                                    } else {
                                        ui.label(
                                            egui::RichText::new(label)
                                                .size(12.0)
                                                .color(egui::Color32::from_rgb(200, 200, 200)),
                                        );
                                    }
                                });
                            }

                            if row_clicked {
                                on_click(row_data);
                            }
                        });
                    });
            });
    }

    fn get_cell_text(&self, cell: &CellValue) -> String {
        match cell {
            CellValue::String(s) => s.clone(),
            CellValue::Integer(i) => i.to_string(),
            CellValue::Float(f) => format!("{:.4}", f),
            CellValue::Timestamp(t) => t.format("%Y-%m-%d %H:%M").to_string(),
            CellValue::Null => String::new(),
        }
    }

    fn sort_by_column(&mut self, col: usize) {
        let asc = if self.sort_column == Some(col) {
            !self.sort_ascending
        } else {
            true
        };
        self.rows.sort_by(|a, b| {
            let cmp = match (&a[col], &b[col]) {
                (CellValue::Integer(x), CellValue::Integer(y)) => x.cmp(y),
                (CellValue::Float(x), CellValue::Float(y)) => {
                    x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal)
                }
                (CellValue::String(x), CellValue::String(y)) => x.cmp(y),
                (CellValue::Timestamp(x), CellValue::Timestamp(y)) => x.cmp(y),
                (CellValue::Null, CellValue::Null) => std::cmp::Ordering::Equal,
                (CellValue::Null, _) => std::cmp::Ordering::Less,
                (_, CellValue::Null) => std::cmp::Ordering::Greater,
                _ => std::cmp::Ordering::Equal,
            };
            if asc {
                cmp
            } else {
                cmp.reverse()
            }
        });
        self.sort_column = Some(col);
        self.sort_ascending = asc;
    }
}
