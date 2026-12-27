//! Identifiers, limits, the slug and role rules, and the permission catalog.

use std::collections::BTreeSet;

/// The role every tenant has from its creation: unrestricted, implicit (no
/// `RoleDefined` event), and reserved: a custom role cannot take this name.
pub const ROLE_OWNER: &str = "owner";

/// Every permission a custom role can grant, as `resource:action`. The list
/// only grows: a stored role may name any of them. `manage` on a resource
/// implies `read` on it (see [`implies`]).
///
/// - `tenant:manage` — rename the tenant (its settings).
/// - `members:read` — see the members and the pending invitations.
/// - `members:manage` — invite and remove members, with a role no wider than
///   one's own (never `owner`). Moving a member between roles, and the roles
///   themselves, are for owners alone.
/// - `roles:manage` — see the custom roles and what each allows. Defining,
///   editing and removing them is for owners alone.
/// - `api-keys:manage` — create and revoke the store API keys.
/// - `products:read` — see the products of the catalog.
/// - `products:manage` — create, edit, publish and archive products.
/// - `orders:read` — see the orders shoppers placed and the carts they left.
/// - `orders:manage` — mark orders fulfilled, and cancel (refund) them.
/// - `payments:manage` — set up how shoppers pay (the provider's keys).
/// - `discounts:read` — see the discount codes.
/// - `discounts:manage` — create, deactivate and archive discount codes.
/// - `reviews:read` — see the reviews shoppers wrote.
/// - `reviews:manage` — publish and reject reviews, take photos off them.
/// - `customers:read` — see the shop's customer accounts.
/// - `customers:manage` — delete a shopper's account (an erasure request).
/// - `mail:manage` — set up the mail servers the shop's mails go out through.
/// - `shipping:manage` — set up the ways the shop ships and what they cost.
/// - `support:read` — see the messages shoppers sent through the contact form.
/// - `support:manage` — mark messages handled, and reopen them.
/// - `aliexpress:manage` — connect the shop's AliExpress app, import products
///   from it and keep them in step.
/// - `newsletter:read` — see who asked for the shop's news.
/// - `newsletter:manage` — take subscribers off the list, and erase them.
/// - `automations:read` — see the automation scenarios.
/// - `automations:manage` — draw, save and delete automation scenarios.
/// - `pages:read` — see the shop's pages (legal notice, terms, about) as
///   written, drafts included.
/// - `pages:manage` — write, publish and delete them.
/// - `proposals:prepare` — prepare a change to the shop for someone else to
///   approve, and see the ones that wait.
/// - `proposals:approve` — approve, edit or refuse the changes that wait.
///   What an approval changes still needs its own permission
///   (`products:manage` for a product or a category).
/// - `ads:manage` — prepare the shop's campaigns, approve them and set
///   them running at Google Ads.
pub const PERMISSIONS: &[&str] = &[
    PERMISSION_TENANT_MANAGE,
    PERMISSION_MEMBERS_READ,
    PERMISSION_MEMBERS_MANAGE,
    PERMISSION_ROLES_MANAGE,
    PERMISSION_API_KEYS_MANAGE,
    PERMISSION_PRODUCTS_READ,
    PERMISSION_PRODUCTS_MANAGE,
    PERMISSION_ORDERS_READ,
    PERMISSION_ORDERS_MANAGE,
    PERMISSION_PAYMENTS_MANAGE,
    PERMISSION_DISCOUNTS_READ,
    PERMISSION_DISCOUNTS_MANAGE,
    PERMISSION_REVIEWS_READ,
    PERMISSION_REVIEWS_MANAGE,
    PERMISSION_CUSTOMERS_READ,
    PERMISSION_CUSTOMERS_MANAGE,
    PERMISSION_MAIL_MANAGE,
    PERMISSION_SHIPPING_MANAGE,
    PERMISSION_SUPPORT_READ,
    PERMISSION_SUPPORT_MANAGE,
    PERMISSION_ALIEXPRESS_MANAGE,
    PERMISSION_NEWSLETTER_READ,
    PERMISSION_NEWSLETTER_MANAGE,
    PERMISSION_AUTOMATIONS_READ,
    PERMISSION_AUTOMATIONS_MANAGE,
    PERMISSION_PAGES_READ,
    PERMISSION_PAGES_MANAGE,
    PERMISSION_PROPOSALS_PREPARE,
    PERMISSION_PROPOSALS_APPROVE,
    PERMISSION_ADS_MANAGE,
];
pub const PERMISSION_TENANT_MANAGE: &str = "tenant:manage";
pub const PERMISSION_MEMBERS_READ: &str = "members:read";
pub const PERMISSION_MEMBERS_MANAGE: &str = "members:manage";
pub const PERMISSION_ROLES_MANAGE: &str = "roles:manage";
pub const PERMISSION_API_KEYS_MANAGE: &str = "api-keys:manage";
pub const PERMISSION_PRODUCTS_READ: &str = "products:read";
pub const PERMISSION_PRODUCTS_MANAGE: &str = "products:manage";
pub const PERMISSION_ORDERS_READ: &str = "orders:read";
pub const PERMISSION_ORDERS_MANAGE: &str = "orders:manage";
pub const PERMISSION_PAYMENTS_MANAGE: &str = "payments:manage";

