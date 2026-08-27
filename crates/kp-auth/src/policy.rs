//! Staff vs. customer policy pipelines.
//!
//! One front door (the auth router in ecom-http) routes every identity
//! interaction through one of two policies. The policies decide:
//!
//! - whether MFA is required before a session is issued,
//! - token TTLs,
//! - which operations require step-up ("sudo mode"),
//! - password policy strictness.
//!
//! This is the "unite into 1 crate that redirects to different systems"
//! design: shared machinery, divergent enforcement.

/// User role for policy resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UserRole {
    /// Full administrative access.
    Admin,
    /// Operational access (fulfilment, refunds).
    Manager,
    /// Read-only staff access.
    Viewer,
    /// Standard customer account.
    Customer,
}

impl std::fmt::Display for UserRole {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Admin => write!(f, "admin"),
            Self::Manager => write!(f, "manager"),
            Self::Viewer => write!(f, "viewer"),
            Self::Customer => write!(f, "customer"),
        }
    }
}

impl std::str::FromStr for UserRole {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "admin" => Ok(Self::Admin),
            "manager" => Ok(Self::Manager),
            "viewer" => Ok(Self::Viewer),
            "customer" => Ok(Self::Customer),
            other => Err(format!("unknown role: {other}")),
        }
    }
}

/// Whether staff MFA enforcement is enabled.
///
/// Defaults to enabled. Set `STAFF_MFA_REQUIRED=false` only during a
/// controlled migration or recovery window; MFA enrollment and verification
/// remain available regardless of this setting.
#[must_use]
pub fn staff_mfa_required() -> bool {
    std::env::var("STAFF_MFA_REQUIRED")
        .map(|value| {
            !matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "0" | "false" | "no" | "off"
            )
        })
        .unwrap_or(true)
}

/// Which pipeline a user flows through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyKind {
    /// staff: admin / manager — mandatory MFA, step-up for dangerous ops
    Staff,
    /// customer / viewer — password-first, MFA optional, no step-up
    Customer,
}

impl PolicyKind {
    /// Classify a role into its pipeline.
    #[must_use]
    pub fn for_role(role: UserRole) -> Self {
        match role {
            UserRole::Admin | UserRole::Manager => Self::Staff,
            // UserRole is non_exhaustive; unknown future roles get the
            // lower-trust customer pipeline.
            _ => Self::Customer,
        }
    }
}

/// Static policy decisions for a pipeline.
#[derive(Debug, Clone)]
pub struct AuthPolicy {
    pub kind: PolicyKind,
    /// MFA must be completed before any session token is issued.
    pub mfa_required: bool,
    /// A passkey must be enrolled within this many days of the first staff
    /// login (staff pipeline only; `None` = not required).
    pub passkey_grace_days: Option<i64>,
    /// Access-token TTL seconds.
    pub access_ttl_secs: i64,
    /// Refresh-token TTL seconds.
    pub refresh_ttl_secs: i64,
    /// Operations that require recent step-up elevation.
    pub step_up_operations: &'static [&'static str],
}

/// Operations that may require step-up elevation.
pub const OP_ISSUE_REFUND: &str = "refunds:issue";
pub const OP_GDPR_ERASURE: &str = "gdpr:erasure";
pub const OP_API_KEY_CREATE: &str = "api-keys:create";
pub const OP_FEATURE_TOGGLE: &str = "features:toggle";
pub const OP_WORKER_TRIGGER: &str = "workers:trigger";

/// The staff pipeline: hardened.
///
/// `mfa_required: true` — admin/manager accounts MUST have a second factor.
/// (Grace note: operators should enroll TOTP BEFORE deploying this change;
/// the login gate will otherwise reject password-only staff logins.)
pub const STAFF_POLICY: AuthPolicy = AuthPolicy {
    kind: PolicyKind::Staff,
    mfa_required: true,
    passkey_grace_days: Some(30),
    access_ttl_secs: crate::tokens::ACCESS_TOKEN_TTL_SECS,
    refresh_ttl_secs: crate::tokens::REFRESH_TOKEN_TTL_SECS,
    step_up_operations: &[
        OP_ISSUE_REFUND,
        OP_GDPR_ERASURE,
        OP_API_KEY_CREATE,
        OP_FEATURE_TOGGLE,
        OP_WORKER_TRIGGER,
    ],
};

/// Staff policy used during a controlled MFA enforcement pause.
const STAFF_POLICY_NO_MFA: AuthPolicy = AuthPolicy {
    kind: PolicyKind::Staff,
    mfa_required: false,
    passkey_grace_days: None,
    access_ttl_secs: crate::tokens::ACCESS_TOKEN_TTL_SECS,
    refresh_ttl_secs: crate::tokens::REFRESH_TOKEN_TTL_SECS,
    step_up_operations: &[
        OP_ISSUE_REFUND,
        OP_GDPR_ERASURE,
        OP_API_KEY_CREATE,
        OP_FEATURE_TOGGLE,
        OP_WORKER_TRIGGER,
    ],
};

