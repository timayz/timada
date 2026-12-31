//! Events. Every variant and every field is frozen once it ships (bitcode is
//! positional); evolve by adding variants.

use crate::value_object::Pricing;

/// A merchant on the platform. Roles are free-form names a tenant defines
/// for itself (`RoleDefined`); `owner` is built in and unrestricted (see
/// [`ROLE_OWNER`](crate::ROLE_OWNER)).
#[evento::aggregate(name = "timada-tenancy/Tenant")]
pub enum Tenant {
    Created {
        slug: String,
        name: String,
        created_by: String,
    },
    Renamed {
        name: String,
    },
    /// A platform administrator took the tenant offline; its pages refuse
    /// and its database is not opened.
    Suspended {
        reason: String,
    },
    Resumed,
    /// How much disk the tenant's pictures may take, in bytes, set by the
    /// platform; `None` puts it back on the platform's default.
    MediaQuotaSet {
        bytes: Option<u64>,
    },
    MemberGranted {
        user_id: String,
        role: String,
    },
    MemberRoleChanged {
        user_id: String,
        role: String,
    },
    MemberRevoked {
        user_id: String,
    },
    /// A custom role with the permissions it grants, as `resource:action`
    /// strings from [`PERMISSIONS`](crate::PERMISSIONS).
    RoleDefined {
        role: String,
        label: String,
        permissions: Vec<String>,
    },
    /// The label and the whole permission set of a role, replaced.
    RoleUpdated {
        role: String,
        label: String,
        permissions: Vec<String>,
    },
    /// Only a role no member holds is removed.
    RoleRemoved {
        role: String,
    },
    /// How shoppers pay this tenant: the merchant's own account with the
    /// provider. The secrets are sealed by the host before they get here
    /// (the crate never sees them in clear), so the event log holds none.
    PaymentsConfigured {
        /// `stripe`.
        provider: String,
        /// Public: what a shopper's browser loads the card form with.
        publishable_key: String,
        secret_key_sealed: Vec<u8>,
        /// What the provider signs the payment notices with.
        webhook_secret_sealed: Vec<u8>,
        configured_by: String,
    },
    /// The tenant takes no new payment: storefronts stop offering the card
    /// form and requests to pay are refused. The keys stay, sealed, so what
    /// is still held or owed is settled, until the merchant forgets them
    /// (`PaymentsForgotten`). Saving keys again (`PaymentsConfigured`) takes
    /// payments again.
    PaymentsStopped {
        stopped_by: String,
    },
    /// The merchant dropped the keys of a tenant that stopped taking
    /// payments, eight days or more after the stop, nothing held or owed any
    /// more as far as the dashboard could tell.
    PaymentsForgotten {
        forgotten_by: String,
    },
    /// The tenant sells as this company ([`company`]): its invoices name
    /// the company and are numbered in the company's series `series_code`
    /// (`""` is the plain series, `F2026-…`; `PRO` gives `PRO-F2026-…`).
    CompanyLinked {
        company_id: String,
        series_code: String,
        linked_by: String,
    },
    /// The tenant stops selling until linked again.
    CompanyUnlinked {
        unlinked_by: String,
    },
    /// One of the merchant's own mail servers, `server_id` among the
    /// shop's (a ULID), which the shop's mails to its shoppers go out
    /// through, from `from_address`. The password is sealed by the host, as
    /// the payment secrets are.
    MailServerAdded {
        server_id: String,
        /// The merchant's name for it; `None` shows it by its address.
        name: Option<String>,
        host: String,
        port: u16,
        /// `tls` (implicit TLS), `starttls` or `none`.
        security: String,
        username: Option<String>,
        password_sealed: Option<Vec<u8>>,
        from_address: String,
        /// The display name; `None` is the tenant's name.
        from_name: Option<String>,
        added_by: String,
    },
    /// Replaces everything one of the shop's servers was.
    MailServerChanged {
        server_id: String,
        name: Option<String>,
        host: String,
        port: u16,
        security: String,
        username: Option<String>,
        password_sealed: Option<Vec<u8>>,
        from_address: String,
        from_name: Option<String>,
        changed_by: String,
    },
    /// One of the shop's servers is gone; what it was picked for goes back
    /// to no server picked.
    MailServerDeleted {
        server_id: String,
        deleted_by: String,
    },
    /// Which of the shop's servers sends what. `shop_mails`: its mails to
    /// its shoppers (`None`: the platform's server, under the shop's name).
    /// `marketing`: its newsletter campaigns and automated mails (`None`:
    /// none go out, they never go through the platform's server).
    MailServersPicked {
        shop_mails: Option<String>,
        marketing: Option<String>,
        picked_by: String,
    },
    /// The languages the shop mails in, as ISO 639-1 codes: a shopper is
    /// mailed in theirs when it is one of `others`, else in `default`. A
    /// shop that never set them mails in its storefront's languages
    /// ([`MailLanguagesFollowed`]), and in English while those are not set
    /// either.
    MailLanguagesSet {
        default: String,
        others: Vec<String>,
        set_by: String,
    },
    /// The languages the shop's storefront is read in, its main one as
    /// `default`, as the mails follow them: a shop that never set its
    /// mails' languages ([`MailLanguagesSet`]) mails in these. Written by
    /// the host's saga each time the storefront's languages change.
    MailLanguagesFollowed {
        default: String,
        others: Vec<String>,
    },
    /// The merchant's own wording of one of the shop's mails to its
    /// shoppers, in one of the shop's languages. `mail` is a
    /// [`ShopMailKind`](crate::ShopMailKind) key; `subject` and `html` are
    /// templates over that mail's variables.
    MailTemplateSaved {
        mail: String,
        language: String,
        subject: String,
        html: String,
        saved_by: String,
    },
    /// The merchant's own plain-text part of a wording, committed right
    /// after the [`MailTemplateSaved`] it goes with. A save without it sends
    /// the text derived from the HTML. `text` is a template over the same
    /// variables, printed unescaped.
    MailTemplateTextSaved {
        mail: String,
        language: String,
        text: String,
    },
    /// The mail, in that language, goes back to the built-in wording.
    MailTemplateReset {
        mail: String,
        language: String,
        reset_by: String,
    },
    /// The look all the shop's mails share. `logo` is a picture in the
    /// tenant's media; `accent` is a `#rrggbb` colour; `footer` is plain
    /// text. Each is `None` when unset.
    MailBrandingSet {
        logo: Option<crate::command::MailLogo>,
        accent: Option<String>,
        footer: Option<String>,
        set_by: String,
    },
    /// The mails go back to the plain look.
    MailBrandingCleared {
        cleared_by: String,
    },
    /// The mails about a parcel's journey the shop does not send its
    /// shoppers, by [`ShopMailKind`](crate::ShopMailKind) key, whole: every
    /// other one goes out, so a shop that never set them sends them all,
    /// and so does a mail this build has not yet.
    ParcelMailsSet {
        off: Vec<String>,
        set_by: String,
    },
    /// The shop imports products from AliExpress through the platform's
    /// app, acting for the AliExpress account of the company it sells as.
    /// Products are fetched as shipped to `ship_to_country`, priced in
    /// `currency` and worded in `language`.
    AliexpressConfigured {
        ship_to_country: String,
        currency: String,
        language: String,
        configured_by: String,
    },
    /// How the shop turns what AliExpress charges into its price, by cost
    /// band (`None`: the merchant prices by hand). A tenant is created with
    /// [`Pricing::default`].
    AliexpressPricingSet {
        pricing: Option<Pricing>,
        set_by: String,
    },
    /// The shop no longer imports from AliExpress.
    AliexpressRemoved {
        removed_by: String,
    },
    /// What happens to the shop's paid orders with AliExpress items:
    /// `auto_forward` places them on AliExpress as they come (else the
    /// merchant does, one by one), and `try_to_pay` asks AliExpress to
    /// charge the account's saved payment method (else the merchant pays
    /// in AliExpress).
    AliexpressForwardingSet {
        auto_forward: bool,
        try_to_pay: bool,
        set_by: String,
    },
    /// Where the shop lives: an IANA name (`Europe/Paris`). Its hours are
    /// the ones a campaign keeps for subscribers whose own zone is unknown.
    TimeZoneSet {
        time_zone: String,
        set_by: String,
    },
    /// The shop's phone, given to AliExpress with an order whose shopper
    /// gave none (AliExpress takes no order without one); `None` clears it.
    AliexpressOrderPhoneSet {
        phone: Option<String>,
        set_by: String,
    },
    /// A read of AliExpress leaves a price alone while the rule's price is
    /// within this many hundredths of a percent of it, so a small move in the
    /// cost neither changes the price nor stops a shopper at checkout. A
    /// tenant starts at 0: every price follows its rule.
    AliexpressPriceToleranceSet {
        tolerance_bps: u32,
        set_by: String,
    },
    /// Whether AliExpress charges the shop's orders duty paid: what it asks
    /// for the goods holds what the border of the country they go to
    /// charges, so the shop counts nothing more for it on what it imports
    /// (#868). A tenant starts without: the border is what its costs say.
    AliexpressDutyPaidSet {
        duty_paid: bool,
        set_by: String,
    },
    /// How many days a shopper has to answer an offer of replacements for
    /// goods AliExpress closed its order for once the order's money was
    /// taken (#993): past them, those goods are refunded. A tenant starts
    /// at [`REPLACEMENT_ANSWER_DAYS`](crate::REPLACEMENT_ANSWER_DAYS).
    AliexpressReplacementDaysSet {
        days: u32,
        set_by: String,
    },
    /// The tenant moved to another address (#922). The one it left keeps
    /// leading to it for [`FORMER_SLUG_KEEP_SECS`](crate::FORMER_SLUG_KEEP_SECS).
    SlugChanged {
        slug: String,
        changed_by: String,
    },
    /// The shop is to be deleted (#925): offline from now on, as a suspended
    /// one is, and deleted at `delete_at` (unix seconds) unless the request
    /// is taken back before. `by_platform`: an administrator asked, not one
    /// of the shop's owners, and only an administrator takes it back.
    DeletionRequested {
        requested_by: String,
        delete_at: u64,
        by_platform: bool,
    },
    /// The request was taken back: the shop is online again.
    DeletionCancelled {
        cancelled_by: String,
    },
    /// The shop is gone, for good: no page, key or job finds it any more,
    /// and what it held is erased by whoever follows this event.
    /// `deleted_by` is the account that asked for a shop deleted at once,
    /// else the name of the job that found the request due.
    Deleted {
        deleted_by: String,
    },
}

