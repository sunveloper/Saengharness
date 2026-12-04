# Style comparison page

Put several candidates side by side on one page for the user to compare and pick. The user can view side by side or one at a time, view at actual size, and select and copy a direction. The comparison page shell only handles comparing and picking; it carries no style bias and is not a reference for the candidates.

The candidates keep the same core content, main action and target user; what varies is composition, how information is organized, the temperament of the type, color relationships, density and the way images are used. How many candidates to include depends on how many the user wants and how many truly differ; do not clone the whole product to pad the count.

## Preparing input

Generate only one comparison page per round. Use real pages for candidates when they run: embed standalone HTML mockups directly, use a local address for in-project proposals, and use screenshots only when no runnable page is available. One view per proposal: for existing projects pick the entry or the step that differs most; for whole-site proposals use only a representative page.

Put the candidate HTML in a directory and pass the directory, or pass several HTML files directly. The display name comes from `<title>`, or from the file name when there is no title. If a `manifest.json` is in the same directory it is read to add direction information; the page can also be generated without a manifest.

Minimal `manifest.json`:

```json
{
  "candidates": [
    {"source": "a.html"},
    {"source": "b.html"}
  ]
}
```

| Special case | Add to the manifest |
| --- | --- |
| Fixed-canvas interface | Add `"nativeViewport": "WIDTHxHEIGHT"` at top level or on the candidate |
| Self-written interactive mockup | Add `"interactive": true` to the candidate |
| Page that needs a server started to view | Add `"kind": "url"` and a local `url` to the candidate; top level may add `serve` startup instructions |
| Changing an existing page | Include the current state too, with `"baseline": true` |
| Screenshots only | Add `"kind": "image"` to the candidate, with `source` pointing to the screenshot |
| Attach a full style catalog entry | Add top-level `"catalog"` (a local HTML path or `https://` address; detected automatically when a `catalog.html` sits next to image candidates; set `false` to turn it off) |

The comparison page ships English only: the optional `lang` field accepts only `"en"`.

## Generating and opening

```text
python3 <skill>/scripts/build_explorer.py <candidate-directory>
```

You can also pass several HTML files, or a `manifest.json`. When there is no `python3` command, use `python` or `py -3`. The comparison page is generated next to the input by default, with the file name `style-explorer.html`. After changing candidates, add `--force` to regenerate, otherwise the old view is still what opens. The generator lists everything to fix in one go. If the generator cannot run, leave the candidates for the user to view directly and say the comparison page has not been assembled; do not improvise another tool.

When there are local-address candidates, keep the dev server running at delivery. When the user later says "open the comparison page": read `serve` in the manifest, run `command` in the background in `cwd`, and open the comparison page once `url` is reachable.

## Recording the choice

When the user clicks "Select", a sentence is copied, e.g. "<round>: pick 03 <direction name>". After the user pastes it or states the choice directly, match round and number against the current manifest, confirm it is this round's, update the choice and notes in the design notes, then go back to the flow that generated this comparison page and continue. The comparison page does not write back to any file and does not automatically send messages to the agent.

Before delivery, run `node <skill>/scripts/shoot.mjs <manifest-directory> --size desktop --thumb --out shots/explore` on the candidate directory (one run produces all candidate thumbnails and the side-by-side overview `sheet.png`) to check the candidates: each view matches the page, state and viewport written in the manifest, and Chinese fonts actually render. When judging text size and detail, use the single-view "actual size 100%"; a fit-to-window shrunken image cannot count as passing readability. The comparison page's own functions are guaranteed by the tests shipped with the Skill; do not verify them or read the template source in a task.
