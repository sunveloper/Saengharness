# Task workspace

Keep process files separate from formal deliverables. `.oil-ui` is a local workspace in the project, not a delivery directory and not another design spec.

## Priority and boundaries

- The user's specified output path and the project's existing conventions come first. If the project already prescribes `_work/`, `shots/` or another process directory, keep using it; do not create `.oil-ui` and do not migrate old files.
- With no convention, use `.oil-ui/<task-name>` from the project root. Use a short, recognizable task name; if a directory of the same name belongs to another task, add a suffix; never overwrite.
- Real code, formal tests, final docs and assets referenced online are still written to the user's project. Pages, build config, styles and scripts must not reference `.oil-ui`.
- Do not write credentials, unredacted user data or tokens into the workspace. Do not auto-clean past tasks; deleting, migrating and uploading externally still need authorization.

## Starting a task

First read the project's `AGENTS.md`, `DESIGN.md` or similar spec, then decide the working directory. Not having these files does not block starting. Only when `.oil-ui` is definitely used, check and prepare the directories below; when the project already has another process-directory convention, do not create it.

If `.oil-ui` exists but is not a directory, or is a symlink pointing elsewhere, do not write into it; state the conflict and let the user decide. If it is already a normal directory, reuse it without clearing. Each task uses its own subdirectory; reuse that subdirectory only when continuing the same task.

When using `.oil-ui` and no `.gitignore` exists, write:

```gitignore
*
!.gitignore
```

It only ignores process files and does not modify the `.gitignore` at the project root. If this file already exists with different content, keep the original and tell the user that process files may appear in Git status. Evidence or docs that need committing should be put explicitly in the project's formal location, without changing the ignore rules.

## Where process files go

Create subdirectories as actually needed; do not create empty directories for the sake of completeness:

- `explore/`: candidate proposals, research, unconfirmed design drafts and temporary mockups.
- `assets/`: original media, intermediate variants and media cache.
- `shots/`: screenshots, recordings and review evidence.
- `logs/`: command logs and temporary output.

Formal tests, design specs and delivery docs that must be kept long-term are not hidden here. In-progress migration state stays in the task directory; for spec entries, mark confirmed versus inferred per the existing-project rules, and do not write inferences as user-confirmed.

## Tool command directory and output

Not every tool is run from the task directory. Choose the command directory by the page resources and the HTML reference base, and put process output in the task directory. Explicit `--out`, `--dir`, `--cache` and other output parameters always take precedence and are not reinterpreted.

- **Screenshots and recordings**: use `--root <project-root>` to state the static serving root explicitly, and `--out .oil-ui/<task-name>/shots` to set the output. This way nested pages can still load the project's shared resources while screenshots stay in the workspace; `--root` only decides the serving scope, not where screenshots are written.
- **Media search**: run `curate-media.mjs` from the task directory, so the default `assets/` and `.curate-cache.json` stay in the task directory. When an explicit `--dir` points elsewhere, the tool may fall back to reading an existing cache in that directory or its parent; when task isolation is needed, also explicitly set this task's `--cache .curate-cache.json`, and reuse the old cache only when sharing is wanted.
- **Comparison page**: put candidates in the task directory's `explore/`; `build_explorer.py` by default generates `style-explorer.html` next to them.
- **Image generation**: when the final result is to become a page asset, write it directly to the project's formal asset directory with `--out`.
- **Image processing**: when a formal `srcset` needs copying, run `prep-image.mjs` from the project root and output to the formal asset directory. Its snippets are computed relative to the command directory; do not copy relative paths from the task directory into formal pages.

For tool options see [tools](tools.md). Intermediate original images may stay in the workspace, but the final HTML and its dependencies may only reference files in the project's formal locations.

## Continuing an existing project

Unconfirmed direction drafts and in-progress migration state stay in the workspace. Reading, confirming, inference-marking, updating and the entry point of the project's existing design spec file follow that file and the project's conventions; do not treat process drafts as the project spec, and do not write a duplicate set of rules.

## Delivery check and stopping

Before delivery, check the final changes, not just whether commands succeeded:

- `git diff` contains only formal deliverables, necessary spec updates and files the user requested. Process files in `git status` may remain only as untracked items and must not be added to a commit; `.oil-ui/.gitignore` is workspace config that may be kept.
- When a pre-existing different ignore rule makes process files show up as untracked, list them and explain; do not delete, migrate or rewrite rules just to remove the notice.
- Formal code and pages have no `.oil-ui` references, and every referenced asset exists in the project's formal location.
- The project root has no unexpected new candidates, screenshots or caches; no old files were moved or deleted.
- The delivery notes give the locations of the formal files and the workspace evidence, and run the project's corresponding checks.

When existing conventions and tools can already do the job, do not add a directory-management program. Only when real tasks repeatedly hit wrongly created directories, overwritten tasks or mistaken delivery, turn initialization or checking into a script.
