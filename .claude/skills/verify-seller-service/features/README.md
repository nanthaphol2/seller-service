# seller-service verification map

The maintained source for verifying what clients of the API can observe. Read this first, then use
the matching feature file as the recipe. When the API changes, change the map in the same commit.

## Baseline preconditions

- A run launched by you: `$V launch <run>`, and `$V doctor <run>` is all `ok`.
- The database is empty at launch. Each recipe creates the sellers it needs.
- These shell variables, which every recipe uses:

```bash
V=.claude/skills/verify-seller-service/scripts/verify
R=create-1                                      # your run name
T1=0193b3a4-7c00-7000-8000-000000000001         # tenant ids are free-form UUIDs, no tenant table
T2=0193b3a4-7c00-7000-8000-000000000002
A='"phone":"+66 81-234-5678","address":{"address_line":"99/1 ถ.สุขุมวิท","sub_district":"คลองเตยเหนือ","district":"วัฒนา","province":"กรุงเทพมหานคร","postal_code":"10110"}'
new() { $V request $R "$1" POST /sellers "{\"tenant_id\":\"$2\",\"name\":\"$3\",$A}"; }  # status tenant name
```

## Driving conventions

- Recipes in one run share the database. Use a new run, or names no other recipe used.
- `$V request` exits 1 when the status is not the expected one. Do not change the expected status to
  make a recipe pass. Report the mismatch.
- Every error body is `{"error": "..."}`.

## Proof and skip reporting

- Name the run and the evidence files, for example `target/verify/create-1/001-POST.http`.
- Report a recipe you could not run with the command you tried and what blocked it.
- One passing recipe does not cover another entry point.

## Features

- [Create a seller](create-seller.md): `POST /sellers`, validation, name conflicts.
- [Read and list sellers](read-and-list.md): `GET /sellers/{id}`, `GET /sellers`, pagination.
- [Update a seller](update-seller.md): `PUT /sellers/{id}`.
- [Delete a seller](delete-seller.md): `DELETE /sellers/{id}`, soft delete, name reuse.
- [Users of a seller](seller-users.md): `/sellers/{id}/users`, list, add and remove, pagination.
- [SKUs of a seller](seller-skus.md): `/sellers/{id}/skus`, list, add, edit and soft delete, races.
- [Start and stop the service](start-and-stop.md): configuration, migrations, Docker, shutdown.

Requests that race each other are covered by the `verify-seller-consistency` skill
for the `sellers` table, and by the recipe above for SKUs.