/// How long after payments were stopped their keys may be forgotten, in
/// seconds: longer than a card holds money (seven days at Stripe), so no
/// payment confirmed before the stop is still held.
pub const FORGET_PAYMENTS_AFTER_SECS: u64 = 8 * 24 * 60 * 60;
pub const PERMISSION_DISCOUNTS_READ: &str = "discounts:read";
pub const PERMISSION_DISCOUNTS_MANAGE: &str = "discounts:manage";
pub const PERMISSION_REVIEWS_READ: &str = "reviews:read";
pub const PERMISSION_REVIEWS_MANAGE: &str = "reviews:manage";
pub const PERMISSION_CUSTOMERS_READ: &str = "customers:read";
pub const PERMISSION_CUSTOMERS_MANAGE: &str = "customers:manage";
pub const PERMISSION_MAIL_MANAGE: &str = "mail:manage";
pub const PERMISSION_SHIPPING_MANAGE: &str = "shipping:manage";
pub const PERMISSION_SUPPORT_READ: &str = "support:read";
pub const PERMISSION_SUPPORT_MANAGE: &str = "support:manage";
pub const PERMISSION_ALIEXPRESS_MANAGE: &str = "aliexpress:manage";
pub const PERMISSION_NEWSLETTER_READ: &str = "newsletter:read";
pub const PERMISSION_NEWSLETTER_MANAGE: &str = "newsletter:manage";
pub const PERMISSION_AUTOMATIONS_READ: &str = "automations:read";
pub const PERMISSION_AUTOMATIONS_MANAGE: &str = "automations:manage";
pub const PERMISSION_PAGES_READ: &str = "pages:read";
pub const PERMISSION_PAGES_MANAGE: &str = "pages:manage";
pub const PERMISSION_PROPOSALS_PREPARE: &str = "proposals:prepare";
pub const PERMISSION_PROPOSALS_APPROVE: &str = "proposals:approve";
pub const PERMISSION_ADS_MANAGE: &str = "ads:manage";

/// Every scope a store API key can hold, as `resource:action`. None appends
/// to the store: only the dashboard writes a tenant's events. A stored key may
/// name a scope that is no longer one (`store:write` was); it grants nothing.
pub const API_KEY_SCOPES: &[&str] = &[SCOPE_STORE_READ, SCOPE_STORE_CHECKOUT];
/// Read the tenant's events and run subscriptions over them.
pub const SCOPE_STORE_READ: &str = "store:read";
/// Append what a shopper does and nothing else: carts and the orders placed
/// from them. What a storefront needs to sell, without the power to change
/// the catalog or an order once placed.
pub const SCOPE_STORE_CHECKOUT: &str = "store:checkout";
pub const MAX_ROLE_LABEL_LEN: usize = 40;
pub const MAX_API_KEY_LABEL_LEN: usize = 40;
/// Every store API token starts with it, so one is recognizable in a config.
pub const API_KEY_PREFIX: &str = "tk_";
/// How many characters after the prefix a key's hint keeps.
pub const API_KEY_HINT_LEN: usize = 8;
/// How long an invitation link stays valid: seven days.
pub const INVITATION_TTL_SECS: u64 = 7 * 24 * 3600;
pub use timada_core::MAX_EMAIL_LEN;

pub const MAX_NAME_LEN: usize = 80;
pub use timada_core::MIN_SLUG_LEN;
pub const MAX_SLUG_LEN: usize = 32;
/// Length of the random suffix added when a derived slug is already taken.
pub use timada_core::SLUG_SUFFIX_LEN;
/// The slug of a name with no usable characters.
pub const FALLBACK_SLUG: &str = "tenant";
/// How long the address a tenant left keeps leading to it: ninety days, for
/// the open tabs, the bookmarks and the agents' settings that still name
/// it. Past that it is anyone's to take.
pub const FORMER_SLUG_KEEP_SECS: u64 = 90 * 24 * 3600;
/// How many addresses a tenant left it keeps at once; one more and the
/// oldest is let go early. Bounds what a tenant that keeps moving holds.
pub const MAX_FORMER_SLUGS: usize = 5;
/// How long a shop asked to be deleted stays, offline, before it is: thirty
/// days in which the request can be taken back.
pub const DELETION_DELAY_SECS: u64 = 30 * 24 * 3600;
/// How long the address of a deleted shop is kept for those who owned it,
/// to make a shop there again before anyone else may: thirty days.
pub const DELETED_SLUG_KEEP_SECS: u64 = 30 * 24 * 3600;

/// The index stream of a slug.
pub fn tenant_slug_id(slug: &str) -> String {
    evento::hash_ids(vec!["tenant-slug", slug])
}

/// Lowercases and validates a slug: `[a-z0-9]`, `-` inside, 2 to 32 characters.
pub fn normalize_slug(slug: &str) -> Result<String, crate::TenancyError> {
    timada_core::normalize_slug(slug, MAX_SLUG_LEN).ok_or(crate::TenancyError::InvalidSlug)
}

/// The slug a name gives: ASCII-transliterated, lowercased, runs of anything
/// else collapsed into one dash, cut to [`MAX_SLUG_LEN`]. A name with nothing
/// usable gives [`FALLBACK_SLUG`].
pub fn slugify(name: &str) -> String {
    timada_core::slugify(name, MAX_SLUG_LEN, FALLBACK_SLUG)
}

/// `slug` with a short random suffix (`acme-k3x9p`), kept within
/// [`MAX_SLUG_LEN`]. Used when the plain slug is taken.
pub fn suffixed_slug(slug: &str) -> String {
    timada_core::suffixed_slug(slug, MAX_SLUG_LEN)
}

/// Trims a display name and checks it is 1 to 80 characters.
pub fn normalize_name(name: &str) -> Result<String, crate::TenancyError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME_LEN {
        return Err(crate::TenancyError::InvalidName);
    }
    Ok(name.to_owned())
}

/// Whether `permission` is one of [`PERMISSIONS`].
pub fn is_permission(permission: &str) -> bool {
    PERMISSIONS.contains(&permission)
}

/// A permission as `(resource, action)` (casbin's object and action), or
/// `None` for anything outside [`PERMISSIONS`].
pub fn split_permission(permission: &str) -> Option<(&str, &str)> {
    is_permission(permission)
        .then(|| permission.split_once(':'))
        .flatten()
}

/// Whether holding `held` grants `wanted`: the same permission, or `manage`
/// on the resource `wanted` only reads.
pub fn implies(held: &str, wanted: &str) -> bool {
    if held == wanted {
        return true;
    }
    match (split_permission(held), split_permission(wanted)) {
        (Some((resource, "manage")), Some((wanted_resource, "read"))) => {
            resource == wanted_resource
        }
        _ => false,
    }
}