/// Index: `slug → tenant`. One stream per slug, id = [`tenant_slug_id`](crate::tenant_slug_id).
/// An entry is never released: a tenant that moved to another address keeps
/// the one it left for a while, and then loses it to the next claim, as a
/// deleted tenant loses its own.
#[evento::aggregate(name = "timada-tenancy/TenantSlug")]
pub enum TenantSlug {
    Claimed { tenant_id: String },
    Released,
}

/// An invitation to join a tenant, mailed as a link carrying a token. One
/// stream per token, id = [`invitation_id`](crate::invitation_id): the token
/// never leaves the e-mail, the stream only knows its hash and the random
/// `nonce` the token derives from under a key the host holds
/// ([`timada_core::TokenDeriver`]), so the node that mails the link derives
/// it again and whoever reads the stream cannot. Whoever opens the link
/// while signed in joins (the token is the credential). The mail is sent by
/// a subscription, which records how it went on the stream
/// ([`timada_core::Sending`]).
#[evento::aggregate(name = "timada-tenancy/Invitation")]
pub enum Invitation {
    Sent {
        tenant_id: String,
        /// The address the link goes to (normalized), for the pages and the
        /// mail.
        email: String,
        role: String,
        invited_by: String,
        nonce: Vec<u8>,
        /// Unix seconds.
        sent_at: u64,
        /// Unix seconds; the link is refused from then on.
        expires_at: u64,
    },
    Accepted {
        user_id: String,
        accepted_at: u64,
    },
    Revoked {
        revoked_by: String,
    },
    /// What the acceptance came to, settled once: the invitee holds the seat
    /// it promised (granted by it, or held already).
    SeatGranted,
    /// The acceptance grants no seat; `reason` is the refusal's code
    /// (`unknown_role`: the role it carried was removed before the grant).
    SeatRefused {
        reason: String,
    },
    /// Node `by` took the sending of the link, until `until` should it
    /// never say how it went.
    MailClaimed {
        by: String,
        until: u64,
    },
    /// The link was handed to the mail server.
    MailSent,
    /// The mail server refused the address for good; `reason` is what it
    /// said.
    MailUndeliverable {
        reason: String,
    },
    /// The send failed for a reason worth a retry (`reason` says which),
    /// after `attempts` tries in all; the next may be made at `retry_at`
    /// (unix seconds).
    MailDeferred {
        retry_at: u64,
        attempts: u32,
        reason: String,
    },
    /// Given up on after `attempts` tries: the last failed with `reason` and
    /// no retry is left.
    MailFailed {
        reason: String,
        attempts: u32,
    },
}

