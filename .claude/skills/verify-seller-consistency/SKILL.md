---
name: verify-seller-consistency
description: "Model-check what happens when seller-service requests race: duplicate names, updates against deletes, and paging through GET /sellers while sellers change. Use when changing migrations/, src/repo/postgres.rs, src/repo/mod.rs or list_sellers in src/routes.rs, or before adding transactions, a second SQL statement to a repository method, caching or a new write endpoint."
---

# Verify seller consistency under concurrent requests

A TLA+ model of the `sellers` table, checked by TLC in every order that requests can interleave,
within the bounds below. The unit tests cannot reach these cases: they use an in-memory store
behind one lock, and never run the SQL.

| Rule | In plain words | Harm if it breaks |
|---|---|---|
| `ActiveNamesUnique` | Two active sellers of one tenant never share a name. | Orders or payouts go to the wrong shop. |
| `ConflictIsReal` | A 409 is answered only while another active seller of the tenant has the name. | A tenant cannot reuse a deleted seller's name. |
| `DeletedIsFinal` | After a 204 from `DELETE`, no request changes or revives the seller. | A client is told that its update worked on a seller that is gone. |
| `WalkMissesNothing` | Paging to the end returns every matching seller that was active the whole time. | An export or sync silently loses sellers. |
| `WalkNeverRepeats` | Paging never returns a seller twice. | An export or sync handles a seller twice. |

## Run it

From the repository root (about 15 seconds; needs `docker`, and network access the first time):

```bash
.claude/skills/verify-seller-consistency/scripts/check
```

It compares the covered code with the sync commit, checks the current design, and then checks that
each broken variant in `model/broken-variants.txt` still breaks its rule. Logs go to
`target/verify-consistency/`. TLC 1.7.4 and the Java image are pinned by checksum in the script.

| Exit code | Meaning | Do |
|---|---|---|
| 0 | All rules hold, and every variant was caught. | Nothing. |
| 3 | `STALE`: covered code changed since the sync commit. Nothing was checked. | See "When the covered code changed". |
| 1 | A rule broke, a variant was not caught, or TLC failed. | See "When a rule breaks". |

## What the model covers

Sync commit: the hash in `model/SYNC_COMMIT`, the last commit at which someone confirmed that the
model describes the code.

| Model | Code |
|---|---|
| `rows`, `IndexConflict` | `migrations/0001_init.sql`: table, `sellers_name_active_uq` |
| `PostSeller`, `InsertStatement` | `PgSellerRepository::create` |
| `PutSeller`, `UpdateStatement` | `PgSellerRepository::update` |
| `DeleteSeller` | `PgSellerRepository::soft_delete` |
| `FirstPage`, `NextPage`, `FetchPage` | `PgSellerRepository::list` and `list_sellers` in `src/routes.rs` |
| 409, 404, 200, 201, 204 | `From<sqlx::Error> for RepoError`, and the handlers in `src/routes.rs` |
| `CheckNameThenInsert`, `FindThenUpdateById`, other variants | Not in the code: mistakes the rules must catch |

One model step is one SQL statement. That is right only while each repository method runs a single
autocommitted statement.

## When the covered code changed

1. Read `git diff $(cat .claude/skills/verify-seller-consistency/model/SYNC_COMMIT) -- migrations src/repo/postgres.rs src/repo/mod.rs src/routes.rs`.
2. Decide whether it changes anything in the table above: a `WHERE` clause, an index, the number or
   order of statements, a transaction, cursor or `limit + 1` handling, a status code. Formatting,
   comments, tests and new plain columns do not.
3. If it does, change the matching action in `model/Sellers.tla` first, so that it does what the
   code now does, including any fault you suspect. A method that now runs two statements outside a
   transaction becomes two steps with `pending` between them, as in `FindThenUpdateById`.
4. Run `scripts/check --model`, which skips the sync comparison.
5. When it passes and the code is committed, write that commit's hash to `model/SYNC_COMMIT`. Move it
   only after you confirmed that the model describes the code at that commit, never just to silence
   `STALE`.

A new covered file goes in `covered` in `scripts/check` and in the table above.

## When a rule breaks

Read the result with the pstack `/statechart` skill (`/pstack:statechart` in Claude Code), which
gives the shortest path in plain words. Use the `Sellers.tla` and `Sellers.cfg` that the run left in
`target/verify-consistency/Current/`. Without it, read the numbered states in
`target/verify-consistency/Current.log`: each names the request that ran and shows the table after it.

Then replay the steps against the real service with the `verify-seller-service` skill:

- It happens there too: a real bug. Report the steps as requests, for example "PUT reads the seller,
  DELETE answers 204, PUT writes and answers 200". Do not weaken the rule.
- It cannot happen there: the model is wrong. Find the step that differs from the code and fix it.
- `did not break`: the variant or its rule no longer tests anything. Fix it before trusting a pass.

If a rule should change because the product changed, change the rule, the table above and the variant
that proves it can fail, and tell the user.

## Scope

Bounds (`model/bounds.cfg`): 4 sellers, 2 tenants, 2 names, page sizes 1 and 2, one client paging,
any number of writes. In the two-statement variants, 2 requests are in flight.

Assumed, not proved:

- Postgres runs at its default isolation level, READ COMMITTED: an `UPDATE` re-checks its `WHERE`
  after waiting for a lock, and the unique index lets one of several competing writers win.
- Names are compared as Postgres `lower()` does. The model starts from names already lower-cased.

Left out: the `seller_users` and `seller_skus` tables, validation, address and phone fields, timestamps, timeouts (after a 408 the write may still
have happened), lost updates between two `PUT`s (the last one wins, by design), and tenant
authorization (the gateway's job). A seller created during a walk may or may not appear in it.
