# held notice — `bot::held_notice`

Post-turn notices folded to one line + a 📄 button (owner
2026-10-19: a long fix prompt or rule report posted at once pushed the backend's answer off
screen). Feeds (M6.13): verify gate red (`post_turn`, `Notice::prompt`), rule check
(`rule_check::notice`, `Notice::detail`). The sloppy guard posted a `Notice::prompt` here until
owner 2026-11-21 (removed: it logs its findings only). Tree watch injects into the prompt, no
notice.

## API (`crates/bot/src/held_notice.rs`)
- `Notice::prompt(headline, body)`: text notice, label `SHOW_PROMPT` "ดู Prompt", body shown in
  copyable ```` ```text ```` boxes.
- `Notice::detail(headline, body, color: Option<u32>)`: embed notice (title = headline, cut at 256
  chars, Discord's limit), label `SHOW_DETAIL` "ดูรายละเอียด", body = description.
- `post(&Out, &Cards, channel, &Notice) -> Result<Id<MessageMarker>, out::Error>`: sends the
  headline + button folded, stores the row. Store failure = ERROR log, notice stays up, its button
  then answers gone.
- `click(&EditQueue, &Cards, &mut Interaction, custom_id)`: the router's arm for kind `notice`;
  flips the stored notice and `EditQueue::respond_edit`s the clicked message.
- `prompt_boxes(prompt, limit) -> Vec<String>`: the body as ```` ```text ```` boxes ≤ `limit`
  chars, split by line via `out::chunk_text`, never cut; ```` ``` ```` inside becomes
  `` `\u{200b}`` `` so it cannot close a box.
- Consts: `KIND` = `notice`, `HIDE` "ซ่อน", `GONE_TEXT` "ไม่พบรายละเอียดแล้ว (เก็บไว้ 14 วัน)",
  `KEEP_DAYS` 14.

## Behavior
- Button: Secondary, custom id `saengharness:notice:<32 hex>` (16 random bytes, `getrandom`);
  folded = label + 📄, expanded = "ซ่อน" + 🔼. The ✖ is added (`DeleteButton::Always`).
- Expand, text: in place = headline + `\n` + first box (≤ 2000 chars total); the other boxes go
  out as more messages in the channel, their ids in state `extra`. Headline leaving < 200 chars of
  room: in place = headline only, every box in more messages.
- Expand, embed: `out::embed_parts(title, body)`; first part = the description in place, the
  rest as more embed messages (same title, color).
- Fold: in place = headline only; `extra` messages deleted.
- Click guard (router): ownership, then owner guard (stranger = silent ack), see
  [router](router.md).
- Gone: custom id not 32 lowercase hex, no `notice` row for the clicked message, row expired, or
  state id ≠ custom id = `defer_update` ack + `GONE_TEXT` as a normal message in the channel.

## Store
- Table `cards` (no new migration), `kind = 'notice'`, `message_id` = the notice message,
  `state` = JSON `Notice` `{id, headline, body, embed, label, color, expanded, extra}`.
- `expires_at` = post + 14 days; every click renews it.
- Prune: each `post` deletes every `cards` row past `expires_at` (any kind).
- No startup registration: the router is stateless, so a notice from before a restart answers.

## Log lines
- INFO `held notice: posted` (`id`, `channel`, `message_id`, `embed`, `body_chars`).
- INFO `held notice: toggled` (`id`, `message_id`, `expanded`, `parts` = extra messages now).
- WARN `held notice: gone` (`custom_id`, `reason`); WARN `held notice: part send failed` /
  `part delete failed` (`status`).
- ERROR `held notice: not recorded; its button will not answer`, `held notice: toggle failed`,
  `held notice: parts not recorded`.
- Read: grep the bot log for `held notice:` (one notice: its `id`).

## Tests
- `crates/bot/tests/held_notice.rs` (6, via the real `Router`): posts headline only; expand in
  place + overflow parts + fold deletes them; embed folds the description; restart still
  expands; expired = gone + pruned on next post; `../../config` id = gone.
- Smoke S6.3: `tests/smoke_held_notice.rs` (`--ignored`, Discord test channel): post, expand,
  fold via `held_notice::click` with a synthetic acked interaction; reads back each state.
  Unverified: a real client click.

## Notes
- Expanded text past one message: the rest goes out as more messages, deleted on fold (owner rule: split, never cut).
- State in SQLite `cards`, not one JSON file per notice; prune on post, not at startup.
- No view registration exists.
