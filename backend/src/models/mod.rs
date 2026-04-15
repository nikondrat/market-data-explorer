pub mod schema;
pub mod schema_patterns;
pub mod schema_relations;
pub mod query;
pub mod templates;
pub mod ideas_parser;

pub use schema::{SchemaRegistry, TableSchema, ColumnDef};
pub use schema_patterns::SchemaPatternsConfig;
pub use query::{QueryRequest, QueryResponse};
pub use templates::{QueryTemplate, TemplateLibrary, TemplateParameter, TemplateListResponse, SchemaDetailLevel};
pub use ideas_parser::{parse_ideas_response, extract_next_query_block, parse_structured_blocks, ParsedIdeasBlocks};
