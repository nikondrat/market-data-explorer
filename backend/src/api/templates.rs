use axum::{extract::{State, Path}, Json};
use crate::error::Result;
use crate::models::{TemplateLibrary, TemplateListResponse, QueryTemplate};
use crate::AppState;

pub async fn list_templates(
    State(_state): State<AppState>,
) -> Result<Json<TemplateListResponse>> {
    let library = TemplateLibrary::load()
        .map_err(|e| crate::error::AppError::Internal(format!("Failed to load templates: {}", e)))?;

    let categories: Vec<String> = library.list_by_category().keys().cloned().collect();

    Ok(Json(TemplateListResponse {
        version: library.version.clone(),
        categories,
        templates: library.templates.clone(),
    }))
}

pub async fn get_template(
    State(_state): State<AppState>,
    Path(template_id): Path<String>,
) -> Result<Json<QueryTemplate>> {
    let library = TemplateLibrary::load()
        .map_err(|e| crate::error::AppError::Internal(format!("Failed to load templates: {}", e)))?;

    let template = library
        .get_template(&template_id)
        .ok_or_else(|| crate::error::AppError::InvalidQuery(format!("Template not found: {}", template_id)))?;

    Ok(Json(template.clone()))
}
