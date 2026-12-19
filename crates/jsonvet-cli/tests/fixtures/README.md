# Report schemas

The tests validate jsonvet's reports against these files, so they run offline.

- `sarif-2.1.0.json` is SchemaStore's SARIF 2.1.0 schema, the one jsonvet's SARIF `$schema` names,
  copied unchanged from
  <https://github.com/SchemaStore/schemastore/blob/2aded6096789c43a722556cf5019464ee747e495/src/schemas/json/sarif-2.1.0.json>.
  SchemaStore publishes it under the Apache License 2.0 (`LICENSE-APACHE` at the repository root).
  The SARIF format is the OASIS SARIF TC's.
- `gitlab-code-quality.schema.json` is written here from the field table in
  [GitLab's Code Quality docs](https://docs.gitlab.com/ci/testing/code_quality/#code-quality-report-format),
  since GitLab publishes no schema file.
