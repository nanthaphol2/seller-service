# Read and list sellers

A client reads one seller by id, or pages through active sellers in id order, optionally of one
tenant.

## Sub-features

- `read-one` returns a seller, or 404.
- `list-filter` returns only the requested tenant's sellers.
- `list-pages` returns every matching seller once across pages.
- `list-invalid` rejects bad query values.

## How to get to it (user POV)

- `GET /sellers/{id}`
- `GET /sellers`, with optional `tenant_id`, `limit` (1-100, default 50) and `after`.

## Driving it with verify

Preconditions: baseline, on a run with no other sellers. Create four:
`for n in a b c; do new 201 $T1 $n; done; new 201 $T2 other`.

- **First page.** `next=$($V request $R 200 GET "/sellers?tenant_id=$T1&limit=2" | $V json next_cursor)`.
  The items are `a` and `b`, and `next_cursor` is the id of `b`.
- **Last page.** `$V request $R 200 GET "/sellers?tenant_id=$T1&limit=2&after=$next"`. The only item
  is `c`, and `next_cursor` is `null`.
- **All tenants.** `$V request $R 200 GET /sellers` returns all four.
- **Read one.** `$V request $R 200 GET /sellers/$next` returns `b`.
- **Unknown id.** `$V request $R 404 GET /sellers/0193b3a4-7c00-7000-8000-0000000000ff`.
- **Malformed id.** `$V request $R 400 GET /sellers/not-a-uuid`.
- **Bad limit.** `$V request $R 422 GET "/sellers?limit=0"`, and the same with `limit=101`.
- **Bad UUIDs.** `$V request $R 400 GET "/sellers?after=x"`, and the same with `tenant_id=x`.
- **Proof.** The evidence files of both pages, with the cursor of the first in the URL of the second.

## Gotchas

- Quote URLs that contain `&`.
- `limit=-1` is 400 (not a number the query accepts), while `limit=0` is 422 (out of range).
- An unknown query parameter is ignored, so a misspelled `tenant_id` lists every tenant.