/// Deduplicates and checks a permission list against [`PERMISSIONS`].
pub fn normalize_permissions<I>(permissions: I) -> Result<BTreeSet<String>, crate::TenancyError>
where
    I: IntoIterator,
    I::Item: AsRef<str>,
{
    permissions
        .into_iter()
        .map(|p| {
            let p = p.as_ref().trim();
            if is_permission(p) {
                Ok(p.to_owned())
            } else {
                Err(crate::TenancyError::InvalidPermission)
            }
        })
        .collect()
}

/// Lowercases and validates a custom role name: the slug rules, and never
/// [`ROLE_OWNER`].
pub fn normalize_role(role: &str) -> Result<String, crate::TenancyError> {
    let role = normalize_slug(role).map_err(|_| crate::TenancyError::InvalidRole)?;
    if role == ROLE_OWNER {
        return Err(crate::TenancyError::ReservedRole);
    }
    Ok(role)
}

/// Trims a role label and checks it is 1 to 40 characters.
pub fn normalize_role_label(label: &str) -> Result<String, crate::TenancyError> {
    let label = label.trim();
    if label.is_empty() || label.chars().count() > MAX_ROLE_LABEL_LEN {
        return Err(crate::TenancyError::InvalidRoleLabel);
    }
    Ok(label.to_owned())
}

/// The canonical form of an address: trimmed, lower-cased, one `@` with
/// something on both sides, nothing that is not printable. (The identity
/// context has the same rule; the two crates do not depend on each other.)
pub fn normalize_email(email: &str) -> Result<String, crate::TenancyError> {
    timada_core::normalize_email(email).ok_or(crate::TenancyError::InvalidEmail)
}

/// The stream of the invitation a link token opens.
pub fn invitation_id(token: &str) -> String {
    evento::hash_ids(vec!["invitation", token])
}

/// A fresh invitation token: 32 random bytes, URL-safe base64 without
/// padding (43 characters), from the thread generator (seeded by the OS).
pub fn generate_invitation_token() -> String {
    random_base64url()
}

/// The stream of a store API key, from the token a storefront presents.
/// Whether holding the scope `held` grants `wanted`: the same scope, and one
/// a key can still hold.
pub fn api_key_scope_implies(held: &str, wanted: &str) -> bool {
    held == wanted && API_KEY_SCOPES.contains(&held)
}

/// Deduplicates and checks a scope list against [`API_KEY_SCOPES`]; a key
/// holds at least one.
pub fn normalize_api_key_scopes<I>(scopes: I) -> Result<BTreeSet<String>, crate::TenancyError>
where
    I: IntoIterator,
    I::Item: AsRef<str>,
{
    let scopes = scopes
        .into_iter()
        .map(|s| {
            let s = s.as_ref().trim();
            if API_KEY_SCOPES.contains(&s) {
                Ok(s.to_owned())
            } else {
                Err(crate::TenancyError::InvalidApiKeyScopes)
            }
        })
        .collect::<Result<BTreeSet<_>, _>>()?;
    if scopes.is_empty() {
        return Err(crate::TenancyError::InvalidApiKeyScopes);
    }
    Ok(scopes)
}

pub fn api_key_id(token: &str) -> String {
    evento::hash_ids(vec!["api-key", token])
}

/// What an agent key's token starts with.
pub const AGENT_KEY_PREFIX: &str = "mk_";
/// How many keys a user holds at once.
pub const MAX_AGENT_KEYS: usize = 20;
/// How many shops one key covers.
pub const MAX_AGENT_KEY_SHOPS: usize = 20;
/// How many calls a key's log keeps of a day: under what a stream holds.
pub const MAX_AGENT_CALLS_A_DAY: u32 = 60_000;

/// The stream of the keys a user gave to agents.
pub fn agent_keys_id(user_id: &str) -> String {
    evento::hash_ids(vec!["agent-keys", user_id])
}

/// What a key is known by: the hash of its token.
pub fn agent_key_id(token: &str) -> String {
    evento::hash_ids(vec!["agent-key", token])
}

/// The stream of the days a key was used on.
pub fn agent_key_use_id(key_id: &str) -> String {
    evento::hash_ids(vec!["agent-key-use", key_id])
}

/// The stream of what a key asked for on a day.
pub fn agent_calls_id(key_id: &str, day: &str) -> String {
    evento::hash_ids(vec!["agent-calls", key_id, day])
}

/// A fresh agent token for `user_id`: the prefix, the user, and 32 random
/// bytes as URL-safe base64. It names its user so the key is found on the
/// user's own stream.
pub fn generate_agent_key_token(user_id: &str) -> String {
    format!("{AGENT_KEY_PREFIX}{user_id}.{}", random_base64url())
}

/// The user a token says it is of; `None` for what is no agent token.
pub fn agent_key_user(token: &str) -> Option<&str> {
    let (user_id, secret) = token.strip_prefix(AGENT_KEY_PREFIX)?.split_once('.')?;
    (!user_id.is_empty()
        && user_id.len() <= 64
        && user_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        && secret.len() >= 32)
        .then_some(user_id)
}

/// What the page shows of an agent token: its first characters, the user
/// left out.
pub fn agent_key_hint(token: &str) -> String {
    let secret = token.split_once('.').map_or("", |(_, secret)| secret);
    format!(
        "{AGENT_KEY_PREFIX}…{}",
        secret.chars().take(API_KEY_HINT_LEN).collect::<String>()
    )
}

/// A fresh store API token: the prefix and 32 random bytes as URL-safe
/// base64 without padding (46 characters in all).
pub fn generate_api_key_token() -> String {
    format!("{API_KEY_PREFIX}{}", random_base64url())
}

/// What the pages show of a token: the prefix and the next
/// [`API_KEY_HINT_LEN`] characters.
pub fn api_key_hint(token: &str) -> String {
    token
        .chars()
        .take(API_KEY_PREFIX.len() + API_KEY_HINT_LEN)
        .collect()
}

/// Trims a key label and checks it is 1 to 40 characters.
pub fn normalize_api_key_label(label: &str) -> Result<String, crate::TenancyError> {
    let label = label.trim();
    if label.is_empty() || label.chars().count() > MAX_API_KEY_LABEL_LEN {
        return Err(crate::TenancyError::InvalidApiKeyLabel);
    }
    Ok(label.to_owned())
}

