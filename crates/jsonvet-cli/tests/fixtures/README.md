# Report schemas

The tests check jsonvet's reports against these schemas, and need no network.

- `sarif-2.1.0.json` is SchemaStore's SARIF 2.1.0 schema, the one jsonvet's SARIF `$schema` names,
  copied unchanged from
  <https://github.com/SchemaStore/schemastore/blob/2aded6096789c43a722556cf5019464ee747e495/src/schemas/json/sarif-2.1.0.json>.
  SchemaStore publishes it under the Apache License 2.0 (`LICENSE-APACHE` at the repository root).
  The format itself is a standard of the OASIS SARIF Technical Committee.
- `gitlab-code-quality.schema.json` is our own, written from the field table in
  [GitLab's Code Quality docs](https://docs.gitlab.com/ci/testing/code_quality/#code-quality-report-format),
  since GitLab publishes no schema file.
