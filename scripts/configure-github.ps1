param(
    [string]$Repo = "LOYINuts/blm-rs"
)

$ErrorActionPreference = "Stop"

gh auth status *> $null
if ($LASTEXITCODE -ne 0) {
    throw "GitHub CLI is not authenticated. Run 'gh auth login' first."
}

$payload = @{
    name        = "Protect main"
    target      = "branch"
    enforcement = "active"
    conditions  = @{
        ref_name = @{
            include = @("~DEFAULT_BRANCH")
            exclude = @()
        }
    }
    rules = @(
        @{ type = "deletion" },
        @{ type = "non_fast_forward" },
        @{ type = "required_linear_history" },
        @{
            type       = "pull_request"
            parameters = @{
                required_approving_review_count   = 0
                dismiss_stale_reviews_on_push     = $true
                require_code_owner_review         = $false
                require_last_push_approval        = $false
                required_review_thread_resolution = $true
                allowed_merge_methods             = @("squash", "rebase")
            }
        },
        @{
            type       = "required_status_checks"
            parameters = @{
                strict_required_status_checks_policy = $true
                do_not_enforce_on_create             = $false
                required_status_checks               = @(
                    @{ context = "Build & Test (Windows GNU)" },
                    @{ context = "Build & Test (Linux x64)" },
                    @{ context = "Build & Test (macOS Apple Silicon)" },
                    @{ context = "Security Audit" },
                    @{ context = "Commit Messages" }
                )
            }
        }
    )
}

$existingJson = gh api "repos/$Repo/rulesets"
if ($LASTEXITCODE -ne 0) {
    throw "Failed to list repository rulesets for $Repo."
}
$existing = @($existingJson | ConvertFrom-Json)
$match = $existing | Where-Object { $_.name -eq $payload.name } | Select-Object -First 1
$body = $payload | ConvertTo-Json -Depth 20

if ($match) {
    $body | gh api --method PUT "repos/$Repo/rulesets/$($match.id)" --input -
} else {
    $body | gh api --method POST "repos/$Repo/rulesets" --input -
}
if ($LASTEXITCODE -ne 0) {
    throw "Failed to apply branch protection ruleset."
}

gh api --method PATCH "repos/$Repo" `
    -F allow_merge_commit=false `
    -F allow_rebase_merge=true `
    -F allow_squash_merge=true `
    -F allow_auto_merge=true `
    -F delete_branch_on_merge=true `
    -F allow_update_branch=true | Out-Null
if ($LASTEXITCODE -ne 0) {
    throw "Failed to update repository merge settings."
}

Write-Host "Protected main and configured squash-merge workflow for $Repo."