/// The store API key events, in their own module: the macro names an event
/// struct after its variant, and `Created` / `Revoked` already belong to the
/// tenant and the invitation above.
pub mod api_key {
    /// A store's credential to the tenant's event store, presented when a
    /// storefront connects. One stream per token, id =
    /// [`api_key_id`](crate::api_key_id): the token is shown once at creation,
    /// the stream knows its hash and a short hint to tell keys apart. What a
    /// key may do is its scopes: `resource:action` strings from
    /// [`API_KEY_SCOPES`](crate::API_KEY_SCOPES), never an enum, so the
    /// vocabulary can grow without a new event.
    #[evento::aggregate(name = "timada-tenancy/ApiKey")]
    pub enum ApiKey {
        Created {
            tenant_id: String,
            label: String,
            /// The token's first characters (`tk_` and eight more), for the pages.
            hint: String,
            scopes: Vec<String>,
            created_by: String,
            /// Unix seconds.
            created_at: u64,
        },
        Revoked {
            revoked_by: String,
            revoked_at: u64,
        },
        /// The whole scope set of a key, replaced.
        Scoped {
            scopes: Vec<String>,
            scoped_by: String,
            /// Unix seconds.
            scoped_at: u64,
        },
    }
}

/// A company: who sells in law, behind one or more tenants. Its own owners
/// manage it. Its id is a ULID; its SIREN is unique across the platform
/// ([`company_siren`]).
pub mod company {
    #[evento::aggregate(name = "timada-tenancy/Company")]
    pub enum Company {
        Created {
            /// The nine digits every SIRET of the company starts with.
            siren: String,
            created_by: String,
        },
        /// What its invoices must say about it, replaced as a whole. An
        /// invoice copies it when issued, so a change never rewrites one.
        IdentitySet {
            /// The registered name (raison sociale), or the trader's own name.
            legal_name: String,
            /// `SAS`, `SARL`, `EI`…
            legal_form: String,
            /// In euro cents; `None` for a form without one.
            share_capital_cents: Option<u64>,
            /// 14 digits, starting with the SIREN.
            siret: String,
            /// The city of the trade register (RCS) it is entered in, if any.
            rcs_city: Option<String>,
            line1: String,
            line2: Option<String>,
            postal_code: String,
            city: String,
            /// ISO 3166-1 alpha-2, uppercase.
            country: String,
            contact_email: String,
            /// `None` under the VAT exemption for small businesses.
            vat_number: Option<String>,
            /// Registered for the EU One-Stop Shop. Needs a `vat_number`.
            oss_registered: bool,
            set_by: String,
        },
        OwnerAdded {
            user_id: String,
            added_by: String,
        },
        OwnerRemoved {
            user_id: String,
            removed_by: String,
        },
        /// The company's AliExpress account said yes to the platform's app:
        /// its tokens, sealed by the host, and when they lapse (unix
        /// seconds). Written again each time they are refreshed. Every
        /// tenant selling as the company imports and orders through it.
        AliexpressAuthorized {
            access_token_sealed: Vec<u8>,
            refresh_token_sealed: Vec<u8>,
            expires_at: u64,
            refresh_expires_at: u64,
            account: String,
            authorized_by: String,
        },
        /// The account is forgotten: its tenants import nothing until
        /// another says yes.
        AliexpressDisconnected {
            disconnected_by: String,
        },
        /// AliExpress takes the account's access token no more, and would
        /// not renew it either: nothing is asked in the account's name
        /// until an owner connects it again (#789). `noticed_by` names the
        /// host's job that found out.
        AliexpressLapsed {
            noticed_by: String,
        },
        /// Whether the company is registered for the United Kingdom's VAT,
        /// and under which number (`GB` and nine digits): `None` when it is
        /// not, or no longer. With one, a parcel of its tenants to Great
        /// Britain worth 135 £ or less carries the United Kingdom's VAT,
        /// which the company declares to HMRC (#969).
        UkVatSet {
            vat_number: Option<String>,
            set_by: String,
        },
        /// Whether the company is registered with the EU's Import One-Stop
        /// Shop, and under which number (`IM` and ten digits): `None` when
        /// it is not, or no longer. With one, goods its tenants send to a
        /// consumer in the EU from outside it, in a parcel worth 150 € or
        /// less, carry the VAT of the buyer's country, which the company
        /// declares each month through that scheme (#1063).
        IossSet {
            number: Option<String>,
            set_by: String,
        },
    }
}

