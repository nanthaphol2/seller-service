------------------------------ MODULE Sellers ------------------------------
(* Concurrent requests against the `sellers` table.                          *)
(*                                                                           *)
(* Every repository method in src/repo/postgres.rs runs ONE autocommitted    *)
(* SQL statement, so each action below is one step: Postgres re-checks the   *)
(* WHERE clause after a row lock wait, and the unique index makes competing  *)
(* writers of one name wait for each other. Requests interleave only         *)
(* between statements.                                                       *)
(*                                                                           *)
(* Variant = "Current" is the code as it is. Every other variant breaks one  *)
(* thing on purpose, to show that the matching rule can fail.                *)
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
    Ids,        \* seller ids; Nat order stands for UUID order
    Tenants,
    Names,      \* names after lower(): two spellings of one name are one element
    PageSizes,  \* values of `limit`
    Requests,   \* requests in flight (used only by the two-statement variants)
    Variant

Variants == {"Current", "NameCheckInApp", "IndexCoversDeleted", "FindThenUpdate", "OffsetPaging"}
ASSUME Variant \in Variants

VARIABLES
    rows,       \* the sellers table
    lastStatus, \* [code, holders]: last write's HTTP status, and who really held the name
    buried,     \* ghost: each row as it was when DELETE answered 204
    walk,       \* one client paging through GET /sellers
    pending     \* requests between two statements; always idle in "Current"

vars == <<rows, lastStatus, buried, walk, pending>>

Free == [state |-> "free"]
Row(state, tenant, name) == [state |-> state, tenant |-> tenant, name |-> name]
Idle == [op |-> "idle"]
NotStarted == [phase |-> "idle"]
AnyTenant == "any"   \* GET /sellers without tenant_id

Active(id) == rows[id].state = "active"

(* Other active sellers of `tenant` called `name`. *)
Holders(id, tenant, name) ==
    {other \in Ids \ {id} : Active(other) /\ rows[other].tenant = tenant /\ rows[other].name = name}

(* What the unique index sellers_name_active_uq rejects (migrations/0001_init.sql). *)
IndexConflict(id, tenant, name) ==
    CASE Variant = "NameCheckInApp" -> FALSE   \* index dropped
      [] Variant = "IndexCoversDeleted" ->     \* index without WHERE deleted_at IS NULL
            \E other \in Ids \ {id} : /\ rows[other].state # "free"
                                      /\ rows[other].tenant = tenant
                                      /\ rows[other].name = name
      [] OTHER -> Holders(id, tenant, name) # {}

Init ==
    /\ rows = [id \in Ids |-> Free]
    /\ lastStatus = [code |-> 0, holders |-> {}]
    /\ buried = [id \in Ids |-> Free]
    /\ walk = NotStarted
    /\ pending = [r \in Requests |-> Idle]

Answer(code, holders) == lastStatus' = [code |-> code, holders |-> holders]

----------------------------------------------------------------------------
(* Statements *)

(* PgSellerRepository::create. Any unused id may be next: ids are generated  *)
(* before the INSERT commits, so commit order is not id order.               *)
InsertStatement(id, tenant, name) ==
    /\ rows[id] = Free
    /\ IF IndexConflict(id, tenant, name)
       THEN /\ Answer(409, Holders(id, tenant, name))
            /\ UNCHANGED rows
       ELSE /\ Answer(201, {})
            /\ rows' = [rows EXCEPT ![id] = Row("active", tenant, name)]
    /\ UNCHANGED <<buried, walk>>

(* PgSellerRepository::update. `guarded` is its `AND deleted_at IS NULL`.    *)
UpdateStatement(id, name, guarded) ==
    /\ IF rows[id].state = "free" \/ (guarded /\ ~Active(id))
       THEN Answer(404, {}) /\ UNCHANGED rows
       ELSE IF Active(id) /\ IndexConflict(id, rows[id].tenant, name)
       THEN Answer(409, Holders(id, rows[id].tenant, name)) /\ UNCHANGED rows
       ELSE Answer(200, {}) /\ rows' = [rows EXCEPT ![id].name = name]
    /\ UNCHANGED <<buried, walk>>

----------------------------------------------------------------------------
(* Requests *)

PostSeller ==
    /\ Variant # "NameCheckInApp"
    /\ \E id \in Ids, tenant \in Tenants, name \in Names : InsertStatement(id, tenant, name)
    /\ UNCHANGED pending

PutSeller ==
    /\ Variant # "FindThenUpdate"
    /\ \E id \in Ids, name \in Names : UpdateStatement(id, name, TRUE)
    /\ UNCHANGED pending

