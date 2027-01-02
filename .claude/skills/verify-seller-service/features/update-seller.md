# Update a seller

A client replaces a seller's name, phone and address. The tenant and creation time never change.

## Sub-features

- `update-ok` replaces all editable fields and moves `updated_at` forward.
- `update-tenant` refuses to move a seller to another tenant.
- `update-conflict` refuses a name that another active seller of the tenant has.

## How to get to it (user POV)

- `PUT /sellers/{id}` with the body of `POST /sellers` without `tenant_id`.

## Driving it with verify

Preconditions: baseline. `new 201 $T1 Taken; id=$(new 201 $T1 Mine | $V json id)`.

- **Replace.** `$V request $R 200 PUT /sellers/$id "{\"name\":\"New\",$A}"`. The name is `New`,
  `tenant_id` and `created_at` are unchanged, and `updated_at` is later.
- **Own name in another case.** `$V request $R 200 PUT /sellers/$id "{\"name\":\"NEW\",$A}"`.
- **Taken name.** `$V request $R 409 PUT /sellers/$id "{\"name\":\"taken\",$A}"`.
- **Tenant change.** `$V request $R 422 PUT /sellers/$id "{\"tenant_id\":\"$T2\",\"name\":\"NEW\",$A}"`.
  The error names `tenant_id`.
- **Missing field.** `$V request $R 422 PUT /sellers/$id '{"name":"NEW"}'`.
- **Array body.** `$V request $R 422 PUT /sellers/$id "[\"x\",\"021234567\",${A#*address\":}]"`.
- **Array address.** `$V request $R 422 PUT /sellers/$id '{"name":"x","phone":"021234567","address":["1 Rd","a","b","c","10110","TH"]}'`.
  The error names `address`.
- **Unknown id.** `$V request $R 404 PUT /sellers/0193b3a4-7c00-7000-8000-0000000000ff "{\"name\":\"x\",$A}"`.
- **Proof.** `$V request $R 200 GET /sellers/$id` still shows `NEW` after the rejected requests, and
  `$V sql $R "SELECT name, tenant_id, updated_at > created_at AS updated FROM sellers ORDER BY id"`
  agrees.

## Gotchas

- `PUT` replaces everything. A body without `country` resets it to `TH`.
- There is no version check, so of two simultaneous updates the last one wins. That is the design.