/// 32 random bytes as URL-safe base64 without padding (43 characters), from
/// the thread generator (seeded by the OS).
fn random_base64url() -> String {
    use base64::Engine;
    use rand::RngCore;

    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_are_lowercased_and_checked() {
        assert_eq!(normalize_slug(" Acme-Shop ").unwrap(), "acme-shop");
        assert_eq!(normalize_slug("a1").unwrap(), "a1");
        for bad in ["", "a", "-acme", "acme-", "ac me", "acmé", &"a".repeat(33)] {
            assert!(normalize_slug(bad).is_err(), "{bad:?}");
        }
        assert!(normalize_slug(&"a".repeat(32)).is_ok());
    }

    #[test]
    fn slugs_derive_from_names() {
        assert_eq!(slugify("Acme Shop"), "acme-shop");
        assert_eq!(slugify("  Épicerie du Coin !  "), "epicerie-du-coin");
        assert_eq!(slugify("Straße 7 / Köln"), "strasse-7-koln");
        assert_eq!(slugify("--Acme--"), "acme");
        assert_eq!(slugify("!!!"), FALLBACK_SLUG);
        assert_eq!(slugify("a"), FALLBACK_SLUG);
        let long = slugify(&"ab-".repeat(20));
        assert!(long.len() <= MAX_SLUG_LEN && !long.ends_with('-'), "{long}");
        assert!(normalize_slug(&long).is_ok());
        assert!(normalize_slug(&slugify("日本語の店")).is_ok());
    }

    #[test]
    fn suffixed_slugs_stay_valid_and_short() {
        let s = suffixed_slug("acme");
        assert_eq!(s.len(), "acme-".len() + SLUG_SUFFIX_LEN, "{s}");
        assert!(s.starts_with("acme-"));
        assert!(normalize_slug(&s).is_ok());
        let long = suffixed_slug(&"a".repeat(MAX_SLUG_LEN));
        assert_eq!(long.len(), MAX_SLUG_LEN, "{long}");
        assert!(normalize_slug(&long).is_ok());
        assert_ne!(suffixed_slug("acme"), suffixed_slug("acme"));
    }

    #[test]
    fn names_are_trimmed_and_bounded() {
        assert_eq!(normalize_name("  Acme  ").unwrap(), "Acme");
        assert!(normalize_name("   ").is_err());
        assert!(normalize_name(&"é".repeat(80)).is_ok());
        assert!(normalize_name(&"é".repeat(81)).is_err());
    }

    #[test]
    fn slug_ids_are_hashed() {
        assert_eq!(tenant_slug_id("acme").len(), 64);
        assert_ne!(tenant_slug_id("acme"), tenant_slug_id("acme2"));
    }

    #[test]
    fn api_key_scopes_are_checked_and_none_implies_another() {
        let set =
            normalize_api_key_scopes([" store:checkout ", "store:read", "store:checkout"]).unwrap();
        assert_eq!(set.len(), 2);
        assert!(normalize_api_key_scopes(Vec::<String>::new()).is_err());
        assert!(normalize_api_key_scopes(["store:delete"]).is_err());
        assert!(api_key_scope_implies(SCOPE_STORE_READ, SCOPE_STORE_READ));
        assert!(!api_key_scope_implies(
            SCOPE_STORE_CHECKOUT,
            SCOPE_STORE_READ
        ));
        assert!(!api_key_scope_implies(
            SCOPE_STORE_READ,
            SCOPE_STORE_CHECKOUT
        ));
    }

    /// A key stored when `store:write` was a scope: nobody asks for it any
    /// more, and it opens neither reading nor selling.
    #[test]
    fn the_former_write_scope_is_refused_and_grants_nothing() {
        assert!(normalize_api_key_scopes(["store:write"]).is_err());
        assert!(!api_key_scope_implies("store:write", "store:write"));
        assert!(!api_key_scope_implies("store:write", SCOPE_STORE_READ));
        assert!(!api_key_scope_implies("store:write", SCOPE_STORE_CHECKOUT));
    }

    #[test]
    fn permissions_are_split_and_checked() {
        assert_eq!(
            split_permission("members:manage"),
            Some(("members", "manage"))
        );
        assert_eq!(split_permission("members:delete"), None);
        assert!(PERMISSIONS.iter().all(|p| split_permission(p).is_some()));
        let set =
            normalize_permissions(["roles:manage", " members:read ", "roles:manage"]).unwrap();
        assert_eq!(set.len(), 2);
        assert!(normalize_permissions(["nope"]).is_err());
        assert!(
            normalize_permissions(Vec::<String>::new())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn manage_implies_read_on_the_same_resource() {
        assert!(implies("members:manage", "members:read"));
        assert!(implies("products:manage", "products:read"));
        assert!(implies("members:read", "members:read"));
        assert!(!implies("members:read", "members:manage"));
        assert!(!implies("roles:manage", "members:read"));
        assert!(!implies("members:manage", "members:delete"));
    }

    #[test]
    fn roles_follow_the_slug_rules_and_owner_is_reserved() {
        assert_eq!(normalize_role(" Support ").unwrap(), "support");
        assert!(matches!(
            normalize_role("Owner"),
            Err(crate::TenancyError::ReservedRole)
        ));
        assert!(matches!(
            normalize_role("a"),
            Err(crate::TenancyError::InvalidRole)
        ));
        assert!(matches!(
            normalize_role("sup port"),
            Err(crate::TenancyError::InvalidRole)
        ));
        assert_eq!(
            normalize_role_label("  Support team ").unwrap(),
            "Support team"
        );
        assert!(normalize_role_label(" ").is_err());
        assert!(normalize_role_label(&"x".repeat(41)).is_err());
    }

    #[test]
    fn emails_are_normalized() {
        assert_eq!(
            normalize_email(" Ada@Example.COM ").unwrap(),
            "ada@example.com"
        );
        for bad in [
            "",
            "ada",
            "@example.com",
            "ada@",
            "a@b@c",
            "a d@example.com",
        ] {
            assert!(normalize_email(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn invitation_tokens_are_derived_and_hashed() {
        use timada_core::{TokenDeriver as _, new_nonce};

        let tokens = timada_core::HmacCodeVerifier::new([7; 32]);
        let nonce = new_nonce();
        let token = tokens.derive_token("", &nonce);
        assert_eq!(token.len(), 43, "{token}");
        assert!(
            token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        );
        assert_ne!(token, tokens.derive_token("", &new_nonce()));
        assert_eq!(invitation_id(&token).len(), 64);
        assert_ne!(invitation_id("a"), invitation_id("b"));
    }

    #[test]
    fn api_key_tokens_are_prefixed_hinted_and_hashed() {
        let token = generate_api_key_token();
        assert_eq!(token.len(), API_KEY_PREFIX.len() + 43, "{token}");
        assert!(token.starts_with(API_KEY_PREFIX));
        assert_ne!(token, generate_api_key_token());
        let hint = api_key_hint(&token);
        assert_eq!(hint.len(), API_KEY_PREFIX.len() + API_KEY_HINT_LEN);
        assert!(token.starts_with(&hint));
        assert_eq!(api_key_id(&token).len(), 64);
        assert_ne!(api_key_id(&token), invitation_id(&token));
        assert_eq!(normalize_api_key_label("  Shop ").unwrap(), "Shop");
        assert!(normalize_api_key_label(" ").is_err());
        assert!(normalize_api_key_label(&"x".repeat(41)).is_err());
    }
}

pub const MAX_LEGAL_NAME_LEN: usize = 120;
pub const MAX_LEGAL_FORM_LEN: usize = 40;
pub const MAX_LEGAL_LINE_LEN: usize = 200;
pub const MAX_LEGAL_POSTAL_CODE_LEN: usize = 20;
pub const MAX_LEGAL_CITY_LEN: usize = 100;

/// Strips spaces and checks a SIRET: 14 digits passing the Luhn check. La
/// Poste's establishments (SIREN 356 000 000) follow their own rule instead:
/// the sum of the digits is a multiple of five.
pub fn normalize_siret(siret: &str) -> Result<String, crate::TenancyError> {
    let siret: String = siret.chars().filter(|c| !c.is_whitespace()).collect();
    if siret.len() != 14 || !siret.bytes().all(|b| b.is_ascii_digit()) {
        return Err(crate::TenancyError::InvalidSiret);
    }
    let digits = siret.bytes().map(|b| u32::from(b - b'0'));
    let valid = if siret.starts_with("356000000") {
        digits.sum::<u32>().is_multiple_of(5)
    } else {
        luhn(digits)
    };
    if valid {
        Ok(siret)
    } else {
        Err(crate::TenancyError::InvalidSiret)
    }
}

fn luhn(digits: impl DoubleEndedIterator<Item = u32>) -> bool {
    let sum: u32 = digits
        .rev()
        .enumerate()
        .map(|(i, d)| {
            if i % 2 == 1 {
                let d = d * 2;
                if d > 9 { d - 9 } else { d }
            } else {
                d
            }
        })
        .sum();
    sum.is_multiple_of(10)
}

/// Strips spaces, uppercases and checks a French VAT number against the
/// SIREN it must embed: `FR`, a two-digit key, the nine digits of the SIREN,
/// the key being `(12 + 3 × (SIREN mod 97)) mod 97`.
pub fn normalize_vat_number(vat_number: &str, siret: &str) -> Result<String, crate::TenancyError> {
    let vat: String = vat_number
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_uppercase();
    let siren = &siret[..9.min(siret.len())];
    let expected = siren
        .parse::<u64>()
        .map(|siren| format!("FR{:02}{siren:09}", (12 + 3 * (siren % 97)) % 97));
    match expected {
        Ok(expected) if expected == vat => Ok(vat),
        _ => Err(crate::TenancyError::InvalidVatNumber),
    }
}

/// Strips spaces, dots and dashes, uppercases and checks a United Kingdom
/// VAT registration number: nine digits, `GB` before them or not, the last
/// two being the check HMRC gives the first seven (weighted 8 to 2, modulo
/// 97, the numbers given since 2010 with 55 added). Returned as `GB` and the
/// nine digits.
pub fn normalize_uk_vat_number(vat_number: &str) -> Result<String, crate::TenancyError> {
    let typed: String = vat_number
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '.' | '-'))
        .collect::<String>()
        .to_ascii_uppercase();
    let digits = typed.strip_prefix("GB").unwrap_or(&typed);
    if digits.len() != 9 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(crate::TenancyError::InvalidUkVatNumber);
    }
    let digit = |index: usize| u32::from(digits.as_bytes()[index] - b'0');
    let weighted: u32 = (0..7).map(|index| digit(index) * (8 - index as u32)).sum();
    let check = digit(7) * 10 + digit(8);
    if (weighted + check).is_multiple_of(97) || (weighted + 55 + check).is_multiple_of(97) {
        Ok(format!("GB{digits}"))
    } else {
        Err(crate::TenancyError::InvalidUkVatNumber)
    }
}

/// The numbers ISO 3166 gives the EU's members: an IOSS number names the
/// one that registered the seller by its three digits.
const EU_NUMERIC_CODES: [&str; 27] = [
    "040", "056", "100", "191", "196", "203", "208", "233", "246", "250", "276", "300", "348",
    "372", "380", "428", "440", "442", "470", "528", "616", "620", "642", "703", "705", "724",
    "752",
];

/// Strips spaces, dots and dashes, uppercases and checks a number of the
/// EU's Import One-Stop Shop: `IM`, the three digits of the member that
/// registered the seller (250 for France), and seven more. Its last digit
/// is a check whose rule the EU does not publish: it is not verified.
/// Returned as `IM` and the ten digits.
pub fn normalize_ioss_number(number: &str) -> Result<String, crate::TenancyError> {
    let typed: String = number
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '.' | '-'))
        .collect::<String>()
        .to_ascii_uppercase();
    let digits = typed
        .strip_prefix("IM")
        .ok_or(crate::TenancyError::InvalidIossNumber)?;
    if digits.len() != 10
        || !digits.bytes().all(|b| b.is_ascii_digit())
        || !EU_NUMERIC_CODES.contains(&&digits[..3])
    {
        return Err(crate::TenancyError::InvalidIossNumber);
    }
    Ok(format!("IM{digits}"))
}

/// Trims a required piece of the legal identity and checks its length.
pub(crate) fn normalize_legal_text(text: &str, max: usize) -> Result<String, crate::TenancyError> {
    let text = text.trim();
    if text.is_empty() || text.chars().count() > max {
        Err(crate::TenancyError::InvalidLegalIdentity)
    } else {
        Ok(text.to_owned())
    }
}

/// Like [`normalize_legal_text`], blank being `None`.
pub(crate) fn normalize_legal_optional(
    text: Option<&str>,
    max: usize,
) -> Result<Option<String>, crate::TenancyError> {
    match text.map(str::trim).filter(|t| !t.is_empty()) {
        None => Ok(None),
        Some(text) => normalize_legal_text(text, max).map(Some),
    }
}

#[cfg(test)]
mod legal_tests {
    use super::*;

    #[test]
    fn siret_is_luhn_checked() {
        // INSEE's head office.
        assert_eq!(
            normalize_siret("120 027 016 00092").unwrap(),
            "12002701600092"
        );
        assert!(normalize_siret("12002701600093").is_err());
        assert!(normalize_siret("1200270160009").is_err());
        assert!(normalize_siret("1200270160009a").is_err());
        // La Poste's own rule.
        assert!(normalize_siret("35600000000047").is_ok());
    }

    #[test]
    fn vat_number_embeds_the_siren_and_its_key() {
        assert_eq!(
            normalize_vat_number("fr 85 120027016", "12002701600092").unwrap(),
            "FR85120027016"
        );
        assert!(normalize_vat_number("FR86120027016", "12002701600092").is_err());
        assert!(normalize_vat_number("FR85120027017", "12002701600092").is_err());
    }

    #[test]
    fn an_ioss_number_names_the_member_that_registered_the_seller() {
        assert_eq!(
            normalize_ioss_number("im 250 123 4567").unwrap(),
            "IM2501234567"
        );
        assert_eq!(
            normalize_ioss_number("IM372-1234567").unwrap(),
            "IM3721234567"
        );
        for refused in [
            // No `IM`, an intermediary's number, too short, too long, a
            // country outside the EU (826 is the United Kingdom's).
            "2501234567",
            "IN2501234567",
            "IM250123456",
            "IM25012345678",
            "IM8261234567",
            "",
        ] {
            assert!(normalize_ioss_number(refused).is_err(), "{refused}");
        }
    }

    #[test]
    fn a_uk_vat_number_passes_its_check_the_old_way_or_the_new() {
        // 8×1 + 7×2 + … + 2×7 = 112: 82 completes it to 2 × 97, and 27
        // does once 55 is added.
        assert_eq!(
            normalize_uk_vat_number("gb 123 4567 82").unwrap(),
            "GB123456782"
        );
        assert_eq!(normalize_uk_vat_number("123456727").unwrap(), "GB123456727");
        assert_eq!(
            normalize_uk_vat_number("GB123.4567-82").unwrap(),
            "GB123456782"
        );
        for refused in [
            "GB123456783",
            "GB12345678",
            "GB1234567820",
            "FR123456782",
            "",
        ] {
            assert!(normalize_uk_vat_number(refused).is_err(), "{refused}");
        }
    }
}

/// The longest series code a tenant numbers its invoices under.
pub const MAX_SERIES_CODE_LEN: usize = 10;

/// The index stream of a SIREN.
pub fn company_siren_id(siren: &str) -> String {
    evento::hash_ids(vec!["company-siren", siren])
}

/// The index stream of a company's series code (`""` is the plain series).
pub fn company_series_id(company_id: &str, code: &str) -> String {
    evento::hash_ids(vec!["company-series", company_id, code])
}

/// Uppercases a series code: blank is the plain series (`""`), otherwise 1
/// to [`MAX_SERIES_CODE_LEN`] letters and digits.
pub fn normalize_series_code(code: Option<&str>) -> Result<String, crate::TenancyError> {
    let code = code.unwrap_or_default().trim().to_ascii_uppercase();
    if code.len() <= MAX_SERIES_CODE_LEN && code.bytes().all(|b| b.is_ascii_alphanumeric()) {
        Ok(code)
    } else {
        Err(crate::TenancyError::InvalidSeriesCode)
    }
}

/// How a mail server connection is secured, as [`MailServerAdded`]
/// records it: implicit TLS, STARTTLS, or none.
///
/// [`MailServerAdded`]: crate::aggregator::MailServerAdded
pub const MAIL_SECURITIES: &[&str] = &[
    MAIL_SECURITY_TLS,
    MAIL_SECURITY_STARTTLS,
    MAIL_SECURITY_NONE,
];
pub const MAIL_SECURITY_TLS: &str = "tls";
pub const MAIL_SECURITY_STARTTLS: &str = "starttls";
pub const MAIL_SECURITY_NONE: &str = "none";

/// How many mail servers a shop keeps at most.
pub const MAX_MAIL_SERVERS: usize = 10;

/// The longest name a merchant gives one of its mail servers, in characters.
pub const MAX_MAIL_SERVER_NAME_LEN: usize = 80;

/// How a price is rounded once marked up.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, bitcode::Encode, bitcode::Decode)]
pub enum Rounding {
    /// To the cent.
    #[default]
    Cent,
    /// Up to the next price ending in .90 (`12.31` → `12.90`, `12.91` →
    /// `13.90`).
    Ninety,
    /// Up to the next price ending in .99 (`12.31` → `12.99`, `13.00` →
    /// `13.99`).
    Ninety9,
    /// Up to the next whole unit (`12.31` → `13.00`).
    Whole,
}

impl Rounding {
    pub const ALL: [Rounding; 4] = [
        Rounding::Cent,
        Rounding::Ninety,
        Rounding::Ninety9,
        Rounding::Whole,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cent => "cent",
            Self::Ninety => "90",
            Self::Ninety9 => "99",
            Self::Whole => "whole",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|rounding| rounding.as_str() == value)
    }

    /// The first price this rounding allows at or above `cents`.
    fn round(self, cents: u64) -> u64 {
        match self {
            Self::Cent => cents,
            Self::Ninety => (cents + 9) / 100 * 100 + 90,
            Self::Ninety9 => cents / 100 * 100 + 99,
            Self::Whole => cents.div_ceil(100) * 100,
        }
    }
}