/// Index: `SIREN → company`, one stream per SIREN, id =
/// [`company_siren_id`](crate::company_siren_id). A platform administrator
/// releases a SIREN someone claimed who is not that company.
pub mod company_siren {
    #[evento::aggregate(name = "timada-tenancy/CompanySiren")]
    pub enum CompanySiren {
        Claimed { company_id: String },
        Released { released_by: String },
    }
}

/// Index: `(company, series code) → tenant`, id =
/// [`company_series_id`](crate::company_series_id). Never released: a code
/// that numbered invoices never numbers another tenant's.
pub mod company_series {
    #[evento::aggregate(name = "timada-tenancy/CompanySeries")]
    pub enum CompanySeries {
        Claimed { tenant_id: String },
    }
}

/// The agent keys' events, in their own module: the macro names an event
/// struct after its variant, and `Revoked` already belongs to others above.
pub mod agent {
    /// A shop a key covers, with what the key may do there: permissions of
    /// [`PERMISSIONS`](crate::PERMISSIONS), never wider than what the user
    /// who made the key holds in the shop.
    #[derive(Debug, Clone, PartialEq, Eq, Hash, bitcode::Encode, bitcode::Decode)]
    pub struct AgentShop {
        pub tenant_id: String,
        pub permissions: Vec<String>,
    }

