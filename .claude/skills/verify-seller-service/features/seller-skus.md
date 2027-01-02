# SKUs of a seller

A client manages the SKUs that a seller offers, each with a name, a unit (`uom`), a price in satang
and an optional detail. Each seller has its own rows. One seller cannot have two active SKUs with the
same name (ignoring case) and unit.

## Sub-features

- `skus-add` stores the SKU, and refuses one that the seller already has.
- `skus-list` returns every active SKU of that seller once across pages, in `id` order.
- `skus-edit` changes `price` and `detail` only.
- `skus-delete` is a soft delete, and the SKU can be added again as a new row.
- `skus-invalid` rejects bad bodies, ids and query values, and stores nothing.
- `skus-deleted-seller` answers 404 on all four endpoints and keeps the rows.
- `skus-races` holds the rules when requests arrive at the same time.

## How to get to it (user POV)

- `GET /sellers/{id}/skus`, with optional `limit` (1-100, default 50) and `after` (a SKU `id`).
- `POST /sellers/{id}/skus` with `{"sku_name": "...", "uom": "EA", "price": 1500, "detail": "..."}`.
- `PUT /sellers/{id}/skus/{sku_id}` with `{"price": 1500, "detail": null}`, both required.
- `DELETE /sellers/{id}/skus/{sku_id}`

## Driving it with verify

Preconditions: baseline, on a run with no other sellers. Create two sellers and set these variables:

```bash
s1=$(new 201 $T1 One | $V json id)
s2=$(new 201 $T1 Two | $V json id)
sku() { $V request $R "$1" POST "/sellers/$2/skus" "{\"sku_name\":\"$3\",\"uom\":\"$4\",\"price\":1500}"; }  # status seller name uom
edit() { $V request $R "$1" PUT "/sellers/$2/skus/$3" "$4"; }  # status seller sku body
```

- **Add.** `k=$(sku 201 $s1 Cola EA | $V json id)`.
- **Duplicate.** `sku 409 $s1 cola EA`. The error is `sku already in seller`.
- **Same name, other unit or seller.** `sku 201 $s1 Cola CS` and `sku 201 $s2 Cola EA`.
- **Edit.** `edit 200 $s1 $k '{"price":1800,"detail":"325 ml"}'`. Only `price`, `detail` and
  `updated_at` change.
- **Bad edits.** `edit 422` with `{"price":1}`, with `{"price":-1,"detail":null}` and with
  `{"price":1,"detail":null,"uom":"CS"}`. An array is refused too: `edit 422 $s1 $k '[7,null]'`.
- **Other seller's SKU.** `edit 404 $s2 $k '{"price":1,"detail":null}'` and
  `$V request $R 404 DELETE /sellers/$s2/skus/$k`.
- **Pages.** `next=$($V request $R 200 GET "/sellers/$s1/skus?limit=1" | $V json next_cursor)`, then
  `$V request $R 200 GET "/sellers/$s1/skus?limit=1&after=$next"`, whose `next_cursor` is `null`.
- **Delete.** `$V request $R 204 DELETE /sellers/$s1/skus/$k`, then the same request with 404, and
  `edit 404 $s1 $k '{"price":1,"detail":null}'`. The list no longer has it.
- **Add again.** `sku 201 $s1 Cola EA` returns a new `id`.
- **Bad bodies.** `sku 422 $s1 Cola CASE`, `sku 422 $s1 Cola ea` and `sku 422 $s1 " " EA`.
- **Array body.** `$V request $R 422 POST /sellers/$s1/skus '["arr","EA",1,null]'`.
- **Bad query and ids.** `limit=0` and `limit=101` are 422. `after=x` and `/sellers/x/skus` are 400.
- **Proof.** `$V sql $R "SELECT id, sku_name, uom, price, detail, deleted_at FROM seller_skus WHERE seller_id = '$s1' ORDER BY id"`
  shows the deleted row with `deleted_at`, and one active `Cola EA`.
- **Deleted seller.** `$V request $R 204 DELETE /sellers/$s1`, then the list, `sku 404 $s1 Cola EA`,
  an edit and a delete are all 404. The rows are unchanged in the table.

## Races

`$V request` numbers its evidence files, so it cannot run in parallel. Use `curl` with the port that
`launch` printed.

- **Duplicate adds.** Send 10 identical `POST`s at once. Exactly one is 201 and nine are 409.
- **Add against seller deletion.** In many rounds, each on a new seller, send a `POST` and
  `DELETE /sellers/{id}` at once. The add is 201 with one row stored, or 404 with none. The list is
  404 afterwards. Both outcomes must occur, or the requests did not overlap.
  Start each request after a random delay of a few milliseconds: sent together, the add always won.

## Gotchas

- An invalid body is 422 even when the seller does not exist, as on the other endpoints.
- After an add that races the deletion, the row may be stored for a deleted seller. That is intended:
  no endpoint shows it.