/// Turns what a supplier charges into the shop's price: the cost times
/// `multiplier_bps` / 10 000 (`25000` is ×2.5), plus `plus_cents`, rounded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, bitcode::Encode, bitcode::Decode)]
pub struct PricingRule {
    pub multiplier_bps: u32,
    pub plus_cents: u64,
    pub rounding: Rounding,
}

/// The most a rule multiplies a cost by (×100).
pub const MAX_MULTIPLIER_BPS: u32 = 1_000_000;
/// The most a rule adds to a cost (10 000.00).
pub const MAX_PLUS_CENTS: u64 = 1_000_000;

impl PricingRule {
    /// Whether the rule is one a shop may keep: it never sells below cost
    /// and stays within sensible bounds.
    pub fn is_valid(&self) -> bool {
        (10_000..=MAX_MULTIPLIER_BPS).contains(&self.multiplier_bps)
            && self.plus_cents <= MAX_PLUS_CENTS
    }

    /// The shop's price for something that costs `cost_cents`.
    pub fn price(&self, cost_cents: u64) -> u64 {
        self.price_from(cost_cents, 0)
    }

    /// Like [`price`](Self::price), marked up to `floor` when it would come
    /// to less.
    fn price_from(&self, cost_cents: u64, floor: u64) -> u64 {
        let marked = (u128::from(cost_cents) * u128::from(self.multiplier_bps)).div_ceil(10_000);
        let cents = u64::try_from(marked)
            .unwrap_or(u64::MAX)
            .saturating_add(self.plus_cents);
        self.rounding.round(cents.max(floor))
    }
}

