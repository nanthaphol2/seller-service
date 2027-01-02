# Users of a seller

A client records which users belong to a seller, pages through them in `user_id` order, and removes
them. A user can be in many sellers, but only once in each.

## Sub-features

- `users-add` stores the user, and refuses one that the seller already has.
- `users-list` returns every user of that seller once across pages.
- `users-remove` deletes the row, and the user can be added again.
- `users-invalid` rejects bad bodies, ids and query values, and stores nothing.
- `users-deleted-seller` answers 404 on all three endpoints and keeps the rows.

## How to get to it (user POV)

- `GET /sellers/{id}/users`, with optional `limit` (1-100, default 50) and `after` (a `user_id`).
- `POST /sellers/{id}/users` with `{"user_id": "..."}`.
- `DELETE /sellers/{id}/users/{user_id}`

## Driving it with verify

Preconditions: baseline, on a run with no other sellers. Create two sellers and set these variables:

```bash
s1=$(new 201 $T1 One | $V json id)
s2=$(new 201 $T1 Two | $V json id)
U=0193b3a4-7c00-7000-8000-00000000000           # append a, b or c
add() { $V request $R "$1" POST "/sellers/$2/users" "{\"user_id\":\"$3\"}"; }  # status seller user
```

- **No users yet.** `$V request $R 200 GET /sellers/$s1/users` returns
  `{"items":[],"next_cursor":null}`.
- **Add.** `for u in c a b; do add 201 $s1 $U$u; done`. Each body has only `user_id` and `created_at`.
- **Duplicate.** `add 409 $s1 ${U}a`. The error is `user already in seller`.
- **Same user, other seller.** `add 201 $s2 ${U}a`.
- **First page.** `next=$($V request $R 200 GET "/sellers/$s1/users?limit=2" | $V json next_cursor)`.
  The items are `${U}a` and `${U}b`, and `next_cursor` is `${U}b`.
- **Last page.** `$V request $R 200 GET "/sellers/$s1/users?limit=2&after=$next"`. The only item is
  `${U}c`, and `next_cursor` is `null`.
- **Remove.** `$V request $R 204 DELETE /sellers/$s1/users/${U}a`, then the same request with 404.
  `$V request $R 200 GET /sellers/$s2/users` still contains `${U}a`.
- **Add again.** `add 201 $s1 ${U}a`.
- **Bad bodies.** `add 422 $s1 x`, `add 422 $s1 00000000-0000-0000-0000-000000000000`, and
  `$V request $R 422 POST /sellers/$s1/users "{\"user_id\":\"${U}d\",\"role\":\"x\"}"`.
- **Array body.** `$V request $R 422 POST /sellers/$s1/users "[\"${U}d\"]"`.
- **Bad limit.** `$V request $R 422 GET "/sellers/$s1/users?limit=0"`, and the same with `limit=101`.
- **Bad UUIDs.** `$V request $R 400 GET "/sellers/$s1/users?after=x"`,
  `$V request $R 400 GET /sellers/x/users`, `add 400 x ${U}a`, and
  `$V request $R 400 DELETE /sellers/$s1/users/x`.
- **Unknown seller.** With `none=0193b3a4-7c00-7000-8000-0000000000ff`:
  `$V request $R 404 GET /sellers/$none/users`, `add 404 $none ${U}a`, and
  `$V request $R 404 DELETE /sellers/$none/users/${U}a`.
- **Deleted seller.** `$V request $R 204 DELETE /sellers/$s1`, then
  `$V request $R 404 GET /sellers/$s1/users`, `add 404 $s1 ${U}a`, `add 404 $s1 ${U}d`, and
  `$V request $R 404 DELETE /sellers/$s1/users/${U}a`.
- **Proof.** `$V sql $R "SELECT s.name, s.deleted_at, su.user_id FROM seller_users su JOIN sellers s ON s.id = su.seller_id ORDER BY s.id, su.user_id"`
  shows `a`, `b` and `c` for the deleted `One`, and `a` for `Two`.

## Gotchas

- `add 404 $s1 ${U}a` after the deletion must not be 409, although the row is still stored.
- The service accepts any `user_id` that is not all zeros. It does not ask user-service whether the
  user exists or which tenant the user is in.
- The all-zero UUID is 422 in a body and 400 in a path.
