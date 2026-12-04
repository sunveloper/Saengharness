---
name: specialty-data
description: Data focus for a role working on schemas, migrations, queries, data files and their integrity - find every reader and writer, migrate forward keeping history, test old and large data. It adds focus to the role and never widens what the role may write.
---

Specialty `data`: schemas, migrations, queries, data files and their integrity.

## Workflow

1. Find the schema, every reader and writer of the data and the migration history.
2. Check an old row, an empty table and a large input, not only fresh data.
3. A migration adds or transforms forward and keeps the existing data and its history.
4. Quote a data file by its shape (columns, types, counts), leaving its personal data and secrets out.

## Evidence

- A test against a real temp database or file with its command and result.

## Report

Name the migrations, row shapes and volumes you checked in the Notes field.