/// One cost band of a shop's [`Pricing`]: costs up to `up_to_cents`
/// (inclusive) that no lower band takes are priced by `rule`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, bitcode::Encode, bitcode::Decode)]
pub struct PriceBand {
    pub up_to_cents: u64,
    pub rule: PricingRule,
}

/// How a shop prices what it imports: one rule per cost band, the bands
/// lowest first, and `above` for every cost past the last band. A single
/// rule for every cost is no band at all ([`Pricing::flat`]).
#[derive(Debug, Clone, PartialEq, Eq, Hash, bitcode::Encode, bitcode::Decode)]
pub struct Pricing {
    pub bands: Vec<PriceBand>,
    pub above: PricingRule,
}

/// The most a shop's price tolerance can be, in hundredths of a percent. Past
/// that a price says little about what the rule asks.
pub const MAX_PRICE_TOLERANCE_BPS: u32 = 2_000;
/// How many days a shopper has to answer an offer of replacements made once
/// the order's money was taken, in a shop that set none: past them, what
/// the supplier no longer has is refunded.
pub const REPLACEMENT_ANSWER_DAYS: u32 = 7;
/// The most days a shop gives a shopper to answer such an offer.
pub const MAX_REPLACEMENT_ANSWER_DAYS: u32 = 30;

