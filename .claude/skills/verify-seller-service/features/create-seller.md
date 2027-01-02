# Create a seller

A client registers a seller for a tenant and gets it back with an id and timestamps. Invalid input
is rejected with a message that names the field, and a name can be used once per tenant.

## Sub-features

- `create-ok` stores the seller, trims text and fills in `country`.
- `create-conflict` refuses a name that an active seller of the tenant has, ignoring case.
- `create-invalid` rejects bad bodies and stores nothing.

## How to get to it (user POV)

- `POST /sellers` with a JSON body.

## Driving it with verify

Preconditions: baseline.

- **Create.** `id=$(new 201 $T1 " ร้านสมชาย " | $V json id)`. The evidence file shows the name
  without the outer spaces, `"country":"TH"`, and equal `created_at` and `updated_at`.
- **Read back.** `$V request $R 200 GET /sellers/$id` shows the same object.
- **Same name, other case.** `new 201 $T1 Shop`, then `new 409 $T1 SHOP`. The error is
  `seller name already taken`.
- **Same name, other tenant.** `new 201 $T2 Shop`.
- **Blank name.** `new 422 $T1 " "`. The error contains `name: must be 1-200 characters`.
- **NUL character.** `new 422 $T1 'a\u0000b'`. The error contains
  `name: must not contain the NUL character`. Postgres cannot store it, so a 500 means that validation
  let it through.
- **Unknown field.** `$V request $R 422 POST /sellers "{\"tenant_id\":\"$T1\",\"name\":\"x\",\"email\":\"a\",$A}"`.
  The error names `email`.
- **Array body.** `$V request $R 422 POST /sellers "[\"$T1\",\"x\",\"021234567\",${A#*address\":}]"`. The
  values are valid and in field order. The error is `the body must be a JSON object, not an array`.
- **Array address.** `$V request $R 422 POST /sellers "{\"tenant_id\":\"$T1\",\"name\":\"x\",\"phone\":\"021234567\",\"address\":[\"1 Rd\",\"a\",\"b\",\"c\",\"10110\",\"TH\"]}"`.
  The error names `address`.
- **Malformed JSON.** `$V request $R 400 POST /sellers '{'`.
- **No body or content type.** `$V request $R 415 POST /sellers`.
- **Proof.** `$V sql $R "SELECT tenant_id, name, country, deleted_at FROM sellers ORDER BY id"` lists
  exactly the three sellers that answered 201.

## Gotchas

- Postgres `lower()` decides which names are equal. The `postgres:17` image folds `É` to `é`. A
  database created with the `C` locale folds ASCII only.
