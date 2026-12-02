# Customer-controlled read-only access

## Runtime boundaries

PTU Reservation Monitor runs locally with the identity already signed in to
Azure CLI. It sends authenticated GET requests only to an allowlist on
`https://management.azure.com`, rejects redirects, and validates pagination
URLs against the selected scopes before acquiring a token. Public Azure is
the supported cloud.

It does not change resources or RBAC, retrieve keys, purchase or modify
reservations, register providers, run inference, or access prompts,
completions, Microsoft Graph, or customer files in Azure. It does not read
Cost Management bills. There is no managed identity, hosted server, Blob
backend, installer, or Azure deployment workflow.

Collection, report generation, and snapshot deletion do change local files.
The application does not send snapshots or reports to a third-party service.
Normal Azure CLI authentication and ARM calls still use Azure services.

## Operations and permissions

All resource API operations below are GET. Resource paths are relative to
`https://management.azure.com`.

| Purpose | Endpoint | Required operation |
| --- | --- | --- |
| Select subscriptions | Azure CLI `account show` and `account list --all` cache; login/discovery can read subscription metadata | `Microsoft.Resources/subscriptions/read` |
| List accounts in a subscription | `/subscriptions/{id}/providers/Microsoft.CognitiveServices/accounts` | `Microsoft.CognitiveServices/accounts/read` |
| List accounts in one group | `/subscriptions/{id}/resourceGroups/{group}/providers/Microsoft.CognitiveServices/accounts` | `Microsoft.CognitiveServices/accounts/read` |
| Read exactly one account | `/subscriptions/{id}/resourceGroups/{group}/providers/Microsoft.CognitiveServices/accounts/{account}` | `Microsoft.CognitiveServices/accounts/read` |
| List provisioned deployments | `{accountResourceId}/deployments` | `Microsoft.CognitiveServices/accounts/deployments/read` |
| Read deployment utilization | `{accountResourceId}/providers/Microsoft.Insights/metrics`, filtered to inventoried deployments | `Microsoft.Insights/metrics/read` |
| Discover visible reservation orders | `/providers/Microsoft.Capacity/reservationOrders` | `Microsoft.Capacity/reservationOrders/read` |
| Read reservations in an order | `/providers/Microsoft.Capacity/reservationOrders/{order}/reservations` | `Microsoft.Capacity/reservationOrders/reservations/read` |

`az account get-access-token` obtains an ARM token through the existing login.
The token's audience grants no permissions by itself; Azure authorizes each
request independently. No Azure OpenAI API key is needed.

The [inventory role](../permissions/ptu-inventory-reader.json) contains only
the three account/deployment/metrics reads above, with no wildcard or
data-plane access. The separate
[subscription metadata role](../permissions/ptu-subscription-reader.json)
can support Azure CLI discovery where necessary without granting
subscription-wide account inventory.

## Administrator-approved setup

An authorized customer administrator performs role creation and assignment
separately. The CLI never provisions an identity or permissions.

1. Choose a dedicated identity and review its direct, inherited, group, and
   billing permissions. Adding a reader role does not remove existing
   Owner/Contributor privileges.
2. Replace `<subscription-id>` in the role templates with the approved UUID.
   Have an administrator create the roles using Azure IAM or approved role
   administration tooling. `AssignableScopes` only defines where a role is
   available; it does not assign access.
3. Assign inventory access at the approved account, resource group, or
   subscription. Account-level access requires `--resource-group` and
   `--account`; group-level access requires `--resource-group`. The CLI uses
   scoped APIs rather than silently broadening discovery.
4. If needed, assign the separate subscription metadata role for Azure CLI
   discovery. Do not solve discovery failures by granting Contributor.
5. Begin with `--inventory-only`. For coverage, separately approve reservation
   read access for the required orders.

Reservation authorization is separate from inventory subscription permissions.
An order-scoped **Reservations Reader** assignment or equivalent approved
reservation read role may be needed. Subscription Reader alone does not grant
reservation-order access. Explicit `--reservation-order` UUIDs avoid
tenant-wide order discovery but still require permission to list reservations
inside each selected order. A billing administrator may need to coordinate
these assignments according to the customer's reservation agreement.

Without explicit order IDs or inventory-only mode, non-interactive collection
discovers all orders visible to the identity. Selected inventory subscriptions
do not restrict this discovery. The interactive guide shows discovered orders
and requires approval; discovery errors require explicit approval for an
inventory-only fallback or cancellation. No visible orders in the guide
preserves unknown coverage.

For a separate local Azure CLI profile:

```bash
export AZURE_CONFIG_DIR="$HOME/.azure-ptu-reader"
az login --tenant <tenant-id>
ptu analyze --subscription <subscription-id> --inventory-only
```

PowerShell:

```powershell
$env:AZURE_CONFIG_DIR = "$HOME\.azure-ptu-reader"
az login --tenant <tenant-id>
.\ptu.exe analyze --subscription <subscription-id> --inventory-only
```

## Utilization, partial results, and customer data

Utilization collection is automatic, including in inventory-only mode, for the
preceding seven days of `AzureOpenAIProvisionedManagedUtilizationV2`. It saves
hourly trends and period average/maximum when available. It is bounded to 500
deployments, four concurrent accounts, and a separate collection budget.
Unsupported, missing, denied, or uncollected data has explicit unavailable
states and does not invalidate reservation coverage. No observations are not
proof of idle capacity. Consumption estimates use current capacity and are
not historical capacity reconstruction, PTU-hours, or billed usage.

`analyze` preserves qualified partial reports when possible and exits nonzero
for unexpected collection errors. Intentionally skipping reservations keeps
coverage unknown but is not itself a failure. `collect` preserves its
compatibility behavior: successful persistence can return zero despite partial
collection; inspect diagnostics. Optional pricing is local modeling only.

Normalized snapshots include tenant, subscription, resource and deployment
identifiers, dates, capacities, model metadata, reservations, metrics, and
diagnostics. Retained raw responses and HTTP error response bodies are
excluded from HTML/text reports, but names and scopes remain sensitive.
`--retain-raw` explicitly retains raw response payloads in the database and
full snapshot exports. Restrict local access and sharing, use device
encryption as required, and remove customer outputs according to policy.

## Live customer acceptance checklist

Perform these checks only with a customer-approved identity and scope:

1. Confirm the downloaded binary's checksum and `ptu --version`; verify
   `az version` and the selected tenant through `az account show`.
2. Run an inventory-only analysis in a narrow approved subscription/group/account.
   Confirm the snapshot and HTML paths, expected deployments, and unknown
   reservation coverage.
3. With separately approved order read permissions, run analysis using explicit
   reservation-order UUIDs. Check counts, matching scopes, coverage evidence,
   diagnostics, and any qualified recommendations with the customer.
4. Open and print the HTML report; check readable page layout and no external
   asset requirement. Review estimates only if pricing was explicitly enabled.
5. In a separate terminal without Azure CLI on PATH or an active login, regenerate
   the exact saved snapshot with `report --snapshot <uuid> --html offline.html`.
   Compare snapshot IDs and coverage, then export JSON and CSV.
6. Confirm data-handling requirements and clean up approved test outputs. A
   successful offline or mock test does not establish live Azure permissions.
