use evento::WriteError;

#[derive(Debug, thiserror::Error)]
pub enum TenancyError {
    #[error("a slug is 2 to 32 lowercase letters, digits and dashes")]
    InvalidSlug,
    #[error("this slug is already taken")]
    SlugTaken,
    #[error("the name must be between 1 and 80 characters")]
    InvalidName,
    #[error("tenant not found")]
    NotFound,
    #[error("pick a time zone from the list")]
    InvalidTimeZone,
    #[error("not allowed")]
    Forbidden,
    #[error("a publishable key starts with pk_")]
    InvalidPublishableKey,
    #[error("payments are not stopped: stop them before forgetting the keys")]
    PaymentsNotStopped,
    #[error("the keys can be forgotten only once payments have been stopped for eight days")]
    PaymentsStoppedRecently,
    #[error("give a two-letter country, a three-letter currency and a two-letter language")]
    InvalidAliexpressMarket,
    #[error("a price rule multiplies by 1 to 100 and adds at most 10,000")]
    InvalidPricingRule,
    #[error("a price tolerance is at most 20 %")]
    InvalidPriceTolerance,
    #[error("a phone number has 6 to 32 characters: digits, spaces, +, -, ( and )")]
    InvalidPhone,
    #[error("a shopper has 1 to 30 days to answer an offer of replacements")]
    InvalidReplacementDays,
    #[error("set up the AliExpress app first")]
    AliexpressNotConfigured,
    #[error(
        "give the mail server's host, port and security, the address mails come from, and a name of at most 80 characters"
    )]
    InvalidMailServer,
    #[error("a shop keeps at most 10 mail servers")]
    TooManyMailServers,
    #[error("no such mail server")]
    MailServerNotFound,
    #[error("unknown mail")]
    UnknownMail,
    #[error("pick the languages from the list")]
    InvalidMailLanguages,
    #[error("this shop does not mail in that language")]
    UnknownLanguage,
    #[error("an accent colour is #rrggbb, and a footer at most 500 characters")]
    InvalidMailBranding,
    #[error(transparent)]
    InvalidMailTemplate(#[from] crate::MailTemplateError),
    #[error("a SIRET is 14 digits that pass the check")]
    InvalidSiret,
    #[error("the VAT number must be FR, its two-digit key and the SIREN")]
    InvalidVatNumber,
    #[error("the One-Stop Shop needs a VAT number")]
    OssWithoutVatNumber,
    #[error("a United Kingdom VAT number is GB and nine digits that pass the check")]
    InvalidUkVatNumber,
    #[error("an IOSS number is IM, the three digits of an EU country and seven more")]
    InvalidIossNumber,
    #[error("company not found")]
    CompanyNotFound,
    #[error("a company with this SIREN is already registered: ask its owner to add you")]
    SirenTaken,
    #[error("the SIRET of a company keeps its SIREN")]
    SirenMismatch,
    #[error("only an owner of the company may do this")]
    NotCompanyOwner,
    #[error("a company keeps at least one owner")]
    LastCompanyOwner,
    #[error("another tenant of the company numbers its invoices under this code")]
    SeriesCodeTaken,
    #[error("a series code is up to 10 letters and digits")]
    InvalidSeriesCode,
    #[error("fill in every required part of the legal identity, within its length")]
    InvalidLegalIdentity,
    #[error("this tenant is suspended")]
    Suspended,
    #[error("this tenant is not suspended")]
    NotSuspended,
    #[error("this shop is being deleted")]
    Closing,
    #[error("no deletion was asked for this shop")]
    NotClosing,
    #[error("an administrator asked for this deletion: only an administrator takes it back")]
    DeletionByPlatform,
    #[error("type the shop's name as it is written to delete it")]
    NameNotConfirmed,
    #[error("a picture quota is a number of bytes above zero, or none")]
    InvalidMediaQuota,
    #[error("a role name is 2 to 32 lowercase letters, digits and dashes")]
    InvalidRole,
    #[error("this role name is reserved")]
    ReservedRole,
    #[error("a role label is 1 to 40 characters")]
    InvalidRoleLabel,
    #[error("this role already exists")]
    RoleExists,
    #[error("unknown role")]
    UnknownRole,
    #[error("this role is still held by a member")]
    RoleInUse,
    #[error("unknown permission")]
    InvalidPermission,
    #[error("invalid e-mail address")]
    InvalidEmail,
    #[error("this user is already a member")]
    AlreadyMember,
    #[error("this user is not a member")]
    NotMember,
    #[error("a tenant keeps at least one owner")]
    LastOwner,
    #[error("this invitation is no longer valid")]
    InvitationInvalid,
    #[error("a key label is 1 to 40 characters")]
    InvalidApiKeyLabel,
    #[error("choose at least one known scope for the key")]
    InvalidApiKeyScopes,
    #[error("this API key is not valid")]
    ApiKeyInvalid,
    #[error(
        "a key covers one to twenty shops you are a member of, each with permissions you hold there"
    )]
    InvalidAgentKeyScope,
    #[error("twenty keys at most: withdraw one first")]
    TooManyAgentKeys,
    #[error("no such key")]
    AgentKeyNotFound,
    #[error(transparent)]
    Write(#[from] WriteError),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

impl TenancyError {
    /// Whether the failure is the store's rather than the request's: a write
    /// it is not taking for the moment, a write that kept losing to another
    /// on the same stream, a read that failed. A saga fails its pass on
    /// these, and on these only (see `timada_core::is_store_write_fault`).
    pub fn is_store_fault(&self) -> bool {
        match self {
            Self::Write(err) => timada_core::is_store_write_fault(err),
            Self::Other(_) => true,
            _ => false,
        }
    }

    /// Whether the message can be shown to the person who made the request
    /// (as opposed to an infrastructure failure).
    pub fn is_user_facing(&self) -> bool {
        match self {
            // A write the store is not taking right now is told to the person.
            Self::Write(err) => timada_core::write_refusal(err).is_some(),
            Self::Other(_) => false,
            _ => true,
        }
    }

    /// A stable code for the refusal, for a page to word in its own
    /// language; `None` for an infrastructure failure.
    pub fn code(&self) -> Option<&'static str> {
        Some(match self {
            Self::InvalidSlug => "invalid_slug",
            Self::SlugTaken => "slug_taken",
            Self::InvalidName => "invalid_name",
            Self::InvalidTimeZone => "invalid_time_zone",
            Self::NotFound => "tenant_not_found",
            Self::Forbidden => "not_allowed",
            Self::Suspended => "tenant_suspended",
            Self::NotSuspended => "not_suspended",
            Self::Closing => "tenant_closing",
            Self::NotClosing => "tenant_not_closing",
            Self::DeletionByPlatform => "deletion_by_platform",
            Self::NameNotConfirmed => "name_not_confirmed",
            Self::InvalidMediaQuota => "invalid_media_quota",
            Self::InvalidRole => "invalid_role",
            Self::ReservedRole => "reserved_role",
            Self::InvalidRoleLabel => "invalid_role_label",
            Self::RoleExists => "role_exists",
            Self::UnknownRole => "unknown_role",
            Self::RoleInUse => "role_in_use",
            Self::InvalidPermission => "invalid_permission",
            Self::InvalidEmail => "invalid_email",
            Self::AlreadyMember => "already_member",
            Self::NotMember => "not_member",
            Self::LastOwner => "last_owner",
            Self::InvitationInvalid => "invitation_invalid",
            Self::InvalidApiKeyLabel => "invalid_api_key_label",
            Self::InvalidApiKeyScopes => "invalid_api_key_scopes",
            Self::ApiKeyInvalid => "api_key_invalid",
            Self::InvalidAgentKeyScope => "invalid_agent_key_scope",
            Self::TooManyAgentKeys => "too_many_agent_keys",
            Self::AgentKeyNotFound => "agent_key_not_found",
            Self::InvalidPublishableKey => "invalid_publishable_key",
            Self::PaymentsNotStopped => "payments_not_stopped",
            Self::PaymentsStoppedRecently => "payments_stopped_recently",
            Self::InvalidAliexpressMarket => "invalid_aliexpress_market",
            Self::InvalidPricingRule => "invalid_pricing_rule",
            Self::InvalidPriceTolerance => "invalid_price_tolerance",
            Self::InvalidPhone => "invalid_phone",
            Self::InvalidReplacementDays => "invalid_replacement_days",
            Self::AliexpressNotConfigured => "aliexpress_not_configured",
            Self::InvalidMailServer => "invalid_mail_server",
            Self::TooManyMailServers => "too_many_mail_servers",
            Self::MailServerNotFound => "mail_server_not_found",
            Self::UnknownMail => "unknown_mail",
            Self::InvalidMailLanguages => "invalid_mail_languages",
            Self::UnknownLanguage => "unknown_language",
            Self::InvalidMailBranding => "invalid_mail_branding",
            Self::InvalidMailTemplate(_) => "invalid_mail_template",
            Self::InvalidSiret => "invalid_siret",
            Self::InvalidVatNumber => "invalid_vat_number",
            Self::OssWithoutVatNumber => "oss_without_vat_number",
            Self::InvalidUkVatNumber => "invalid_uk_vat_number",
            Self::InvalidIossNumber => "invalid_ioss_number",
            Self::CompanyNotFound => "company_not_found",
            Self::SirenTaken => "siren_taken",
            Self::SirenMismatch => "siren_mismatch",
            Self::NotCompanyOwner => "not_company_owner",
            Self::LastCompanyOwner => "last_company_owner",
            Self::SeriesCodeTaken => "series_code_taken",
            Self::InvalidSeriesCode => "invalid_series_code",
            Self::InvalidLegalIdentity => "invalid_legal_identity",
            Self::Write(err) => return timada_core::write_refusal(err),
            Self::Other(_) => return None,
        })
    }
}