/// How many cost bands a pricing keeps at most, `above` aside.
pub const MAX_PRICE_BANDS: usize = 10;

impl Pricing {
    /// One rule for every cost.
    pub fn flat(rule: PricingRule) -> Self {
        Self {
            bands: Vec::new(),
            above: rule,
        }
    }

    /// Whether every rule is one a shop may keep and the bands read: not
    /// too many, each ending above the one before.
    pub fn is_valid(&self) -> bool {
        self.bands.len() <= MAX_PRICE_BANDS
            && self.above.is_valid()
            && self.bands.iter().all(|band| band.rule.is_valid())
            && self
                .bands
                .windows(2)
                .all(|pair| pair[0].up_to_cents < pair[1].up_to_cents)
    }

    /// The rule that prices something costing `cost_cents`: the lowest band
    /// reaching it, else `above`.
    pub fn rule_for(&self, cost_cents: u64) -> &PricingRule {
        self.bands
            .iter()
            .find(|band| cost_cents <= band.up_to_cents)
            .map_or(&self.above, |band| &band.rule)
    }

    /// The shop's price for something that costs `cost_cents`: by the rule
    /// of its band, and never below the price at the end of a lower band,
    /// so a dearer cost never sells for less. A price held that way still
    /// takes its own band's rounding.
    pub fn price(&self, cost_cents: u64) -> u64 {
        let floor = self
            .bands
            .iter()
            .take_while(|band| band.up_to_cents < cost_cents)
            .fold(0, |floor, band| {
                band.rule.price_from(band.up_to_cents, floor)
            });
        self.rule_for(cost_cents).price_from(cost_cents, floor)
    }
}

impl Default for Pricing {
    /// The rule a tenant is created with: the usual degressive rates for
    /// dropshipping, rounded up to .90. Cheap items bear a high rate because
    /// ads, payment fees and returns cost about the same whatever the price.
    fn default() -> Self {
        let rule = |multiplier_bps| PricingRule {
            multiplier_bps,
            plus_cents: 0,
            rounding: Rounding::Ninety,
        };
        Self {
            bands: [
                (1_000, 30_000),
                (2_500, 25_000),
                (5_000, 22_000),
                (10_000, 18_000),
                (25_000, 15_000),
            ]
            .map(|(up_to_cents, multiplier_bps)| PriceBand {
                up_to_cents,
                rule: rule(multiplier_bps),
            })
            .to_vec(),
            above: rule(13_000),
        }
    }
}

#[cfg(test)]
mod pricing_tests {
    use super::*;

    fn rule(multiplier_bps: u32, plus_cents: u64, rounding: Rounding) -> PricingRule {
        PricingRule {
            multiplier_bps,
            plus_cents,
            rounding,
        }
    }

