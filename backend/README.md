# Market Data Backend

## SQL Generation Robustness

The iterative SQL generator uses a three-layer robustness system:

1. **AST Validator** catches structural SQL issues before DB execution (window functions in `WHERE/HAVING`, `GROUP BY` correctness).
2. **Self-Correction Loop** retries chunk generation with contextual error feedback (up to 3 attempts).
3. **Rules Knowledge Base** loads structured YAML rules and maps runtime errors to corrective guidance.

### Architecture

- `src/db/ast_validator.rs` - AST checks via `sqlparser`.
- `src/prompts/rules.rs` - rules loading and matching by exact/regex/keywords.
- `src/iterative_sql/correction.rs` - correction error classification and retryability logic.
- `src/iterative_sql/pipeline.rs` - iterative generation with AST + DuckDB validation and correction prompt retries.
- `templates/iterative_sql_correction.tera` - correction prompt template.

### Adding New Rules

Edit `src/prompts/knowledge_base/rules.yaml`:

```yaml
rules:
  - id: rule_new_pattern
    description: "Short description"
    content: "CRITICAL: Full corrective guidance"
    keywords: ["keyword1", "keyword2"]
    example: |
      BAD:  incorrect SQL
      GOOD: corrected SQL
    error_patterns:
      - exact: "exact error text"
      - regex: "regex.*pattern"
```