    /// The keys a user gave to agents: credentials to the dashboard's MCP
    /// server, each limited to the shops and permissions the user chose.
    /// One stream a user ([`agent_keys_id`](crate::agent_keys_id)). The
    /// token is shown once; the stream knows its hash and a short hint.
    #[evento::aggregate(name = "timada-tenancy/AgentKeys")]
    pub enum AgentKeys {
        Minted {
            user_id: String,
            /// The hash of the token ([`agent_key_id`](crate::agent_key_id)).
            key_id: String,
            label: String,
            /// The token's first characters, for the page.
            hint: String,
            shops: Vec<AgentShop>,
            minted_by: String,
            /// Whether it may ask for what costs money (a keyword fetch,
            /// a text draft), within its user's caps.
            spends: bool,
        },
        Withdrawn {
            key_id: String,
            withdrawn_by: String,
        },
        /// What the key covers from now on, whole: its shops with their
        /// permissions, and whether it may spend. The token stays.
        Changed {
            key_id: String,
            shops: Vec<AgentShop>,
            spends: bool,
            changed_by: String,
        },
    }

    /// The days a key was used on: one stream a key
    /// ([`agent_key_use_id`](crate::agent_key_use_id)), an event the first
    /// time it is used on a day (UTC).
    #[evento::aggregate(name = "timada-tenancy/AgentKeyUse")]
    pub enum AgentKeyUse {
        UsedOn {
            /// `2026-11-25`.
            day: String,
        },
    }

    /// What a key asked for on a day: one stream a key and a day
    /// ([`agent_calls_id`](crate::agent_calls_id)), an event a call. The
    /// log its user reads.
    #[evento::aggregate(name = "timada-tenancy/AgentCalls")]
    pub enum AgentCalls {
        Called {
            /// The tool asked for.
            tool: String,
            /// The shop it was asked about; empty for none.
            tenant_id: String,
            /// Whether it was answered rather than refused.
            ok: bool,
            /// What it cost, in millionths of a US dollar; 0 for a call
            /// that spends nothing.
            cost_usd_micros: u64,
        },
    }
}