    #[test]
    fn a_rule_marks_up_then_rounds() {
        assert_eq!(rule(25_000, 0, Rounding::Cent).price(431), 1078);
        assert_eq!(rule(20_000, 100, Rounding::Cent).price(500), 1100);
        assert_eq!(rule(20_000, 0, Rounding::Ninety9).price(616), 1299);
        assert_eq!(rule(20_000, 0, Rounding::Ninety9).price(650), 1399);
        assert_eq!(rule(10_000, 0, Rounding::Ninety9).price(1299), 1299);
        assert_eq!(rule(10_000, 0, Rounding::Whole).price(1201), 1300);
        assert_eq!(rule(10_000, 0, Rounding::Whole).price(1200), 1200);
        assert_eq!(rule(10_000, 0, Rounding::Ninety).price(1231), 1290);
        assert_eq!(rule(10_000, 0, Rounding::Ninety).price(1290), 1290);
        assert_eq!(rule(10_000, 0, Rounding::Ninety).price(1291), 1390);
        assert_eq!(rule(10_000, 0, Rounding::Ninety).price(1300), 1390);
        assert_eq!(rule(30_000, 0, Rounding::Ninety).price(800), 2490);
    }

    #[test]
    fn every_rounding_reads_back_from_its_form_value() {
        for rounding in Rounding::ALL {
            assert_eq!(Rounding::parse(rounding.as_str()), Some(rounding));
        }
    }

    fn banded() -> Pricing {
        Pricing {
            bands: vec![
                PriceBand {
                    up_to_cents: 3_000,
                    rule: rule(25_000, 0, Rounding::Cent),
                },
                PriceBand {
                    up_to_cents: 10_000,
                    rule: rule(20_000, 0, Rounding::Cent),
                },
            ],
            above: rule(15_000, 0, Rounding::Ninety9),
        }
    }

    #[test]
    fn a_pricing_picks_the_band_the_cost_falls_in() {
        let pricing = banded();
        assert_eq!(pricing.price(1_000), 2_500);
        // A band's end belongs to it.
        assert_eq!(pricing.price(3_000), 7_500);
        assert_eq!(pricing.price(5_000), 10_000);
        assert_eq!(pricing.price(10_000), 20_000);
        assert_eq!(pricing.price(20_000), 30_099);
        assert_eq!(
            Pricing::flat(rule(20_000, 0, Rounding::Cent)).price(431),
            862
        );
    }

    #[test]
    fn a_price_holds_at_a_band_edge_until_the_next_rate_catches_up() {
        let pricing = Pricing {
            bands: vec![PriceBand {
                up_to_cents: 2_500,
                rule: rule(25_000, 0, Rounding::Cent),
            }],
            above: rule(22_000, 0, Rounding::Cent),
        };
        assert_eq!(pricing.price(2_500), 6_250);
        assert_eq!(pricing.price(2_501), 6_250);
        assert_eq!(pricing.price(2_840), 6_250);
        assert_eq!(pricing.price(2_841), 6_251);
    }

    #[test]
    fn a_price_held_at_a_band_edge_takes_its_own_bands_rounding() {
        let pricing = banded();
        assert_eq!(pricing.price(10_000), 20_000);
        assert_eq!(pricing.price(10_001), 20_099);
        assert_eq!(pricing.price(13_399), 20_099);
        assert_eq!(pricing.price(13_400), 20_199);
    }

    #[test]
    fn a_dearer_cost_never_sells_for_less() {
        // A band that sells for less than the one below it, then a rounding
        // that lifts the price it holds: the next band must hold that too.
        let lifted = Pricing {
            bands: vec![
                PriceBand {
                    up_to_cents: 1_000,
                    rule: rule(30_000, 0, Rounding::Cent),
                },
                PriceBand {
                    up_to_cents: 2_000,
                    rule: rule(10_000, 0, Rounding::Ninety9),
                },
                PriceBand {
                    up_to_cents: 3_000,
                    rule: rule(10_000, 500, Rounding::Whole),
                },
            ],
            above: rule(10_000, 0, Rounding::Cent),
        };
        assert_eq!(lifted.price(2_000), 3_099);
        assert_eq!(lifted.price(2_001), 3_100);
        assert_eq!(lifted.price(3_001), 3_500);
        for pricing in [banded(), lifted, Pricing::default()] {
            let mut price = 0;
            for cost in 0..=40_000 {
                let next = pricing.price(cost);
                assert!(next >= price, "{cost} sells for {next}, below {price}");
                price = next;
            }
        }
    }

    #[test]
    fn a_new_shop_starts_from_degressive_rates_rounded_up_to_90() {
        let pricing = Pricing::default();
        assert!(pricing.is_valid());
        assert_eq!(pricing.price(800), 2_490);
        assert_eq!(pricing.price(1_000), 3_090);
        assert_eq!(pricing.price(1_001), 3_090);
        assert_eq!(pricing.price(2_500), 6_290);
        assert_eq!(pricing.price(5_000), 11_090);
        assert_eq!(pricing.price(10_000), 18_090);
        assert_eq!(pricing.price(25_000), 37_590);
        assert_eq!(pricing.price(25_001), 37_590);
        assert_eq!(pricing.price(30_000), 39_090);
    }

    #[test]
    fn bands_must_rise_and_every_rule_must_hold() {
        assert!(banded().is_valid());
        let mut same_end = banded();
        same_end.bands[1].up_to_cents = 3_000;
        assert!(!same_end.is_valid());
        let mut falling = banded();
        falling.bands.reverse();
        assert!(!falling.is_valid());
        let mut below_cost = banded();
        below_cost.bands[0].rule.multiplier_bps = 9_999;
        assert!(!below_cost.is_valid());
        let mut too_many = banded();
        too_many.bands = (1..=MAX_PRICE_BANDS as u64 + 1)
            .map(|n| PriceBand {
                up_to_cents: n * 100,
                rule: rule(20_000, 0, Rounding::Cent),
            })
            .collect();
        assert!(!too_many.is_valid());
        too_many.bands.pop();
        assert!(too_many.is_valid());
    }

    #[test]
    fn a_rule_never_sells_below_cost() {
        assert!(!rule(9_999, 0, Rounding::Cent).is_valid());
        assert!(rule(10_000, 0, Rounding::Cent).is_valid());
        assert!(!rule(20_000, MAX_PLUS_CENTS + 1, Rounding::Cent).is_valid());
    }
}
