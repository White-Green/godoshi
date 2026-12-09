variable "admin_email" {
  description = "Administrator email address used by the Worker's ADMIN_EMAIL setting."
  type        = string
  sensitive   = true
  nullable    = false

  validation {
    condition     = trimspace(var.admin_email) != ""
    error_message = "Provide the administrator's email address."
  }
}

resource "cloudflare_zero_trust_access_policy" "admin" {
  account_id = local.cloudflare_account_id
  name       = "godoshi-admin-email"
  decision   = "allow"

  include = [{
    email = {
      email = trimspace(var.admin_email)
    }
  }]
}

resource "cloudflare_zero_trust_access_application" "admin" {
  account_id       = local.cloudflare_account_id
  name             = "godoshi-admin"
  type             = "self_hosted"
  domain           = "${cloudflare_workers_custom_domain.worker.hostname}/admin"
  session_duration = "24h"

  policies = [{
    id         = cloudflare_zero_trust_access_policy.admin.id
    precedence = 1
  }]
}

output "cloudflare_access_aud" {
  description = "Audience tag for the godoshi-worker CLOUDFLARE_ACCESS_AUD setting."
  value       = cloudflare_zero_trust_access_application.admin.aud
}