/// The customer pipeline: low friction, guest-checkout compatible.
pub const CUSTOMER_POLICY: AuthPolicy = AuthPolicy {
    kind: PolicyKind::Customer,
    mfa_required: false,
    passkey_grace_days: None,
    access_ttl_secs: crate::tokens::ACCESS_TOKEN_TTL_SECS,
    refresh_ttl_secs: crate::tokens::REFRESH_TOKEN_TTL_SECS,
    step_up_operations: &[],
};

/// Resolve the policy for a role.
#[must_use]
pub fn policy_for(role: UserRole) -> &'static AuthPolicy {
    match PolicyKind::for_role(role) {
        PolicyKind::Staff if !staff_mfa_required() => &STAFF_POLICY_NO_MFA,
        PolicyKind::Staff => &STAFF_POLICY,
        PolicyKind::Customer => &CUSTOMER_POLICY,
    }
}

/// Whether an operation requires step-up elevation under a policy.
#[must_use]
pub fn requires_step_up(policy: &AuthPolicy, operation: &str) -> bool {
    policy.step_up_operations.contains(&operation)
}

/// Outcome of the MFA gate evaluated at login.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MfaGate {
    /// No MFA demanded by policy (or none configured + optional).
    NotRequired,
    /// MFA configured — a valid factor must be presented before a session
    /// is issued.
    Challenge,
    /// Staff policy demands MFA but no factor is enrolled — enrollment is
    /// mandatory before login can complete.
    EnrollmentRequired { passkey_deadline_days: Option<i64> },
}

/// Evaluate the MFA gate from enrollment state + policy.
#[must_use]
pub fn evaluate_mfa_gate(policy: &AuthPolicy, has_totp: bool, has_passkey: bool) -> MfaGate {
    if has_totp || has_passkey {
        return MfaGate::Challenge;
    }
    if policy.mfa_required {
        return MfaGate::EnrollmentRequired {
            passkey_deadline_days: policy.passkey_grace_days,
        };
    }
    MfaGate::NotRequired
}

/// Lockout thresholds for failed logins (per account).
pub const MAX_FAILED_ATTEMPTS: i32 = 5;
/// Lockout duration in seconds.
pub const LOCKOUT_SECS: i64 = 900;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staff_policy_is_hardened() {
        unsafe {
            std::env::remove_var("STAFF_MFA_REQUIRED");
        }
        let p = policy_for(UserRole::Admin);
        assert_eq!(p.kind, PolicyKind::Staff);
        assert!(p.mfa_required, "staff MFA must be enforced");
        assert_eq!(p.passkey_grace_days, Some(30));
        assert!(requires_step_up(p, OP_ISSUE_REFUND));
        assert!(requires_step_up(p, OP_GDPR_ERASURE));
    }

    #[test]
    fn staff_mfa_can_be_disabled_for_recovery() {
        unsafe {
            std::env::set_var("STAFF_MFA_REQUIRED", "false");
        }
        let p = policy_for(UserRole::Admin);
        assert_eq!(p.kind, PolicyKind::Staff);
        assert!(!p.mfa_required);
        assert!(requires_step_up(p, OP_ISSUE_REFUND));
        unsafe {
            std::env::remove_var("STAFF_MFA_REQUIRED");
        }
    }

    #[test]
    fn customer_policy_is_frictionless() {
        let p = policy_for(UserRole::Customer);
        assert_eq!(p.kind, PolicyKind::Customer);
        assert!(!p.mfa_required, "customers keep low-friction login");
        assert!(p.passkey_grace_days.is_none());
        assert!(!requires_step_up(p, OP_ISSUE_REFUND));
    }

    #[test]
    fn viewer_flows_through_customer_pipeline() {
        assert_eq!(policy_for(UserRole::Viewer).kind, PolicyKind::Customer);
    }

    #[test]
    fn mfa_gate_states() {
        // Staff without factors → forced enrollment (mfa_required is true)
        assert_eq!(
            evaluate_mfa_gate(&STAFF_POLICY, false, false),
            MfaGate::EnrollmentRequired {
                passkey_deadline_days: Some(30)
            }
        );
        // Staff with TOTP → challenge
        assert_eq!(
            evaluate_mfa_gate(&STAFF_POLICY, true, false),
            MfaGate::Challenge
        );
        // Customer without factors → nothing required
        assert_eq!(
            evaluate_mfa_gate(&CUSTOMER_POLICY, false, false),
            MfaGate::NotRequired
        );
        // Customer with factors (opt-in) → challenge
        assert_eq!(
            evaluate_mfa_gate(&CUSTOMER_POLICY, true, false),
            MfaGate::Challenge
        );
    }
}
