# 0065: Govern non-SQL imports as typed writes

- **Status**: Proposed
- **Related**: [0007](0007-type-and-value-preservation.md), [0056](0056-audited-reconciliation-of-unknown-write-outcomes.md), [#4604](https://github.com/cozyGarage/BookiE/issues/4604)

## Context

GPUI's file import produces parameterized SQL inserts. Redis and MongoDB cannot execute that plan. Importing into either engine needs an operation that the policy guard can identify and audit without representing it as SQL.

## Proposal

Use a typed import operation with an engine, connection, target, column mapping, conflict behavior and bounded row count. The preview describes the actual keys and values or documents, with existing privacy and approval limits. Imported values pass as typed data; they are never interpolated into a command string.

The policy guard evaluates the operation as a write, requests approval where required and records intent before dispatch. Approval binds the connection, target, mapping, conflict behavior and row budget. Each batch is checked against that scope. Denial, audit failure, cancellation, timeout, failure and completion use the existing governed-write rules. An uncertain dispatched write remains unknown until reconciled under ADR 0056.

Redis and MongoDB must report their actual atomicity and confirmed applied counts. A partial failure must not be presented as a rollback. A retry must not silently replay rows whose outcome is unknown. The UI states the selected conflict behavior and whether earlier rows can remain after an error.

Conversions must preserve exact values under ADR 0007 or refuse them before the affected write. Redis string keys and values may contain bytes. MongoDB's missing fields, explicit nulls and BSON types remain distinct. Any supported format-to-engine mapping and size limits must be explicit in the review and covered by native readback tests.

## Alternatives considered

- **Generate SQL or shell text from imported values.** Rejected because it misrepresents the operation and risks changing values or creating injection paths.
- **Call drivers directly after the UI review.** Rejected because the review alone does not enforce policy, approval binding or durable audit.
- **Treat every batch as transactional.** Rejected because a non-atomic driver can have a confirmed applied prefix or an unknown outcome.

## Validation before enabling import

Test approval and denial, altered targets and mappings, row and byte bounds, audit failure, partial writes, cancellation and unknown outcomes. Test duplicate keys, binary values, BSON types, missing fields and nulls against real Redis and MongoDB servers. Preserve the existing SQL import contracts and tests.