(* PgSellerRepository::soft_delete *)
DeleteSeller ==
    /\ \E id \in Ids :
        IF Active(id)
        THEN /\ rows' = [rows EXCEPT ![id].state = "deleted"]
             /\ buried' = [buried EXCEPT ![id] = rows'[id]]
             /\ Answer(204, {})
        ELSE Answer(404, {}) /\ UNCHANGED <<rows, buried>>
    \* Only sellers that stay active during the whole walk are owed to the client.
    /\ walk' = IF walk.phase = "idle" THEN walk
               ELSE [walk EXCEPT !.owed = {id \in @ : rows'[id].state = "active"}]
    /\ UNCHANGED pending

----------------------------------------------------------------------------
(* GET /sellers, page after page: list_sellers (src/routes.rs) and           *)
(* PgSellerRepository::list                                                  *)

Listed(tenant) == {id \in Ids : Active(id) /\ tenant \in {AnyTenant, rows[id].tenant}}

RECURSIVE Ascending(_)
Ascending(set) ==
    IF set = {} THEN <<>>
    ELSE LET least == CHOOSE x \in set : \A y \in set : x <= y
         IN <<least>> \o Ascending(set \ {least})

(* One page. The handler asks for limit + 1 rows and drops the extra one.    *)
FetchPage(tenant, cursor, seen, owed) ==
    \E limit \in PageSizes :
        LET matching == IF Variant = "OffsetPaging"
                        THEN LET all == Ascending(Listed(tenant))
                             IN SubSeq(all, Len(seen) + 1, Len(all))
                        ELSE Ascending({id \in Listed(tenant) : id > cursor})
            more == Len(matching) > limit
            items == IF more THEN SubSeq(matching, 1, limit) ELSE matching
        IN walk' = [phase  |-> IF more THEN "paging" ELSE "done",
                    tenant |-> tenant,
                    cursor |-> IF more THEN items[Len(items)] ELSE cursor,
                    seen   |-> seen \o items,
                    owed   |-> owed]

FirstPage ==
    /\ walk.phase = "idle"
    /\ \E tenant \in Tenants \cup {AnyTenant} : FetchPage(tenant, 0, <<>>, Listed(tenant))
    /\ UNCHANGED <<rows, lastStatus, buried, pending>>

NextPage ==
    /\ walk.phase = "paging"
    /\ FetchPage(walk.tenant, walk.cursor, walk.seen, walk.owed)
    /\ UNCHANGED <<rows, lastStatus, buried, pending>>

----------------------------------------------------------------------------
(* Two-statement versions of the writes. Not in the code: these are the      *)
(* refactors that the rules must catch.                                      *)

CheckNameThenInsert ==
    /\ Variant = "NameCheckInApp"
    /\ \E r \in Requests :
        \/ /\ pending[r] = Idle
           /\ \E id \in Ids, tenant \in Tenants, name \in Names :
                /\ rows[id] = Free
                /\ id \notin {pending[busy].id : busy \in {q \in Requests : pending[q] # Idle}}
                /\ Holders(id, tenant, name) = {}
                /\ pending' = [pending EXCEPT ![r] =
                        [op |-> "insert", id |-> id, tenant |-> tenant, name |-> name]]
           /\ UNCHANGED <<rows, lastStatus, buried, walk>>
        \/ /\ pending[r] # Idle
           /\ InsertStatement(pending[r].id, pending[r].tenant, pending[r].name)
           /\ pending' = [pending EXCEPT ![r] = Idle]

FindThenUpdateById ==
    /\ Variant = "FindThenUpdate"
    /\ \E r \in Requests :
        \/ /\ pending[r] = Idle
           /\ \E id \in Ids, name \in Names :
                /\ Active(id)
                /\ pending' = [pending EXCEPT ![r] = [op |-> "update", id |-> id, name |-> name]]
           /\ UNCHANGED <<rows, lastStatus, buried, walk>>
        \/ /\ pending[r] # Idle
           /\ UpdateStatement(pending[r].id, pending[r].name, FALSE)
           /\ pending' = [pending EXCEPT ![r] = Idle]

Next ==
    \/ PostSeller
    \/ PutSeller
    \/ DeleteSeller
    \/ FirstPage
    \/ NextPage
    \/ CheckNameThenInsert
    \/ FindThenUpdateById

Spec == Init /\ [][Next]_vars

----------------------------------------------------------------------------
(* Rules *)

(* Two active sellers of one tenant never share a name. *)
ActiveNamesUnique == \A id \in Ids : Active(id) => Holders(id, rows[id].tenant, rows[id].name) = {}

(* A 409 is only answered while another active seller of the tenant has the name. *)
ConflictIsReal == lastStatus.code = 409 => lastStatus.holders # {}

(* Once DELETE answered 204, no request changes or revives the seller. *)
DeletedIsFinal == \A id \in Ids : buried[id] # Free => rows[id] = buried[id]

(* A finished walk contains every matching seller that was active from first to last page. *)
WalkMissesNothing ==
    walk.phase = "done" => \A id \in walk.owed : \E i \in DOMAIN walk.seen : walk.seen[i] = id

(* A walk never returns the same seller twice. *)
WalkNeverRepeats ==
    walk.phase # "idle" =>
        \A i, j \in DOMAIN walk.seen : i # j => walk.seen[i] # walk.seen[j]
=============================================================================
