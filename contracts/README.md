# Contracts

Machine-readable contracts the server keeps for its clients. Both are generated, never edited by
hand.

| File | What it is | Who writes it |
|---|---|---|
| `agent-tools.schema.json` | JSON schema of every MCP tool answer (R19, R22) | hand-kept, checked by `crates/symmedia/src/contract.rs` |
| `api-v1.openapi.json` | OpenAPI 3.1 document of every `/api/v1` route: method, path parameters, required right, error answers and a response schema for the routes the Apple app decodes | `make update-api-contract` |

## `/api/v1` contract

The paths come from `access::ROUTES` (`crates/symmedia/src/access.rs`), so a route that the server
authorizes but that is missing here cannot happen: adding a route and forgetting the document
fails `make check` with `contracts/api-v1.openapi.json is stale`.

The response schemas of the routes in `docs/04a-daten-und-vertraege.md` section 2 are inferred
from the golden answers in `apple/Tests/SymmediaKitTests/Fixtures/golden/`, which the same test
records from the in-process test server (no network). Those files are the shared artifact with
the Apple package: `SymmediaKitTests` decodes each of them with the app's own decoder.

Regenerate after any route, DTO or handler change:

    make update-api-contract

The contract is version 1 and only grows: fields are added, never renamed or removed. A break
needs a new version, not an edit of these files.
