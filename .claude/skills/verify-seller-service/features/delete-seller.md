# Delete a seller

A client deletes a seller. It disappears from every endpoint and its name becomes free, while the
row stays in the database.

## Sub-features

- `delete-hides` makes the seller a 404 everywhere and drops it from lists.
- `delete-frees-name` lets the tenant use the name again.
- `delete-keeps-row` sets `deleted_at` instead of removing the row.

## How to get to it (user POV)

- `DELETE /sellers/{id}`

## Driving it with verify

Preconditions: baseline. `id=$(new 201 $T1 Shop | $V json id)`.

- **Delete.** `$V request $R 204 DELETE /sellers/$id`. The body is empty.
- **Gone for reads.** `$V request $R 404 GET /sellers/$id`.
- **Gone for writes.** `$V request $R 404 PUT /sellers/$id "{\"name\":\"Shop\",$A}"` and
  `$V request $R 404 DELETE /sellers/$id`.
- **Gone from the list.** `$V request $R 200 GET "/sellers?tenant_id=$T1"` does not contain `$id`.
- **Name is free.** `new 201 $T1 shop` returns a new id.
- **Proof.** `$V sql $R "SELECT id, name, deleted_at, updated_at FROM sellers ORDER BY id"` shows the
  old row with `deleted_at` equal to `updated_at`, and the new row with no `deleted_at`.

## Gotchas

- A 404 alone does not prove a soft delete. Only the row does.
- `deleted_at` differing from `updated_at` means that something changed the row after its deletion.
